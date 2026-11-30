//! Ollama's native `/api/chat` vision provider.
//!
//! The adapter only translates a domain request into an Ollama request and maps
//! the response back to a `ProviderOutput`. Policy and validation stay in the
//! domain/application layers.

use std::time::Instant;

use base64::Engine as _;
use reqwest::Client;
use serde::Serialize;
use serde_json::Value;

use crate::domain::model::{AnalyzeRequest, GenerationOptions, VisionTask};
use crate::domain::ports::{Capabilities, ProviderError, ProviderOutput, Usage, VisionProvider};
use crate::domain::validator::schema_json;

const MAX_IMAGE_BYTES: usize = 25 * 1024 * 1024;

const DEFAULT_NUM_CTX: u32 = 8192;
// Thinking models (gemma4, qwen3.5) reason before answering: measured up to
// 3436 tokens for one receipt. Prompt (image + OCR + schema) stays under ~2400
// tokens, so 5120 fits inside DEFAULT_NUM_CTX.
const DEFAULT_MAX_TOKENS: u32 = 5120;
const DEFAULT_TEMPERATURE: f32 = 0.0;
// A reload costs ~46 s on an RTX 5060 (measured); 10 min idle was too short
// for interactive use. Override with VLM_KEEP_ALIVE (e.g. "-1" to pin).
const DEFAULT_KEEP_ALIVE: &str = "30m";
/// Field conventions for structured extraction (prompt `extract-v2`). Each
/// rule fixes an error measured on the smoke set: day-first dates, dropped
/// diacritics, missing tax ids and guessed values.
const EXTRACTION_RULES: &str = "Rules: copy names exactly as printed, keeping every Vietnamese \
diacritic. issue_date as YYYY-MM-DD. Amounts as plain numbers without separators \
(1.250.000 -> 1250000). tax_id: the seller's Mã số thuế / MST digits. Use null for any \
field that is not printed; never guess.";

/// Ollama accepts `keep_alive` as a number of seconds or a duration string
/// with a unit; a bare-number *string* such as `"-1"` is rejected with HTTP
/// 400. Bare numbers therefore get an explicit seconds unit (`"-1"` ->
/// `"-1s"`, which still means "keep loaded").
pub fn normalize_keep_alive(value: &str) -> String {
    let value = value.trim();
    if !value.is_empty()
        && value
            .trim_start_matches('-')
            .bytes()
            .all(|b| b.is_ascii_digit())
    {
        format!("{value}s")
    } else {
        value.to_owned()
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct OllamaConfig {
    pub num_ctx: u32,
    pub max_tokens: u32,
    pub temperature: f32,
    pub keep_alive: String,
    /// Ollama `think` switch for reasoning models. `None` leaves the model's
    /// own default; `Some(false)` skips the hidden reasoning pass, which was
    /// ~60% of decode time on the smoke set.
    pub think: Option<bool>,
}

impl Default for OllamaConfig {
    fn default() -> Self {
        Self {
            num_ctx: DEFAULT_NUM_CTX,
            max_tokens: DEFAULT_MAX_TOKENS,
            temperature: DEFAULT_TEMPERATURE,
            keep_alive: DEFAULT_KEEP_ALIVE.to_owned(),
            think: None,
        }
    }
}

#[derive(Debug, Clone)]
pub struct OllamaProvider {
    base_url: String,
    model: String,
    client: Client,
    config: OllamaConfig,
}

impl OllamaProvider {
    pub fn new(base_url: String, model: String, client: Client) -> Self {
        Self::with_config(base_url, model, client, OllamaConfig::default())
    }

    pub fn with_config(
        base_url: String,
        model: String,
        client: Client,
        config: OllamaConfig,
    ) -> Self {
        Self {
            base_url,
            model,
            client,
            config,
        }
    }

    pub fn endpoint(&self) -> Result<String, ProviderError> {
        let base = self.base_url.trim_end_matches('/');
        if base.is_empty() {
            return Err(ProviderError::Config("ollama base URL is empty".to_owned()));
        }
        Ok(format!("{base}/api/chat"))
    }
}

#[derive(Serialize)]
struct ChatMessage {
    role: &'static str,
    // Serialized before `content` so images precede the text in the request body.
    images: Vec<String>,
    content: String,
}

#[derive(Serialize)]
struct ChatOptions {
    num_ctx: u32,
    temperature: f32,
    num_predict: u32,
}

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: Vec<ChatMessage>,
    stream: bool,
    keep_alive: &'a str,
    options: ChatOptions,
    #[serde(skip_serializing_if = "Option::is_none")]
    format: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    think: Option<bool>,
}

#[derive(serde::Deserialize)]
struct ChatMessageResponse {
    content: String,
}

#[derive(serde::Deserialize)]
struct ChatResponse {
    message: ChatMessageResponse,
    #[serde(default)]
    prompt_eval_count: u32,
    #[serde(default)]
    eval_count: u32,
    #[serde(default)]
    total_duration: u64,
    #[serde(default)]
    done_reason: Option<String>,
}

fn merged_options(config: &OllamaConfig, request: &GenerationOptions) -> ChatOptions {
    // Provider config is the baseline. A request field differing from the domain
    // default is an explicit override; a field left at the domain default inherits
    // the provider config.
    let defaults = GenerationOptions::default();
    ChatOptions {
        num_ctx: if request.num_ctx != defaults.num_ctx {
            request.num_ctx
        } else {
            config.num_ctx
        },
        temperature: if request.temperature != defaults.temperature {
            request.temperature
        } else {
            config.temperature
        },
        num_predict: if request.max_tokens != defaults.max_tokens {
            request.max_tokens
        } else {
            config.max_tokens
        },
    }
}

fn status_error(status: reqwest::StatusCode, detail: &str) -> ProviderError {
    match status.as_u16() {
        401 | 403 => ProviderError::Config(format!("ollama auth failure HTTP {status}: {detail}")),
        429 => ProviderError::Request(format!("ollama rate limited HTTP {status}: {detail}")),
        500..=599 => {
            ProviderError::Internal(format!("ollama server error HTTP {status}: {detail}"))
        }
        _ => ProviderError::Request(format!("ollama returned HTTP {status}: {detail}")),
    }
}

fn build_request<'a>(
    model: &'a str,
    request: &AnalyzeRequest,
    config: &'a OllamaConfig,
) -> Result<ChatRequest<'a>, ProviderError> {
    if request.image.bytes.len() > MAX_IMAGE_BYTES {
        return Err(ProviderError::Config(format!(
            "image exceeds ollama limit of {MAX_IMAGE_BYTES} bytes"
        )));
    }

    let encoded = base64::engine::general_purpose::STANDARD.encode(&request.image.bytes);
    let structured = request.task == VisionTask::DocumentExtraction && request.schema_id.is_some();
    let (content, format) = match request.schema_id.as_deref() {
        Some(schema_id) if structured => {
            let schema = schema_json(schema_id).ok_or_else(|| {
                ProviderError::Unsupported(format!("unknown schema id: {schema_id}"))
            })?;
            let schema_value: Value = serde_json::from_str(schema).map_err(|error| {
                ProviderError::Internal(format!("invalid shared schema: {error}"))
            })?;
            let prompt = format!(
                "{}\n{EXTRACTION_RULES}\nReturn a single JSON object matching this schema:\n{schema}",
                request.prompt
            );
            (prompt, Some(strict_format(&schema_value)))
        }
        _ => (request.prompt.clone(), None),
    };

    Ok(ChatRequest {
        model,
        messages: vec![ChatMessage {
            role: "user",
            images: vec![encoded],
            content,
        }],
        stream: false,
        keep_alive: &config.keep_alive,
        options: merged_options(config, &request.options),
        format,
        // The pipeline's per-call choice wins over the deployment default.
        think: request.options.think.or(config.think),
    })
}

