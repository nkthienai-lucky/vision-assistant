//! OpenAI-compatible `llama-server` vision provider.
//!
//! This adapter translates a domain request into a chat-completions request with
//! an `image_url` data URI and maps the reply back to `ProviderOutput`. Policy,
//! prompt construction rules, and validation remain in the domain/application
//! layers.

use std::future::Future;
use std::time::Instant;

use base64::Engine as _;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::domain::model::{AnalyzeRequest, VisionTask};
use crate::domain::ports::{Capabilities, ProviderError, ProviderOutput, Usage, VisionProvider};
use crate::domain::validator::schema_json;

const MAX_IMAGE_BYTES: usize = 25 * 1024 * 1024;

/// Capability facts read from `GET /v1/models` or `GET /props`.
///
/// Kept separate from the domain `Capabilities` because it also records the raw
/// vision flag, which the domain capability type does not express.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct LlamaCapabilities {
    pub vision: bool,
    pub structured_output: bool,
    pub streaming: bool,
    pub model_ids: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct LlamaCppProvider {
    base_url: String,
    model: String,
    client: Client,
}

impl LlamaCppProvider {
    pub fn new(base_url: String, model: String, client: Client) -> Self {
        Self {
            base_url,
            model,
            client,
        }
    }

    fn endpoint(&self, path: &str) -> Result<String, ProviderError> {
        let base = self.base_url.trim_end_matches('/');
        if base.is_empty() {
            return Err(ProviderError::Config(
                "llama.cpp base URL is empty".to_owned(),
            ));
        }
        Ok(format!("{base}{path}"))
    }

    /// Probes both llama-server capability endpoints, using whichever one can
    /// be read. An error is returned only when neither endpoint succeeds.
    pub fn probe_capabilities(
        &self,
    ) -> impl Future<Output = Result<LlamaCapabilities, ProviderError>> + Send {
        async move {
            let models = self.get_json("/v1/models").await;
            let props = self.get_json("/props").await;
            match (models, props) {
                (Err(models_error), Err(props_error)) => {
                    Err(probe_error(models_error, props_error))
                }
                (Ok(models), Err(_)) => Ok(parse_models_capabilities_value(&models)),
                (Err(_), Ok(props)) => Ok(parse_props_capabilities_value(&props)),
                (Ok(models), Ok(props)) => {
                    let from_models = parse_models_capabilities_value(&models);
                    let from_props = parse_props_capabilities_value(&props);
                    Ok(LlamaCapabilities {
                        vision: from_models.vision || from_props.vision,
                        structured_output: from_models.structured_output
                            || from_props.structured_output,
                        streaming: false,
                        model_ids: if from_models.model_ids.is_empty() {
                            from_props.model_ids
                        } else {
                            from_models.model_ids
                        },
                    })
                }
            }
        }
    }

    fn get_json(&self, path: &str) -> impl Future<Output = Result<Value, ProviderError>> + Send {
        async move {
            let response = self
                .client
                .get(self.endpoint(path)?)
                .send()
                .await
                .map_err(|error| ProviderError::Request(error.to_string()))?;
            let status = response.status();
            let text = response
                .text()
                .await
                .map_err(|error| ProviderError::Request(error.to_string()))?;
            if !status.is_success() {
                return Err(status_error(status, &text));
            }
            serde_json::from_str(&text).map_err(|error| {
                ProviderError::InvalidResponse(format!("invalid capability JSON: {error}"))
            })
        }
    }
}

#[derive(Serialize)]
struct TextContent {
    #[serde(rename = "type")]
    kind: &'static str,
    text: String,
}

#[derive(Serialize)]
struct ImageUrl {
    url: String,
}

#[derive(Serialize)]
struct ImageContent {
    #[serde(rename = "type")]
    kind: &'static str,
    image_url: ImageUrl,
}

#[derive(Serialize)]
#[serde(untagged)]
enum Content {
    Text(TextContent),
    Image(ImageContent),
}

#[derive(Serialize)]
struct ChatMessage {
    role: &'static str,
    content: Vec<Content>,
}

#[derive(Serialize)]
struct JsonSchema {
    name: String,
    schema: Value,
}

#[derive(Serialize)]
struct ResponseFormat {
    #[serde(rename = "type")]
    kind: &'static str,
    json_schema: JsonSchema,
}

#[derive(Serialize)]
struct ChatRequest<'a> {
    model: &'a str,
    messages: Vec<ChatMessage>,
    stream: bool,
    temperature: f32,
    max_tokens: u32,
    n_ctx: u32,
    #[serde(skip_serializing_if = "Option::is_none")]
    response_format: Option<ResponseFormat>,
}

