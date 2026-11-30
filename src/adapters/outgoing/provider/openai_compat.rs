//! OpenAI-compatible `/chat/completions` vision provider.
//!
//! One adapter covers OpenAI, Gemini's OpenAI endpoint, OpenRouter, vLLM,
//! LM Studio and Ollama's `/v1`. Differences between hosts (structured-output
//! mode, token-limit field name, reasoning knob, temperature support) are
//! configuration, not code. The API key is sent only as a bearer header and
//! never appears in errors or logs.

use std::time::{Duration, Instant};

use base64::Engine as _;
use reqwest::{Client, StatusCode};
use serde_json::{Value, json};

use crate::adapters::outgoing::provider::structured::{extraction_prompt, strict_format};
use crate::domain::model::{AnalyzeRequest, VisionTask};
use crate::domain::ports::{Capabilities, ProviderError, ProviderOutput, Usage, VisionProvider};
use crate::domain::validator::schema_json;

/// Most hosted APIs cap inline images around 20 MB; preprocessing keeps
/// images far below this.
const MAX_IMAGE_BYTES: usize = 20 * 1024 * 1024;
/// Longest wait honoured from a `Retry-After` header.
const MAX_RETRY_AFTER: Duration = Duration::from_secs(20);
/// Provider error text kept in a `ProviderError` (it never holds the key).
const MAX_DETAIL_CHARS: usize = 300;

/// How the schema is enforced on the host.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JsonMode {
    /// `response_format: {type: json_schema}`; `strict` asks the host to
    /// enforce it (OpenAI requires a fully closed schema for strict mode).
    JsonSchema { strict: bool },
    /// `response_format: {type: json_object}`; the schema is only in the prompt.
    JsonObject,
    /// No `response_format`; the answer is parsed from plain text.
    Off,
}

impl JsonMode {
    /// `json_schema` (default), `json_schema_strict`, `json_object` or `off`.
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "json_schema" => Some(Self::JsonSchema { strict: false }),
            "json_schema_strict" => Some(Self::JsonSchema { strict: true }),
            "json_object" => Some(Self::JsonObject),
            "off" | "none" => Some(Self::Off),
            _ => None,
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct OpenAiCompatConfig {
    /// API root including the version segment, e.g. `https://api.openai.com/v1`.
    pub base_url: String,
    pub api_key: Option<String>,
    pub model: String,
    pub max_tokens: u32,
    /// `max_tokens` (most hosts) or `max_completion_tokens` (OpenAI reasoning models).
    pub max_tokens_field: String,
    /// `None` omits the field (some reasoning models reject it).
    pub temperature: Option<f32>,
    pub json_mode: JsonMode,
    /// `reasoning_effort` for the pipeline's fast read (think = false).
    pub reasoning_fast: Option<String>,
    /// `reasoning_effort` for the reasoning re-read (think = true).
    pub reasoning_deep: Option<String>,
    /// Extra attempts after a 429/5xx or a dropped connection.
    pub max_retries: u32,
}

impl OpenAiCompatConfig {
    pub fn new(base_url: String, model: String) -> Self {
        Self {
            base_url,
            api_key: None,
            model,
            max_tokens: 4096,
            max_tokens_field: "max_tokens".to_owned(),
            temperature: Some(0.0),
            json_mode: JsonMode::JsonSchema { strict: false },
            reasoning_fast: None,
            reasoning_deep: None,
            max_retries: 2,
        }
    }
}

#[derive(Debug, Clone)]
pub struct OpenAiCompatProvider {
    config: OpenAiCompatConfig,
    client: Client,
}

impl OpenAiCompatProvider {
    pub fn new(config: OpenAiCompatConfig, client: Client) -> Self {
        Self { config, client }
    }

    pub fn endpoint(&self) -> Result<String, ProviderError> {
        let base = self.config.base_url.trim_end_matches('/');
        if base.is_empty() {
            return Err(ProviderError::Config("API base URL is empty".to_owned()));
        }
        Ok(format!("{base}/chat/completions"))
    }

