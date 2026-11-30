mod support;

use httpmock::prelude::*;
use serde_json::{Value, json};
use support::fixtures::document_request;
use vision_assistant::adapters::outgoing::provider::openai_compat::{
    JsonMode, OpenAiCompatConfig, OpenAiCompatProvider,
};
use vision_assistant::domain::model::AnalyzeRequest;
use vision_assistant::domain::ports::{ProviderError, VisionProvider};

const KEY: &str = "sk-test-secret-key";

fn extraction_request() -> AnalyzeRequest {
    let mut request = document_request();
    request.schema_id = Some("invoice_v1".to_owned());
    request
}

fn config(base_url: String) -> OpenAiCompatConfig {
    let mut config = OpenAiCompatConfig::new(base_url, "vision-model".to_owned());
    config.api_key = Some(KEY.to_owned());
    config.max_retries = 0;
    config
}

fn completion(content: &str, finish_reason: &str) -> String {
    json!({
        "choices": [{ "message": { "role": "assistant", "content": content }, "finish_reason": finish_reason }],
        "usage": { "prompt_tokens": 900, "completion_tokens": 120, "total_tokens": 1020 }
    })
    .to_string()
}

fn provider(config: OpenAiCompatConfig) -> OpenAiCompatProvider {
    OpenAiCompatProvider::new(config, reqwest::Client::new())
}

#[tokio::test]
async fn sends_image_schema_and_bearer_key_and_parses_the_answer() {
    let server = MockServer::start_async().await;
    let mock = server.mock(|when, then| {
        when.method(POST)
            .path("/v1/chat/completions")
            .header("authorization", format!("Bearer {KEY}"))
            .is_true(|request| {
                let body: Value = serde_json::from_slice(request.body_ref()).unwrap();
                let content = &body["messages"][0]["content"];
                body["model"] == "vision-model"
                    && body["max_tokens"] == 4096
                    && body["temperature"] == 0.0
                    && body.get("reasoning_effort").is_none()
                    && body["response_format"]["type"] == "json_schema"
                    && body["response_format"]["json_schema"]["schema"]["additionalProperties"]
                        == false
                    && content[0]["text"].as_str().unwrap().contains("Mã số thuế")
                    && content[1]["image_url"]["url"]
                        .as_str()
                        .unwrap()
                        .starts_with("data:image/png;base64,")
            });
        then.status(200)
            .header("content-type", "application/json")
            .body(completion(
                r#"{"document_type":"invoice_vn","total_amount":1250000}"#,
                "stop",
            ));
    });

    let output = provider(config(server.url("/v1")))
        .analyze(extraction_request())
        .await
        .unwrap();

    mock.assert();
    assert_eq!(output.structured.unwrap()["total_amount"], json!(1250000));
    assert_eq!(output.usage.unwrap().completion_tokens, 120);
    assert_eq!(output.model_id, "vision-model");
}

#[tokio::test]
async fn reasoning_effort_follows_the_pipeline_think_switch() {
    let server = MockServer::start_async().await;
    let fast = server.mock(|when, then| {
        when.method(POST)
            .body_includes(r#""reasoning_effort":"low""#);
        then.status(200).body(completion("{}", "stop"));
    });
    let deep = server.mock(|when, then| {
        when.method(POST)
            .body_includes(r#""reasoning_effort":"high""#);
        then.status(200).body(completion("{}", "stop"));
    });
    let mut config = config(server.url("/v1"));
    config.reasoning_fast = Some("low".to_owned());
    config.reasoning_deep = Some("high".to_owned());
    config.max_tokens_field = "max_completion_tokens".to_owned();
    config.temperature = None;
    let provider = provider(config);

    let mut request = extraction_request();
    request.options.think = Some(false);
    provider.analyze(request.clone()).await.unwrap();
    request.options.think = Some(true);
    provider.analyze(request).await.unwrap();

    fast.assert();
    deep.assert();
}

#[tokio::test]
async fn token_field_and_temperature_are_configurable() {
    let server = MockServer::start_async().await;
    let mock = server.mock(|when, then| {
        when.method(POST).is_true(|request| {
            let body: Value = serde_json::from_slice(request.body_ref()).unwrap();
            body["max_completion_tokens"] == 4096
                && body.get("max_tokens").is_none()
                && body.get("temperature").is_none()
        });
        then.status(200).body(completion("{}", "stop"));
    });
    let mut config = config(server.url("/v1"));
    config.max_tokens_field = "max_completion_tokens".to_owned();
    config.temperature = None;

    provider(config)
        .analyze(extraction_request())
        .await
        .unwrap();
    mock.assert();
}

#[tokio::test]
async fn a_length_stop_is_reported_as_truncated() {
    let server = MockServer::start_async().await;
    server.mock(|when, then| {
        when.method(POST);
        then.status(200)
            .body(completion(r#"{"document_type":"inv"#, "length"));
    });
    let error = provider(config(server.url("/v1")))
        .analyze(extraction_request())
        .await
        .unwrap_err();
    assert!(matches!(error, ProviderError::Truncated(_)), "{error:?}");
}

#[tokio::test]
async fn auth_failures_never_echo_the_key() {
    let server = MockServer::start_async().await;
    server.mock(|when, then| {
        when.method(POST);
        then.status(401)
            .body(r#"{"error":{"message":"Incorrect API key provided"}}"#);
    });
    let error = provider(config(server.url("/v1")))
        .analyze(extraction_request())
        .await
        .unwrap_err();
    assert!(matches!(error, ProviderError::Auth(_)), "{error:?}");
    assert!(!error.to_string().contains(KEY));
}

#[tokio::test]
async fn rate_limits_are_retried_then_reported() {
    let server = MockServer::start_async().await;
    let limited = server.mock(|when, then| {
        when.method(POST);
        then.status(429)
            .header("retry-after", "0")
            .body("slow down");
    });
    let mut config = config(server.url("/v1"));
    config.max_retries = 2;

    let error = provider(config)
        .analyze(extraction_request())
        .await
        .unwrap_err();

    assert!(matches!(error, ProviderError::RateLimited(_)), "{error:?}");
    limited.assert_calls(3);
}

#[tokio::test]
async fn client_errors_are_not_retried() {
    let server = MockServer::start_async().await;
    let bad = server.mock(|when, then| {
        when.method(POST);
        then.status(400).body("unsupported response_format");
    });
    let mut config = config(server.url("/v1"));
    config.max_retries = 2;

    let error = provider(config)
        .analyze(extraction_request())
        .await
        .unwrap_err();

    assert!(matches!(error, ProviderError::Request(_)), "{error:?}");
    bad.assert_calls(1);
}

#[tokio::test]
async fn without_enforced_json_a_fenced_answer_is_still_parsed() {
    let server = MockServer::start_async().await;
    let mock = server.mock(|when, then| {
        when.method(POST).is_true(|request| {
            !String::from_utf8_lossy(request.body_ref()).contains("response_format")
        });
        then.status(200)
            .body(completion("```json\n{\"total_amount\": 5}\n```", "stop"));
    });
    let mut config = config(server.url("/v1"));
    config.json_mode = JsonMode::Off;

    let output = provider(config)
        .analyze(extraction_request())
        .await
        .unwrap();

    mock.assert();
    assert_eq!(output.structured.unwrap()["total_amount"], json!(5));
}

#[test]
fn hosted_endpoints_are_remote_and_loopback_is_local() {
    let remote = provider(config("https://api.openai.com/v1".to_owned()));
    let local = provider(config("http://127.0.0.1:11434/v1".to_owned()));
    assert!(!remote.endpoint_is_local());
    assert!(local.endpoint_is_local());
}
