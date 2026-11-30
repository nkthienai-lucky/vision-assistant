use httpmock::When;
use httpmock::prelude::*;
use vision_assistant::adapters::outgoing::provider::ollama::{
    OllamaConfig, OllamaProvider, normalize_keep_alive,
};
use vision_assistant::domain::model::{
    AnalyzeRequest, GenerationOptions, ImageInput, PrivacyMode, VisionTask,
};
use vision_assistant::domain::ports::{ProviderError, VisionProvider};
use vision_assistant::domain::validator::{RECEIPT_SCHEMA_ID, schema_json};

async fn mock_server_with_response<F>(body: &str, matcher: F) -> MockServer
where
    F: Fn(When) -> When,
{
    let server = MockServer::start_async().await;
    server.mock(|when, then| {
        matcher(when).method(POST).path("/api/chat");
        then.status(200)
            .header("content-type", "application/json")
            .body(body);
    });
    server
}

async fn mock_server_with_status(status: u16) -> MockServer {
    let server = MockServer::start_async().await;
    server.mock(|when, then| {
        when.method(POST).path("/api/chat");
        then.status(status);
    });
    server
}

fn ollama_provider(base_url: String) -> OllamaProvider {
    OllamaProvider::new(base_url, "gemma4:e4b".to_owned(), reqwest::Client::new())
}

fn small_image_question_request() -> AnalyzeRequest {
    AnalyzeRequest {
        request_id: "req-smoke".to_owned(),
        task: VisionTask::Vqa,
        privacy_mode: PrivacyMode::LocalStrict,
        image: ImageInput {
            bytes: vec![137, 80, 78, 71],
            mime: "image/png".to_owned(),
        },
        prompt: "What is in this image?".to_owned(),
        schema_id: None,
        options: Default::default(),
        verify: false,
    }
}

fn image_question_request() -> AnalyzeRequest {
    AnalyzeRequest {
        request_id: "req-ollama-vqa".to_owned(),
        task: VisionTask::Vqa,
        privacy_mode: PrivacyMode::LocalStrict,
        image: ImageInput {
            bytes: vec![1, 2, 3],
            mime: "image/png".to_owned(),
        },
        prompt: "Có bao nhiêu".to_owned(),
        schema_id: None,
        options: Default::default(),
        verify: false,
    }
}

fn document_extraction_request_with_schema() -> AnalyzeRequest {
    AnalyzeRequest {
        request_id: "req-ollama-extract".to_owned(),
        task: VisionTask::DocumentExtraction,
        privacy_mode: PrivacyMode::LocalStrict,
        image: ImageInput {
            bytes: vec![4, 5, 6],
            mime: "image/png".to_owned(),
        },
        prompt: "Extract fields".to_owned(),
        schema_id: Some("invoice_v1".to_owned()),
        options: Default::default(),
        verify: false,
    }
}

