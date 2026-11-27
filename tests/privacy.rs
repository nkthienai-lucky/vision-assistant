mod support;

use serde_json::{Value, json};
use support::fixtures::test_request_with_ocr_text_in_prompt;
use vision_assistant::adapters::outgoing::telemetry::event;
use vision_assistant::application::metadata::{metadata_from_output, metadata_from_request};
use vision_assistant::domain::model::{AnalyzeRequest, PrivacyMode};
use vision_assistant::domain::policy::PolicyGate;
use vision_assistant::domain::ports::{ProviderOutput, Usage};

const ALLOWED_METADATA_KEYS: &[&str] = &[
    "request_id",
    "trace_id",
    "timestamp",
    "timestamps",
    "status",
    "byte_size",
    "mime",
    "width",
    "height",
    "content_sha256",
    "provider",
    "model",
    "schema_version",
    "prompt_version",
    "pipeline_version",
    "latency_ms",
    "prompt_tokens",
    "completion_tokens",
    "total_tokens",
    "error_class",
];

const ALLOWED_EVENT_KEYS: &[&str] = &["event"];

fn assert_only_allowed_keys(value: &Value, allowed: &[&str]) {
    match value {
        Value::Object(map) => {
            for (key, nested) in map {
                assert!(
                    allowed.contains(&key.as_str()),
                    "unexpected key in privacy-controlled payload: {key}"
                );
                assert_only_allowed_keys(nested, allowed);
            }
        }
        Value::Array(items) => {
            for item in items {
                assert_only_allowed_keys(item, allowed);
            }
        }
        _ => {}
    }
}

fn request_with_sensitive_content() -> AnalyzeRequest {
    let mut request = test_request_with_ocr_text_in_prompt();
    request.privacy_mode = PrivacyMode::MetadataOnlyCloud;
    request.prompt = "Hóa đơn ABC — Tổng 1.250.000".to_owned();
    request.image.bytes = b"iVBORw0KGgoAAAANSUhEUg".to_vec();
    request
}

fn output_with_sensitive_content() -> ProviderOutput {
    ProviderOutput {
        text: "Tổng 1.250.000".to_owned(),
        structured: Some(json!({
            "supplier_name": "Công ty ABC",
            "bbox": [1, 2, 3, 4],
        })),
        usage: Some(Usage {
            prompt_tokens: 11,
            completion_tokens: 7,
            total_tokens: 18,
        }),
        model_id: "mock-v1".to_owned(),
        latency_ms: 42,
    }
}

#[test]
fn metadata_only_cloud_metadata_has_no_content() {
    let request = request_with_sensitive_content();
    let metadata = metadata_from_request(&request);
    let encoded = serde_json::to_string(&metadata).unwrap();

    assert!(!encoded.contains("Hóa đơn"));
    assert!(!encoded.contains("1.250.000"));
    assert!(!encoded.contains("iVBOR"));
    assert_eq!(metadata["request_id"], json!(request.request_id));
    assert!(metadata.get("content_sha256").is_some());
    assert_eq!(metadata["byte_size"], json!(request.image.bytes.len()));
    assert_eq!(metadata["mime"], json!("image/png"));
    assert_only_allowed_keys(&metadata, ALLOWED_METADATA_KEYS);
}

