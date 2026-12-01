//! Runtime choice of VLM adapter (`VLM_PROVIDER`), so one gateway binary can
//! serve a local Ollama model or a hosted OpenAI-compatible API, and, when
//! enabled, a hosted model chosen per request.

use crate::adapters::outgoing::provider::ollama::OllamaProvider;
use crate::adapters::outgoing::provider::openai_compat::OpenAiCompatProvider;
use crate::adapters::outgoing::provider::remote::RemoteDialer;
use crate::domain::model::AnalyzeRequest;
use crate::domain::ports::{Capabilities, ProviderError, ProviderOutput, VisionProvider};

pub enum Backend {
    Ollama(OllamaProvider),
    OpenAiCompatible(OpenAiCompatProvider),
}

pub struct SelectedVlm {
    backend: Backend,
    remote: Option<RemoteDialer>,
}

impl SelectedVlm {
    pub fn ollama(provider: OllamaProvider) -> Self {
        Self::new(Backend::Ollama(provider))
    }

    pub fn openai(provider: OpenAiCompatProvider) -> Self {
        Self::new(Backend::OpenAiCompatible(provider))
    }

    pub fn new(backend: Backend) -> Self {
        Self {
            backend,
            remote: None,
        }
    }

    /// Serve `options.remote` requests through the SSRF-guarded dialer.
    #[must_use]
    pub fn with_remote_models(mut self, enabled: bool) -> Self {
        self.remote = enabled.then(RemoteDialer::new);
        self
    }
}

impl VisionProvider for SelectedVlm {
    async fn analyze(&self, request: AnalyzeRequest) -> Result<ProviderOutput, ProviderError> {
        if let Some(remote) = request.options.remote.clone() {
            let dialer = self.remote.as_ref().ok_or_else(|| {
                ProviderError::Config("per-request model endpoints are disabled".to_owned())
            })?;
            return dialer.analyze(&remote, request).await;
        }
        match &self.backend {
            Backend::Ollama(provider) => provider.analyze(request).await,
            Backend::OpenAiCompatible(provider) => provider.analyze(request).await,
        }
    }

    fn capabilities(&self) -> Capabilities {
        match &self.backend {
            Backend::Ollama(provider) => provider.capabilities(),
            Backend::OpenAiCompatible(provider) => provider.capabilities(),
        }
    }

    fn endpoint_is_local(&self) -> bool {
        match &self.backend {
            Backend::Ollama(provider) => provider.endpoint_is_local(),
            Backend::OpenAiCompatible(provider) => provider.endpoint_is_local(),
        }
    }
}
