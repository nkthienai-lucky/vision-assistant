//! Runtime choice of VLM adapter (`VLM_PROVIDER`), so one gateway binary can
//! serve a local Ollama model or a hosted OpenAI-compatible API.

use crate::adapters::outgoing::provider::ollama::OllamaProvider;
use crate::adapters::outgoing::provider::openai_compat::OpenAiCompatProvider;
use crate::domain::model::AnalyzeRequest;
use crate::domain::ports::{Capabilities, ProviderError, ProviderOutput, VisionProvider};

pub enum SelectedVlm {
    Ollama(OllamaProvider),
    OpenAiCompatible(OpenAiCompatProvider),
}

impl VisionProvider for SelectedVlm {
    async fn analyze(&self, request: AnalyzeRequest) -> Result<ProviderOutput, ProviderError> {
        match self {
            Self::Ollama(provider) => provider.analyze(request).await,
            Self::OpenAiCompatible(provider) => provider.analyze(request).await,
        }
    }

    fn capabilities(&self) -> Capabilities {
        match self {
            Self::Ollama(provider) => provider.capabilities(),
            Self::OpenAiCompatible(provider) => provider.capabilities(),
        }
    }

    fn endpoint_is_local(&self) -> bool {
        match self {
            Self::Ollama(provider) => provider.endpoint_is_local(),
            Self::OpenAiCompatible(provider) => provider.endpoint_is_local(),
        }
    }
}
