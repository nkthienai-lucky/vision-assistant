use std::future::Future;

use crate::domain::model::AnalyzeRequest;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
pub struct Usage {
    #[serde(default)]
    pub prompt_tokens: u32,
    #[serde(default)]
    pub completion_tokens: u32,
    #[serde(default)]
    pub total_tokens: u32,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Capabilities {
    pub supports_structured_output: bool,
    pub supports_streaming: bool,
    pub max_image_bytes: usize,
}

#[derive(Debug, thiserror::Error)]
pub enum ProviderError {
    #[error("configuration error: {0}")]
    Config(String),
    #[error("request failed: {0}")]
    Request(String),
    #[error("invalid provider response: {0}")]
    InvalidResponse(String),
    #[error("unsupported capability: {0}")]
    Unsupported(String),
    #[error("internal provider error: {0}")]
    Internal(String),
    #[error("provider authentication failed: {0}")]
    Auth(String),
    #[error("provider rate limited: {0}")]
    RateLimited(String),
    #[error("remote provider error: {0}")]
    Remote(String),
    /// The provider did not answer within the client timeout.
    #[error("provider request timed out: {0}")]
    Timeout(String),
    /// Generation stopped at the token limit, so the output is incomplete.
    #[error("provider output truncated at the token limit: {0}")]
    Truncated(String),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ProviderOutput {
    pub text: String,
    #[serde(default)]
    pub structured: Option<serde_json::Value>,
    #[serde(default)]
    pub usage: Option<Usage>,
    pub model_id: String,
    pub latency_ms: u64,
}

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

/// OCR port: the associated adapter owns HTTP transport and image encoding.
pub trait OcrRecognizer: Send + Sync {
    fn recognize(
        &self,
        image: &[u8],
    ) -> impl Future<Output = Result<OcrResult, ProviderError>> + Send;

    /// Locality is a policy input: remote endpoints need explicit consent.
    fn endpoint_is_local(&self) -> bool;
}

// The future must be Send so callers can spawn provider work in HTTP handlers.
pub trait VisionProvider: Send + Sync {
    fn analyze(
        &self,
        request: AnalyzeRequest,
    ) -> impl Future<Output = Result<ProviderOutput, ProviderError>> + Send;
    fn capabilities(&self) -> Capabilities;

    /// Locality is a policy input: a provider kind of `Ollama` says nothing about
    /// where its endpoint actually is, so every adapter reports its own endpoint.
    fn endpoint_is_local(&self) -> bool;
}

impl ProviderError {
    /// Maps a transport error, keeping timeouts distinguishable from other failures.
    pub fn from_transport(error: &reqwest::Error) -> Self {
        if error.is_timeout() {
            Self::Timeout(error.to_string())
        } else {
            Self::Request(error.to_string())
        }
    }
}
