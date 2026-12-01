//! Adaptive verify mode: a fast (no-reasoning) first read, OCR as the safety
//! net, and a reasoning re-read only when the fast answer is flagged.

mod support;

use std::future::Future;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use support::fixtures::document_request;
use unicode_normalization::UnicodeNormalization;
use vision_assistant::application::pipeline::extraction::{ExtractionPipeline, TraceSink};
use vision_assistant::application::pipeline::preprocess::Limits;
use vision_assistant::domain::model::{AnalyzeRequest, ProviderKind, Verification};
use vision_assistant::domain::ports::{
    Capabilities, OcrRecognizer, OcrResult, ProviderError, ProviderOutput, Usage, VisionProvider,
};

const OCR_TEXT: &str = "CÔNG TY ABC\nMã số thuế: 0101234567\nSố: 123\nNgày 14/05/2026\n\
Tổng cộng tiền thanh toán: 1.250.000 VND";

fn clean() -> Value {
    json!({
        "document_type": "invoice_vn",
        "supplier_name": "CÔNG TY ABC",
        "issue_date": "2026-05-14",
        "total_amount": 1250000,
        "currency": "VND",
        "tax_id": "0101234567",
        "invoice_no": "123"
    })
}

/// Same document with a total the OCR text does not contain.
fn misread() -> Value {
    let mut value = clean();
    value["total_amount"] = json!(1350000);
    value
}

type Answer = Result<Value, ProviderError>;

struct ScriptedVlm {
    answers: Mutex<Vec<Answer>>,
    thinks: Arc<Mutex<Vec<Option<bool>>>>,
}

impl VisionProvider for ScriptedVlm {
    fn analyze(
        &self,
        request: AnalyzeRequest,
    ) -> impl Future<Output = Result<ProviderOutput, ProviderError>> + Send {
        self.thinks.lock().unwrap().push(request.options.think);
        let answer = self.answers.lock().unwrap().remove(0);
        async move {
            answer.map(|value| ProviderOutput {
                text: value.to_string(),
                structured: Some(value),
                usage: Some(Usage::default()),
                model_id: "fake-vlm".to_owned(),
                latency_ms: 10,
            })
        }
    }

    fn endpoint_is_local(&self) -> bool {
        true
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            supports_structured_output: true,
            supports_streaming: false,
            max_image_bytes: 1024 * 1024,
        }
    }
}

struct CountingOcr(Arc<Mutex<usize>>, String);

impl OcrRecognizer for CountingOcr {
    fn recognize(
        &self,
        _image: &[u8],
    ) -> impl Future<Output = Result<OcrResult, ProviderError>> + Send {
        *self.0.lock().unwrap() += 1;
        let text = self.1.clone();
        async move {
            Ok(OcrResult {
                text,
                regions: Vec::new(),
                model_id: "fake-ocr".to_owned(),
                latency_ms: 5,
            })
        }
    }

    fn endpoint_is_local(&self) -> bool {
        true
    }
}

struct NoTrace;

