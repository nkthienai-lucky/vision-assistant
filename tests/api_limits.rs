use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use tower::ServiceExt;
use vision_assistant::adapters::inbound::http::routes::{MAX_REQUEST_BODY_BYTES, router};
use vision_assistant::application::pipeline::preprocess::Limits;
use vision_assistant::domain::model::{AnalyzeRequest, ImageInput, PrivacyMode, VisionTask};

/// A real PNG larger than axum's 2 MB default body limit, encoded as the JSON
/// byte array the API contract uses.
fn large_request_body() -> Vec<u8> {
    let width = 900u32;
    let height = 900u32;
    let mut image = image::RgbImage::new(width, height);
    for (x, y, pixel) in image.enumerate_pixels_mut() {
        // Patterned noise resists PNG compression, keeping the payload large.
        *pixel = image::Rgb([
            ((x * 37 + y * 11) % 256) as u8,
            ((x * 7 + y * 53) % 256) as u8,
            ((x * 97 + y * 3) % 256) as u8,
        ]);
    }
    let mut bytes = Vec::new();
    image::DynamicImage::ImageRgb8(image)
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .expect("encode png");

    let request = AnalyzeRequest {
        request_id: "req-large-image".to_owned(),
        task: VisionTask::Vqa,
        privacy_mode: PrivacyMode::LocalStrict,
        image: ImageInput {
            bytes,
            mime: "image/png".to_owned(),
        },
        prompt: "What is in this image?".to_owned(),
        schema_id: None,
        options: Default::default(),
        verify: false,
    };
    serde_json::to_vec(&request).expect("serialize request")
}

#[test]
fn contract_limits_match_the_documented_wire_and_decoded_caps() {
    assert_eq!(MAX_REQUEST_BODY_BYTES, 128 * 1024 * 1024);
    assert_eq!(Limits::default().max_bytes, 25 * 1024 * 1024);
}

#[tokio::test]
async fn analyze_rejects_a_body_above_the_128_mib_limit() {
    // An oversized JSON array: no valid image is encoded, so the only
    // observation is the body-limit rejection before JSON parsing.
    let oversized = format!(
        r#"{{"bytes":[{}]}}"#,
        "0,".repeat(MAX_REQUEST_BODY_BYTES / 2)
    );

    let response = router()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/analyze")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(oversized))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::PAYLOAD_TOO_LARGE);
}

#[tokio::test]
async fn analyze_rejects_an_image_above_the_25_mib_decoded_cap() {
    let request = AnalyzeRequest {
        request_id: "req-over-cap".to_owned(),
        task: VisionTask::Vqa,
        privacy_mode: PrivacyMode::LocalStrict,
        image: ImageInput {
            bytes: vec![0; Limits::default().max_bytes + 1],
            mime: "image/png".to_owned(),
        },
        prompt: "What is in this image?".to_owned(),
        schema_id: None,
        options: Default::default(),
        verify: false,
    };
    let body = serde_json::to_vec(&request).expect("serialize request");
    assert!(
        body.len() < MAX_REQUEST_BODY_BYTES,
        "fixture must reach preflight"
    );

    let response = router()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/analyze")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::BAD_REQUEST);
    let body = axum::body::to_bytes(response.into_body(), 1 << 20)
        .await
        .unwrap();
    let text = String::from_utf8(body.to_vec()).unwrap();
    assert_eq!(text, r#"{"error":"invalid_request"}"#, "{text}");
}

#[tokio::test]
async fn analyze_accepts_a_phone_sized_image_body() {
    let body = large_request_body();
    assert!(
        body.len() > 2 * 1024 * 1024,
        "fixture must exceed axum's default limit, was {} bytes",
        body.len()
    );

    let response = router()
        .oneshot(
            Request::builder()
                .method("POST")
                .uri("/v1/analyze")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(body))
                .unwrap(),
        )
        .await
        .unwrap();

    assert_eq!(response.status(), StatusCode::OK);
}
