//! Application orchestration: preprocess, OCR, VLM extraction and validation.
//!
//! Provider HTTP lives in adapters; this module only sequences ports and
//! records stage transitions for telemetry.

use std::sync::Arc;

use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

use crate::application::pipeline::preprocess::{Limits, PreprocessError, validate_and_decode};
use crate::domain::model::{
    AnalyzeRequest, AnalyzeResponse, ProviderKind, Verification, VisionTask, audit_remote_consent,
};
use crate::domain::policy::PolicyGate;
use crate::domain::ports::{
    OcrRecognizer, OcrResult, ProviderError, ProviderOutput, VisionProvider,
};
use crate::domain::validator::{
    ExtractedDocument, SCHEMA_VERSION, ValidationError, parse_amount_text, validate_document,
};

pub const PIPELINE_VERSION: &str = "v2";
/// Fixed identifier of the extraction prompt template sent to the VLM.
pub const EXTRACTION_PROMPT_VERSION: &str = "extract-v2";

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

impl PipelineError {
    /// Stable, content-free code for clients and logs.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Policy(_) => "policy_denied",
            Self::Preprocess(_) => "invalid_image",
            Self::Validation(_) => "validation_failed",
            Self::Ocr(ProviderError::Timeout(_)) => "ocr_timeout",
            Self::Ocr(_) => "ocr_failed",
            Self::Provider(ProviderError::Timeout(_)) => "vlm_timeout",
            Self::Provider(ProviderError::Truncated(_)) => "output_truncated",
            Self::Provider(ProviderError::InvalidResponse(_)) => "invalid_model_output",
            Self::Provider(_) => "vlm_failed",
            Self::Internal(_) => "internal_error",
        }
    }

    /// Caller errors, as opposed to provider or internal failures.
    pub const fn is_bad_request(&self) -> bool {
        matches!(
            self,
            Self::Policy(_) | Self::Preprocess(_) | Self::Validation(_)
        )
    }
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

        // The VLM reads the preprocessed image directly (upright, bounded
        // size). Measured on the smoke set, gemma4 alone is more accurate and
        // twice as fast as OCR text + VLM, because no second model has to be
        // swapped onto an 8 GB GPU.
        self.trace.record("vlm");
        let mut vlm_request = request.clone();
        vlm_request.image.bytes.clone_from(&image.bytes);
        vlm_request.image.mime.clone_from(&image.mime);
        let output: ProviderOutput = self
            .vlm
            .analyze(vlm_request)
            .await
            .map_err(PipelineError::Provider)?;

        if remote_provider || remote_ocr {
            audit_remote_consent(&self.provider, &output.model_id, &request.privacy_mode);
        }

        self.trace.record("validate");
        let value = match output.structured {
            Some(value) => value,
            None => serde_json::from_str(&output.text).unwrap_or(Value::Null),
        };
        let mut structured = Some(value.clone());
        let mut warnings = Vec::new();
        let mut needs_review = false;
        let mut verification = Verification::NotVerified;
        let mut ocr_latency_ms = 0;
        match request.schema_id.as_deref() {
            Some(schema_id) => {
                let report = validate_document(&value, schema_id)?;
                warnings = report.warnings;
                needs_review = report.needs_review;
                if let Some(document) = &report.normalized {
                    if request.verify && request.task == VisionTask::DocumentExtraction {
                        // Independent check: a schema says a value is
                        // well-formed, OCR says the document contains it.
                        self.trace.record("ocr");
                        let ocr: OcrResult = self
                            .ocr
                            .recognize(&image.bytes)
                            .await
                            .map_err(PipelineError::Ocr)?;
                        ocr_latency_ms = ocr.latency_ms;
                        corroborate_critical_fields(
                            &ocr.text,
                            document,
                            &mut warnings,
                            &mut needs_review,
                        );
                        verification = Verification::OcrCorroborated;
                    }
                    structured = Some(
                        serde_json::to_value(document)
                            .map_err(|error| PipelineError::Internal(error.to_string()))?,
                    );
                }
            }
            None if request.task == VisionTask::DocumentExtraction => {
                // An unvalidated document extraction must not be presented as
                // already checked. The caller can retry with a known schema;
                // the raw provider output is still returned for inspection.
                needs_review = true;
                warnings.push(
                    "structured output not validated: document extraction requires a schema"
                        .to_owned(),
                );
            }
            None => {}
        }

        Ok(AnalyzeResponse {
            request_id: request.request_id,
            provider: self.provider.clone(),
            model: output.model_id,
            schema_version: request
                .schema_id
                .clone()
                .unwrap_or_else(|| SCHEMA_VERSION.to_owned()),
            prompt_version: EXTRACTION_PROMPT_VERSION.to_owned(),
            pipeline_version: PIPELINE_VERSION.to_owned(),
            text: output.text,
            structured,
            warnings,
            latency_ms: ocr_latency_ms.saturating_add(output.latency_ms),
            needs_review,
            verification,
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
    let haystack = normalize_text(ocr_text);
    let mut flag = |field: &str| {
        warnings.push(format!("{field} not corroborated by OCR text"));
        *needs_review = true;
    };

    if let Some(total) = document.total_amount
        && !amount_candidates(ocr_text)
            .iter()
            .any(|amount| (amount - total).abs() < 0.005)
    {
        flag("total_amount");
    }
    if let Some(tax_id) = &document.tax_id
        && !tax_id_candidates(ocr_text)
            .iter()
            .any(|token| token == tax_id)
    {
        flag("tax_id");
    }
    if let Some(date) = &document.issue_date
        && !date_forms(date)
            .iter()
            .any(|form| contains_bounded(&haystack, form))
    {
        flag("issue_date");
    }
    if let Some(currency) = &document.currency
        && currency_contradicted(&haystack, currency)
    {
        flag("currency");
    }
    // OCR (glm-ocr ~40% WER on Vietnamese marks) can confirm the letters of a
    // name, not its diacritics, so names are compared without marks.
    if let Some(name) = &document.supplier_name
        && !name_in_text(&strip_marks(&haystack), &strip_marks(&normalize_text(name)))
    {
        flag("supplier_name");
    }
}

/// NFC, lowercase, markdown/table markup removed, whitespace collapsed. OCR
/// engines emit `**bold**`, `| table |` cells and decomposed (NFD) marks; none
/// of that changes what the document says.
fn normalize_text(text: &str) -> String {
    let composed: String = text.nfc().collect::<String>().to_lowercase();
    let cleaned = composed.replace("<br>", " ").replace("<br/>", " ");
    let cleaned: String = cleaned
        .chars()
        .map(|character| match character {
            '*' | '_' | '|' | '#' | '`' => ' ',
            other => other,
        })
        .collect();
    collapse_whitespace(&cleaned)
}

/// The supplier name corroborates when it appears verbatim, or when nearly all
/// of its words appear in the OCR text (one misread diacritic or a reordered
/// cell must not flag a correct name; a different company must).
fn name_in_text(haystack: &str, name: &str) -> bool {
    if name.is_empty() {
        return false;
    }
    if haystack.contains(name) {
        return true;
    }
    let words: std::collections::HashSet<&str> = haystack.split(' ').collect();
    let target: Vec<&str> = name.split(' ').collect();
    let found = target.iter().filter(|word| words.contains(*word)).count();
    target.len() >= 3 && found * 5 >= target.len() * 4
}

/// `needle` occurs in `haystack` without a digit directly before or after it,
/// so `5/3/2026` does not match inside `15/3/2026`.
fn contains_bounded(haystack: &str, needle: &str) -> bool {
    haystack.match_indices(needle).any(|(start, _)| {
        let before = haystack[..start].chars().next_back();
        let after = haystack[start + needle.len()..].chars().next();
        !before.is_some_and(|c| c.is_ascii_digit()) && !after.is_some_and(|c| c.is_ascii_digit())
    })
}

/// The OCR text shows some other currency and never the claimed one. Receipts
/// often print no currency at all; absence is not a contradiction.
fn currency_contradicted(haystack: &str, currency: &str) -> bool {
    if currency_in_text(haystack, currency) {
        return false;
    }
    ["vnd", "usd"]
        .iter()
        .filter(|other| !other.eq_ignore_ascii_case(currency))
        .any(|other| currency_in_text(haystack, other))
}

/// Lowercase letters without Vietnamese diacritics (`đ` -> `d`).
fn strip_marks(text: &str) -> String {
    text.nfd()
        .filter(|character| !unicode_normalization::char::is_combining_mark(*character))
        .map(|character| match character {
            'đ' => 'd',
            'Đ' => 'D',
            other => other,
        })
        .collect()
}

/// Whether normalized OCR text names `currency`. Vietnamese documents mark VND
/// as "vnd", "vnđ", "₫", "đồng" or a bare "đ" right after an amount; a "đ"
/// inside a word ("hóa đơn", "đơn giá") is not a currency marker.
fn currency_in_text(haystack: &str, currency: &str) -> bool {
    let code = currency.to_lowercase();
    if haystack.contains(&code) {
        return true;
    }
    match code.as_str() {
        "usd" => haystack.contains('$'),
        "vnd" => {
            if ["vnđ", "₫", "đồng"]
                .iter()
                .any(|marker| haystack.contains(marker))
            {
                return true;
            }
            let chars: Vec<char> = haystack.chars().collect();
            chars.iter().enumerate().any(|(index, &character)| {
                if character != 'đ' {
                    return false;
                }
                let before = chars[..index]
                    .iter()
                    .rev()
                    .find(|c| !matches!(**c, ' ' | '.' | ','));
                let after = chars.get(index + 1);
                before.is_some_and(char::is_ascii_digit)
                    && !after.is_some_and(|c| c.is_alphabetic())
            })
        }
        _ => false,
    }
}

/// OCR number tokens: maximal runs of digits and grouping/decimal separators.
/// Kept as separate tokens so a candidate cannot match digits that span two
/// unrelated numbers (e.g. a tax id followed by a date).
fn number_tokens(text: &str) -> Vec<String> {
    text.split(|character: char| {
        !(character.is_ascii_digit() || character == '.' || character == ',' || character == '_')
    })
    .filter(|part| part.bytes().any(|byte| byte.is_ascii_digit()))
    .map(|part| {
        part.trim_matches(|c| matches!(c, '.' | ',' | '_'))
            .to_owned()
    })
    .collect()
}

/// Every amount the OCR text could be showing: each number token parsed the
/// same way the validator parses totals, plus space-grouped thousands
/// (`150 000`) joined back together.
fn amount_candidates(text: &str) -> Vec<f64> {
    let mut candidates: Vec<String> = number_tokens(text);
    for line in text.lines() {
        let parts: Vec<&str> = line.split(' ').collect();
        let mut index = 0;
        while index < parts.len() {
            let head = parts[index].trim_matches(|c: char| !c.is_ascii_digit());
            if !head.is_empty() && head.bytes().all(|b| b.is_ascii_digit()) && head.len() <= 3 {
                let mut joined = head.to_owned();
                let mut next = index + 1;
                while next < parts.len() {
                    let group = parts[next].trim_end_matches(|c: char| !c.is_ascii_digit());
                    if group.len() == 3 && group.bytes().all(|b| b.is_ascii_digit()) {
                        joined.push_str(group);
                        next += 1;
                    } else {
                        break;
                    }
                }
                if next > index + 1 {
                    candidates.push(joined);
                }
                index = next.max(index + 1);
            } else {
                index += 1;
            }
        }
    }
    candidates
        .iter()
        .filter_map(|token| parse_amount_text(token))
        .collect()
}

/// Tax-id spellings in OCR: plain digit runs and branch ids printed as
/// `0123456789-001`, joined only across a single dash.
fn tax_id_candidates(text: &str) -> Vec<String> {
    let mut candidates = Vec::new();
    for part in text.split(|c: char| !(c.is_ascii_digit() || c == '-')) {
        let pieces: Vec<&str> = part.split('-').filter(|piece| !piece.is_empty()).collect();
        candidates.extend(pieces.iter().map(|piece| (*piece).to_owned()));
        if pieces.len() > 1 && !part.contains("--") {
            candidates.push(pieces.concat());
        }
    }
    candidates
}

fn date_forms(iso_date: &str) -> Vec<String> {
    let parts: Vec<&str> = iso_date.split('-').collect();
    match parts.as_slice() {
        [year, month, day] => {
            let day_short = day.trim_start_matches('0');
            let month_short = month.trim_start_matches('0');
            let mut forms = vec![iso_date.to_owned()];
            for d in [*day, day_short] {
                for m in [*month, month_short] {
                    for separator in ['/', '-', '.'] {
                        forms.push(format!("{d}{separator}{m}{separator}{year}"));
                    }
                    forms.push(format!("ngày {d} tháng {m} năm {year}"));
                }
            }
            forms.sort();
            forms.dedup();
            forms
        }
        _ => vec![iso_date.to_owned()],
    }
}

fn collapse_whitespace(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}