#[derive(Deserialize)]
struct ResponseMessage {
    #[serde(default)]
    content: Option<String>,
}

#[derive(Deserialize)]
struct Choice {
    message: ResponseMessage,
}

#[derive(Deserialize, Default)]
struct OpenAiUsage {
    #[serde(default)]
    prompt_tokens: u32,
    #[serde(default)]
    completion_tokens: u32,
    #[serde(default)]
    total_tokens: u32,
}

#[derive(Deserialize)]
struct ChatResponse {
    choices: Vec<Choice>,
    #[serde(default)]
    usage: Option<OpenAiUsage>,
}

fn probe_error(models: ProviderError, props: ProviderError) -> ProviderError {
    let detail = format!("/v1/models: {models}; /props: {props}");
    match models {
        ProviderError::Config(_) => ProviderError::Config(detail),
        ProviderError::Request(_) => ProviderError::Request(detail),
        ProviderError::InvalidResponse(_) => ProviderError::InvalidResponse(detail),
        ProviderError::Unsupported(_) => ProviderError::Unsupported(detail),
        ProviderError::Internal(_) => ProviderError::Internal(detail),
        ProviderError::Auth(_) => ProviderError::Auth(detail),
        ProviderError::RateLimited(_) => ProviderError::RateLimited(detail),
        ProviderError::Remote(_) => ProviderError::Remote(detail),
    }
}

fn status_error(status: reqwest::StatusCode, detail: &str) -> ProviderError {
    match status.as_u16() {
        401 | 403 => {
            ProviderError::Config(format!("llama.cpp auth failure HTTP {status}: {detail}"))
        }
        429 => ProviderError::Request(format!("llama.cpp rate limited HTTP {status}: {detail}")),
        500..=599 => {
            ProviderError::Internal(format!("llama.cpp server error HTTP {status}: {detail}"))
        }
        _ => ProviderError::Request(format!("llama.cpp returned HTTP {status}: {detail}")),
    }
}

fn build_request<'a>(
    model: &'a str,
    request: &AnalyzeRequest,
) -> Result<ChatRequest<'a>, ProviderError> {
    if request.image.bytes.len() > MAX_IMAGE_BYTES {
        return Err(ProviderError::Config(format!(
            "image exceeds llama.cpp limit of {MAX_IMAGE_BYTES} bytes"
        )));
    }

    let encoded = base64::engine::general_purpose::STANDARD.encode(&request.image.bytes);
    let data_uri = format!("data:{};base64,{encoded}", request.image.mime);
    let structured = request.task == VisionTask::DocumentExtraction && request.schema_id.is_some();
    let (prompt, response_format) = match request.schema_id.as_deref() {
        Some(schema_id) if structured => {
            let schema = schema_json(schema_id).ok_or_else(|| {
                ProviderError::Unsupported(format!("unknown schema id: {schema_id}"))
            })?;
            let schema_value: Value = serde_json::from_str(schema).map_err(|error| {
                ProviderError::Internal(format!("invalid shared schema: {error}"))
            })?;
            let prompt = format!(
                "{}\nReturn a single JSON object matching this schema:\n{schema}",
                request.prompt
            );
            let format = ResponseFormat {
                kind: "json_schema",
                json_schema: JsonSchema {
                    name: schema_id.to_owned(),
                    schema: schema_value,
                },
            };
            (prompt, Some(format))
        }
        _ => (request.prompt.clone(), None),
    };

    Ok(ChatRequest {
        model,
        messages: vec![ChatMessage {
            role: "user",
            content: vec![
                Content::Text(TextContent {
                    kind: "text",
                    text: prompt,
                }),
                Content::Image(ImageContent {
                    kind: "image_url",
                    image_url: ImageUrl { url: data_uri },
                }),
            ],
        }],
        stream: false,
        temperature: request.options.temperature,
        max_tokens: request.options.max_tokens,
        n_ctx: request.options.num_ctx,
        response_format,
    })
}

fn declared_formats_support_structured(value: Option<&Value>) -> bool {
    value.and_then(Value::as_array).is_some_and(|formats| {
        formats.iter().any(|format| {
            matches!(
                format.as_str(),
                Some("structured_output" | "json_schema" | "json_object")
            )
        })
    })
}