    pub fn model(&self) -> &str {
        &self.config.model
    }
}

fn truncate(detail: &str) -> String {
    detail.chars().take(MAX_DETAIL_CHARS).collect()
}

fn status_error(status: StatusCode, detail: &str) -> ProviderError {
    let detail = truncate(detail);
    match status.as_u16() {
        401 | 403 => ProviderError::Auth(format!("HTTP {status}: {detail}")),
        429 => ProviderError::RateLimited(format!("HTTP {status}: {detail}")),
        500..=599 => ProviderError::Remote(format!("HTTP {status}: {detail}")),
        _ => ProviderError::Request(format!("HTTP {status}: {detail}")),
    }
}

fn retryable(status: StatusCode) -> bool {
    status == StatusCode::TOO_MANY_REQUESTS
        || matches!(status.as_u16(), 500 | 502 | 503 | 504 | 529)
}

fn retry_delay(attempt: u32, retry_after: Option<&str>) -> Duration {
    let hinted = retry_after
        .and_then(|value| value.trim().parse::<f64>().ok())
        .filter(|seconds| seconds.is_finite() && *seconds >= 0.0)
        .map(Duration::from_secs_f64);
    hinted
        .unwrap_or_else(|| Duration::from_millis(500 * 2u64.pow(attempt.min(5))))
        .min(MAX_RETRY_AFTER)
}

/// Hosts without enforced JSON sometimes wrap the object in a Markdown fence.
fn strip_fence(text: &str) -> &str {
    let trimmed = text.trim();
    let Some(rest) = trimmed.strip_prefix("```") else {
        return trimmed;
    };
    let rest = rest.strip_prefix("json").unwrap_or(rest);
    rest.strip_suffix("```").unwrap_or(rest).trim()
}

pub fn build_body(
    config: &OpenAiCompatConfig,
    request: &AnalyzeRequest,
) -> Result<Value, ProviderError> {
    if request.image.bytes.len() > MAX_IMAGE_BYTES {
        return Err(ProviderError::Config(format!(
            "image exceeds the API limit of {MAX_IMAGE_BYTES} bytes"
        )));
    }
    let encoded = base64::engine::general_purpose::STANDARD.encode(&request.image.bytes);
    let data_url = format!("data:{};base64,{encoded}", request.image.mime);

    let structured = request.task == VisionTask::DocumentExtraction && request.schema_id.is_some();
    let mut response_format = None;
    let text = match request.schema_id.as_deref() {
        Some(schema_id) if structured => {
            let schema = schema_json(schema_id).ok_or_else(|| {
                ProviderError::Unsupported(format!("unknown schema id: {schema_id}"))
            })?;
            let schema_value: Value = serde_json::from_str(schema).map_err(|error| {
                ProviderError::Internal(format!("invalid shared schema: {error}"))
            })?;
            response_format = match config.json_mode {
                JsonMode::JsonSchema { strict } => Some(json!({
                    "type": "json_schema",
                    "json_schema": {
                        "name": schema_id,
                        "strict": strict,
                        "schema": strict_format(&schema_value),
                    }
                })),
                JsonMode::JsonObject => Some(json!({ "type": "json_object" })),
                JsonMode::Off => None,
            };
            extraction_prompt(&request.prompt, schema)
        }
        _ => request.prompt.clone(),
    };

    let mut body = json!({
        "model": config.model,
        "messages": [{
            "role": "user",
            "content": [
                { "type": "text", "text": text },
                { "type": "image_url", "image_url": { "url": data_url, "detail": "high" } }
            ]
        }],
        "stream": false,
    });
    let object = body.as_object_mut().expect("body is an object");
    object.insert(config.max_tokens_field.clone(), json!(config.max_tokens));
    if let Some(temperature) = config.temperature {
        object.insert("temperature".to_owned(), json!(temperature));
    }
    if let Some(format) = response_format {
        object.insert("response_format".to_owned(), format);
    }
    let effort = match request.options.think {
        Some(true) => config.reasoning_deep.as_ref(),
        Some(false) => config.reasoning_fast.as_ref(),
        None => None,
    };
    if let Some(effort) = effort {
        object.insert("reasoning_effort".to_owned(), json!(effort));
    }
    Ok(body)
}

impl OpenAiCompatProvider {
    async fn post_with_retries(&self, body: &Value) -> Result<String, ProviderError> {
        let endpoint = self.endpoint()?;
        let mut attempt = 0;
        loop {
            let mut builder = self.client.post(&endpoint).json(body);
            if let Some(key) = &self.config.api_key {
                builder = builder.bearer_auth(key);
            }
            let outcome = builder.send().await;
            let last = attempt >= self.config.max_retries;
            match outcome {
                Ok(response) => {
                    let status = response.status();
                    let retry_after = response
                        .headers()
                        .get(reqwest::header::RETRY_AFTER)
                        .and_then(|value| value.to_str().ok())
                        .map(str::to_owned);
                    let text = response
                        .text()
                        .await
                        .map_err(|error| ProviderError::from_transport(&error))?;
                    if status.is_success() {
                        return Ok(text);
                    }
                    if last || !retryable(status) {
                        return Err(status_error(status, &text));
                    }
                    tracing::warn!(status = status.as_u16(), attempt, "API provider retrying");
                    tokio::time::sleep(retry_delay(attempt, retry_after.as_deref())).await;
                }
                // A timeout already spent the whole budget; do not repeat it.
                Err(error) if error.is_timeout() => {
                    return Err(ProviderError::from_transport(&error));
                }
                Err(error) => {
                    if last || !(error.is_connect() || error.is_request()) {
                        return Err(ProviderError::from_transport(&error));
                    }
                    tracing::warn!(attempt, "API provider connection failed; retrying");
                    tokio::time::sleep(retry_delay(attempt, None)).await;
                }
            }
            attempt += 1;
        }
    }
}

impl VisionProvider for OpenAiCompatProvider {
    async fn analyze(&self, request: AnalyzeRequest) -> Result<ProviderOutput, ProviderError> {
        let started = Instant::now();
        let body = build_body(&self.config, &request)?;
        let wants_json = body.get("response_format").is_some()
            || (request.task == VisionTask::DocumentExtraction && request.schema_id.is_some());
        let text = self.post_with_retries(&body).await?;

        let parsed: Value = serde_json::from_str(&text)
            .map_err(|error| ProviderError::InvalidResponse(format!("invalid JSON: {error}")))?;
        let choice = parsed
            .get("choices")
            .and_then(|choices| choices.get(0))
            .ok_or_else(|| ProviderError::InvalidResponse("response has no choices".to_owned()))?;
        if choice.get("finish_reason").and_then(Value::as_str) == Some("length") {
            return Err(ProviderError::Truncated(format!(
                "finish_reason length at {} tokens",
                self.config.max_tokens
            )));
        }
        let message = choice.get("message").unwrap_or(&Value::Null);
        let content = message
            .get("content")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| {
                let refusal = message
                    .get("refusal")
                    .and_then(Value::as_str)
                    .unwrap_or("empty content");
                ProviderError::InvalidResponse(format!("no message content: {}", truncate(refusal)))
            })?;

