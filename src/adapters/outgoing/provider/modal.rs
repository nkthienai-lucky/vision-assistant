//! Modal-hosted GPU vision provider.
//!
//! The adapter translates the domain request into the Modal `/analyze` contract
//! and maps the response back to `ProviderOutput`. Authentication, transport,
//! and HTTP status mapping remain in this outgoing adapter.

use std::future::Future;

use base64::Engine as _;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::domain::model::{AnalyzeRequest, VisionTask};
use crate::domain::ports::{Capabilities, ProviderError, ProviderOutput, VisionProvider};
use crate::domain::validator::schema_json;

const MAX_IMAGE_BYTES: usize = 25 * 1024 * 1024;

#[derive(Debug, Clone)]
pub struct ModalProvider {
    base_url: String,
    token: String,
    model: String,
    client: Client,
}

impl ModalProvider {
    pub fn new(base_url: String, token: String, model: String, client: Client) -> Self {
        Self {
            base_url,
            token,
            model,
            client,
        }
    }

    fn endpoint(&self) -> Result<String, ProviderError> {
        let base = self.base_url.trim_end_matches('/');
        if base.is_empty() {
            return Err(ProviderError::Config("modal base URL is empty".to_owned()));
        }
        Ok(format!("{base}/analyze"))
    }
}

#[derive(Serialize)]
struct ModalRequest<'a> {
    image_base64: String,
    task: &'a VisionTask,
    prompt: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    schema: Option<Value>,
    model: &'a str,
    request_id: &'a str,
}

#[derive(Deserialize)]
struct ModalResponse {
    text: String,
    #[serde(default)]
    structured: Option<Value>,
    model: String,
    latency_ms: u64,
}

fn status_error(status: reqwest::StatusCode, detail: &str) -> ProviderError {
    match status.as_u16() {
        401 => ProviderError::Auth(format!("modal auth failure HTTP {status}: {detail}")),
        429 => ProviderError::RateLimited(format!("modal rate limited HTTP {status}: {detail}")),
        500..=599 => ProviderError::Remote(format!("modal server error HTTP {status}: {detail}")),
        _ => ProviderError::Request(format!("modal returned HTTP {status}: {detail}")),
    }
}

fn build_request<'a>(
    model: &'a str,
    request: &'a AnalyzeRequest,
) -> Result<ModalRequest<'a>, ProviderError> {
    if request.image.bytes.len() > MAX_IMAGE_BYTES {
        return Err(ProviderError::Config(format!(
            "image exceeds modal limit of {MAX_IMAGE_BYTES} bytes"
        )));
    }

    let schema = match request.schema_id.as_deref() {
        Some(schema_id) if request.task == VisionTask::DocumentExtraction => {
            let source = schema_json(schema_id).ok_or_else(|| {
                ProviderError::Unsupported(format!("unknown schema id: {schema_id}"))
            })?;
            Some(serde_json::from_str(source).map_err(|error| {
                ProviderError::Internal(format!("invalid shared schema: {error}"))
            })?)
        }
        _ => None,
    };

    Ok(ModalRequest {
        image_base64: base64::engine::general_purpose::STANDARD.encode(&request.image.bytes),
        task: &request.task,
        prompt: &request.prompt,
        schema,
        model,
        request_id: &request.request_id,
    })
}

impl VisionProvider for ModalProvider {
    fn analyze(
        &self,
        request: AnalyzeRequest,
    ) -> impl Future<Output = Result<ProviderOutput, ProviderError>> + Send {
        async move {
            let body = build_request(&self.model, &request)?;
            let response = self
                .client
                .post(self.endpoint()?)
                .bearer_auth(&self.token)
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

            let parsed: ModalResponse = serde_json::from_str(&text).map_err(|error| {
                ProviderError::InvalidResponse(format!("invalid modal JSON: {error}"))
            })?;

            Ok(ProviderOutput {
                text: parsed.text,
                structured: parsed.structured,
                usage: None,
                model_id: parsed.model,
                latency_ms: parsed.latency_ms,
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
