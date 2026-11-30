use std::sync::Arc;

use vision_assistant::adapters::inbound::http::routes::{AppState, router_with_state_and_token};
use vision_assistant::adapters::outgoing::gpu::{
    EvictingVramProbe, NvidiaSmiProbe, OllamaIdleEvictor, owned_resident_models,
    parse_ollama_ps_names,
};
use vision_assistant::adapters::outgoing::provider::ocr::OcrEngine;
use vision_assistant::adapters::outgoing::provider::ollama::{
    OllamaConfig, OllamaProvider, normalize_keep_alive,
};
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

fn non_empty_env(name: &str) -> Option<String> {
    std::env::var(name)
        .ok()
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty())
}

fn client_for_warmup() -> reqwest::Client {
    reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(VLM_TIMEOUT_SECS))
        .build()
        .expect("failed to build the warm-up HTTP client")
}

/// Loads model weights in the background (an empty generate only loads).
/// Failure is logged, never fatal: requests still load on demand.
async fn warm_up(client: reqwest::Client, base_url: String, model: String, keep_alive: String) {
    let url = format!("{}/api/generate", base_url.trim_end_matches('/'));
    let started = std::time::Instant::now();
    let result = client
        .post(url)
        .json(&serde_json::json!({ "model": model, "keep_alive": keep_alive }))
        .send()
        .await
        .and_then(reqwest::Response::error_for_status);
    match result {
        Ok(_) => tracing::info!(
            %model,
            elapsed_ms = started.elapsed().as_millis() as u64,
            "model warmed up"
        ),
        Err(error) => {
            tracing::warn!(%model, error = %error, "warm-up failed; first request will load it")
        }
    }
}

/// Whether Ollama currently holds `model` in memory (`/api/ps`).
async fn model_resident(client: &reqwest::Client, base_url: &str, model: &str) -> bool {
    let url = format!("{}/api/ps", base_url.trim_end_matches('/'));
    let Ok(response) = client.get(url).send().await else {
        return false;
    };
    let Ok(body) = response.text().await else {
        return false;
    };
    let resident = parse_ollama_ps_names(&body).unwrap_or_default();
    !owned_resident_models(&resident, &[model.to_owned()]).is_empty()
}

/// Optional `VLM_THINK=true|false`; unset keeps the model's own default.
fn think_from_env() -> Option<bool> {
    match std::env::var("VLM_THINK")
        .ok()?
        .trim()
        .to_ascii_lowercase()
        .as_str()
    {
        "true" | "1" => Some(true),
        "false" | "0" => Some(false),
        "" => None,
        other => panic!("VLM_THINK must be true or false, got {other:?}"),
    }
}

/// Upper bound for one OCR call (cold load plus a full page).
const OCR_TIMEOUT_SECS: u64 = 120;
/// Upper bound for one VLM call (cold load plus a full thinking budget).
const VLM_TIMEOUT_SECS: u64 = 420;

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
    // A hung provider must not hold the single GPU slot forever, but each
    // stage gets a budget that fits its real work on an 8 GB GPU:
    // OCR is a cold load (~20 s) plus <=4096 tokens; the VLM is a cold load
    // plus up to 5120 thinking tokens at as little as ~40 tok/s with CPU offload.
    let ocr_client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(OCR_TIMEOUT_SECS))
        .build()
        .expect("failed to build the OCR HTTP client");
    let client = reqwest::Client::builder()
        .connect_timeout(std::time::Duration::from_secs(10))
        .timeout(std::time::Duration::from_secs(VLM_TIMEOUT_SECS))
        .build()
        .expect("failed to build the HTTP client");
    let defaults = OllamaConfig::default();
    let keep_alive = non_empty_env("VLM_KEEP_ALIVE")
        .map(|value| normalize_keep_alive(&value))
        .unwrap_or(defaults.keep_alive.clone());
    let vlm_config = OllamaConfig {
        think: think_from_env(),
        keep_alive: keep_alive.clone(),
        ..defaults
    };
    let adaptive = !matches!(non_empty_env("VLM_STRATEGY").as_deref(), Some("single"));
    tracing::info!(
        think = ?vlm_config.think,
        keep_alive = %keep_alive,
        adaptive,
        "VLM generation config"
    );
    let owned_models = vec![ocr_model.clone(), vlm_model.clone()];
    if !matches!(
        non_empty_env("GATEWAY_WARMUP").as_deref(),
        Some("0" | "false")
    ) {
        // First request otherwise pays the weight load (~46 s measured).
        // VLM first: Ollama sizes a new model against free VRAM, and loading
        // gemma4 after glm-ocr was predicted not to fit and evicted the OCR
        // model, while the reverse order keeps both (7.8 GB on 8 GB). With
        // OLLAMA_MAX_LOADED_MODELS=1 the OCR load evicts the VLM, so the VLM
        // (used by every request) is loaded again last.
        let (client, base_url) = (client_for_warmup(), config.ollama_base_url.clone());
        let (vlm, ocr) = (vlm_model.clone(), ocr_model.clone());
        let keep = keep_alive.clone();
        tokio::spawn(async move {
            warm_up(client.clone(), base_url.clone(), vlm.clone(), keep.clone()).await;
            warm_up(client.clone(), base_url.clone(), ocr, keep.clone()).await;
            if !model_resident(&client, &base_url, &vlm).await {
                warm_up(client, base_url, vlm, keep).await;
            }
        });
    }
    let ocr = OcrEngine::new(
        config.ollama_base_url.clone(),
        ocr_model.clone(),
        ocr_client,
    )
    .with_keep_alive(keep_alive.clone());

    let vlm = OllamaProvider::with_config(
        config.ollama_base_url.clone(),
        vlm_model,
        client.clone(),
        vlm_config,
    );
    let pipeline = ExtractionPipeline::new(
        ProviderKind::Ollama,
        ocr,
        vlm,
        Limits::default(),
        Arc::new(TracingSink),
    )
    .with_adaptive(adaptive);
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