        let structured = if wants_json {
            let value: Value = serde_json::from_str(strip_fence(&content)).map_err(|error| {
                ProviderError::InvalidResponse(format!("invalid structured output: {error}"))
            })?;
            Some(value)
        } else {
            None
        };
        let usage = parsed.get("usage").map(|usage| {
            let field = |name: &str| {
                usage
                    .get(name)
                    .and_then(Value::as_u64)
                    .and_then(|value| u32::try_from(value).ok())
                    .unwrap_or(0)
            };
            Usage {
                prompt_tokens: field("prompt_tokens"),
                completion_tokens: field("completion_tokens"),
                total_tokens: field("total_tokens"),
            }
        });
        Ok(ProviderOutput {
            text: content,
            structured,
            usage,
            model_id: self.config.model.clone(),
            latency_ms: u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX),
        })
    }

    fn endpoint_is_local(&self) -> bool {
        crate::domain::policy::is_local_endpoint(&self.config.base_url)
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            supports_structured_output: self.config.json_mode != JsonMode::Off,
            supports_streaming: false,
            max_image_bytes: MAX_IMAGE_BYTES,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fenced_json_is_unwrapped() {
        assert_eq!(strip_fence("```json\n{\"a\":1}\n```"), "{\"a\":1}");
        assert_eq!(strip_fence(" {\"a\":1} "), "{\"a\":1}");
    }

    #[test]
    fn retry_after_is_honoured_but_capped() {
        assert_eq!(retry_delay(0, Some("2")), Duration::from_secs(2));
        assert_eq!(retry_delay(0, Some("3600")), MAX_RETRY_AFTER);
        assert_eq!(retry_delay(1, None), Duration::from_millis(1000));
    }

    #[test]
    fn json_modes_parse() {
        assert_eq!(
            JsonMode::parse("json_schema_strict"),
            Some(JsonMode::JsonSchema { strict: true })
        );
        assert_eq!(JsonMode::parse("off"), Some(JsonMode::Off));
        assert_eq!(JsonMode::parse("xml"), None);
    }
}
