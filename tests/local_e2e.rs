mod support;

use std::future::Future;
use std::sync::Arc;

use axum::{
    Router,
    body::Body,
    http::{Request, StatusCode},
    response::Response,
};
use serde_json::{Value, json};
use tower::ServiceExt;
use vision_assistant::adapters::inbound::http::routes::{AppState, router_with_state};
use vision_assistant::application::gpu_scheduler::{GpuProbe, GpuScheduler};
use vision_assistant::application::pipeline::extraction::{ExtractionPipeline, TraceSink};
use vision_assistant::application::pipeline::preprocess::Limits;
use vision_assistant::domain::model::{
    AnalyzeRequest, AnalyzeResponse, ImageInput, PrivacyMode, ProviderKind, VisionTask,
};
use vision_assistant::domain::ports::{
    Capabilities, OcrRecognizer, OcrResult, ProviderError, ProviderOutput, Usage, VisionProvider,
};

struct LocalOcr;

impl OcrRecognizer for LocalOcr {
    fn recognize(
        &self,
        _image: &[u8],
    ) -> impl Future<Output = Result<OcrResult, ProviderError>> + Send {
        std::future::ready(Ok(OcrResult {
            text: "INVOICE 123, Total: 42".to_owned(),
            regions: Vec::new(),
            model_id: "local-ocr".to_owned(),
            latency_ms: 1,
        }))
    }

    fn endpoint_is_local(&self) -> bool {
        true
    }
}

#[derive(Clone)]
struct StructuredMockProvider;

impl VisionProvider for StructuredMockProvider {
    fn analyze(
        &self,
        _request: AnalyzeRequest,
    ) -> impl Future<Output = Result<ProviderOutput, ProviderError>> + Send {
        std::future::ready(Ok(ProviderOutput {
            text: "mock result".to_owned(),
            structured: Some(json!({
                "document_type": "invoice_vn",
                "supplier_name": "Mock Supplier",
                "issue_date": "2026-11-20",
                "total_amount": 42,
                "currency": "VND",
            })),
            usage: Some(Usage::default()),
            model_id: "mock-v1".to_owned(),
            latency_ms: 2,
        }))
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

struct IgnoreTrace;

impl TraceSink for IgnoreTrace {
    fn record(&self, _event: &'static str) {}
}

struct LowVramProbe;

impl GpuProbe for LowVramProbe {
    fn free_vram_mib(&self) -> u64 {
        2047
    }
}

fn app_with(scheduler: GpuScheduler) -> Router {
    let pipeline = ExtractionPipeline::new(
        ProviderKind::Mock,
        LocalOcr,
        StructuredMockProvider,
        Limits::default(),
        Arc::new(IgnoreTrace),
    );
    router_with_state(AppState::new(pipeline, scheduler))
}

fn app_with_mock_provider() -> Router {
    app_with(GpuScheduler::new(1))
}

fn valid_request() -> Value {
    serde_json::to_value(AnalyzeRequest {
        request_id: "req-e2e".to_owned(),
        task: VisionTask::DocumentExtraction,
        privacy_mode: PrivacyMode::LocalStrict,
        image: ImageInput {
            bytes: support::fixtures::valid_png_fixture(8, 8),
            mime: "image/png".to_owned(),
        },
        prompt: "Extract all text from this document.".to_owned(),
        schema_id: Some("invoice_v1".to_owned()),
        options: Default::default(),
        verify: false,
    })
    .expect("request fixture must serialize")
}

async fn post_json(app: Router, path: &str, body: Value) -> Response {
    app.oneshot(
        Request::builder()
            .method("POST")
            .uri(path)
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .expect("request must build"),
    )
    .await
    .expect("router must answer")
}

async fn json_body(response: Response) -> Value {
    let bytes = axum::body::to_bytes(response.into_body(), 1024 * 1024)
        .await
        .expect("body must be readable");
    serde_json::from_slice(&bytes).expect("body must be JSON")
}

#[tokio::test]
async fn analyze_endpoint_returns_validated_response() {
    let response = post_json(app_with_mock_provider(), "/v1/analyze", valid_request()).await;

    assert_eq!(response.status(), StatusCode::OK);
    let body = json_body(response).await;
    assert_eq!(body["provider"], "mock");
    assert_eq!(body["structured"]["document_type"], "invoice_vn");
    let parsed: AnalyzeResponse = serde_json::from_value(body).expect("must decode response");
    assert_eq!(parsed.request_id, "req-e2e");
    assert_eq!(parsed.provider, ProviderKind::Mock);
}

#[tokio::test]
async fn analyze_returns_structured_503_when_gpu_is_saturated() {
    let response = post_json(
        app_with(GpuScheduler::new(0)),
        "/v1/analyze",
        valid_request(),
    )
    .await;

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = json_body(response).await;
    assert_eq!(body, json!({"error": "gpu_saturated", "retry_after": 5}));
}

#[tokio::test]
async fn analyze_returns_structured_503_when_vram_is_low() {
    let scheduler = GpuScheduler::with_probe(1, Arc::new(LowVramProbe));
    let response = post_json(app_with(scheduler), "/v1/analyze", valid_request()).await;

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = json_body(response).await;
    assert_eq!(
        body,
        json!({
            "error": "gpu_preflight",
            "retry_after": 5,
            "free_vram_mib": 2047,
            "required_vram_mib": 2048,
        })
    );
}

#[tokio::test]
async fn preflight_503_payload_is_a_stable_client_contract() {
    // Field names are documented on ApiError in routes.rs; clients may depend on them.
    let scheduler = GpuScheduler::with_probe(1, Arc::new(LowVramProbe));
    let response = post_json(app_with(scheduler), "/v1/analyze", valid_request()).await;

    assert_eq!(response.status(), StatusCode::SERVICE_UNAVAILABLE);
    let body = json_body(response).await;
    assert_eq!(
        body,
        json!({
            "error": "gpu_preflight",
            "retry_after": 5,
            "free_vram_mib": 2047,
            "required_vram_mib": 2048,
        })
    );
    let fields = body.as_object().expect("preflight body must be an object");
    assert_eq!(fields.len(), 4);
    assert!(body["retry_after"].is_u64());
    assert!(body["free_vram_mib"].is_u64());
    assert!(body["required_vram_mib"].is_u64());
}
