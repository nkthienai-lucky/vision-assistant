//! Application orchestration: preprocess, OCR, VLM extraction and validation.
//!
//! Provider HTTP lives in adapters; this module only sequences ports and
//! records stage transitions for telemetry.

use std::sync::Arc;

use serde_json::Value;
use unicode_normalization::UnicodeNormalization;

use crate::application::pipeline::pdf;
use crate::application::pipeline::preprocess::{
    Limits, PreprocessError, downscale_long_edge, validate_and_decode,
};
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

pub const PIPELINE_VERSION: &str = "v3";
/// OCR input long edge for verify mode; see `downscale_long_edge`.
pub const OCR_MAX_LONG_EDGE: u32 = 1536;
/// Fixed identifier of the extraction prompt template sent to the VLM.
pub const EXTRACTION_PROMPT_VERSION: &str = "extract-v3";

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
    #[error("model endpoint rejected: {0}")]
    RemoteModel(#[from] crate::adapters::outgoing::provider::remote::RemoteRejected),
    #[error("internal pipeline error: {0}")]
    Internal(String),
}

impl PipelineError {
    /// Stable, content-free code for clients and logs.
    pub fn code(&self) -> &'static str {
        match self {
            Self::Policy(_) => "policy_denied",
            Self::RemoteModel(_) => "remote_model_rejected",
            Self::Preprocess(_) => "invalid_image",
            Self::Validation(_) => "validation_failed",
            Self::Ocr(ProviderError::Timeout(_)) => "ocr_timeout",
            Self::Ocr(_) => "ocr_failed",
            Self::Provider(ProviderError::Timeout(_)) => "vlm_timeout",
            Self::Provider(ProviderError::Truncated(_)) => "output_truncated",
            Self::Provider(ProviderError::Auth(_)) => "remote_auth_failed",
            Self::Provider(ProviderError::RateLimited(_)) => "remote_rate_limited",
            Self::Provider(ProviderError::InvalidResponse(_)) => "invalid_model_output",
            Self::Provider(_) => "vlm_failed",
            Self::Internal(_) => "internal_error",
        }
    }

    /// Caller errors, as opposed to provider or internal failures.
    pub const fn is_bad_request(&self) -> bool {
        matches!(
            self,
            Self::Policy(_) | Self::Preprocess(_) | Self::Validation(_) | Self::RemoteModel(_)
        )
    }
}

pub struct ExtractionPipeline<O, V> {
    provider: ProviderKind,
    ocr: O,
    vlm: V,
    limits: Limits,
    trace: Arc<dyn TraceSink>,
    adaptive: bool,
    allow_remote_models: bool,
}

