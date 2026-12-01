use std::net::TcpListener as StdTcpListener;
use std::sync::{Arc, Mutex};

use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::response::IntoResponse;
use axum::routing::post;
use httpmock::prelude::*;
use serde_json::Value;
use tokio::net::TcpListener;
use vision_assistant::adapters::outgoing::provider::llama_cpp::{
    LlamaCppProvider, parse_models_capabilities, parse_props_capabilities,
};
use vision_assistant::domain::model::{
    AnalyzeRequest, GenerationOptions, ImageInput, PrivacyMode, VisionTask,
};
use vision_assistant::domain::ports::{ProviderError, VisionProvider};
use vision_assistant::domain::validator::{RECEIPT_SCHEMA_ID, schema_json};

const CHAT_RESPONSE: &str = r#"{
  "id": "chatcmpl-1",
  "object": "chat.completion",
  "model": "gemma",
  "choices": [{"index": 0, "message": {"role": "assistant", "content": "two people"}, "finish_reason": "stop"}],
  "usage": {"prompt_tokens": 10, "completion_tokens": 5, "total_tokens": 15}
}"#;

#[derive(Clone)]
struct AppState {
    body: Arc<Mutex<String>>,
    response: Arc<String>,
}

async fn chat_handler(State(state): State<AppState>, body: Bytes) -> impl IntoResponse {
    *state.body.lock().expect("body lock poisoned") = String::from_utf8_lossy(&body).into_owned();
    (
        [(axum::http::header::CONTENT_TYPE, "application/json")],
        state.response.as_str().to_owned(),
    )
}

/// Local OpenAI-compatible double; captures the raw request body for assertions.
struct MockOpenAiServer {
    url: String,
    body: Arc<Mutex<String>>,
    handle: tokio::task::JoinHandle<()>,
}

impl MockOpenAiServer {
    async fn start(response: &str) -> Self {
        let std_listener = StdTcpListener::bind("127.0.0.1:0").expect("bind local test port");
        std_listener.set_nonblocking(true).expect("set nonblocking");
        let listener = TcpListener::from_std(std_listener).expect("tokio listener");
        let url = format!("http://{}", listener.local_addr().expect("local address"));
        let body = Arc::new(Mutex::new(String::new()));
        let state = AppState {
            body: Arc::clone(&body),
            response: Arc::new(response.to_owned()),
        };
        let app = Router::new()
            .route("/v1/chat/completions", post(chat_handler))
            .with_state(state);
        let handle = tokio::spawn(async move {
            axum::serve(listener, app)
                .await
                .expect("test server failed");
        });
        Self { url, body, handle }
    }

    fn url(&self) -> String {
        self.url.clone()
    }

    fn last_body(&self) -> String {
        self.body.lock().expect("body lock poisoned").clone()
    }
}

impl Drop for MockOpenAiServer {
    fn drop(&mut self) {
        self.handle.abort();
    }
}

async fn mock_openai_compatible_server() -> MockOpenAiServer {
    MockOpenAiServer::start(CHAT_RESPONSE).await
}

async fn mock_status_server(status: u16) -> MockServer {
    let server = MockServer::start_async().await;
    server.mock(|when, then| {
        when.method(POST).path("/v1/chat/completions");
        then.status(status);
    });
    server
}

fn llama_provider(base_url: String) -> LlamaCppProvider {
    LlamaCppProvider::new(base_url, "gemma".to_owned(), reqwest::Client::new())
}

fn image_question_request() -> AnalyzeRequest {
    AnalyzeRequest {
        request_id: "req-llama-vqa".to_owned(),
        task: VisionTask::Vqa,
        privacy_mode: PrivacyMode::LocalStrict,
        image: ImageInput {
            bytes: vec![1, 2, 3],
            mime: "image/png".to_owned(),
        },
        prompt: "How many people?".to_owned(),
        schema_id: None,
        options: Default::default(),
        verify: false,
    }
}

