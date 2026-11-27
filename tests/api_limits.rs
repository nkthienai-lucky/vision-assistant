use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use tower::ServiceExt;
use vision_assistant::adapters::inbound::http::routes::router;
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
    };
    serde_json::to_vec(&request).expect("serialize request")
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
