use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use tower::ServiceExt;
use vision_assistant::adapters::inbound::http::routes::router;

mod support;

fn analyze_body() -> Vec<u8> {
    serde_json::to_vec(&support::fixtures::small_image_question_request()).unwrap()
}

async fn post_analyze(trace_id: &str) -> axum::response::Response {
    router()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/analyze")
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-trace-id", trace_id)
                .body(Body::from(analyze_body()))
                .unwrap(),
        )
        .await
        .unwrap()
}

fn echoed(response: &axum::response::Response) -> String {
    response
        .headers()
        .get("x-trace-id")
        .and_then(|value| value.to_str().ok())
        .unwrap_or_default()
        .to_owned()
}

#[tokio::test]
async fn analyze_response_echoes_trace_id() {
    let response = post_analyze("trace-123").await;

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(echoed(&response), "trace-123");
}

#[tokio::test]
async fn analyze_generates_a_trace_id_when_absent() {
    let response = router()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/analyze")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(analyze_body()))
                .unwrap(),
        )
        .await
        .unwrap();

    let trace_id = echoed(&response);
    assert!(
        uuid::Uuid::parse_str(&trace_id).is_ok(),
        "expected a generated uuid, got {trace_id:?}"
    );
}

#[tokio::test]
async fn analyze_replaces_unsafe_trace_ids() {
    for unsafe_id in [
        "../etc/passwd",
        "trace id with spaces",
        "trace/../id",
        &"a".repeat(129),
    ] {
        let response = post_analyze(unsafe_id).await;
        let trace_id = echoed(&response);

        assert_ne!(trace_id, unsafe_id);
        assert!(uuid::Uuid::parse_str(&trace_id).is_ok(), "{trace_id:?}");
    }
}

#[tokio::test]
async fn stream_response_echoes_trace_id() {
    let response = router()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/analyze/stream")
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-trace-id", "trace-stream-1")
                .body(Body::from(analyze_body()))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
    assert_eq!(echoed(&response), "trace-stream-1");
}