fn extraction_request_with_schema(schema_id: &str) -> AnalyzeRequest {
    AnalyzeRequest {
        request_id: "req-llama-extract".to_owned(),
        task: VisionTask::DocumentExtraction,
        privacy_mode: PrivacyMode::LocalStrict,
        image: ImageInput {
            bytes: vec![4, 5, 6],
            mime: "image/png".to_owned(),
        },
        prompt: "Extract fields".to_owned(),
        schema_id: Some(schema_id.to_owned()),
        options: Default::default(),
        verify: false,
    }
}

#[tokio::test]
async fn llama_cpp_sends_image_url_data_uri() {
    let server = mock_openai_compatible_server().await;
    let out = llama_provider(server.url())
        .analyze(image_question_request())
        .await
        .unwrap();
    assert_eq!(out.text, "two people");
    let body = server.last_body();
    assert!(body.contains("data:image/png;base64,AQID"), "{body}");
    assert!(body.contains("\"type\":\"image_url\""), "{body}");
    assert!(body.contains("\"stream\":false"), "{body}");
}

#[test]
fn capabilities_report_vision_from_models_endpoint() {
    let caps = parse_models_capabilities(
        r#"{"data":[{"id":"gemma","architecture":{"input_modalities":["text","image"]}}]}"#,
    );
    assert!(caps.vision);
}

#[test]
fn capabilities_report_no_vision_for_text_only_models() {
    let caps = parse_models_capabilities(
        r#"{"data":[{"id":"gemma","architecture":{"input_modalities":["text"]}}]}"#,
    );
    assert!(!caps.vision);
}

#[test]
fn capabilities_report_vision_from_props_modalities() {
    let caps = parse_props_capabilities(
        r#"{"model_path":"gemma.gguf","modalities":{"text":true,"image":true,"audio":false}}"#,
    );
    assert!(caps.vision);
}

#[test]
fn capabilities_parse_is_forgiving_of_missing_fields() {
    assert!(!parse_models_capabilities("{}").vision);
    assert!(!parse_models_capabilities("not json").vision);
    assert!(!parse_props_capabilities("{}").vision);
    assert!(!parse_props_capabilities("not json").vision);
}

#[tokio::test]
async fn llama_cpp_extraction_uses_shared_json_schema_response_format() {
    let server = MockOpenAiServer::start(
        r#"{"choices":[{"index":0,"message":{"role":"assistant","content":"{}"}}]}"#,
    )
    .await;
    let schema = schema_json(RECEIPT_SCHEMA_ID).expect("receipt schema must be shared");
    let schema_value: Value = serde_json::from_str(schema).expect("shared schema must be JSON");
    let expected_schema = serde_json::to_string(&schema_value).expect("serialize schema");
    llama_provider(server.url())
        .analyze(extraction_request_with_schema(RECEIPT_SCHEMA_ID))
        .await
        .unwrap();
    let body = server.last_body();
    assert!(body.contains("\"response_format\""), "{body}");
    assert!(body.contains("\"type\":\"json_schema\""), "{body}");
    assert!(body.contains(&expected_schema), "{body}");
    assert!(
        !body.contains(schema),
        "schema must be emitted as parsed JSON"
    );
}

#[tokio::test]
async fn llama_cpp_parses_structured_output_usage_and_model() {
    let server = MockOpenAiServer::start(
        r#"{"choices":[{"index":0,"message":{"role":"assistant","content":"{\"total_amount\":10}"},"finish_reason":"stop"}],"usage":{"prompt_tokens":10,"completion_tokens":5,"total_tokens":15}}"#,
    )
    .await;
    let out = llama_provider(server.url())
        .analyze(extraction_request_with_schema("invoice_v1"))
        .await
        .unwrap();
    assert_eq!(
        out.structured,
        Some(serde_json::json!({"total_amount": 10}))
    );
    let usage = out.usage.expect("usage must be parsed");
    assert_eq!(usage.prompt_tokens, 10);
    assert_eq!(usage.completion_tokens, 5);
    assert_eq!(usage.total_tokens, 15);
    assert_eq!(out.model_id, "gemma");
    assert!(
        out.latency_ms < 5000,
        "unexpected latency: {}",
        out.latency_ms
    );
}

