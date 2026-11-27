use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use tower::ServiceExt;
use vision_assistant::adapters::inbound::http::routes::router_with_token;

mod support;

fn body() -> Vec<u8> {
    serde_json::to_vec(&support::fixtures::small_image_question_request()).unwrap()
}

fn with_token(authorization: Option<&str>) -> Request<Body> {
    let mut builder = Request::builder()
        .method("POST")
        .uri("/v1/analyze")
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(value) = authorization {
        builder = builder.header(header::AUTHORIZATION, value);
    }
    builder.body(Body::from(body())).unwrap()
}

#[tokio::test]
async fn configured_token_is_required_on_every_request() {
    let app = router_with_token("secret-token".to_owned());

    let missing = app.clone().oneshot(with_token(None)).await.unwrap();
    assert_eq!(missing.status(), StatusCode::UNAUTHORIZED);

    let wrong = app
        .clone()
        .oneshot(with_token(Some("Bearer wrong-token")))
        .await
        .unwrap();
    assert_eq!(wrong.status(), StatusCode::UNAUTHORIZED);

    let correct = app
        .oneshot(with_token(Some("Bearer secret-token")))
        .await
        .unwrap();
    assert_eq!(correct.status(), StatusCode::OK);
}

#[tokio::test]
async fn equal_length_wrong_token_is_rejected_in_constant_time_path() {
    let app = router_with_token("secret-token".to_owned());
    let response = app
        .oneshot(with_token(Some("Bearer secret-tokeN")))
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::UNAUTHORIZED);
}

#[tokio::test]
async fn health_stays_public_with_a_token_configured() {
    let app = router_with_token("secret-token".to_owned());
    let response = app
        .oneshot(
            Request::builder()
                .uri("/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
}
