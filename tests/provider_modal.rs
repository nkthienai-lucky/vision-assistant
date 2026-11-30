use std::net::TcpListener as StdTcpListener;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::{HeaderMap, StatusCode};
use axum::response::IntoResponse;
use axum::routing::post;
use serde_json::Value;
use tokio::net::TcpListener;
use vision_assistant::adapters::outgoing::provider::modal::ModalProvider;
use vision_assistant::domain::model::{AnalyzeRequest, ImageInput, PrivacyMode, VisionTask};
use vision_assistant::domain::ports::{ProviderError, VisionProvider};
use vision_assistant::domain::validator::{RECEIPT_SCHEMA_ID, schema_json};

#[derive(Clone)]
struct AppState {
    body: Arc<Mutex<String>>,
    headers: Arc<Mutex<HeaderMap>>,
    status: StatusCode,
    response: Arc<String>,
}

async fn analyze_handler(
    State(state): State<AppState>,
    headers: HeaderMap,
    body: Bytes,
) -> impl IntoResponse {
    *state.body.lock().expect("body lock poisoned") = String::from_utf8_lossy(&body).into_owned();
    *state.headers.lock().expect("header lock poisoned") = headers;
    (
        state.status,
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        state.response.as_str().to_owned(),
    )
}

struct MockModalServer {
    url: String,
    body: Arc<Mutex<String>>,
    headers: Arc<Mutex<HeaderMap>>,
    handle: tokio::task::JoinHandle<()>,
}

impl MockModalServer {
    async fn start(status: u16, response: &str) -> Self {
        let std_listener = StdTcpListener::bind("127.0.0.1:0").expect("bind local test port");
        std_listener.set_nonblocking(true).expect("set nonblocking");
        let listener = TcpListener::from_std(std_listener).expect("tokio listener");
        let url = format!("http://{}", listener.local_addr().expect("local address"));
        let body = Arc::new(Mutex::new(String::new()));
        let headers = Arc::new(Mutex::new(HeaderMap::new()));
        let state = AppState {
            body: Arc::clone(&body),
            headers: Arc::clone(&headers),
            status: StatusCode::from_u16(status).expect("valid status"),
            response: Arc::new(response.to_owned()),
        };
        let app = Router::new()
            .route("/analyze", post(analyze_handler))
            .with_state(state);
        let handle = tokio::spawn(async move {
            axum::serve(listener, app)
                .await
                .expect("test server failed");
        });
        Self {
            url,
            body,
            headers,
            handle,
        }
    }

    fn url(&self) -> String {
        self.url.clone()
    }

    fn last_body(&self) -> String {
        self.body.lock().expect("body lock poisoned").clone()
    }

    fn last_authorization(&self) -> String {
        self.headers
            .lock()
            .expect("header lock poisoned")
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned()
    }
}

impl Drop for MockModalServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

fn modal_provider(base_url: String) -> ModalProvider {
    ModalProvider::new(
        base_url,
        "demo-token".to_owned(),
        "test-model".to_owned(),
        reqwest::Client::new(),
    )
}

fn image_question_request() -> AnalyzeRequest {
    AnalyzeRequest {
        request_id: "req-modal-vqa".to_owned(),
        task: VisionTask::Vqa,
        privacy_mode: PrivacyMode::ExplicitConsent,
        image: ImageInput {
            bytes: vec![1, 2, 3],
            mime: "image/png".to_owned(),
        },
        prompt: "What is in this image?".to_owned(),
        schema_id: None,
        options: Default::default(),
        verify: false,
    }
}

