mod support;

use base64::Engine;
use support::fixtures::{
    document_request, small_image_question_request, small_png_b64, valid_png_fixture,
};
use vision_assistant::domain::model::VisionTask;

#[test]
fn valid_png_fixture_encodes_requested_dimensions() {
    let bytes = valid_png_fixture(12, 7);
    let image = image::load_from_memory(&bytes).expect("fixture must be decodable PNG");
    assert_eq!(image.width(), 12);
    assert_eq!(image.height(), 7);
}

#[test]
fn small_png_b64_decodes_to_a_valid_png() {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(small_png_b64())
        .expect("base64 fixture");
    let image = image::load_from_memory(&bytes).expect("decoded fixture must be PNG");
    assert_eq!(image.width(), 2);
    assert_eq!(image.height(), 2);
}

#[test]
fn request_fixtures_cover_vqa_and_document_tasks() {
    let vqa = small_image_question_request();
    assert_eq!(vqa.task, VisionTask::Vqa);
    assert_eq!(vqa.image.mime, "image/png");

    let document = document_request();
    assert_eq!(document.task, VisionTask::DocumentExtraction);

    let ocr = support::fixtures::test_request_with_ocr_text_in_prompt();
    assert_eq!(ocr.task, VisionTask::Ocr);
    assert!(ocr.prompt.contains("INVOICE"));
}
