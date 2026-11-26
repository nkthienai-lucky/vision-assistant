pub use vision_assistant::adapters::outgoing::provider::mock::MockProvider;

pub fn recording_provider() -> MockProvider {
    MockProvider::new()
}
