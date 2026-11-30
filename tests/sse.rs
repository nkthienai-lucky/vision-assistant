use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use tower::ServiceExt;
use vision_assistant::adapters::inbound::http::routes::router;
use vision_assistant::adapters::inbound::http::sse::{StreamEvent, parse_provider_chunk};

mod support;

fn analyze_body() -> String {
    serde_json::to_string(&support::fixtures::small_image_question_request()).unwrap()
}

#[test]
fn openai_delta_becomes_canonical_delta() {
    let events = parse_provider_chunk(r#"{"choices":[{"delta":{"content":"hello"}}]}"#);

    assert_eq!(events, vec![StreamEvent::delta("hello")]);
}

#[test]
fn finish_reason_becomes_completed() {
    let events = parse_provider_chunk(r#"{"choices":[{"delta":{},"finish_reason":"stop"}]}"#);

    assert_eq!(events, vec![StreamEvent::completed()]);
}

#[test]
fn done_sentinel_becomes_completed() {
    assert_eq!(
        parse_provider_chunk("[DONE]"),
        vec![StreamEvent::completed()]
    );
}

#[test]
fn usage_payload_becomes_usage() {
    let events = parse_provider_chunk(
        r#"{"usage":{"prompt_tokens":3,"completion_tokens":4,"total_tokens":7}}"#,
    );

    assert_eq!(events, vec![StreamEvent::usage(3, 4, 7)]);
}

#[test]
fn provider_error_becomes_error_class_only() {
    let events = parse_provider_chunk(
        r#"{"error":{"message":"private customer data","type":"invalid_request"}}"#,
    );

    assert_eq!(events, vec![StreamEvent::error("invalid_request")]);
    let rendered = serde_json::to_string(&events).unwrap();
    assert!(!rendered.contains("private customer data"), "{rendered}");
}

#[test]
fn provider_error_classes_are_allowlisted_to_canonical_codes() {
    for (payload, expected) in [
        (r#"{"error":{"type":"invalid_request"}}"#, "invalid_request"),
        (
            r#"{"error":{"code":"rate_limit_exceeded"}}"#,
            "rate_limit_exceeded",
        ),
        (r#"{"error":{"type":"server_error"}}"#, "server_error"),
        (
            r#"{"error":{"code":"context_length_exceeded"}}"#,
            "context_length_exceeded",
        ),
        // Arbitrary provider text must be replaced, not passed through.
        (
            r#"{"error":{"message":"Hóa đơn ABC","type":"PII: customer 123"}}"#,
            "provider_error",
        ),
        (r#"{"error":{"code":"msg"}}"#, "provider_error"),
        (r#"{"error":{"type":"error_😀"}}"#, "provider_error"),
    ] {
        assert_eq!(
            parse_provider_chunk(payload),
            vec![StreamEvent::error(expected)],
            "payload {payload}"
        );
    }
}

#[test]
fn unparseable_chunk_becomes_invalid_response_error() {
    assert_eq!(
        parse_provider_chunk("not json"),
        vec![StreamEvent::error("invalid_response")]
    );
}

#[tokio::test]
async fn stream_route_emits_started_delta_completed_in_order() {
    let response = router()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/analyze/stream")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(analyze_body()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    let content_type = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned();
    assert!(
        content_type.starts_with("text/event-stream"),
        "{content_type}"
    );

    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let text = String::from_utf8(body.to_vec()).unwrap();

    let started = text.find("event: started").expect("started event");
    let delta = text.find("event: delta").expect("delta event");
    let completed = text.find("event: completed").expect("completed event");
    assert!(started < delta && delta < completed, "{text}");
    // Stream clients need the same verdict as /v1/analyze: structured output,
    // needs_review and warnings, delivered before completion.
    let result = text.find("event: result").expect("result event");
    assert!(delta < result && result < completed, "{text}");
    assert!(text.contains("\"needs_review\""), "{text}");
    assert!(
        !text.contains("OCR text"),
        "OCR text leaked into stream: {text}"
    );
    assert!(
        !text.contains("What is in this image?"),
        "prompt leaked: {text}"
    );
    assert!(text.contains("mock result"), "expected mock answer: {text}");
}

#[tokio::test]
async fn stream_route_rejects_invalid_body() {
    let response = router()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/analyze/stream")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(r#"{"task":"unknown"}"#))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
}
