mod support;

use std::future::Future;
use std::process::Command;
use std::sync::{Arc, Mutex};

use httpmock::prelude::*;
use serde_json::json;
use support::fixtures::{document_request, valid_png_fixture};
use vision_assistant::adapters::outgoing::provider::ocr::OcrEngine;
use vision_assistant::application::pipeline::extraction::{
    ExtractionPipeline, PipelineError, TraceSink,
};
use vision_assistant::application::pipeline::preprocess::{Limits, validate_and_decode};
use vision_assistant::domain::model::{AnalyzeRequest, PrivacyMode, ProviderKind, Verification};
use vision_assistant::domain::ports::{
    OcrRecognizer, OcrResult, ProviderError, ProviderOutput, Usage, VisionProvider,
};

async fn mock_server_with_response(body: &str) -> MockServer {
    let server = MockServer::start_async().await;
    server.mock(|when, then| {
        when.method(POST)
            .path("/api/generate")
            .body_includes(r#""model":"glm-ocr""#)
            .body_includes(r#""prompt":"Text Recognition:""#)
            .body_includes(r#""images":["#)
            .body_includes(r#""stream":false"#)
            .body_includes(r#""num_ctx":16384"#)
            // A repetition loop must not run until the context is full.
            .body_includes(r#""num_predict":4096"#)
            .body_includes(r#""temperature":0"#);
        then.status(200)
            .header("content-type", "application/json")
            .body(body);
    });
    server
}

fn ocr_engine(base_url: String) -> OcrEngine {
    OcrEngine::new(base_url, "glm-ocr".to_owned(), reqwest::Client::new())
}

#[tokio::test]
async fn glm_ocr_uses_native_generate_with_16k_context() {
    let server = mock_server_with_response(r#"{"response":"Tổng cộng 1250000","done":true}"#).await;
    let engine = ocr_engine(server.base_url());
    let image = validate_and_decode(
        &valid_png_fixture(800, 600),
        "image/png",
        &Limits::default(),
    )
    .expect("fixture must decode");

    let result = engine
        .recognize(&image.bytes)
        .await
        .expect("OCR must succeed");

    assert!(result.text.contains("1250000"));
    assert!(result.regions.is_empty());
    assert_eq!(result.model_id, "glm-ocr");
}

#[test]
fn ocr_engine_distinguishes_local_from_remote_endpoints() {
    assert!(ocr_engine("http://localhost:11434/".to_owned()).endpoint_is_local());
    assert!(ocr_engine("http://127.0.0.1:11434".to_owned()).endpoint_is_local());
    assert!(!ocr_engine("https://ocr.example.com".to_owned()).endpoint_is_local());
}

#[test]
fn ocr_text_helper_build_command_is_bounded() {
    let script = concat!(env!("CARGO_MANIFEST_DIR"), "/scripts/ocr_text.py");
    let program = r#"
import importlib.util, json, sys
spec = importlib.util.spec_from_file_location("ocr_text", sys.argv[1])
module = importlib.util.module_from_spec(spec)
spec.loader.exec_module(module)
print(json.dumps([
    module.build_command("/tmp/a.pdf", 42),
    module.build_command("/tmp/a.pdf", 999),
]))
"#;

    let output = Command::new("python3")
        .env("PYTHONDONTWRITEBYTECODE", "1")
        .arg("-c")
        .arg(program)
        .arg(script)
        .output()
        .expect("python3 must be available");
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    let values: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("helper must print JSON");
    let low = values[0].as_array().expect("command must be a list");
    let high = values[1].as_array().expect("command must be a list");

    assert!(
        low[0]
            .as_str()
            .expect("command program must be a string")
            .contains("python")
    );
    assert_eq!(low[1].as_str().expect("script must be a string"), script);
    assert_eq!(low[2].as_str().expect("flag must be a string"), "--pdf");
    assert_eq!(
        low[3].as_str().expect("path must be a string"),
        "/tmp/a.pdf"
    );
    assert_eq!(low[4].as_str().expect("flag must be a string"), "--max-dpi");
    assert_eq!(low[5].as_str().expect("dpi must be a string"), "200");
    assert_eq!(high[5].as_str().expect("dpi must be a string"), "250");
}

struct RecordingOcr {
    calls: Arc<Mutex<Vec<&'static str>>>,
    text: String,
    local: bool,
}

impl OcrRecognizer for RecordingOcr {
    fn recognize(
        &self,
        _image: &[u8],
    ) -> impl Future<Output = Result<OcrResult, ProviderError>> + Send {
        let calls = self.calls.clone();
        let text = self.text.clone();
        async move {
            calls
                .lock()
                .expect("test log must not be poisoned")
                .push("ocr");
            Ok(OcrResult {
                text,
                regions: Vec::new(),
                model_id: "fake-ocr".to_owned(),
                latency_ms: 1,
            })
        }
    }

    fn endpoint_is_local(&self) -> bool {
        self.local
    }
}

struct RecordingVlm {
    calls: Arc<Mutex<Vec<&'static str>>>,
    prompts: Arc<Mutex<Vec<String>>>,
    output: ProviderOutput,
}

static VLM_IMAGES: Mutex<Vec<(usize, String)>> = Mutex::new(Vec::new());

impl VisionProvider for RecordingVlm {
    fn analyze(
        &self,
        request: AnalyzeRequest,
    ) -> impl Future<Output = Result<ProviderOutput, ProviderError>> + Send {
        let calls = self.calls.clone();
        let prompts = self.prompts.clone();
        let output = self.output.clone();
        async move {
            calls
                .lock()
                .expect("test log must not be poisoned")
                .push("vlm");
            prompts
                .lock()
                .expect("test log must not be poisoned")
                .push(request.prompt);
            VLM_IMAGES
                .lock()
                .expect("test log must not be poisoned")
                .push((request.image.bytes.len(), request.image.mime));
            Ok(output)
        }
    }

    fn endpoint_is_local(&self) -> bool {
        true
    }

    fn capabilities(&self) -> vision_assistant::domain::ports::Capabilities {
        vision_assistant::domain::ports::Capabilities {
            supports_structured_output: true,
            supports_streaming: false,
            max_image_bytes: 1024,
        }
    }
}

struct RecordingSink(Arc<Mutex<Vec<&'static str>>>);

impl TraceSink for RecordingSink {
    fn record(&self, event: &'static str) {
        self.0
            .lock()
            .expect("test log must not be poisoned")
            .push(event);
    }
}

fn fake_vlm_output() -> ProviderOutput {
    ProviderOutput {
        text: "mock result".to_owned(),
        structured: Some(json!({"document_type":"invoice_vn"})),
        usage: Some(Usage::default()),
        model_id: "fake-vlm".to_owned(),
        latency_ms: 2,
    }
}

fn plain_pipeline(
    calls: Arc<Mutex<Vec<&'static str>>>,
    events: Arc<Mutex<Vec<&'static str>>>,
    output: ProviderOutput,
) -> ExtractionPipeline<RecordingOcr, RecordingVlm> {
    pipeline_with(
        ProviderKind::Mock,
        true,
        calls,
        Arc::new(Mutex::new(Vec::new())),
        events,
        "Tổng cộng 1250000",
        output,
    )
}

#[tokio::test]
async fn extraction_reads_the_image_with_the_vlm_only_by_default() {
    // One resident model per request: no OCR model swap on an 8 GB GPU.
    let calls = Arc::new(Mutex::new(Vec::new()));
    let events = Arc::new(Mutex::new(Vec::new()));
    let pipeline = plain_pipeline(calls.clone(), events.clone(), fake_vlm_output());

    let response = pipeline
        .run(document_request())
        .await
        .expect("pipeline must succeed");

    assert_eq!(
        *events.lock().unwrap(),
        vec!["preprocess", "vlm", "validate"]
    );
    assert_eq!(*calls.lock().unwrap(), vec!["vlm"]);
    assert_eq!(response.verification, Verification::NotVerified);
    assert_eq!(response.provider, ProviderKind::Mock);
}

#[tokio::test]
async fn verify_runs_ocr_after_the_vlm_and_corroborates() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let events = Arc::new(Mutex::new(Vec::new()));
    // Single-pass strategy: the adaptive re-read is covered in adaptive_pipeline.rs.
    let pipeline =
        plain_pipeline(calls.clone(), events.clone(), fake_vlm_output()).with_adaptive(false);
    let mut request = document_request();
    request.schema_id = Some("invoice_v1".to_owned());
    request.verify = true;

    let response = pipeline.run(request).await.expect("pipeline must succeed");

    assert_eq!(
        *events.lock().unwrap(),
        vec!["preprocess", "vlm", "ocr", "validate"]
    );
    assert_eq!(*calls.lock().unwrap(), vec!["vlm", "ocr"]);
    assert_eq!(response.verification, Verification::OcrCorroborated);
}

#[tokio::test]
async fn non_document_tasks_never_run_ocr() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let pipeline = plain_pipeline(
        calls.clone(),
        Arc::new(Mutex::new(Vec::new())),
        fake_vlm_output(),
    );
    let mut request = document_request();
    request.task = vision_assistant::domain::model::VisionTask::Caption;
    request.verify = true;

    let response = pipeline.run(request).await.expect("pipeline must succeed");

    assert_eq!(*calls.lock().unwrap(), vec!["vlm"]);
    assert_eq!(response.verification, Verification::NotVerified);
}

#[tokio::test]
async fn the_vlm_receives_the_preprocessed_downscaled_image() {
    // A phone photo is bounded to the long-edge limit before inference, so
    // both models see the same upright image and image tokens stay bounded.
    VLM_IMAGES.lock().unwrap().clear();
    let pipeline = plain_pipeline(
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(Mutex::new(Vec::new())),
        fake_vlm_output(),
    );
    let mut request = document_request();
    let original = valid_png_fixture(4000, 3000);
    request.image.bytes = original.clone();

    pipeline.run(request).await.expect("pipeline must succeed");

    let (len, mime) = VLM_IMAGES.lock().unwrap().last().cloned().unwrap();
    assert_ne!(len, original.len(), "VLM must not get the raw upload");
    assert_eq!(mime, "image/png");
}

fn pipeline_with(
    provider: ProviderKind,
    ocr_local: bool,
    calls: Arc<Mutex<Vec<&'static str>>>,
    prompts: Arc<Mutex<Vec<String>>>,
    events: Arc<Mutex<Vec<&'static str>>>,
    ocr_text: &str,
    output: ProviderOutput,
) -> ExtractionPipeline<RecordingOcr, RecordingVlm> {
    ExtractionPipeline::new(
        provider,
        RecordingOcr {
            calls: calls.clone(),
            text: ocr_text.to_owned(),
            local: ocr_local,
        },
        RecordingVlm {
            calls,
            prompts,
            output,
        },
        Limits::default(),
        Arc::new(RecordingSink(events)),
    )
}

#[tokio::test]
async fn vlm_prompt_keeps_the_user_prompt_without_ocr_text() {
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let pipeline = pipeline_with(
        ProviderKind::Mock,
        true,
        Arc::new(Mutex::new(Vec::new())),
        prompts.clone(),
        Arc::new(Mutex::new(Vec::new())),
        "Tổng cộng 1250000",
        fake_vlm_output(),
    );

    pipeline
        .run(document_request())
        .await
        .expect("pipeline must succeed");

    let seen = prompts.lock().expect("test log must not be poisoned");
    let prompt = seen.first().expect("VLM must be called once");
    // The VLM reads the image itself; OCR text would only add tokens.
    assert!(!prompt.contains("Tổng cộng 1250000"));
    assert!(prompt.contains("Extract all text from this document."));
}

#[tokio::test]
async fn invalid_extracted_field_is_flagged_for_review() {
    let mut output = fake_vlm_output();
    output.structured = Some(json!({
        "document_type": "invoice_vn",
        "total_amount": "not a number",
    }));
    let mut request = document_request();
    request.schema_id = Some("invoice_v1".to_owned());
    let pipeline = pipeline_with(
        ProviderKind::Mock,
        true,
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(Mutex::new(Vec::new())),
        "Tổng cộng 1250000",
        output,
    );

    let response = pipeline.run(request).await.expect("pipeline must succeed");

    assert!(response.needs_review);
    assert!(
        response
            .warnings
            .iter()
            .any(|warning| warning.contains("invalid total_amount"))
    );
    assert_eq!(
        response
            .structured
            .as_ref()
            .and_then(|value| value.get("total_amount")),
        Some(&serde_json::Value::Null)
    );
}

#[tokio::test]
async fn remote_provider_denies_content_without_consent() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let pipeline = pipeline_with(
        ProviderKind::Modal,
        true,
        calls.clone(),
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(Mutex::new(Vec::new())),
        "Tổng cộng 1250000",
        fake_vlm_output(),
    );
    let mut request = document_request();
    request.privacy_mode = PrivacyMode::LocalStrict;

    let error = pipeline
        .run(request)
        .await
        .expect_err("remote content must be denied");

    assert!(matches!(error, PipelineError::Policy(_)));
    assert!(
        calls
            .lock()
            .expect("test log must not be poisoned")
            .is_empty()
    );
}

#[tokio::test]
async fn remote_ocr_endpoint_denies_content_without_consent() {
    for privacy_mode in [PrivacyMode::LocalStrict, PrivacyMode::MetadataOnlyCloud] {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let pipeline = pipeline_with(
            ProviderKind::Mock,
            false,
            calls.clone(),
            Arc::new(Mutex::new(Vec::new())),
            Arc::new(Mutex::new(Vec::new())),
            "Tổng cộng 1250000",
            fake_vlm_output(),
        );
        let mut request = document_request();
        request.privacy_mode = privacy_mode.clone();

        let error = pipeline
            .run(request)
            .await
            .expect_err("remote OCR content must be denied");

        assert!(matches!(error, PipelineError::Policy(_)));
        assert!(
            calls
                .lock()
                .expect("test log must not be poisoned")
                .is_empty()
        );
    }
}

fn extraction_output(structured: serde_json::Value) -> ProviderOutput {
    ProviderOutput {
        text: "extracted".to_owned(),
        structured: Some(structured),
        usage: Some(Usage::default()),
        model_id: "fake-vlm".to_owned(),
        latency_ms: 2,
    }
}

fn invoice_pipeline(
    ocr_text: &str,
    structured: serde_json::Value,
) -> ExtractionPipeline<RecordingOcr, RecordingVlm> {
    pipeline_with(
        ProviderKind::Mock,
        true,
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(Mutex::new(Vec::new())),
        ocr_text,
        extraction_output(structured),
    )
}

fn schema_request() -> AnalyzeRequest {
    let mut request = document_request();
    request.schema_id = Some("invoice_v1".to_owned());
    // Corroboration tests exercise the OCR verification pass.
    request.verify = true;
    request
}

#[tokio::test]
async fn hallucinated_total_is_flagged_even_when_schema_valid() {
    let pipeline = invoice_pipeline(
        "HÓA ĐƠN\nCông ty ABC\nMST 0123456789\nNgày 26/11/2026\nTổng cộng 1.250.000 VND",
        json!({
            "document_type": "invoice_vn",
            "supplier_name": "Công ty ABC",
            "tax_id": "0123456789",
            "issue_date": "26/11/2026",
            "total_amount": 99_999_999,
            "currency": "VND"
        }),
    );

    let response = pipeline.run(schema_request()).await.expect("pipeline ok");

    assert!(response.needs_review);
    let warnings = response.warnings.join(" | ");
    assert!(warnings.contains("total_amount"), "{warnings}");
    assert!(
        !warnings.contains("99999999"),
        "warning leaked a value: {warnings}"
    );
}

#[tokio::test]
async fn total_digits_inside_another_ocr_number_do_not_corroborate_the_total() {
    let pipeline = invoice_pipeline(
        "HÓA ĐƠN\nCông ty ABC\nMST 0123456789\nNgày 26/11/2026\nTổng cộng 1.250.000 VND",
        json!({
            "document_type": "invoice_vn",
            "supplier_name": "Công ty ABC",
            "tax_id": "0123456789",
            "issue_date": "26/11/2026",
            "total_amount": 1234,
            "currency": "VND"
        }),
    );

    let response = pipeline.run(schema_request()).await.expect("pipeline ok");

    assert!(
        response.needs_review,
        "digits embedded in the tax id must not corroborate the total"
    );
    assert!(
        response
            .warnings
            .iter()
            .any(|warning| warning.contains("total_amount")),
        "{:?}",
        response.warnings
    );
}

#[tokio::test]
async fn tax_id_digits_spanning_two_ocr_numbers_do_not_corroborate_the_tax_id() {
    let pipeline = invoice_pipeline(
        "HÓA ĐƠN\nCông ty ABC\nMST 0123456789\nNgày 26/11/2026\nTổng cộng 1.250.000 VND",
        json!({
            "document_type": "invoice_vn",
            "supplier_name": "Công ty ABC",
            "tax_id": "1234567892",
            "issue_date": "26/11/2026",
            "total_amount": "1.250.000",
            "currency": "VND"
        }),
    );

    let response = pipeline.run(schema_request()).await.expect("pipeline ok");

    assert!(
        response.needs_review,
        "digits spanning the tax id and date must not corroborate the tax id"
    );
    assert!(
        response
            .warnings
            .iter()
            .any(|warning| warning.contains("tax_id")),
        "{:?}",
        response.warnings
    );
}

#[tokio::test]
async fn comma_grouped_total_in_ocr_corroborates_without_review() {
    let pipeline = invoice_pipeline(
        "HÓA ĐƠN\nCông ty ABC\nMST 0123456789\nNgày 26/11/2026\nTổng cộng 1,250,000 VND",
        json!({
            "document_type": "invoice_vn",
            "supplier_name": "Công ty ABC",
            "tax_id": "0123456789",
            "issue_date": "26/11/2026",
            "total_amount": 1_250_000,
            "currency": "VND"
        }),
    );

    let response = pipeline.run(schema_request()).await.expect("pipeline ok");

    assert!(
        !response.needs_review,
        "comma-grouped OCR total must corroborate: {:?}",
        response.warnings
    );
}

#[tokio::test]
async fn corroborated_critical_fields_are_not_flagged() {
    let pipeline = invoice_pipeline(
        "HÓA ĐƠN\nCông ty ABC\nMST 0123456789\nNgày 26/11/2026\nTổng cộng 1.250.000 VND",
        json!({
            "document_type": "invoice_vn",
            "supplier_name": "Công ty ABC",
            "tax_id": "0123456789",
            "issue_date": "26/11/2026",
            "total_amount": "1.250.000",
            "currency": "VND"
        }),
    );

    let response = pipeline.run(schema_request()).await.expect("pipeline ok");

    assert!(!response.needs_review, "{:?}", response.warnings);
}

#[tokio::test]
async fn document_extraction_without_a_schema_is_flagged_unvalidated() {
    let request = document_request();
    assert!(request.schema_id.is_none());
    let pipeline = pipeline_with(
        ProviderKind::Mock,
        true,
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(Mutex::new(Vec::new())),
        "HÓA ĐƠN\nCông ty ABC\nMST 0123456789\nTổng cộng 1.250.000 VND",
        extraction_output(json!({
            "document_type": "invoice_vn",
            "supplier_name": "Công ty ABC",
            "tax_id": "0123456789",
            "issue_date": "26/11/2026",
            "total_amount": "1.250.000",
            "currency": "VND"
        })),
    );

    let response = pipeline.run(request).await.expect("pipeline ok");

    assert!(
        response.needs_review,
        "unvalidated structured output must never be presented as checked"
    );
    assert!(
        response
            .warnings
            .iter()
            .any(|warning| warning.contains("not validated")),
        "{:?}",
        response.warnings
    );
}

#[tokio::test]
async fn non_extraction_tasks_without_schema_are_not_flagged() {
    let mut request = support::fixtures::small_image_question_request();
    request.schema_id = None;
    let pipeline = pipeline_with(
        ProviderKind::Mock,
        true,
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(Mutex::new(Vec::new())),
        Arc::new(Mutex::new(Vec::new())),
        "irrelevant OCR",
        fake_vlm_output(),
    );

    let response = pipeline.run(request).await.expect("pipeline ok");

    assert!(!response.needs_review, "{:?}", response.warnings);
}

#[tokio::test]
async fn uncorroborated_supplier_name_is_flagged() {
    let pipeline = invoice_pipeline(
        "HÓA ĐƠN\nMST 0123456789\nNgày 26/11/2026\nTổng cộng 1.250.000 VND",
        json!({
            "document_type": "invoice_vn",
            "supplier_name": "Công ty Hoàn Toàn Bịa",
            "tax_id": "0123456789",
            "issue_date": "26/11/2026",
            "total_amount": "1.250.000",
            "currency": "VND"
        }),
    );

    let response = pipeline.run(schema_request()).await.expect("pipeline ok");

    assert!(response.needs_review);
    assert!(
        response
            .warnings
            .iter()
            .any(|warning| warning.contains("supplier_name")),
        "{:?}",
        response.warnings
    );
}

#[tokio::test]
async fn vietnamese_currency_markers_corroborate_vnd() {
    // Vietnamese documents rarely print "VND": they use đ, ₫, VNĐ or "đồng".
    for ocr in [
        "Công ty ABC\nNgày 26/11/2026\nTổng cộng: 1.250.000đ",
        "Công ty ABC\nNgày 26/11/2026\nTổng cộng: 1.250.000 đ",
        "Công ty ABC\nNgày 26/11/2026\nTổng cộng: 1.250.000 ₫",
        "Công ty ABC\nNgày 26/11/2026\nTổng cộng (VNĐ): 1.250.000",
        "Công ty ABC\nNgày 26/11/2026\n1.250.000\nMột triệu hai trăm năm mươi nghìn đồng",
    ] {
        let warnings = extraction_warnings(ocr, "VND").await;
        assert!(
            !warnings.iter().any(|w| w.starts_with("currency")),
            "{ocr:?}: {warnings:?}"
        );
    }
}

#[tokio::test]
async fn currency_is_flagged_only_when_the_ocr_shows_a_different_one() {
    // Receipts often print no currency at all, and "đồng" may be misread by
    // OCR; absence is not a contradiction. A different currency is.
    let silent = extraction_warnings(
        "HÓA ĐƠN\nCông ty ABC\nNgày 26/11/2026\nĐơn giá 1.250.000",
        "VND",
    )
    .await;
    assert!(
        !silent.iter().any(|w| w.starts_with("currency")),
        "{silent:?}"
    );

    let usd = extraction_warnings("Công ty ABC\nNgày 26/11/2026\n1.250.000 đồng", "USD").await;
    assert!(usd.iter().any(|w| w.starts_with("currency")), "{usd:?}");

    let dollars =
        extraction_warnings("Công ty ABC\nNgày 26/11/2026\nTotal $1,250,000", "VND").await;
    assert!(
        dollars.iter().any(|w| w.starts_with("currency")),
        "{dollars:?}"
    );
}

async fn extraction_warnings(ocr_text: &str, currency: &str) -> Vec<String> {
    invoice_pipeline(
        ocr_text,
        json!({
            "document_type": "invoice_vn",
            "supplier_name": "Công ty ABC",
            "issue_date": "26/11/2026",
            "total_amount": 1_250_000,
            "currency": currency
        }),
    )
    .run(schema_request())
    .await
    .expect("pipeline ok")
    .warnings
}

async fn warnings_for(ocr_text: &str, structured: serde_json::Value) -> Vec<String> {
    invoice_pipeline(ocr_text, structured)
        .run(schema_request())
        .await
        .expect("pipeline ok")
        .warnings
}

fn flagged(warnings: &[String], field: &str) -> bool {
    warnings
        .iter()
        .any(|warning| warning == &format!("{field} not corroborated by OCR text"))
}

fn doc(supplier: &str, date: &str, total: serde_json::Value, currency: &str) -> serde_json::Value {
    json!({
        "document_type": "invoice_vn",
        "supplier_name": supplier,
        "issue_date": date,
        "total_amount": total,
        "currency": currency
    })
}

#[tokio::test]
async fn branch_and_spaced_tax_ids_corroborate() {
    for ocr in [
        "Công ty ABC\nMST: 0123456789-001\nNgày 26/11/2026\n1.250.000 đ",
        "Công ty ABC\nMã số thuế: 0123456789001\nNgày 26/11/2026\n1.250.000 đ",
    ] {
        let mut value = doc("Công ty ABC", "2026-11-26", json!(1_250_000), "VND");
        value["tax_id"] = json!("0123456789001");
        let warnings = warnings_for(ocr, value).await;
        assert!(!flagged(&warnings, "tax_id"), "{ocr:?}: {warnings:?}");
    }
    // A different number must still be flagged.
    let mut value = doc("Công ty ABC", "2026-11-26", json!(1_250_000), "VND");
    value["tax_id"] = json!("0123456789002");
    let warnings = warnings_for("Công ty ABC\nMST: 0123456789-001\n1.250.000 đ", value).await;
    assert!(flagged(&warnings, "tax_id"), "{warnings:?}");
}

#[tokio::test]
async fn unpadded_and_spelled_vietnamese_dates_corroborate() {
    for ocr in [
        "Công ty ABC\nNgày 5/3/2026\n1.250.000 đ",
        "Công ty ABC\nNgày 05 tháng 03 năm 2026\n1.250.000 đ",
        "Công ty ABC\nNgày 5 tháng 3 năm 2026\n1.250.000 đ",
    ] {
        let warnings = warnings_for(
            ocr,
            doc("Công ty ABC", "2026-03-05", json!(1_250_000), "VND"),
        )
        .await;
        assert!(!flagged(&warnings, "issue_date"), "{ocr:?}: {warnings:?}");
    }
    let warnings = warnings_for(
        "Công ty ABC\nNgày 15 tháng 03 năm 2026\n1.250.000 đ",
        doc("Công ty ABC", "2026-03-05", json!(1_250_000), "VND"),
    )
    .await;
    assert!(flagged(&warnings, "issue_date"), "{warnings:?}");
}

#[tokio::test]
async fn totals_written_with_trailing_separator_spaces_or_cents_corroborate() {
    for (ocr, total, currency) in [
        (
            "Công ty ABC\nNgày 26/11/2026\nTổng: 150.000. đ",
            json!(150_000),
            "VND",
        ),
        (
            "Công ty ABC\nNgày 26/11/2026\nTổng: 150 000 đ",
            json!(150_000),
            "VND",
        ),
        (
            "Công ty ABC\nNgày 26/11/2026\nTổng: 1.500.000,00 đ",
            json!(1_500_000),
            "VND",
        ),
        (
            "Công ty ABC\nNgày 26/11/2026\nTotal: $12.00",
            json!(12),
            "USD",
        ),
    ] {
        let warnings = warnings_for(ocr, doc("Công ty ABC", "2026-11-26", total, currency)).await;
        assert!(!flagged(&warnings, "total_amount"), "{ocr:?}: {warnings:?}");
        assert!(!flagged(&warnings, "currency"), "{ocr:?}: {warnings:?}");
    }
    let warnings = warnings_for(
        "Công ty ABC\nNgày 26/11/2026\nTổng: 150.000 đ",
        doc("Công ty ABC", "2026-11-26", json!(160_000), "VND"),
    )
    .await;
    assert!(flagged(&warnings, "total_amount"), "{warnings:?}");
}

#[tokio::test]
async fn supplier_name_tolerates_markup_case_and_unicode_form() {
    let decomposed = "C\u{00f4}ng ty Ph\u{01b0}\u{01a1}ng Nam"; // NFC
    let nfd: String = "Co\u{0302}ng ty Phu\u{031b}o\u{031b}ng Nam".to_owned(); // NFD
    for (ocr, supplier) in [
        (
            "**CÔNG TY PHƯƠNG NAM**\nNgày 26/11/2026\n1.250.000 đ",
            decomposed,
        ),
        (&*format!("{nfd}\nNgày 26/11/2026\n1.250.000 đ"), decomposed),
        (
            "| Đơn vị bán: | Công ty  Phương Nam |\nNgày 26/11/2026\n1.250.000 đ",
            decomposed,
        ),
    ] {
        let warnings =
            warnings_for(ocr, doc(supplier, "2026-11-26", json!(1_250_000), "VND")).await;
        assert!(
            !flagged(&warnings, "supplier_name"),
            "{ocr:?}: {warnings:?}"
        );
    }
    let warnings = warnings_for(
        "Công ty Bắc Hà\nNgày 26/11/2026\n1.250.000 đ",
        doc(decomposed, "2026-11-26", json!(1_250_000), "VND"),
    )
    .await;
    assert!(flagged(&warnings, "supplier_name"), "{warnings:?}");
}

#[tokio::test]
async fn supplier_name_ignores_ocr_diacritic_errors_but_not_other_words() {
    // glm-ocr misreads Vietnamese marks (~40% WER); it can confirm the letters
    // of a name, not its diacritics.
    let warnings = warnings_for(
        "CÔNG TY TNHH MTV THỔC PHÂM SẢCH ĐỒNG QUÊ\nNgày 26/11/2026\n1.250.000 đ",
        doc(
            "Công ty TNHH MTV Thực phẩm Sạch Đồng Quê",
            "2026-11-26",
            json!(1_250_000),
            "VND",
        ),
    )
    .await;
    assert!(!flagged(&warnings, "supplier_name"), "{warnings:?}");

    let other = warnings_for(
        "CÔNG TY TNHH MTV GỖ MỘC LÂM\nNgày 26/11/2026\n1.250.000 đ",
        doc(
            "Công ty TNHH MTV Thực phẩm Sạch Đồng Quê",
            "2026-11-26",
            json!(1_250_000),
            "VND",
        ),
    )
    .await;
    assert!(flagged(&other, "supplier_name"), "{other:?}");
}
