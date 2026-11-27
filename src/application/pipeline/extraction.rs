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
use crate::domain::validator::{ExtractedDocument, ValidationError, validate_document};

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
        // An enum value is a deployment label, not a network fact: the endpoint
        // decides whether content would leave the machine.
        let remote_provider = is_remote(&self.provider) || !self.vlm.endpoint_is_local();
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
        let mut structured = Some(value.clone());
        let mut warnings = Vec::new();
        let mut needs_review = false;
        if let Some(schema_id) = request.schema_id.as_deref() {
            let report = validate_document(&value, schema_id)?;
            warnings = report.warnings;
            needs_review = report.needs_review;
            if let Some(document) = &report.normalized {
                corroborate_critical_fields(&ocr.text, document, &mut warnings, &mut needs_review);
                structured = Some(
                    serde_json::to_value(document)
                        .map_err(|error| PipelineError::Internal(error.to_string()))?,
                );
            }
        }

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

/// A schema says a value is well-formed, not that the document contains it.
/// Critical fields are only trusted when the OCR text can corroborate them;
/// otherwise the result needs review rather than an "already checked" badge.
///
/// Warnings name the field only — never the value, the OCR text or the prompt.
fn corroborate_critical_fields(
    ocr_text: &str,
    document: &ExtractedDocument,
    warnings: &mut Vec<String>,
    needs_review: &mut bool,
) {
    let haystack = ocr_text.to_lowercase();
    let haystack_digits = digits_only(ocr_text);
    let mut flag = |field: &str| {
        warnings.push(format!("{field} not corroborated by OCR text"));
        *needs_review = true;
    };

    if let Some(total) = document.total_amount {
        let whole = format!("{total:.0}");
        let grouped = group_thousands(&whole);
        if !haystack_digits.contains(&whole) && !haystack.contains(&grouped) {
            flag("total_amount");
        }
    }
    if let Some(tax_id) = &document.tax_id
        && !haystack_digits.contains(tax_id.as_str())
    {
        flag("tax_id");
    }
    if let Some(date) = &document.issue_date
        && !date_forms(date).iter().any(|form| haystack.contains(form))
    {
        flag("issue_date");
    }
    if let Some(currency) = &document.currency
        && !haystack.contains(&currency.to_lowercase())
    {
        flag("currency");
    }
    if let Some(name) = &document.supplier_name {
        let target = collapse_whitespace(name).to_lowercase();
        if !collapse_whitespace(&haystack).contains(&target) {
            flag("supplier_name");
        }
    }
}

fn digits_only(text: &str) -> String {
    text.chars().filter(char::is_ascii_digit).collect()
}

fn group_thousands(digits: &str) -> String {
    let mut grouped = String::with_capacity(digits.len() + digits.len() / 3);
    for (index, character) in digits.chars().enumerate() {
        if index > 0 && (digits.len() - index).is_multiple_of(3) {
            grouped.push('.');
        }
        grouped.push(character);
    }
    grouped
}

fn date_forms(iso_date: &str) -> Vec<String> {
    let parts: Vec<&str> = iso_date.split('-').collect();
    match parts.as_slice() {
        [year, month, day] => vec![
            iso_date.to_owned(),
            format!("{day}/{month}/{year}"),
            format!("{day}-{month}-{year}"),
            format!("{day}.{month}.{year}"),
            format!("{day}/{month}/{year}"),
        ],
        _ => vec![iso_date.to_owned()],
    }
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