fn payload_supports_structured_output(value: &Value) -> bool {
    value
        .get("supports_structured_output")
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || value
            .get("supports_response_format")
            .and_then(Value::as_bool)
            .unwrap_or(false)
        || declared_formats_support_structured(value.get("capabilities"))
        || declared_formats_support_structured(value.get("response_formats"))
}

fn modality_has_image(value: Option<&Value>) -> bool {
    match value {
        Some(Value::Array(items)) => items.iter().any(|item| item.as_str() == Some("image")),
        Some(Value::Object(fields)) => {
            fields
                .get("image")
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || fields
                    .get("image")
                    .and_then(Value::as_str)
                    .is_some_and(|text| text.eq_ignore_ascii_case("image"))
        }
        _ => false,
    }
}

fn parse_models_capabilities_value(value: &Value) -> LlamaCapabilities {
    let model_ids = value
        .get("data")
        .and_then(Value::as_array)
        .map(|models| {
            models
                .iter()
                .filter_map(|model| model.get("id").and_then(Value::as_str))
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default();
    let vision = value
        .get("data")
        .and_then(Value::as_array)
        .is_some_and(|models| {
            models.iter().any(|model| {
                modality_has_image(
                    model
                        .get("architecture")
                        .and_then(|architecture| architecture.get("input_modalities"))
                        .or_else(|| model.get("input_modalities"))
                        .or_else(|| model.get("modalities")),
                )
            })
        });
    let structured_output = payload_supports_structured_output(value)
        || value
            .get("data")
            .and_then(Value::as_array)
            .is_some_and(|models| models.iter().any(payload_supports_structured_output));
    LlamaCapabilities {
        vision,
        structured_output,
        streaming: false,
        model_ids,
    }
}

/// Parse a `GET /v1/models` response body.
pub fn parse_models_capabilities(body: &str) -> LlamaCapabilities {
    let value: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    parse_models_capabilities_value(&value)
}

fn parse_props_capabilities_value(value: &Value) -> LlamaCapabilities {
    let model_ids = value
        .get("model_path")
        .and_then(Value::as_str)
        .map(|path| vec![path.to_owned()])
        .unwrap_or_default();
    LlamaCapabilities {
        vision: modality_has_image(value.get("modalities")),
        structured_output: payload_supports_structured_output(value),
        streaming: false,
        model_ids,
    }
}

/// Parse a `GET /props` response body.
pub fn parse_props_capabilities(body: &str) -> LlamaCapabilities {
    let value: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    parse_props_capabilities_value(&value)
}

impl VisionProvider for LlamaCppProvider {
    fn analyze(
        &self,
        request: AnalyzeRequest,
    ) -> impl Future<Output = Result<ProviderOutput, ProviderError>> + Send {
        async move {
            let started = Instant::now();
            let body = build_request(&self.model, &request)?;

            let response = self
                .client
                .post(self.endpoint("/v1/chat/completions")?)
                .json(&body)
                .send()
                .await
                .map_err(|error| ProviderError::Request(error.to_string()))?;

            let status = response.status();
            let text = response
                .text()
                .await
                .map_err(|error| ProviderError::Request(error.to_string()))?;
            if !status.is_success() {
                return Err(status_error(status, &text));
            }

            let parsed: ChatResponse = serde_json::from_str(&text).map_err(|error| {
                ProviderError::InvalidResponse(format!("invalid JSON: {error}"))
            })?;
            let choice = parsed.choices.into_iter().next().ok_or_else(|| {
                ProviderError::InvalidResponse("chat response has no choices".to_owned())
            })?;
            let message = choice.message.content.ok_or_else(|| {
                ProviderError::InvalidResponse("message has no content".to_owned())
            })?;

            let structured = if body.response_format.is_some() {
                Some(serde_json::from_str(&message).map_err(|error| {
                    ProviderError::InvalidResponse(format!("invalid structured output: {error}"))
                })?)
            } else {
                None
            };

            let usage = parsed.usage.unwrap_or_default();
            Ok(ProviderOutput {
                text: message,
                structured,
                usage: Some(Usage {
                    prompt_tokens: usage.prompt_tokens,
                    completion_tokens: usage.completion_tokens,
                    total_tokens: if usage.total_tokens > 0 {
                        usage.total_tokens
                    } else {
                        usage.prompt_tokens.saturating_add(usage.completion_tokens)
                    },
                }),
                model_id: self.model.clone(),
                latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
            })
        }
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            supports_structured_output: true,
            supports_streaming: false,
            max_image_bytes: MAX_IMAGE_BYTES,
        }
    }
}