#[tokio::test]
async fn llama_cpp_request_includes_generation_options() {
    let server = mock_openai_compatible_server().await;
    let provider = llama_provider(server.url());
    let mut request = image_question_request();
    request.options = GenerationOptions {
        temperature: 0.3,
        max_tokens: 16,
        num_ctx: 2048,
        ..Default::default()
    };
    provider.analyze(request).await.unwrap();
    let body = server.last_body();
    assert!(body.contains("\"temperature\":0.3"), "{body}");
    assert!(body.contains("\"max_tokens\":16"), "{body}");
    assert!(body.contains("\"n_ctx\":2048"), "{body}");
    assert!(body.contains("\"model\":\"gemma\""), "{body}");
}

#[tokio::test]
async fn llama_cpp_auth_error_maps_to_config_error() {
    let server = mock_status_server(401).await;
    let error = llama_provider(server.base_url())
        .analyze(image_question_request())
        .await
        .unwrap_err();
    assert!(matches!(error, ProviderError::Config(_)), "{error:?}");
}

#[tokio::test]
async fn llama_cpp_rate_limit_maps_to_request_error() {
    let server = mock_status_server(429).await;
    let error = llama_provider(server.base_url())
        .analyze(image_question_request())
        .await
        .unwrap_err();
    assert!(matches!(error, ProviderError::Request(_)), "{error:?}");
}

#[tokio::test]
async fn llama_cpp_server_error_maps_to_internal_error() {
    let server = mock_status_server(500).await;
    let error = llama_provider(server.base_url())
        .analyze(image_question_request())
        .await
        .unwrap_err();
    assert!(matches!(error, ProviderError::Internal(_)), "{error:?}");
}

#[tokio::test]
async fn llama_cpp_invalid_response_json_maps_to_invalid_response() {
    let server = MockOpenAiServer::start("not json").await;
    let error = llama_provider(server.url())
        .analyze(image_question_request())
        .await
        .unwrap_err();
    assert!(
        matches!(error, ProviderError::InvalidResponse(_)),
        "{error:?}"
    );
}

