mod support;

use std::future::Future;
use std::sync::{Arc, Mutex};

use httpmock::prelude::*;
use serde_json::json;
use support::fixtures::{document_request, valid_png_fixture};
use vision_assistant::application::pipeline::extraction::{
    ExtractionPipeline, PipelineError, TraceSink,
};
use vision_assistant::application::pipeline::ocr::{OcrEngine, OcrRecognizer, OcrResult};
use vision_assistant::application::pipeline::preprocess::{
    DecodedImage, Limits, validate_and_decode,
};
use vision_assistant::domain::model::{AnalyzeRequest, PrivacyMode, ProviderKind};
use vision_assistant::domain::ports::{ProviderError, ProviderOutput, Usage, VisionProvider};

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
            .body_includes(r#""temperature":0"#);
        then.status(200)
            .header("content-type", "application/json")
            .body(body.to_owned());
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

    let result = engine.recognize(&image).await.expect("OCR must succeed");

    assert!(result.text.contains("1250000"));
    assert!(result.regions.is_empty());
    assert_eq!(result.model_id, "glm-ocr");
}

struct RecordingOcr {
    calls: Arc<Mutex<Vec<&'static str>>>,
    text: String,
}

impl OcrRecognizer for RecordingOcr {
    fn recognize(
        &self,
        _image: &DecodedImage,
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
}

struct RecordingVlm {
    calls: Arc<Mutex<Vec<&'static str>>>,
    prompts: Arc<Mutex<Vec<String>>>,
    output: ProviderOutput,
}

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
            Ok(output)
        }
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

#[tokio::test]
async fn extraction_runs_preprocess_ocr_vlm_validate_in_order() {
    let calls = Arc::new(Mutex::new(Vec::new()));
    let events = Arc::new(Mutex::new(Vec::new()));
    let ocr = RecordingOcr {
        calls: calls.clone(),
        text: "Tổng cộng 1250000".to_owned(),
    };
    let vlm = RecordingVlm {
        calls: calls.clone(),
        prompts: Arc::new(Mutex::new(Vec::new())),
        output: fake_vlm_output(),
    };
    let pipeline = ExtractionPipeline::new(
        ProviderKind::Mock,
        ocr,
        vlm,
        Limits::default(),
        Arc::new(RecordingSink(events.clone())),
    );

    let response = pipeline
        .run(document_request())
        .await
        .expect("pipeline must succeed");

    assert_eq!(
        *events.lock().expect("test log must not be poisoned"),
        vec!["preprocess", "ocr", "vlm", "validate"]
    );
    assert_eq!(
        *calls.lock().expect("test log must not be poisoned"),
        vec!["ocr", "vlm"]
    );
    assert_eq!(response.provider, ProviderKind::Mock);
}

fn pipeline_with(
    provider: ProviderKind,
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
async fn vlm_prompt_includes_ocr_text_without_dropping_user_prompt() {
    let prompts = Arc::new(Mutex::new(Vec::new()));
    let pipeline = pipeline_with(
        ProviderKind::Mock,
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
    assert!(prompt.contains("Tổng cộng 1250000"));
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