#[tokio::test]
async fn ollama_chat_request_has_image_before_text() {
    let server = mock_server_with_response(
        r#"{"message":{"content":"answer"},"done":true,"prompt_eval_count":10,"eval_count":5,"total_duration":1000000}"#,
        |when| {
            when
                .body_matches(r#"(?s)"images".*"Có bao nhiêu""#)
                .body_includes(r#""images":["#)
        },
    )
    .await;
    let provider = ollama_provider(server.base_url());
    let req = image_question_request();
    let out = provider.analyze(req).await.unwrap();
    assert_eq!(out.text, "answer");
}

#[tokio::test]
async fn ollama_extract_request_includes_format_schema() {
    let server = mock_server_with_response(r#"{"message":{"content":"{}"},"done":true}"#, |when| {
        when.body_includes(r#""format""#)
    })
    .await;
    let provider = ollama_provider(server.base_url());
    let out = provider
        .analyze(document_extraction_request_with_schema())
        .await
        .unwrap();
    assert_eq!(out.structured, Some(serde_json::json!({})));
}

#[tokio::test]
async fn ollama_format_uses_shared_schema_source() {
    // The grammar is derived from the shared schema (same title and keys),
    // tightened so every key is present; it is not a second hand-written copy.
    let schema = schema_json(RECEIPT_SCHEMA_ID).expect("receipt schema must be shared");
    let schema_value: serde_json::Value = serde_json::from_str(schema).unwrap();
    let mut expected_keys: Vec<String> = schema_value["properties"]
        .as_object()
        .unwrap()
        .keys()
        .cloned()
        .collect();
    expected_keys.sort();
    let server = MockServer::start_async().await;
    let mock = server.mock(move |when, then| {
        let expected_keys = expected_keys.clone();
        when.method(POST).path("/api/chat").is_true(move |request| {
            let body: serde_json::Value = serde_json::from_slice(request.body_ref()).unwrap();
            let format = &body["format"];
            let mut keys: Vec<String> = format["properties"]
                .as_object()
                .unwrap()
                .keys()
                .cloned()
                .collect();
            keys.sort();
            format["title"] == serde_json::json!("receipt_v1") && keys == expected_keys
        });
        then.status(200)
            .body(r#"{"message":{"content":"{}"},"done":true}"#);
    });
    let provider = ollama_provider(server.base_url());
    let mut request = document_extraction_request_with_schema();
    request.schema_id = Some(RECEIPT_SCHEMA_ID.to_owned());
    provider.analyze(request).await.unwrap();
    mock.assert();
}

#[tokio::test]
async fn ollama_parses_usage_and_latency() {
    let server = mock_server_with_response(
        r#"{"message":{"content":"answer"},"done":true,"prompt_eval_count":10,"eval_count":5,"total_duration":1000000}"#,
        |when| when,
    )
    .await;
    let provider = ollama_provider(server.base_url());
    let out = provider.analyze(image_question_request()).await.unwrap();
    let usage = out.usage.expect("usage must be parsed");
    assert_eq!(usage.prompt_tokens, 10);
    assert_eq!(usage.completion_tokens, 5);
    assert_eq!(usage.total_tokens, 15);
    assert_eq!(out.latency_ms, 1);
    assert_eq!(out.model_id, "gemma4:e4b");
}

#[tokio::test]
async fn ollama_request_uses_configured_generation_options() {
    let server =
        mock_server_with_response(r#"{"message":{"content":"answer"},"done":true}"#, |when| {
            when.body_includes(r#""num_ctx":4096"#)
                .body_includes(r#""temperature":0.3"#)
                .body_includes(r#""num_predict":16"#)
                .body_includes(r#""keep_alive":"5m""#)
                .body_includes(r#""stream":false"#)
        })
        .await;
    let config = OllamaConfig {
        num_ctx: 4096,
        max_tokens: 16,
        temperature: 0.3,
        keep_alive: "5m".to_owned(),
        think: None,
    };
    let provider = OllamaProvider::with_config(
        server.base_url(),
        "gemma4:e4b".to_owned(),
        reqwest::Client::new(),
        config,
    );
    provider.analyze(image_question_request()).await.unwrap();
}

#[tokio::test]
async fn ollama_request_options_override_config_and_keep_unset_defaults() {
    let server =
        mock_server_with_response(r#"{"message":{"content":"answer"},"done":true}"#, |when| {
            when.body_includes(r#""num_ctx":2048"#)
                .body_includes(r#""temperature":0.9"#)
                .body_includes(r#""num_predict":16"#)
                .body_includes(r#""keep_alive":"5m""#)
        })
        .await;
    let config = OllamaConfig {
        num_ctx: 4096,
        max_tokens: 16,
        temperature: 0.3,
        keep_alive: "5m".to_owned(),
        think: None,
    };
    let provider = OllamaProvider::with_config(
        server.base_url(),
        "gemma4:e4b".to_owned(),
        reqwest::Client::new(),
        config,
    );
    let mut request = image_question_request();
    request.options = GenerationOptions {
        num_ctx: 2048,
        temperature: 0.9,
        ..Default::default()
    };
    provider.analyze(request).await.unwrap();
}

#[tokio::test]
async fn ollama_auth_error_maps_to_config_error() {
    let server = mock_server_with_status(401).await;
    let provider = ollama_provider(server.base_url());
    let error = provider
        .analyze(image_question_request())
        .await
        .unwrap_err();
    assert!(matches!(error, ProviderError::Config(_)));
}

#[tokio::test]
async fn ollama_rate_limit_maps_to_request_error() {
    let server = mock_server_with_status(429).await;
    let provider = ollama_provider(server.base_url());
    let error = provider
        .analyze(image_question_request())
        .await
        .unwrap_err();
    assert!(matches!(error, ProviderError::Request(_)));
}

#[tokio::test]
async fn ollama_server_error_maps_to_internal_error() {
    let server = mock_server_with_status(500).await;
    let provider = ollama_provider(server.base_url());
    let error = provider
        .analyze(image_question_request())
        .await
        .unwrap_err();
    assert!(matches!(error, ProviderError::Internal(_)));
}

#[tokio::test]
async fn ollama_invalid_response_json_maps_to_invalid_response() {
    let server = mock_server_with_response("not json", |when| when).await;
    let provider = ollama_provider(server.base_url());
    let error = provider
        .analyze(image_question_request())
        .await
        .unwrap_err();
    assert!(matches!(error, ProviderError::InvalidResponse(_)));
}

#[tokio::test]
async fn ollama_unknown_schema_id_is_rejected() {
    let server =
        mock_server_with_response(r#"{"message":{"content":"{}"},"done":true}"#, |when| when).await;
    let provider = ollama_provider(server.base_url());
    let mut request = document_extraction_request_with_schema();
    request.schema_id = Some("invoice_v2".to_owned());
    let error = provider.analyze(request).await.unwrap_err();
    assert!(matches!(error, ProviderError::Unsupported(_)));
}

#[test]
fn analyze_future_is_send() {
    fn assert_send<T: Send>(_: T) {}
    assert_send(
        ollama_provider("http://127.0.0.1:1".to_owned()).analyze(small_image_question_request()),
    );
}

#[test]
fn ollama_reports_capabilities() {
    let capabilities = ollama_provider("http://127.0.0.1:1".to_owned()).capabilities();
    assert!(capabilities.supports_structured_output);
    assert!(!capabilities.supports_streaming);
    assert_eq!(capabilities.max_image_bytes, 25 * 1024 * 1024);
}

#[tokio::test]
#[ignore = "requires local Ollama"]
async fn ollama_gemma4_smoke() {
    let provider = OllamaProvider::new(
        "http://127.0.0.1:11434".to_owned(),
        "gemma4:e4b".to_owned(),
        reqwest::Client::new(),
    );
    let out = provider
        .analyze(small_image_question_request())
        .await
        .unwrap();
    assert!(!out.text.trim().is_empty());
}

#[test]
fn locality_follows_the_configured_endpoint_not_the_provider_kind() {
    use vision_assistant::domain::ports::VisionProvider;

    assert!(ollama_provider("http://127.0.0.1:11434".to_owned()).endpoint_is_local());
    assert!(ollama_provider("http://localhost:11434".to_owned()).endpoint_is_local());
    assert!(!ollama_provider("https://ollama.example.com".to_owned()).endpoint_is_local());
}

#[tokio::test]
async fn ollama_output_cut_at_the_token_limit_is_reported_as_truncated() {
    // Thinking models spend part of num_predict before the JSON; the content
    // is cut mid-object and Ollama reports done_reason "length".
    let server = mock_server_with_response(
        r#"{"message":{"content":"{\"document_type\":\"invoice_vn\",\"supplier"},"done":true,"done_reason":"length","eval_count":1024}"#,
        |when| when.body_includes(r#""format""#),
    )
    .await;
    let provider = ollama_provider(server.base_url());
    let error = provider
        .analyze(document_extraction_request_with_schema())
        .await
        .unwrap_err();
    assert!(matches!(error, ProviderError::Truncated(_)), "{error:?}");
}

#[tokio::test]
async fn default_options_leave_room_for_thinking_models() {
    // The UI sends no options. Thinking models used up to 3436 tokens on a
    // receipt, so the default budget must not cut the JSON answer.
    let server = mock_server_with_response(r#"{"message":{"content":"{}"},"done":true}"#, |when| {
        when.body_includes(r#""num_predict":5120"#)
            .body_includes(r#""num_ctx":8192"#)
    })
    .await;
    let provider = ollama_provider(server.base_url());
    let mut request = document_extraction_request_with_schema();
    request.options = Default::default();
    provider.analyze(request).await.unwrap();
}

#[tokio::test]
async fn a_request_that_outlives_the_client_timeout_is_a_timeout() {
    let server = MockServer::start_async().await;
    server.mock(|when, then| {
        when.method(POST).path("/api/chat");
        then.status(200)
            .delay(std::time::Duration::from_millis(500))
            .body(r#"{"message":{"content":"{}"},"done":true}"#);
    });
    let client = reqwest::Client::builder()
        .timeout(std::time::Duration::from_millis(100))
        .build()
        .unwrap();
    let provider = OllamaProvider::new(server.base_url(), "gemma4:e4b".to_owned(), client);
    let error = provider
        .analyze(document_extraction_request_with_schema())
        .await
        .unwrap_err();
    assert!(matches!(error, ProviderError::Timeout(_)), "{error:?}");
}

#[tokio::test]
async fn structured_format_pins_every_schema_key() {
    // With optional keys and additionalProperties the model invented
    // "invoice_no_" and "subtotal_", so the validator saw no invoice number.
    let server = MockServer::start_async().await;
    let mock = server.mock(|when, then| {
        when.method(POST).path("/api/chat").is_true(|request| {
            let body: serde_json::Value = serde_json::from_slice(request.body_ref()).unwrap();
            let format = &body["format"];
            let required: Vec<&str> = format["required"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap())
                .collect();
            format["additionalProperties"] == serde_json::json!(false)
                && required.contains(&"invoice_no")
                && required.contains(&"tax_id")
                && required.contains(&"supplier_name")
                && format["properties"]["supplier_name"]["type"]
                    .as_array()
                    .is_some_and(|types| types.contains(&serde_json::json!("null")))
        });
        then.status(200)
            .body(r#"{"message":{"content":"{}"},"done":true}"#);
    });
    let provider = ollama_provider(server.base_url());
    let mut request = document_extraction_request_with_schema();
    request.schema_id = Some("invoice_v1".to_owned());
    provider.analyze(request).await.unwrap();
    mock.assert();
}

#[tokio::test]
async fn ollama_request_sends_think_switch_when_configured() {
    let server =
        mock_server_with_response(r#"{"message":{"content":"answer"},"done":true}"#, |when| {
            when.body_includes(r#""think":false"#)
        })
        .await;
    let config = OllamaConfig {
        think: Some(false),
        ..OllamaConfig::default()
    };
    let provider = OllamaProvider::with_config(
        server.base_url(),
        "gemma4:e4b".to_owned(),
        reqwest::Client::new(),
        config,
    );
    provider.analyze(image_question_request()).await.unwrap();
}

#[tokio::test]
async fn ollama_request_omits_think_by_default() {
    let server =
        mock_server_with_response(r#"{"message":{"content":"answer"},"done":true}"#, |when| {
            when.is_true(|request| {
                !String::from_utf8_lossy(request.body_ref()).contains("\"think\"")
            })
        })
        .await;
    let provider = OllamaProvider::new(
        server.base_url(),
        "gemma4:e4b".to_owned(),
        reqwest::Client::new(),
    );
    provider.analyze(image_question_request()).await.unwrap();
}

#[test]
fn bare_number_keep_alive_gets_a_seconds_unit() {
    // Ollama rejects the string "-1" with HTTP 400 (seen on the Modal demo).
    assert_eq!(normalize_keep_alive("-1"), "-1s");
    assert_eq!(normalize_keep_alive("300"), "300s");
    assert_eq!(normalize_keep_alive("30m"), "30m");
    assert_eq!(normalize_keep_alive(" -1m "), "-1m");
}
