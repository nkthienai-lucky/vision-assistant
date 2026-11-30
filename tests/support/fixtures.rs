use vision_assistant::domain::model::{AnalyzeRequest, ImageInput, PrivacyMode, VisionTask};

pub fn valid_png_fixture(width: u32, height: u32) -> Vec<u8> {
    let image = image::DynamicImage::ImageRgb8(image::RgbImage::new(width, height));
    let mut bytes = Vec::new();
    image
        .write_to(
            &mut std::io::Cursor::new(&mut bytes),
            image::ImageFormat::Png,
        )
        .expect("fixture must encode as PNG");
    bytes
}

pub fn small_image_question_request() -> AnalyzeRequest {
    AnalyzeRequest {
        request_id: "req-small-image".to_owned(),
        task: VisionTask::Vqa,
        privacy_mode: PrivacyMode::LocalStrict,
        image: ImageInput {
            bytes: valid_png_fixture(8, 8),
            mime: "image/png".to_owned(),
        },
        prompt: "What is in this image?".to_owned(),
        schema_id: None,
        options: Default::default(),
        verify: false,
    }
}

pub fn document_request() -> AnalyzeRequest {
    AnalyzeRequest {
        request_id: "req-document".to_owned(),
        task: VisionTask::DocumentExtraction,
        privacy_mode: PrivacyMode::LocalStrict,
        image: ImageInput {
            bytes: valid_png_fixture(16, 16),
            mime: "image/png".to_owned(),
        },
        prompt: "Extract all text from this document.".to_owned(),
        schema_id: None,
        options: Default::default(),
        verify: false,
    }
}

pub fn test_request_with_ocr_text_in_prompt() -> AnalyzeRequest {
    AnalyzeRequest {
        request_id: "req-ocr-text".to_owned(),
        task: VisionTask::Ocr,
        privacy_mode: PrivacyMode::LocalStrict,
        image: ImageInput {
            bytes: valid_png_fixture(16, 16),
            mime: "image/png".to_owned(),
        },
        prompt: "Transcribe the INVOICE text: INVOICE 123, Total: 42.".to_owned(),
        schema_id: None,
        options: Default::default(),
        verify: false,
    }
}

pub fn small_png_b64() -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(valid_png_fixture(2, 2))
}