#[tokio::test]
async fn llama_cpp_missing_choice_maps_to_invalid_response() {
    let server = MockOpenAiServer::start(r#"{"choices":[]}"#).await;
    let error = llama_provider(server.url())
        .analyze(image_question_request())
        .await
        .unwrap_err();
    assert!(
        matches!(error, ProviderError::InvalidResponse(_)),
        "{error:?}"
    );
}

#[tokio::test]
async fn llama_cpp_unknown_schema_id_is_rejected_without_http_call() {
    let error = llama_provider("http://127.0.0.1:1".to_owned())
        .analyze(extraction_request_with_schema("invoice_v2"))
        .await
        .unwrap_err();
    assert!(matches!(error, ProviderError::Unsupported(_)), "{error:?}");
}

#[test]
fn analyze_future_is_send() {
    fn assert_send<T: Send>(_: T) {}
    assert_send(llama_provider("http://127.0.0.1:1".to_owned()).analyze(image_question_request()));
}

#[test]
fn llama_cpp_reports_capabilities() {
    let capabilities = llama_provider("http://127.0.0.1:1".to_owned()).capabilities();
    assert!(capabilities.supports_structured_output);
    assert!(!capabilities.supports_streaming);
    assert_eq!(capabilities.max_image_bytes, 25 * 1024 * 1024);
}

#[tokio::test]
async fn llama_cpp_probe_capabilities_reads_models_and_props() {
    let server = MockServer::start_async().await;
    server.mock(|when, then| {
        when.method(GET).path("/v1/models");
        then.status(200)
            .header("content-type", "application/json")
            .body(
                r#"{"data":[{"id":"gemma","architecture":{"input_modalities":["text","image"]}}]}"#,
            );
    });
    server.mock(|when, then| {
        when.method(GET).path("/props");
        then.status(200)
            .header("content-type", "application/json")
            .body(r#"{"modalities":{"text":true,"image":true,"audio":false}}"#);
    });
    let provider = llama_provider(server.base_url());
    let probed = provider.probe_capabilities().await.unwrap();
    assert!(probed.vision);
    assert!(provider.capabilities().max_image_bytes > 0);
    provider.capabilities();
}

#[test]
fn structured_output_defaults_false_without_payload_signal() {
    assert!(!parse_models_capabilities("{}").structured_output);
    assert!(!parse_models_capabilities("not json").structured_output);
    assert!(!parse_models_capabilities(r#"{"data":[{"id":"gemma"}]}"#).structured_output);
    assert!(!parse_props_capabilities("{}").structured_output);
    assert!(!parse_props_capabilities("not json").structured_output);
    assert!(
        !parse_props_capabilities(r#"{"modalities":{"text":true,"image":true}}"#).structured_output
    );
}

#[test]
fn structured_output_is_derived_from_capability_payload() {
    let from_models =
        parse_models_capabilities(r#"{"data":[{"id":"gemma","supports_response_format":true}]}"#);
    assert!(from_models.structured_output);

    let from_props = parse_props_capabilities(
        r#"{"modalities":{"text":true},"supports_structured_output":true}"#,
    );
    assert!(from_props.structured_output);
}

#[tokio::test]
async fn probe_uses_props_when_models_endpoint_fails() {
    let server = MockServer::start_async().await;
    server.mock(|when, then| {
        when.method(GET).path("/v1/models");
        then.status(404);
    });
    server.mock(|when, then| {
        when.method(GET).path("/props");
        then.status(200)
            .header("content-type", "application/json")
            .body(
                r#"{"model_path":"gemma.gguf","modalities":{"text":true,"image":true},"supports_structured_output":true}"#,
            );
    });
    let probed = llama_provider(server.base_url())
        .probe_capabilities()
        .await
        .unwrap();
    assert!(probed.vision);
    assert!(probed.structured_output);
    assert_eq!(probed.model_ids, vec!["gemma.gguf"]);
}

#[tokio::test]
async fn probe_uses_models_when_props_endpoint_fails() {
    let server = MockServer::start_async().await;
    server.mock(|when, then| {
        when.method(GET).path("/v1/models");
        then.status(200)
            .header("content-type", "application/json")
            .body(
                r#"{"data":[{"id":"gemma","supports_response_format":true,"architecture":{"input_modalities":["text","image"]}}]}"#,
            );
    });
    server.mock(|when, then| {
        when.method(GET).path("/props");
        then.status(500);
    });
    let probed = llama_provider(server.base_url())
        .probe_capabilities()
        .await
        .unwrap();
    assert!(probed.vision);
    assert!(probed.structured_output);
    assert_eq!(probed.model_ids, vec!["gemma"]);
}

#[tokio::test]
async fn probe_keeps_unknown_structured_output_false_when_one_endpoint_fails() {
    let server = MockServer::start_async().await;
    server.mock(|when, then| {
        when.method(GET).path("/v1/models");
        then.status(404);
    });
    server.mock(|when, then| {
        when.method(GET).path("/props");
        then.status(200)
            .header("content-type", "application/json")
            .body(r#"{"modalities":{"text":true,"image":false}}"#);
    });
    let probed = llama_provider(server.base_url())
        .probe_capabilities()
        .await
        .unwrap();
    assert!(!probed.vision);
    assert!(!probed.structured_output);
}

#[tokio::test]
async fn probe_errors_only_when_both_endpoints_fail() {
    let server = MockServer::start_async().await;
    server.mock(|when, then| {
        when.method(GET).path("/v1/models");
        then.status(404);
    });
    server.mock(|when, then| {
        when.method(GET).path("/props");
        then.status(500);
    });
    let error = llama_provider(server.base_url())
        .probe_capabilities()
        .await
        .unwrap_err();
    assert!(
        matches!(
            error,
            ProviderError::Request(_) | ProviderError::Internal(_)
        ),
        "{error:?}"
    );
}

#[test]
fn locality_follows_the_configured_endpoint_for_llama_cpp() {
    use vision_assistant::domain::ports::VisionProvider;

    assert!(llama_provider("http://127.0.0.1:8081".to_owned()).endpoint_is_local());
    assert!(!llama_provider("https://llama.example.com".to_owned()).endpoint_is_local());
}
