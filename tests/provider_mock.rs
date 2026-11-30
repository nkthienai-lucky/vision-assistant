use vision_assistant::adapters::outgoing::provider::mock::MockProvider;
use vision_assistant::domain::model::{AnalyzeRequest, ImageInput, PrivacyMode, VisionTask};
use vision_assistant::domain::ports::{ProviderError, VisionProvider};

fn request() -> AnalyzeRequest {
    AnalyzeRequest {
        request_id: "req-mock".into(),
        task: VisionTask::Caption,
        privacy_mode: PrivacyMode::LocalStrict,
        image: ImageInput {
            bytes: vec![1, 2, 3],
            mime: "image/png".into(),
        },
        prompt: "describe".into(),
        schema_id: None,
        options: Default::default(),
        verify: false,
    }
}

fn assert_send<T: Send>(_: T) {}

fn analyze_future_is_send<P: VisionProvider>(provider: &P) {
    assert_send(provider.analyze(request()));
}

#[test]
fn analyze_future_is_send_for_any_provider() {
    analyze_future_is_send(&MockProvider::new());
}

#[tokio::test]
async fn mock_provider_returns_fixed_output_and_records_request() {
    let provider = MockProvider::new();
    let request = request();

    let output = provider
        .analyze(request.clone())
        .await
        .expect("mock provider never fails");

    assert_eq!(output.text, "mock result");
    assert_eq!(output.model_id, "mock-v1");
    assert_eq!(provider.recorded_requests(), vec![request]);
}

#[tokio::test]
async fn mock_provider_reports_capabilities() {
    let provider = MockProvider::new();
    let capabilities = provider.capabilities();
    assert!(!capabilities.supports_structured_output);
    assert!(!capabilities.supports_streaming);
}

#[tokio::test]
async fn mock_provider_never_returns_an_error() {
    let provider = MockProvider::new();
    let result: Result<_, ProviderError> = provider.analyze(request()).await;
    assert!(result.is_ok());
}
