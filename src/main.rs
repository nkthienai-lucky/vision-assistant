use std::sync::Arc;

use vision_assistant::adapters::inbound::http::routes::{AppState, router_with_state_and_token};
use vision_assistant::adapters::outgoing::gpu::{
    EvictingVramProbe, NvidiaSmiProbe, OllamaIdleEvictor,
};
use vision_assistant::adapters::outgoing::provider::ocr::OcrEngine;
use vision_assistant::adapters::outgoing::provider::ollama::OllamaProvider;
use vision_assistant::adapters::outgoing::telemetry::init_logging;
use vision_assistant::application::gpu_scheduler::{GpuProbe, GpuScheduler, StaticProbe};
use vision_assistant::application::pipeline::extraction::{ExtractionPipeline, TraceSink};
use vision_assistant::application::pipeline::preprocess::Limits;
use vision_assistant::domain::model::ProviderKind;
use vision_assistant::infrastructure::config::Config;

struct TracingSink;

impl TraceSink for TracingSink {
    fn record(&self, event: &'static str) {
        tracing::debug!(event = event, "pipeline stage");
    }
}

/// Required, explicit model selection. No model is promoted to a default
/// without an eval report (see README), so a missing value is a startup error.
fn required_env(name: &str) -> String {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
        .unwrap_or_else(|| panic!("{name} must be set explicitly (no silent model default)"))
}

#[tokio::main]
async fn main() {
    let config = Config::from_env();
    init_logging(&config.log_level).expect("failed to install the log subscriber");

    if let Some(reason) = config.exposure_error() {
        panic!("refusing to start: {reason}");
    }
    // Non-loopback exposure is a deliberate opt-in. The per-request consent
    // audit is emitted by the pipeline when content actually goes remote.

    // Both models are explicit: no VLM/OCR model is a silent default until an
    // eval report promotes it.
    let ocr_model = required_env("OCR_MODEL");
    let vlm_model = required_env("VLM_MODEL");
    // A hung provider must not hold the single GPU slot forever.
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(180))
        .build()
        .expect("failed to build the HTTP client");
    let owned_models = vec![ocr_model.clone(), vlm_model.clone()];
    let ocr = OcrEngine::new(config.ollama_base_url.clone(), ocr_model, client.clone());
    let vlm = OllamaProvider::new(config.ollama_base_url.clone(), vlm_model, client.clone());
    let pipeline = ExtractionPipeline::new(
        ProviderKind::Ollama,
        ocr,
        vlm,
        Limits::default(),
        Arc::new(TracingSink),
    );
    let probe: Arc<dyn GpuProbe> = if config.dev_gpu_preflight_fail_open {
        tracing::warn!("DEV_GPU_PREFLIGHT_FAIL_OPEN is set; VRAM preflight is disabled");
        Arc::new(StaticProbe::new(u64::MAX))
    } else {
        Arc::new(EvictingVramProbe::new(
            NvidiaSmiProbe::new(),
            OllamaIdleEvictor::new(&config.ollama_base_url, owned_models, client.clone()),
        ))
    };
    let scheduler = GpuScheduler::with_probe(1, probe);
    let app = router_with_state_and_token(AppState::new(pipeline, scheduler), config.auth_token);

    // Loopback by default. A non-loopback bind requires the explicit
    // ALLOW_NON_LOOPBACK_BIND opt-in and GATEWAY_AUTH_TOKEN; when a token is
    // configured every /v1/* request must present it as a bearer token.
    // Cloudflare Tunnel should still front any public traffic.
    let address = format!("{}:{}", config.bind_host, config.port);
    let listener = tokio::net::TcpListener::bind(&address)
        .await
        .expect("failed to bind HTTP listener");
    tracing::info!(bind_address = %address, "listening on private gateway");

    axum::serve(listener, app)
        .await
        .expect("HTTP server failed");
}