/// Outcome of validating (and optionally corroborating) one VLM answer.
struct Assessment {
    structured: Option<Value>,
    warnings: Vec<String>,
    needs_review: bool,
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
            adaptive: true,
            allow_remote_models: false,
        }
    }

    /// Accept a per-request hosted model (`options.remote`). Off by default:
    /// it makes the gateway dial a caller-chosen host.
    #[must_use]
    pub fn with_remote_models(mut self, allow: bool) -> Self {
        self.allow_remote_models = allow;
        self
    }

    /// Adaptive verify mode (default on): with `verify=true` the first VLM
    /// pass skips reasoning and the OCR pass is the safety net; only a flagged
    /// answer is re-read with reasoning. Off keeps one pass with the
    /// provider's own reasoning setting.
    #[must_use]
    pub fn with_adaptive(mut self, adaptive: bool) -> Self {
        self.adaptive = adaptive;
        self
    }

    async fn read(
        &self,
        request: &AnalyzeRequest,
        image: &crate::application::pipeline::preprocess::DecodedImage,
        think: Option<bool>,
    ) -> Result<ProviderOutput, ProviderError> {
        let mut vlm_request = request.clone();
        vlm_request.image.bytes.clone_from(&image.bytes);
        vlm_request.image.mime.clone_from(&image.mime);
        if think.is_some() {
            vlm_request.options.think = think;
        }
        self.vlm.analyze(vlm_request).await
    }

    fn assess(
        output: &ProviderOutput,
        request: &AnalyzeRequest,
        ocr_text: Option<&str>,
    ) -> Result<Assessment, PipelineError> {
        let value = match &output.structured {
            Some(value) => value.clone(),
            None => serde_json::from_str(&output.text).unwrap_or(Value::Null),
        };
        let mut assessment = Assessment {
            structured: Some(value.clone()),
            warnings: Vec::new(),
            needs_review: false,
        };
        match request.schema_id.as_deref() {
            Some(schema_id) => {
                let report = validate_document(&value, schema_id)?;
                assessment.warnings = report.warnings;
                assessment.needs_review = report.needs_review;
                if let Some(document) = &report.normalized {
                    if let Some(text) = ocr_text {
                        corroborate_critical_fields(
                            text,
                            document,
                            &mut assessment.warnings,
                            &mut assessment.needs_review,
                        );
                    }
                    assessment.structured = Some(
                        serde_json::to_value(document)
                            .map_err(|error| PipelineError::Internal(error.to_string()))?,
                    );
                }
            }
            None if request.task == VisionTask::DocumentExtraction => {
                // An unvalidated document extraction must not be presented as
                // already checked. The caller can retry with a known schema;
                // the raw provider output is still returned for inspection.
                assessment.needs_review = true;
                assessment.warnings.push(
                    "structured output not validated: document extraction requires a schema"
                        .to_owned(),
                );
            }
            None => {}
        }
        Ok(assessment)
    }

    /// OCR one already-rendered page image (decoded, downscaled to the OCR edge).
    pub async fn ocr_png(&self, png: &[u8]) -> Result<OcrResult, PipelineError> {
        let image = validate_and_decode(png, "image/png", &self.limits)?;
        let small = downscale_long_edge(&image, OCR_MAX_LONG_EDGE)?;
        self.ocr.recognize(&small).await.map_err(PipelineError::Ocr)
    }

    /// Whether the OCR endpoint would send page content off this machine.
    pub fn ocr_is_remote(&self) -> bool {
        !self.ocr.endpoint_is_local()
    }

    /// Image bytes for the VLM. A PDF is rendered to one PNG page first.
    async fn rasterize(
        &self,
        request: &AnalyzeRequest,
    ) -> Result<(Vec<u8>, String, Option<u32>), PipelineError> {
        let image = &request.image;
        let is_pdf =
            image.bytes.starts_with(b"%PDF-") || image.mime.eq_ignore_ascii_case("application/pdf");
        if !is_pdf {
            return Ok((image.bytes.clone(), image.mime.clone(), None));
        }
        if image.bytes.len() > self.limits.max_bytes {
            return Err(PipelineError::Preprocess(PreprocessError::ByteCap));
        }
        self.trace.record("pdf_render");
        let pdf = image.bytes.clone();
        let page = request.options.pdf_page.unwrap_or(1).max(1);
        let rendered = tokio::task::spawn_blocking(move || pdf::render_page(&pdf, page))
            .await
            .map_err(|error| PipelineError::Internal(error.to_string()))?
            .map_err(|error| {
                if error.is_renderer_missing() {
                    PipelineError::Internal(format!("PDF renderer unavailable: {error}"))
                } else {
                    PipelineError::Preprocess(PreprocessError::Pdf(error.to_string()))
                }
            })?;
        Ok((rendered.png, "image/png".to_owned(), Some(rendered.pages)))
    }

    pub async fn run(&self, request: AnalyzeRequest) -> Result<AnalyzeResponse, PipelineError> {
        // An enum value is a deployment label, not a network fact: the endpoint
        // decides whether content would leave the machine.
        if let Some(remote) = &request.options.remote {
            if !self.allow_remote_models {
                return Err(PipelineError::Policy(
                    "per-request model endpoints are disabled on this gateway".to_owned(),
                ));
            }
            crate::adapters::outgoing::provider::remote::validate_remote(remote)?;
        }
        let per_request_remote = request.options.remote.is_some();
        let remote_provider =
            per_request_remote || is_remote(&self.provider) || !self.vlm.endpoint_is_local();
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
        let (bytes, mime, source_pages) = self.rasterize(&request).await?;
        let image = validate_and_decode(&bytes, &mime, &self.limits)?;

        // The VLM reads the preprocessed image directly (upright, bounded
        // size). Measured on the smoke set, gemma4 alone is more accurate and
        // twice as fast as OCR text + VLM.
        let verifying = request.verify
            && request.task == VisionTask::DocumentExtraction
            && request.schema_id.is_some();
        // Adaptive: with OCR as the safety net, the first read skips the
        // reasoning pass (~60% of decode time); only flagged answers pay for it.
        // A caller-chosen endpoint has no reasoning knob we know of, so a
        // re-read would only repeat the first answer.
        let fast_first = verifying && self.adaptive && !per_request_remote;
        self.trace.record("vlm");
        let mut fast_failure = None;
        let mut output = match self
            .read(&request, &image, fast_first.then_some(false))
            .await
        {
            Ok(output) => Some(output),
            // A cut or malformed fast answer is retried with reasoning below.
            Err(error @ (ProviderError::Truncated(_) | ProviderError::InvalidResponse(_)))
                if fast_first =>
            {
                fast_failure = Some(error);
                None
            }
            Err(error) => return Err(PipelineError::Provider(error)),
        };

        let mut ocr_text = None;
        let mut ocr_latency_ms = 0;
        if verifying {
            // Independent check: a schema says a value is well-formed, OCR
            // says the document contains it. A smaller image keeps every
            // total and tax id while cutting the OCR prompt by ~40%.
            self.trace.record("ocr");
            let ocr_image = downscale_long_edge(&image, OCR_MAX_LONG_EDGE)?;
            let ocr: OcrResult = self
                .ocr
                .recognize(&ocr_image)
                .await
                .map_err(PipelineError::Ocr)?;
            ocr_latency_ms = ocr.latency_ms;
            ocr_text = Some(ocr.text);
        }

        self.trace.record("validate");
        let mut vlm_passes = 1u8;
        let mut vlm_latency_ms = output.as_ref().map_or(0, |o| o.latency_ms);
        let mut assessment = match &output {
            Some(first) => Some(Self::assess(first, &request, ocr_text.as_deref())?),
            None => None,
        };
        let escalate = fast_first && assessment.as_ref().is_none_or(|a| a.needs_review);
        if escalate {
            self.trace.record("vlm_reasoning");
            match self.read(&request, &image, Some(true)).await {
                Ok(second) => {
                    vlm_passes = 2;
                    vlm_latency_ms = vlm_latency_ms.saturating_add(second.latency_ms);
                    assessment = Some(Self::assess(&second, &request, ocr_text.as_deref())?);
                    output = Some(second);
                }
                // Keep a usable flagged first answer rather than failing.
                Err(error) if output.is_none() => {
                    return Err(PipelineError::Provider(fast_failure.unwrap_or(error)));
                }
                Err(error) => {
                    tracing::warn!(error = %error, "reasoning re-read failed; returning the flagged fast answer");
                }
            }
        }
        let (Some(output), Some(assessment)) = (output, assessment) else {
            return Err(PipelineError::Internal("no VLM answer".to_owned()));
        };
        if remote_provider || remote_ocr {
            audit_remote_consent(&self.provider, &output.model_id, &request.privacy_mode);
        }
        let verification = if ocr_text.is_some() {
            Verification::OcrCorroborated
        } else {
            Verification::NotVerified
        };
        let Assessment {
            structured,
            warnings,
            needs_review,
        } = assessment;

        Ok(AnalyzeResponse {
            request_id: request.request_id,
            provider: if per_request_remote {
                ProviderKind::OpenaiCompatible
            } else {
                self.provider.clone()
            },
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
            latency_ms: ocr_latency_ms.saturating_add(vlm_latency_ms),
            needs_review,
            verification,
            vlm_passes,
            source_pages,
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
    let mut flags: Vec<String> = Vec::new();
    let not_corroborated = |field: &str| format!("{field} not corroborated by OCR text");

    // Subtotal and VAT too: a misread subtotal or VAT is otherwise caught only
    // when it happens to break the subtotal + VAT = total rule.
    let amounts = amount_candidates(ocr_text);
    for (field, value) in [
        ("total_amount", document.total_amount),
        ("subtotal", document.subtotal),
        ("vat_amount", document.vat_amount),
    ] {
        if let Some(value) = value
            && !amounts.iter().any(|amount| (amount - value).abs() < 0.005)
        {
            flags.push(not_corroborated(field));
        }
    }
    match &document.tax_id {
        Some(tax_id)
            if !tax_id_candidates(ocr_text)
                .iter()
                .any(|token| token == tax_id) =>
        {
            flags.push(not_corroborated("tax_id"));
        }
        // A dropped MST is as wrong as a misread one: the fast pass returned
        // null for a printed tax id on the smoke set (invoice-09).
        None if tax_id_printed(&haystack, ocr_text) => {
            flags.push("tax_id missing but printed in OCR text".to_owned());
        }
        _ => {}
    }
    if let Some(date) = &document.issue_date
        && !date_forms(date)
            .iter()
            .any(|form| contains_bounded(&haystack, form))
    {
        flags.push(not_corroborated("issue_date"));
    }
    if let Some(currency) = &document.currency
        && currency_contradicted(&haystack, currency)
    {
        flags.push(not_corroborated("currency"));
    }
    // OCR (glm-ocr ~40% WER on Vietnamese marks) can confirm the letters of a
    // name, not its diacritics, so names are compared without marks.
    if let Some(name) = &document.supplier_name
        && !name_in_text(&strip_marks(&haystack), &strip_marks(&normalize_text(name)))
    {
        flags.push(not_corroborated("supplier_name"));
    }
    if !flags.is_empty() {
        *needs_review = true;
        warnings.extend(flags);
    }
    // Soft warning only: it does not set `needs_review`, so it never triggers
    // the reasoning re-read. glm-ocr is itself the weaker reader of marks
    // (~40% WER on Vietnamese diacritics; on the smoke set it printed "CÕNG"
    // for "CÔNG" and "HUNG" for "HƯNG" next to a correct gemma4 name), so OCR
    // cannot prove the VLM wrong here, and flagging would turn correct names
    // into review cases plus a second VLM pass. No stored per-fixture gateway
    // outputs exist (no eval/results), so the hit / false-positive rate of
    // this check on the smoke set is unmeasured. The warning still names the
    // field, so the UI marks the supplier row and shows "Cần kiểm tra".
    if let Some(name) = &document.supplier_name
        && diacritics_differ(&haystack, &normalize_text(name))
    {
        warnings.push("supplier_name diacritics differ from OCR text".to_owned());
    }
}

/// The name occurs in the OCR text with the same base letters word for word
/// (diacritics and `đ` folded) but never with the same marks, and at least one
/// differing OCR word carries marks of its own. Both inputs are
/// `normalize_text` output (NFC, lowercase), so case and NFC/NFD differences
/// never count. An OCR word printed without any marks is skipped: dropping
/// marks is glm-ocr's common failure and says nothing about the VLM. Only an
/// exact word-aligned run is compared; fuzzy (letter-swap) matches are left to
/// `name_in_text`, since their marks cannot be attributed to one side.
fn diacritics_differ(haystack: &str, name: &str) -> bool {
    let words = |text: &str| -> Vec<String> {
        text.split(' ')
            .map(|word| word.trim_matches(|c: char| !c.is_alphanumeric()).to_owned())
            .filter(|word| !word.is_empty())
            .collect()
    };
    let target = words(name);
    let text = words(haystack);
    if target.is_empty() || text.len() < target.len() {
        return false;
    }
    let target_folded: Vec<String> = target.iter().map(|word| strip_marks(word)).collect();
    let text_folded: Vec<String> = text.iter().map(|word| strip_marks(word)).collect();
    let mut differs = false;
    for start in 0..=text.len() - target.len() {
        let window = start..start + target.len();
        if text_folded[window.clone()] != target_folded[..] {
            continue;
        }
        if text[window.clone()] == target[..] {
            return false;
        }
        differs |= text[window.clone()]
            .iter()
            .zip(&text_folded[window])
            .zip(&target)
            .any(|((ocr, ocr_folded), vlm)| ocr != vlm && ocr != ocr_folded);
    }
    differs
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
    // OCR swaps single letters in marked syllables ("ky thuat" -> "ko thuet"),
    // so a word one edit away still counts; a different company differs in
    // several words and stays flagged.
    let found = target
        .iter()
        .filter(|word| {
            words.contains(*word)
                || (word.chars().count() >= 2
                    && words
                        .iter()
                        .any(|candidate| within_one_edit(candidate, word)))
        })
        .count();
    target.len() >= 3 && found * 5 >= target.len() * 4
}

/// Levenshtein distance <= 1 (one substitution, insertion or deletion).
fn within_one_edit(a: &str, b: &str) -> bool {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.len().abs_diff(b.len()) > 1 {
        return false;
    }
    let (short, long) = if a.len() <= b.len() {
        (&a, &b)
    } else {
        (&b, &a)
    };
    let mut i = 0;
    let mut j = 0;
    let mut edits = 0;
    while i < short.len() && j < long.len() {
        if short[i] == long[j] {
            i += 1;
            j += 1;
            continue;
        }
        edits += 1;
        if edits > 1 {
            return false;
        }
        if short.len() == long.len() {
            i += 1;
        }
        j += 1;
    }
    edits + (long.len() - j) + (short.len() - i) <= 1
}

/// The OCR text shows an MST label and a well-formed tax id.
fn tax_id_printed(haystack: &str, ocr_text: &str) -> bool {
    let plain = strip_marks(haystack);
    (plain.contains("ma so thue") || plain.contains("mst"))
        && !tax_id_candidates(ocr_text).is_empty()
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