/// Grammar for Ollama's `format`: every schema key must be present (null when
/// not printed) and no other key is allowed. The validation schema stays
/// lenient; without this the model emitted keys such as `invoice_no_`, so the
/// validator never saw the invoice number.
fn strict_format(schema: &Value) -> Value {
    let mut format = schema.clone();
    let Some(properties) = format.get_mut("properties").and_then(Value::as_object_mut) else {
        return format;
    };
    let keys: Vec<Value> = properties.keys().cloned().map(Value::String).collect();
    for property in properties.values_mut() {
        let Some(object) = property.as_object_mut() else {
            continue;
        };
        match object.get("type").cloned() {
            Some(Value::String(kind)) if kind != "null" => {
                object.insert("type".to_owned(), serde_json::json!([kind, "null"]));
            }
            Some(Value::Array(mut kinds)) if !kinds.contains(&Value::from("null")) => {
                kinds.push(Value::from("null"));
                object.insert("type".to_owned(), Value::Array(kinds));
            }
            _ => {}
        }
        // Allowed values stay as given; null is added only to the type.
        if let Some(Value::Array(values)) = object.get_mut("enum")
            && !values.contains(&Value::Null)
        {
            values.push(Value::Null);
        }
    }
    if let Some(object) = format.as_object_mut() {
        object.insert("required".to_owned(), Value::Array(keys));
        object.insert("additionalProperties".to_owned(), Value::Bool(false));
    }
    format
}

impl VisionProvider for OllamaProvider {
    async fn analyze(&self, request: AnalyzeRequest) -> Result<ProviderOutput, ProviderError> {
        let started = Instant::now();
        let body = build_request(&self.model, &request, &self.config)?;

        let response = self
            .client
            .post(self.endpoint()?)
            .json(&body)
            .send()
            .await
            .map_err(|error| ProviderError::from_transport(&error))?;

        let status = response.status();
        let text = response
            .text()
            .await
            .map_err(|error| ProviderError::from_transport(&error))?;
        if !status.is_success() {
            return Err(status_error(status, &text));
        }

        let parsed: ChatResponse = serde_json::from_str(&text)
            .map_err(|error| ProviderError::InvalidResponse(format!("invalid JSON: {error}")))?;

        // Thinking models spend part of num_predict before answering; a cut
        // answer must not surface as a generic JSON parse failure.
        if parsed.done_reason.as_deref() == Some("length") {
            return Err(ProviderError::Truncated(format!(
                "eval_count {} reached num_predict",
                parsed.eval_count
            )));
        }

        let structured = if body.format.is_some() {
            let value: Value = serde_json::from_str(&parsed.message.content).map_err(|error| {
                ProviderError::InvalidResponse(format!("invalid structured output: {error}"))
            })?;
            Some(value)
        } else {
            None
        };

        let latency_ms = if parsed.total_duration > 0 {
            parsed.total_duration / 1_000_000
        } else {
            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
        };

        Ok(ProviderOutput {
            text: parsed.message.content,
            structured,
            usage: Some(Usage {
                prompt_tokens: parsed.prompt_eval_count,
                completion_tokens: parsed.eval_count,
                total_tokens: parsed.prompt_eval_count.saturating_add(parsed.eval_count),
            }),
            model_id: self.model.clone(),
            latency_ms,
        })
    }

    fn endpoint_is_local(&self) -> bool {
        crate::domain::policy::is_local_endpoint(&self.base_url)
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            supports_structured_output: true,
            supports_streaming: false,
            max_image_bytes: MAX_IMAGE_BYTES,
        }
    }
}
