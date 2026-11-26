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

// The domain contract mandates `async fn`; auto-trait bounds on the future are
// not needed by the in-process adapters that implement this port.
#[allow(async_fn_in_trait)]
pub trait VisionProvider: Send + Sync {
    async fn analyze(&self, request: AnalyzeRequest) -> Result<ProviderOutput, ProviderError>;
    fn capabilities(&self) -> Capabilities;
}
