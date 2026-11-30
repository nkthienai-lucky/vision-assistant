use vision_assistant::domain::model::AnalyzeRequest;

#[test]
fn deserialize_analyze_request_rejects_unknown_task() {
    let body = r#"{
      "request_id":"req-1","task":"unknown","privacy_mode":"local_strict",
      "image":{"bytes":[1,2],"mime":"image/png"},"prompt":"hi","options":{}
    }"#;
    let parsed = serde_json::from_str::<AnalyzeRequest>(body);
    assert!(parsed.is_err());
}

#[test]
fn deserialize_analyze_request_applies_generation_defaults() {
    let body = r#"{
      "request_id":"req-1","task":"caption","privacy_mode":"local_strict",
      "image":{"bytes":[1,2],"mime":"image/png"},"prompt":"hi"
    }"#;
    let request = serde_json::from_str::<AnalyzeRequest>(body).expect("valid request");
    assert_eq!(request.options.temperature, 0.0);
    assert_eq!(request.options.max_tokens, 5120);
    assert_eq!(request.options.num_ctx, 8192);
    assert_eq!(request.schema_id, None);
}

#[test]
fn deserialize_empty_options_uses_contract_defaults() {
    let body = r#"{
      "request_id":"req-1","task":"caption","privacy_mode":"local_strict",
      "image":{"bytes":[1,2],"mime":"image/png"},"prompt":"hi","options":{}
    }"#;
    let request = serde_json::from_str::<AnalyzeRequest>(body).expect("valid request");
    assert_eq!(request.options.temperature, 0.0);
    assert_eq!(request.options.max_tokens, 5120);
    assert_eq!(request.options.num_ctx, 8192);
}

#[test]
fn deserialize_partial_options_preserves_overrides_and_defaults() {
    let body = r#"{
      "request_id":"req-2","task":"vqa","privacy_mode":"local_strict",
      "image":{"bytes":[1,2],"mime":"image/png"},"prompt":"hi",
      "options":{"temperature":0.7,"max_tokens":128}
    }"#;
    let request = serde_json::from_str::<AnalyzeRequest>(body).expect("valid request");
    assert_eq!(request.options.temperature, 0.7);
    assert_eq!(request.options.max_tokens, 128);
    assert_eq!(request.options.num_ctx, 8192);
}

#[test]
fn serialize_analyze_request_enums_use_snake_case() {
    let request = vision_assistant::domain::model::AnalyzeRequest {
        request_id: "req-1".into(),
        task: vision_assistant::domain::model::VisionTask::DocumentExtraction,
        privacy_mode: vision_assistant::domain::model::PrivacyMode::MetadataOnlyCloud,
        image: vision_assistant::domain::model::ImageInput {
            bytes: vec![1],
            mime: "image/png".into(),
        },
        prompt: "extract".into(),
        schema_id: Some("invoice-v1".into()),
        options: vision_assistant::domain::model::GenerationOptions::default(),
        verify: false,
    };
    let json = serde_json::to_value(&request).expect("serializable request");
    assert_eq!(json["task"], "document_extraction");
    assert_eq!(json["privacy_mode"], "metadata_only_cloud");
}
