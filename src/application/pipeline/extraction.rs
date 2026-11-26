//! Application orchestration: preprocess, OCR, VLM extraction and validation.
//!
//! Provider HTTP lives in adapters; this module only sequences ports and
//! records stage transitions for telemetry.

use std::sync::Arc;

use serde_json::Value;

use crate::application::pipeline::preprocess::{Limits, PreprocessError, validate_and_decode};
use crate::domain::model::{AnalyzeRequest, AnalyzeResponse, ProviderKind};
use crate::domain::policy::PolicyGate;
use crate::domain::ports::{
    OcrRecognizer, OcrResult, ProviderError, ProviderOutput, VisionProvider,
};
use crate::domain::validator::{ValidationError, validate_document};

pub const PIPELINE_VERSION: &str = "v1";

/// Redacted stage notifications. Values are fixed identifiers, never content.
pub trait TraceSink: Send + Sync {
    fn record(&self, event: &'static str);
}

#[derive(Debug, thiserror::Error)]
pub enum PipelineError {
    #[error("policy denied content: {0}")]
    Policy(String),
    #[error("preprocess failed: {0}")]
    Preprocess(#[from] PreprocessError),
    #[error("OCR failed: {0}")]
    Ocr(ProviderError),
    #[error("VLM failed: {0}")]
    Provider(ProviderError),
    #[error("validation failed: {0}")]
    Validation(#[from] ValidationError),
    #[error("internal pipeline error: {0}")]
    Internal(String),
}

pub struct ExtractionPipeline<O, V> {
    provider: ProviderKind,
    ocr: O,
    vlm: V,
    limits: Limits,
    trace: Arc<dyn TraceSink>,
}

impl<O: OcrRecognizer, V: VisionProvider> ExtractionPipeline<O, V> {
    pub fn new(
        provider: ProviderKind,
        ocr: O,
        vlm: V,
        limits: Limits,
        trace: Arc<dyn TraceSink>,
    ) -> Self {
        Self {
            provider,
            ocr,
            vlm,
            limits,
            trace,
        }
    }

    pub async fn run(&self, request: AnalyzeRequest) -> Result<AnalyzeResponse, PipelineError> {
        let remote_provider = is_remote(&self.provider);
        let remote_ocr = !self.ocr.endpoint_is_local();
        if (remote_provider || remote_ocr)
            && !PolicyGate::new().cloud_content_allowed(request.privacy_mode.clone())
        {
            let reason = if remote_provider {
                format!("{:?} provider", self.provider)
            } else {
                "remote OCR endpoint".to_owned()
            };
            return Err(PipelineError::Policy(format!(
                "{reason} cannot receive content in {:?} mode",
                request.privacy_mode
            )));
        }

        self.trace.record("preprocess");
        let image = validate_and_decode(&request.image.bytes, &request.image.mime, &self.limits)?;

        self.trace.record("ocr");
        let ocr: OcrResult = self
            .ocr
            .recognize(&image.bytes)
            .await
            .map_err(PipelineError::Ocr)?;

        self.trace.record("vlm");
        let mut vlm_request = request.clone();
        vlm_request.prompt = format!("{}\nOCR text:\n{}", request.prompt, ocr.text);
        let output: ProviderOutput = self
            .vlm
            .analyze(vlm_request)
            .await
            .map_err(PipelineError::Provider)?;

        self.trace.record("validate");
        let value = match output.structured {
            Some(value) => value,
            None => serde_json::from_str(&output.text).unwrap_or(Value::Null),
        };
        let (structured, warnings, needs_review) = match request.schema_id.as_deref() {
            Some(schema_id) => {
                let report = validate_document(&value, schema_id)?;
                let structured = match report.normalized {
                    Some(document) => Some(
                        serde_json::to_value(document)
                            .map_err(|error| PipelineError::Internal(error.to_string()))?,
                    ),
                    None => Some(value),
                };
                (structured, report.warnings, report.needs_review)
            }
            None => (Some(value), Vec::new(), false),
        };

        Ok(AnalyzeResponse {
            request_id: request.request_id,
            provider: self.provider.clone(),
            model: output.model_id,
            text: output.text,
            structured,
            warnings,
            latency_ms: ocr.latency_ms.saturating_add(output.latency_ms),
            needs_review,
        })
    }
}

fn is_remote(provider: &ProviderKind) -> bool {
    matches!(provider, ProviderKind::Modal | ProviderKind::WorkersAi)
}
