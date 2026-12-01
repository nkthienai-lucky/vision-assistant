//! Per-request hosted models: off by default, SSRF-guarded, no re-read loop.

mod support;

use support::fixtures::document_request;
use support::scripted::pipeline;
use vision_assistant::application::pipeline::extraction::PipelineError;
use vision_assistant::domain::model::{AnalyzeRequest, PrivacyMode, ProviderKind, RemoteModel};

fn remote(url: &str) -> RemoteModel {
    RemoteModel {
        base_url: url.to_owned(),
        model: "gpt-x".to_owned(),
        api_key: Some("sk-secret".to_owned()),
        json_mode: None,
        max_tokens_field: None,
    }
}

fn request(url: &str, privacy: PrivacyMode) -> AnalyzeRequest {
    let mut request = document_request();
    request.schema_id = Some("invoice_v1".to_owned());
    request.verify = true;
    request.privacy_mode = privacy;
    request.options.remote = Some(remote(url));
    request
}

#[tokio::test]
async fn refused_unless_the_gateway_opts_in() {
    let (pipeline, _) = pipeline();
    let error = pipeline
        .run(request(
            "https://api.example.com/v1",
            PrivacyMode::CloudAssisted,
        ))
        .await
        .unwrap_err();
    assert!(matches!(error, PipelineError::Policy(_)), "{error:?}");
    assert!(!error.to_string().contains("sk-secret"));
}

#[tokio::test]
async fn internal_hosts_are_rejected_before_any_call() {
    let (pipeline, seen) = pipeline();
    let pipeline = pipeline.with_remote_models(true);
    for url in [
        "https://127.0.0.1/v1",
        "https://169.254.169.254/latest",
        "http://api.example.com/v1",
        "https://localhost/v1",
    ] {
        let error = pipeline
            .run(request(url, PrivacyMode::CloudAssisted))
            .await
            .unwrap_err();
        assert!(
            matches!(error, PipelineError::RemoteModel(_)),
            "{url}: {error:?}"
        );
        assert_eq!(error.code(), "remote_model_rejected");
    }
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn a_hosted_model_needs_consent_to_send_the_image() {
    let (pipeline, _) = pipeline();
    let pipeline = pipeline.with_remote_models(true);
    let error = pipeline
        .run(request(
            "https://api.example.com/v1",
            PrivacyMode::LocalStrict,
        ))
        .await
        .unwrap_err();
    assert!(matches!(error, PipelineError::Policy(_)), "{error:?}");
}

#[tokio::test]
async fn a_hosted_model_is_read_once_and_reported_as_such() {
    let (pipeline, seen) = pipeline();
    let pipeline = pipeline.with_remote_models(true);

    let response = pipeline
        .run(request(
            "https://api.example.com/v1",
            PrivacyMode::ExplicitConsent,
        ))
        .await
        .unwrap();

    assert_eq!(response.provider, ProviderKind::OpenaiCompatible);
    assert_eq!(response.vlm_passes, 1);
    // No reasoning knob is known for an arbitrary endpoint: one plain read.
    assert_eq!(seen.lock().unwrap().len(), 1);
    assert_eq!(seen.lock().unwrap()[0].0, None);
    // Still corroborated against the local OCR pass.
    assert_eq!(
        serde_json::to_value(&response).unwrap()["verification"],
        "ocr_corroborated"
    );
    assert!(!response.needs_review, "{:?}", response.warnings);
}

#[test]
fn the_key_is_never_serialized_back_out() {
    let request = request("https://api.example.com/v1", PrivacyMode::CloudAssisted);
    let text = serde_json::to_string(&request).unwrap();
    assert!(!text.contains("sk-secret"), "{text}");
    assert!(!text.contains("api.example.com"), "{text}");
}

#[test]
fn the_key_is_accepted_when_a_request_is_parsed() {
    let body = serde_json::json!({
        "request_id": "r",
        "task": "document_extraction",
        "privacy_mode": "cloud_assisted",
        "image": { "bytes": [1, 2, 3], "mime": "image/png" },
        "prompt": "p",
        "options": { "remote": { "base_url": "https://api.example.com/v1", "model": "m", "api_key": "k" } }
    });
    let parsed: AnalyzeRequest = serde_json::from_value(body).unwrap();
    assert_eq!(parsed.options.remote.unwrap().api_key.as_deref(), Some("k"));
}
