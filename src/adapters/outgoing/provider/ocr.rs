//! Ollama OCR adapter for GLM-OCR via native `/api/generate`.
//!
//! HTTP transport, base64 encoding and status mapping belong here. The
//! application layer sees only `domain::ports::OcrRecognizer`.

use std::future::Future;
use std::time::Instant;

use base64::Engine as _;
use reqwest::Client;
use serde::{Deserialize, Serialize};

use crate::domain::policy::is_local_endpoint;
use crate::domain::ports::{OcrRecognizer, OcrResult, ProviderError};

const OCR_PROMPT: &str = "Text Recognition:";
const OCR_NUM_CTX: u32 = 16384;
/// A full A4 page reads in ~500 tokens; a repetition loop must stop long
/// before it fills the context and holds the GPU slot.
const OCR_MAX_TOKENS: u32 = 4096;
const MAX_IMAGE_BYTES: usize = 25 * 1024 * 1024;
/// Matches the VLM default so a verify request finds both models resident.
const DEFAULT_KEEP_ALIVE: &str = "30m";

#[derive(Debug, Clone)]
pub struct OcrEngine {
    base_url: String,
    model: String,
    client: Client,
    keep_alive: String,
}

#[derive(Serialize)]
struct GenerateOptions {
    num_ctx: u32,
    num_predict: u32,
    temperature: u8,
}

#[derive(Serialize)]
struct GenerateRequest<'a> {
    model: &'a str,
    prompt: &'a str,
    images: Vec<String>,
    stream: bool,
    /// Keep the OCR model resident between verify requests (see main.rs).
    keep_alive: &'a str,
    options: GenerateOptions,
}

#[derive(Deserialize)]
struct GenerateResponse {
    response: String,
    #[serde(default)]
    total_duration: u64,
}

fn status_error(status: reqwest::StatusCode, detail: &str) -> ProviderError {
    match status.as_u16() {
        401 | 403 => ProviderError::Config(format!("OCR auth failure HTTP {status}: {detail}")),
        429 => ProviderError::Request(format!("OCR rate limited HTTP {status}: {detail}")),
        500..=599 => ProviderError::Internal(format!("OCR server error HTTP {status}: {detail}")),
        _ => ProviderError::Request(format!("OCR returned HTTP {status}: {detail}")),
    }
}

impl OcrEngine {
    pub fn new(base_url: String, model: String, client: Client) -> Self {
        Self {
            base_url,
            model,
            client,
            keep_alive: DEFAULT_KEEP_ALIVE.to_owned(),
        }
    }

    /// How long Ollama keeps the OCR model resident after a call.
    #[must_use]
    pub fn with_keep_alive(mut self, keep_alive: String) -> Self {
        self.keep_alive = keep_alive;
        self
    }

    pub fn endpoint(&self) -> Result<String, ProviderError> {
        let base = self.base_url.trim_end_matches('/');
        if base.is_empty() {
            return Err(ProviderError::Config("OCR base URL is empty".to_owned()));
        }
        Ok(format!("{base}/api/generate"))
    }

    pub fn endpoint_is_local(&self) -> bool {
        is_local_endpoint(&self.base_url)
    }

    pub async fn recognize(&self, image: &[u8]) -> Result<OcrResult, ProviderError> {
        let started = Instant::now();
        if image.len() > MAX_IMAGE_BYTES {
            return Err(ProviderError::Config(format!(
                "image exceeds OCR limit of {MAX_IMAGE_BYTES} bytes"
            )));
        }
        let encoded = base64::engine::general_purpose::STANDARD.encode(image);
        let body = GenerateRequest {
            model: &self.model,
            prompt: OCR_PROMPT,
            images: vec![encoded],
            stream: false,
            keep_alive: &self.keep_alive,
            options: GenerateOptions {
                num_ctx: OCR_NUM_CTX,
                num_predict: OCR_MAX_TOKENS,
                temperature: 0,
            },
        };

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
        let parsed: GenerateResponse = serde_json::from_str(&text).map_err(|error| {
            ProviderError::InvalidResponse(format!("invalid OCR JSON: {error}"))
        })?;
        let latency_ms = if parsed.total_duration > 0 {
            parsed.total_duration / 1_000_000
        } else {
            u64::try_from(started.elapsed().as_millis()).unwrap_or(u64::MAX)
        };

        Ok(OcrResult {
            text: parsed.response,
            regions: Vec::new(),
            model_id: self.model.clone(),
            latency_ms,
        })
    }
}

impl OcrRecognizer for OcrEngine {
    fn recognize(
        &self,
        image: &[u8],
    ) -> impl Future<Output = Result<OcrResult, ProviderError>> + Send {
        self.recognize(image)
    }

    fn endpoint_is_local(&self) -> bool {
        self.endpoint_is_local()
    }
}