impl TraceSink for NoTrace {
    fn record(&self, _event: &'static str) {}
}

struct Harness {
    pipeline: ExtractionPipeline<CountingOcr, ScriptedVlm>,
    thinks: Arc<Mutex<Vec<Option<bool>>>>,
    ocr_calls: Arc<Mutex<usize>>,
}

fn harness(answers: Vec<Answer>, adaptive: bool) -> Harness {
    build(answers, adaptive, OCR_TEXT)
}

fn harness_with_ocr(answers: Vec<Answer>, ocr_text: &str) -> Harness {
    build(answers, true, ocr_text)
}

fn build(answers: Vec<Answer>, adaptive: bool, ocr_text: &str) -> Harness {
    let thinks = Arc::new(Mutex::new(Vec::new()));
    let ocr_calls = Arc::new(Mutex::new(0));
    let pipeline = ExtractionPipeline::new(
        ProviderKind::Mock,
        CountingOcr(ocr_calls.clone(), ocr_text.to_owned()),
        ScriptedVlm {
            answers: Mutex::new(answers),
            thinks: thinks.clone(),
        },
        Limits::default(),
        Arc::new(NoTrace),
    )
    .with_adaptive(adaptive);
    Harness {
        pipeline,
        thinks,
        ocr_calls,
    }
}

fn verify_request() -> AnalyzeRequest {
    let mut request = document_request();
    request.schema_id = Some("invoice_v1".to_owned());
    request.verify = true;
    request
}

#[tokio::test]
async fn a_clean_fast_answer_is_returned_after_one_pass() {
    let h = harness(vec![Ok(clean())], true);

    let response = h.pipeline.run(verify_request()).await.unwrap();

    assert_eq!(*h.thinks.lock().unwrap(), vec![Some(false)]);
    assert_eq!(*h.ocr_calls.lock().unwrap(), 1);
    assert_eq!(response.vlm_passes, 1);
    assert!(!response.needs_review, "{:?}", response.warnings);
    assert_eq!(response.verification, Verification::OcrCorroborated);
}

#[tokio::test]
async fn a_flagged_fast_answer_is_reread_with_reasoning_against_the_same_ocr() {
    let h = harness(vec![Ok(misread()), Ok(clean())], true);

    let response = h.pipeline.run(verify_request()).await.unwrap();

    assert_eq!(*h.thinks.lock().unwrap(), vec![Some(false), Some(true)]);
    assert_eq!(*h.ocr_calls.lock().unwrap(), 1, "OCR text is reused");
    assert_eq!(response.vlm_passes, 2);
    assert!(!response.needs_review, "{:?}", response.warnings);
    assert_eq!(
        response.structured.unwrap()["total_amount"].as_f64(),
        Some(1_250_000.0)
    );
    assert_eq!(
        response.latency_ms, 25,
        "both VLM passes and OCR are counted"
    );
}

#[tokio::test]
async fn a_still_flagged_reread_keeps_the_flag() {
    let h = harness(vec![Ok(misread()), Ok(misread())], true);

    let response = h.pipeline.run(verify_request()).await.unwrap();

    assert_eq!(response.vlm_passes, 2);
    assert!(response.needs_review);
}

#[tokio::test]
async fn a_truncated_fast_answer_is_retried_with_reasoning() {
    let h = harness(
        vec![Err(ProviderError::Truncated("cut".to_owned())), Ok(clean())],
        true,
    );

    let response = h.pipeline.run(verify_request()).await.unwrap();

    assert_eq!(*h.thinks.lock().unwrap(), vec![Some(false), Some(true)]);
    assert_eq!(response.vlm_passes, 2);
    assert!(!response.needs_review);
}

#[tokio::test]
async fn a_failed_reread_returns_the_flagged_fast_answer() {
    let h = harness(
        vec![
            Ok(misread()),
            Err(ProviderError::Timeout("slow".to_owned())),
        ],
        true,
    );

    let response = h.pipeline.run(verify_request()).await.unwrap();

    assert_eq!(response.vlm_passes, 1);
    assert!(response.needs_review, "the flag must survive");
}

#[tokio::test]
async fn without_verify_one_pass_keeps_the_provider_reasoning_default() {
    let h = harness(vec![Ok(misread())], true);
    let mut request = verify_request();
    request.verify = false;

    let response = h.pipeline.run(request).await.unwrap();

    assert_eq!(*h.thinks.lock().unwrap(), vec![None]);
    assert_eq!(*h.ocr_calls.lock().unwrap(), 0);
    assert_eq!(response.vlm_passes, 1);
}

#[tokio::test]
async fn single_strategy_never_rereads() {
    let h = harness(vec![Ok(misread())], false);

    let response = h.pipeline.run(verify_request()).await.unwrap();

    assert_eq!(*h.thinks.lock().unwrap(), vec![None]);
    assert_eq!(response.vlm_passes, 1);
    assert!(response.needs_review);
}

#[tokio::test]
async fn a_null_tax_id_that_the_ocr_shows_is_flagged() {
    let mut fast = clean();
    fast["tax_id"] = Value::Null;
    let h = harness(vec![Ok(fast.clone()), Ok(fast)], true);

    let response = h.pipeline.run(verify_request()).await.unwrap();

    assert!(response.needs_review);
    assert!(
        response
            .warnings
            .iter()
            .any(|w| w.starts_with("tax_id missing")),
        "{:?}",
        response.warnings
    );
}

#[tokio::test]
async fn a_name_with_ocr_letter_swaps_still_corroborates() {
    // glm-ocr read "KỸ THUẬT" as "Kờ THUẾT" on the smoke set.
    let mut doc = clean();
    doc["supplier_name"] = json!("CÔNG TY TNHH MTV KỸ THUẬT HƯNG THỊNH PHÁT");
    let ocr = "CÕNG TY TNHH MTV Kờ THUẾT HUNG THỊNH PHÁT\nMã số thuế: 0101234567\nSố: 123\n\
Ngày 14/05/2026\nTổng cộng tiền thanh toán: 1.250.000 VND";
    let h = harness_with_ocr(vec![Ok(doc)], ocr);

    let response = h.pipeline.run(verify_request()).await.unwrap();

    assert!(!response.needs_review, "{:?}", response.warnings);
    assert_eq!(response.vlm_passes, 1);
}

#[tokio::test]
async fn a_different_company_name_is_still_flagged() {
    let mut doc = clean();
    doc["supplier_name"] = json!("CÔNG TY CỔ PHẦN THÉP MIỀN NAM");
    let h = harness(vec![Ok(doc.clone()), Ok(doc)], true);

    let response = h.pipeline.run(verify_request()).await.unwrap();

    assert!(response.needs_review);
}

#[tokio::test]
async fn a_subtotal_the_ocr_does_not_show_is_flagged() {
    let mut doc = clean();
    doc["subtotal"] = json!(1_100_000);
    doc["vat_amount"] = json!(150_000);
    let h = harness(vec![Ok(doc.clone()), Ok(doc)], true);

    let response = h.pipeline.run(verify_request()).await.unwrap();

    assert!(response.needs_review);
    assert!(
        response.warnings.iter().any(|w| w.starts_with("subtotal")),
        "{:?}",
        response.warnings
    );
}

const DIACRITIC_WARNING: &str = "supplier_name diacritics differ from OCR text";

/// One fast pass with `name` from the VLM and `ocr_name` on the OCR's first line.
async fn name_warnings(name: &str, ocr_name: &str) -> (bool, u8, Vec<String>) {
    let mut doc = clean();
    doc["supplier_name"] = json!(name);
    let ocr = format!(
        "{ocr_name}\nMã số thuế: 0101234567\nSố: 123\nNgày 14/05/2026\n\
Tổng cộng tiền thanh toán: 1.250.000 VND"
    );
    let h = harness_with_ocr(vec![Ok(doc.clone()), Ok(doc)], &ocr);
    let response = h.pipeline.run(verify_request()).await.unwrap();
    (
        response.needs_review,
        response.vlm_passes,
        response.warnings,
    )
}

#[tokio::test]
async fn a_pure_diacritic_mismatch_is_a_soft_warning() {
    // gemma4 read "Hưng" as "HUNG"; OCR shows the mark.
    let (needs_review, passes, warnings) =
        name_warnings("CÔNG TY TNHH HUNG THỊNH", "Công ty TNHH Hưng Thịnh").await;

    assert_eq!(warnings, vec![DIACRITIC_WARNING.to_owned()]);
    assert!(!needs_review, "soft warning must not force review");
    assert_eq!(passes, 1, "soft warning must not trigger the re-read");
}

#[tokio::test]
async fn a_changed_mark_and_d_stroke_are_compared_after_nfc() {
    // "Vân" -> "VĂN" with NFD OCR input, and "Đ" vs "D" (folded the same).
    let ocr = "Cửa hàng Vân Đạt".nfd().collect::<String>();
    let (_, _, warnings) = name_warnings("CỬA HÀNG VĂN ĐẠT", &ocr).await;
    assert_eq!(warnings, vec![DIACRITIC_WARNING.to_owned()]);

    let (_, _, warnings) = name_warnings("CỬA HÀNG VÂN DẠT", &ocr).await;
    assert_eq!(warnings, vec![DIACRITIC_WARNING.to_owned()]);
}

#[tokio::test]
async fn identical_names_are_not_warned_even_in_nfd() {
    let ocr = "Cửa hàng Vân Đạt".nfd().collect::<String>();
    let (needs_review, _, warnings) = name_warnings("Cửa hàng Vân Đạt", &ocr).await;
    assert!(!needs_review);
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[tokio::test]
async fn a_case_only_difference_is_not_warned() {
    let (needs_review, _, warnings) =
        name_warnings("CỬA HÀNG BẢY VÂN ĐẠT", "Cửa hàng Bảy Vân Đạt").await;
    assert!(!needs_review);
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[tokio::test]
async fn a_name_without_diacritics_is_not_warned() {
    let (needs_review, _, warnings) =
        name_warnings("ABC TRADING CO LTD", "abc trading co ltd").await;
    assert!(!needs_review);
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[tokio::test]
async fn ocr_that_dropped_the_marks_does_not_warn() {
    // glm-ocr printed "HUNG" for a correct "HƯNG": no evidence against the VLM.
    let (_, _, warnings) =
        name_warnings("CÔNG TY TNHH HƯNG THỊNH", "CONG TY TNHH HUNG THINH").await;
    assert!(warnings.is_empty(), "{warnings:?}");
}

#[tokio::test]
async fn ocr_letter_swaps_are_still_tolerated_without_a_diacritic_warning() {
    let (needs_review, passes, warnings) = name_warnings(
        "CÔNG TY TNHH MTV KỸ THUẬT HƯNG THỊNH PHÁT",
        "CÕNG TY TNHH MTV Kờ THUẾT HUNG THỊNH PHÁT",
    )
    .await;
    assert!(!needs_review, "{warnings:?}");
    assert_eq!(passes, 1);
    assert!(warnings.is_empty(), "{warnings:?}");
}
