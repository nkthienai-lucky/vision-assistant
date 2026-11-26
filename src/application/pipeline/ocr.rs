//! GLM-OCR recognition through Ollama's native `/api/generate` endpoint.
//!
//! This is deliberately separate from the `/api/chat` VLM adapter: OCR uses a
//! single prompt with base64 images and does not request structured output.

use std::future::Future;
use std::time::Instant;

use base64::Engine as _;
use reqwest::Client;
use serde::{Deserialize, Serialize};

use crate::application::pipeline::preprocess::DecodedImage;
use crate::domain::ports::ProviderError;

const OCR_PROMPT: &str = "Text Recognition:";
const OCR_NUM_CTX: u32 = 16384;
const MAX_IMAGE_BYTES: usize = 25 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrRegion {
    pub text: String,
    pub bbox: [f64; 4],
    pub confidence: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct OcrResult {
    pub text: String,
    /// Reserved for region-level OCR output; always empty in v1.
    pub regions: Vec<OcrRegion>,
    pub model_id: String,
    pub latency_ms: u64,
}

/// Narrow port so the extraction pipeline does not depend on HTTP or a model.
pub trait OcrRecognizer: Send + Sync {
    fn recognize(
        &self,
        image: &DecodedImage,
    ) -> impl Future<Output = Result<OcrResult, ProviderError>> + Send;
}

#[derive(Debug, Clone)]
pub struct OcrEngine {
    base_url: String,
    model: String,
    client: Client,
}

#[derive(Serialize)]
struct GenerateOptions {
    num_ctx: u32,
    temperature: u8,
}

#[derive(Serialize)]
struct GenerateRequest<'a> {
    model: &'a str,
    prompt: &'a str,
    images: Vec<String>,
    stream: bool,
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
        }
    }

    pub fn endpoint(&self) -> Result<String, ProviderError> {
        let base = self.base_url.trim_end_matches('/');
        if base.is_empty() {
            return Err(ProviderError::Config("OCR base URL is empty".to_owned()));
        }
        Ok(format!("{base}/api/generate"))
    }

    pub async fn recognize(&self, image: &DecodedImage) -> Result<OcrResult, ProviderError> {
        let started = Instant::now();
        if image.bytes.len() > MAX_IMAGE_BYTES {
            return Err(ProviderError::Config(format!(
                "image exceeds OCR limit of {MAX_IMAGE_BYTES} bytes"
            )));
        }
        let encoded = base64::engine::general_purpose::STANDARD.encode(&image.bytes);
        let body = GenerateRequest {
            model: &self.model,
            prompt: OCR_PROMPT,
            images: vec![encoded],
            stream: false,
            options: GenerateOptions {
                num_ctx: OCR_NUM_CTX,
                temperature: 0,
            },
        };

        let response = self
            .client
            .post(self.endpoint()?)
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
        image: &DecodedImage,
    ) -> impl Future<Output = Result<OcrResult, ProviderError>> + Send {
        self.recognize(image)
    }
}