#[tokio::test]
async fn modal_provider_sends_bearer_and_maps_401() {
    let server = MockModalServer::start(401, r#"{"detail":"unauthorized"}"#).await;
    let provider = modal_provider(server.url());
    let err = provider
        .analyze(image_question_request())
        .await
        .unwrap_err();

    assert!(matches!(err, ProviderError::Auth(_)), "{err:?}");
    assert_eq!(server.last_authorization(), "Bearer demo-token");
}

#[tokio::test]
async fn modal_provider_maps_429_to_rate_limited() {
    let server = MockModalServer::start(429, r#"{"detail":"slow down"}"#).await;
    let err = modal_provider(server.url())
        .analyze(image_question_request())
        .await
        .unwrap_err();

    assert!(matches!(err, ProviderError::RateLimited(_)), "{err:?}");
}

#[tokio::test]
async fn modal_provider_maps_5xx_to_remote() {
    let server = MockModalServer::start(503, r#"{"detail":"unavailable"}"#).await;
    let err = modal_provider(server.url())
        .analyze(image_question_request())
        .await
        .unwrap_err();

    assert!(matches!(err, ProviderError::Remote(_)), "{err:?}");
}

#[tokio::test]
async fn modal_provider_maps_request_and_parses_response() {
    let response = r#"{
      "text": "two people",
      "structured": {"count": 2},
      "model": "test-model",
      "latency_ms": 17
    }"#;
    let server = MockModalServer::start(200, response).await;
    let out = modal_provider(server.url())
        .analyze(image_question_request())
        .await
        .unwrap();

    assert_eq!(out.text, "two people");
    assert_eq!(out.structured, Some(serde_json::json!({"count": 2})));
    assert_eq!(out.model_id, "test-model");
    assert_eq!(out.latency_ms, 17);

    let body: Value = serde_json::from_str(&server.last_body()).expect("request body must be JSON");
    assert_eq!(body["image_base64"], "AQID");
    assert_eq!(body["task"], "vqa");
    assert_eq!(body["prompt"], "What is in this image?");
    assert_eq!(body["model"], "test-model");
    assert_eq!(body["request_id"], "req-modal-vqa");
}

#[tokio::test]
async fn modal_provider_uses_shared_schema_json() {
    let response = r#"{"text":"{}","structured":{},"model":"test-model","latency_ms":1}"#;
    let server = MockModalServer::start(200, response).await;
    let mut request = image_question_request();
    request.task = VisionTask::DocumentExtraction;
    request.schema_id = Some(RECEIPT_SCHEMA_ID.to_owned());

    modal_provider(server.url()).analyze(request).await.unwrap();

    let body: Value = serde_json::from_str(&server.last_body()).expect("request body must be JSON");
    let schema: Value =
        serde_json::from_str(schema_json(RECEIPT_SCHEMA_ID).expect("shared receipt schema"))
            .expect("shared receipt schema must be JSON");
    assert_eq!(body["schema"], schema);
}

#[tokio::test]
async fn modal_provider_rejects_unknown_schema_before_request() {
    let server = MockModalServer::start(200, "{}").await;
    let mut request = image_question_request();
    request.task = VisionTask::DocumentExtraction;
    request.schema_id = Some("unknown_v1".to_owned());

    let err = modal_provider(server.url())
        .analyze(request)
        .await
        .unwrap_err();

    assert!(matches!(err, ProviderError::Unsupported(_)), "{err:?}");
    assert!(server.last_body().is_empty());
}

#[tokio::test]
async fn modal_provider_invalid_response_maps_to_invalid_response() {
    let server = MockModalServer::start(200, "not json").await;
    let err = modal_provider(server.url())
        .analyze(image_question_request())
        .await
        .unwrap_err();

    assert!(matches!(err, ProviderError::InvalidResponse(_)), "{err:?}");
}

#[test]
fn modal_analyze_future_is_send() {
    fn assert_send<T: Send>(_: T) {}
    assert_send(modal_provider("http://127.0.0.1:1".to_owned()).analyze(image_question_request()));
}

#[test]
fn modal_provider_reports_capabilities() {
    let capabilities = modal_provider("http://127.0.0.1:1".to_owned()).capabilities();
    assert!(capabilities.supports_structured_output);
    assert!(!capabilities.supports_streaming);
    assert_eq!(capabilities.max_image_bytes, 25 * 1024 * 1024);
}
