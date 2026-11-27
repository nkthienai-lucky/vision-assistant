use std::sync::Arc;

use vision_assistant::adapters::inbound::http::routes::{AppState, router_with_state};
use vision_assistant::adapters::outgoing::gpu::NvidiaSmiProbe;
use vision_assistant::adapters::outgoing::provider::ocr::OcrEngine;
use vision_assistant::adapters::outgoing::provider::ollama::OllamaProvider;
use vision_assistant::adapters::outgoing::telemetry::init_logging;
use vision_assistant::application::gpu_scheduler::{GpuProbe, GpuScheduler, StaticProbe};
use vision_assistant::application::pipeline::extraction::{ExtractionPipeline, TraceSink};
use vision_assistant::application::pipeline::preprocess::Limits;
use vision_assistant::domain::model::ProviderKind;
use vision_assistant::infrastructure::config::Config;

const DEFAULT_OCR_MODEL: &str = "glm-ocr";
const DEFAULT_VLM_MODEL: &str = "qwen2.5vl:7b";

struct TracingSink;

impl TraceSink for TracingSink {
    fn record(&self, event: &'static str) {
        tracing::debug!(event = event, "pipeline stage");
    }
}

#[tokio::main]
async fn main() {
    let config = Config::from_env();
    init_logging(&config.log_level).expect("failed to install the log subscriber");

    let ocr_model = std::env::var("OCR_MODEL").unwrap_or_else(|_| DEFAULT_OCR_MODEL.to_owned());
    let vlm_model = std::env::var("VLM_MODEL").unwrap_or_else(|_| DEFAULT_VLM_MODEL.to_owned());
    // A hung provider must not hold the single GPU slot forever.
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(180))
        .build()
        .expect("failed to build the HTTP client");
    let ocr = OcrEngine::new(config.ollama_base_url.clone(), ocr_model, client.clone());
    let vlm = OllamaProvider::new(config.ollama_base_url, vlm_model, client);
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
        Arc::new(NvidiaSmiProbe::new())
    };
    let scheduler = GpuScheduler::with_probe(1, probe);
    let app = router_with_state(AppState::new(pipeline, scheduler));

    let address = format!("0.0.0.0:{}", config.port);
    let listener = tokio::net::TcpListener::bind(&address)
        .await
        .expect("failed to bind HTTP listener");
    tracing::info!("listening on {}", address);

    axum::serve(listener, app)
        .await
        .expect("HTTP server failed");
}