#[tokio::test]
async fn local_strict_rejects_a_remote_vlm_provider_kind() {
    use std::sync::Arc;
    use vision_assistant::adapters::outgoing::provider::mock::{MockOcr, MockProvider};
    use vision_assistant::application::pipeline::extraction::{ExtractionPipeline, TraceSink};
    use vision_assistant::application::pipeline::preprocess::Limits;
    use vision_assistant::domain::model::ProviderKind;

    struct Noop;
    impl TraceSink for Noop {
        fn record(&self, _event: &'static str) {}
    }

    // ProviderKind::Modal is an enum label for a remote deployment; the
    // pipeline must deny content in local-strict mode before calling the
    // provider, not merely rely on PolicyGate in isolation.
    let pipeline = ExtractionPipeline::new(
        ProviderKind::Modal,
        MockOcr,
        MockProvider::new(),
        Limits::default(),
        Arc::new(Noop),
    );

    let mut request = support::fixtures::small_image_question_request();
    request.privacy_mode = PrivacyMode::LocalStrict;
    let error = pipeline.run(request).await.expect_err("must be denied");
    let message = format!("{error}");
    assert!(message.contains("Modal"), "{message}");
    assert!(!message.contains("mock result"), "answer leaked: {message}");
    assert!(
        !message.contains("What is in this image?"),
        "prompt leaked: {message}"
    );
}

#[test]
fn only_consented_modes_allow_remote_content() {
    let gate = PolicyGate::new();
    assert!(!gate.cloud_content_allowed(PrivacyMode::LocalStrict));
    assert!(!gate.cloud_content_allowed(PrivacyMode::MetadataOnlyCloud));
    assert!(gate.cloud_content_allowed(PrivacyMode::CloudAssisted));
    assert!(gate.cloud_content_allowed(PrivacyMode::ExplicitConsent));
}

#[test]
fn provider_output_metadata_has_no_text_or_fields() {
    let output = output_with_sensitive_content();
    let metadata = metadata_from_output(&output);
    let encoded = serde_json::to_string(&metadata).unwrap();

    assert!(!encoded.contains("1.250.000"));
    assert!(!encoded.contains("Công ty ABC"));
    assert!(!encoded.contains("bbox"));
    assert_eq!(metadata["model"], json!("mock-v1"));
    assert_eq!(metadata["latency_ms"], json!(42));
    assert_eq!(metadata["prompt_tokens"], json!(11));
    assert_eq!(metadata["completion_tokens"], json!(7));
    assert_eq!(metadata["total_tokens"], json!(18));
    assert_only_allowed_keys(&metadata, ALLOWED_METADATA_KEYS);
}

#[test]
fn log_event_redacts_prompt_and_result() {
    let event = event(
        "ocr_done",
        json!({"prompt": "Hóa đơn ABC", "text": "Tổng 1.250.000"}),
    );
    let encoded = serde_json::to_string(&event).unwrap();

    assert!(!encoded.contains("Hóa đơn ABC"));
    assert!(!encoded.contains("1.250.000"));
}

#[test]
fn log_event_drops_nested_content_and_unknown_keys() {
    let event = event(
        "analyze_done",
        json!({
            "request_id": "req-1",
            "latency_ms": 64,
            "model": "mock-v1",
            "result": {"text": "Tổng 1.250.000", "bbox": [1, 2]},
            "bytes": [1, 2, 3],
            "filename": "hoa-don.pdf",
            "signed_url": "https://example.com/signed?token=abc",
        }),
    );
    let encoded = serde_json::to_string(&event).unwrap();

    assert!(!encoded.contains("Hóa đơn ABC"));
    assert!(!encoded.contains("1.250.000"));
    assert!(!encoded.contains("hoa-don.pdf"));
    assert!(!encoded.contains("example.com"));
    assert!(event.get("result").is_none());
    assert_eq!(event["event"], json!("analyze_done"));
    assert_eq!(event["request_id"], json!("req-1"));
    assert_eq!(event["latency_ms"], json!(64));
    assert_eq!(event["model"], json!("mock-v1"));
    assert_only_allowed_keys(
        &event,
        &[ALLOWED_METADATA_KEYS, ALLOWED_EVENT_KEYS].concat(),
    );
}

#[test]
fn log_event_drops_unknown_containers() {
    let event = event(
        "analyze_done",
        json!({
            "wrapper": {"status": "ok", "request_id": "req-1"},
            "context": [{"status": "ok"}],
            "status": "ok",
            "request_id": "req-1",
        }),
    );

    assert!(event.get("wrapper").is_none());
    assert!(event.get("context").is_none());
    assert_eq!(event["event"], json!("analyze_done"));
    assert_eq!(event["status"], json!("ok"));
    assert_eq!(event["request_id"], json!("req-1"));
    assert_only_allowed_keys(
        &event,
        &[ALLOWED_METADATA_KEYS, ALLOWED_EVENT_KEYS].concat(),
    );
}

#[test]
fn log_event_rejects_content_under_allowed_keys() {
    let event = event(
        "analyze_done",
        json!({
            "request_id": "Hóa đơn ABC",
            "status": "Tổng 1.250.000",
            "error_class": "hoa-don.pdf",
            "model": "/cache/models/hoa-don.png",
            "content_sha256": "Hóa đơn ABC",
            "trace_id": "https://example.com/signed?token=abc",
            "provider": "mock",
            "latency_ms": 12,
        }),
    );
    let encoded = serde_json::to_string(&event).unwrap();

    assert!(!encoded.contains("Hóa đơn"));
    assert!(!encoded.contains("1.250.000"));
    assert!(!encoded.contains("hoa-don"));
    assert!(!encoded.contains("cache"));
    assert!(!encoded.contains("example.com"));
    assert_eq!(event["event"], json!("analyze_done"));
    assert_eq!(event["provider"], json!("mock"));
    assert_eq!(event["latency_ms"], json!(12));
    assert_only_allowed_keys(
        &event,
        &[ALLOWED_METADATA_KEYS, ALLOWED_EVENT_KEYS].concat(),
    );
}

#[test]
fn metadata_from_request_rejects_content_request_id() {
    let mut request = request_with_sensitive_content();
    request.request_id = "Hóa đơn ABC.pdf".to_owned();
    let metadata = metadata_from_request(&request);
    let encoded = serde_json::to_string(&metadata).unwrap();

    assert!(!encoded.contains("Hóa đơn"));
    assert!(!encoded.contains(".pdf"));
    assert!(metadata.get("request_id").is_none());
    assert!(metadata.get("content_sha256").is_some());
    assert!(metadata.get("byte_size").is_some());
    assert_only_allowed_keys(&metadata, ALLOWED_METADATA_KEYS);
}

#[test]
fn provider_output_metadata_rejects_path_like_model_id() {
    let mut output = output_with_sensitive_content();
    output.model_id = "/cache/models/hoa-don.png".to_owned();
    let metadata = metadata_from_output(&output);
    let encoded = serde_json::to_string(&metadata).unwrap();

    assert!(!encoded.contains("hoa-don"));
    assert!(!encoded.contains("/cache"));
    assert!(!encoded.contains("models/"));
    assert!(metadata.get("model").is_none());
    assert_eq!(metadata["latency_ms"], json!(42));
    assert_only_allowed_keys(&metadata, ALLOWED_METADATA_KEYS);
}

/// A VLM double that reports a remote endpoint while a local provider kind is
/// configured. Locality must come from the endpoint, not the enum.
struct RemoteEndpointProvider {
    inner: vision_assistant::adapters::outgoing::provider::mock::MockProvider,
}

impl vision_assistant::domain::ports::VisionProvider for RemoteEndpointProvider {
    async fn analyze(
        &self,
        request: AnalyzeRequest,
    ) -> Result<ProviderOutput, vision_assistant::domain::ports::ProviderError> {
        self.inner.analyze(request).await
    }

    fn capabilities(&self) -> vision_assistant::domain::ports::Capabilities {
        self.inner.capabilities()
    }

    fn endpoint_is_local(&self) -> bool {
        false
    }
}

#[tokio::test]
async fn local_strict_rejects_a_local_provider_kind_pointed_at_a_remote_endpoint() {
    use std::sync::Arc;
    use vision_assistant::adapters::outgoing::provider::mock::{MockOcr, MockProvider};
    use vision_assistant::application::pipeline::extraction::{ExtractionPipeline, TraceSink};
    use vision_assistant::application::pipeline::preprocess::Limits;
    use vision_assistant::domain::model::ProviderKind;

    struct Noop;
    impl TraceSink for Noop {
        fn record(&self, _event: &'static str) {}
    }

    let pipeline = ExtractionPipeline::new(
        ProviderKind::Ollama,
        MockOcr,
        RemoteEndpointProvider {
            inner: MockProvider::new(),
        },
        Limits::default(),
        Arc::new(Noop),
    );

    let mut request = support::fixtures::small_image_question_request();
    request.privacy_mode = PrivacyMode::LocalStrict;
    let error = pipeline.run(request).await.expect_err("must be denied");
    let message = format!("{error}");
    assert!(message.contains("Ollama"), "{message}");
    assert!(!message.contains("mock result"), "answer leaked: {message}");
    assert!(
        !message.contains("What is in this image?"),
        "prompt leaked: {message}"
    );
}
