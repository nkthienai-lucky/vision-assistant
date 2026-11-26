use std::future::Future;
use std::sync::{Arc, Mutex};

use crate::domain::model::AnalyzeRequest;
use crate::domain::ports::{Capabilities, ProviderError, ProviderOutput, Usage, VisionProvider};

const MOCK_MODEL_ID: &str = "mock-v1";
const MOCK_MAX_IMAGE_BYTES: usize = 10 * 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct MockProvider {
    requests: Arc<Mutex<Vec<AnalyzeRequest>>>,
}

impl MockProvider {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn recorded_requests(&self) -> Vec<AnalyzeRequest> {
        self.requests
            .lock()
            .expect("mock provider request log must not be poisoned")
            .clone()
    }
}

impl VisionProvider for MockProvider {
    fn analyze(
        &self,
        request: AnalyzeRequest,
    ) -> impl Future<Output = Result<ProviderOutput, ProviderError>> + Send {
        async move {
            self.requests
                .lock()
                .map_err(|error| ProviderError::Internal(error.to_string()))?
                .push(request);

            Ok(ProviderOutput {
                text: "mock result".to_owned(),
                structured: None,
                usage: Some(Usage::default()),
                model_id: MOCK_MODEL_ID.to_owned(),
                latency_ms: 0,
            })
        }
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            supports_structured_output: false,
            supports_streaming: false,
            max_image_bytes: MOCK_MAX_IMAGE_BYTES,
        }
    }
}
