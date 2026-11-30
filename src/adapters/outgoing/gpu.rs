//! nvidia-smi based [`GpuProbe`] implementation.
//!
//! This adapter is deliberately fail-closed: a missing tool, a failing query or
//! an unparsable result reports zero free VRAM, so admission preflight rejects
//! work instead of assuming a GPU is available. For local development without
//! a GPU, the composition root can explicitly install `StaticProbe` via the
//! `DEV_GPU_PREFLIGHT_FAIL_OPEN` configuration flag.

use std::io;
use std::process::Command;
use std::time::Duration;

use tracing::warn;

use crate::application::gpu_scheduler::{GpuProbe, MIN_FREE_VRAM_MIB};

/// Runs the VRAM query. Kept injectable so tests never spawn a real process.
pub trait CommandRunner: Send + Sync {
    fn query(&self) -> io::Result<String>;
}

/// The exact nvidia-smi invocation used by the production runner.
pub fn nvidia_smi_command() -> Command {
    let mut command = Command::new("nvidia-smi");
    command.args(["--query-gpu=memory.free", "--format=csv,noheader,nounits"]);
    command
}

struct NvidiaSmiRunner;

impl CommandRunner for NvidiaSmiRunner {
    fn query(&self) -> io::Result<String> {
        let output = nvidia_smi_command().output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!(
                "nvidia-smi exited with {}",
                output.status
            )));
        }
        String::from_utf8(output.stdout)
            .map_err(|error| io::Error::other(format!("nvidia-smi output is not UTF-8: {error}")))
    }
}

/// Reports the lowest free VRAM across all GPUs, in MiB.
pub struct NvidiaSmiProbe {
    runner: Box<dyn CommandRunner>,
}

impl NvidiaSmiProbe {
    pub fn new() -> Self {
        Self::with_runner(NvidiaSmiRunner)
    }

    pub fn with_runner(runner: impl CommandRunner + 'static) -> Self {
        Self {
            runner: Box::new(runner),
        }
    }
}

impl Default for NvidiaSmiProbe {
    fn default() -> Self {
        Self::new()
    }
}

impl GpuProbe for NvidiaSmiProbe {
    fn free_vram_mib(&self) -> u64 {
        match self.runner.query() {
            Ok(output) => parse_min_free_vram_mib(&output).unwrap_or_else(|| {
                warn!("nvidia-smi returned no usable free VRAM; rejecting preflight");
                0
            }),
            Err(error) => {
                warn!(error = %error, "GPU VRAM probe failed; rejecting preflight");
                0
            }
        }
    }
}

fn parse_min_free_vram_mib(output: &str) -> Option<u64> {
    output
        .lines()
        .map(str::trim)
        .filter(|line| !line.is_empty())
        .map(|line| line.parse::<u64>().ok())
        .collect::<Option<Vec<u64>>>()?
        .into_iter()
        .min()
}

/// Unloads models the local Ollama server keeps resident but idle.
pub trait IdleModelEvictor: Send + Sync {
    /// Returns how many models were unloaded.
    fn evict_idle_models(&self) -> io::Result<usize>;

    /// True when every model this gateway uses is already resident, so a
    /// request loads nothing new and needs no free VRAM.
    fn all_owned_models_resident(&self) -> io::Result<bool> {
        Ok(false)
    }
}

/// Measures free VRAM and, when it is below the admission floor, evicts idle
/// Ollama models and measures again.
///
/// Ollama keeps a model resident after a request (`keep_alive`). The pipeline
/// alternates OCR and VLM models on one small GPU, so a resident model from
/// the previous request would make every later preflight fail. The scheduler
/// admits one GPU request at a time, so the gateway's own resident models are
/// idle at admission and safe to unload; models loaded by other Ollama
/// clients are never touched (see [`OllamaIdleEvictor`]). VRAM
/// is always re-measured after eviction: Ollama's own `size_vram` is not
/// reliable with the llama-server runner. A failed `nvidia-smi` probe (0 MiB)
/// stays fail-closed, and a failed eviction keeps the first measurement.
pub struct EvictingVramProbe<P, E> {
    free: P,
    evictor: E,
}

impl<P: GpuProbe, E: IdleModelEvictor> EvictingVramProbe<P, E> {
    pub const fn new(free: P, evictor: E) -> Self {
        Self { free, evictor }
    }
}

impl<P: GpuProbe, E: IdleModelEvictor> GpuProbe for EvictingVramProbe<P, E> {
    fn free_vram_mib(&self) -> u64 {
        let free = self.free.free_vram_mib();
        if free == 0 || free >= MIN_FREE_VRAM_MIB {
            return free;
        }
        // Both models resident (OCR + VLM on one card): the request reuses
        // them. Evicting here would force a full reload on every request.
        if matches!(self.evictor.all_owned_models_resident(), Ok(true)) {
            return MIN_FREE_VRAM_MIB;
        }
        match self.evictor.evict_idle_models() {
            Ok(0) => free,
            Ok(_) => self.free.free_vram_mib(),
            Err(error) => {
                warn!(error = %error, "evicting idle Ollama models failed; using first VRAM reading");
                free
            }
        }
    }
}

/// Model names from a `GET /api/ps` body.
pub fn parse_ollama_ps_names(body: &str) -> Option<Vec<String>> {
    let value: serde_json::Value = serde_json::from_str(body).ok()?;
    value
        .get("models")?
        .as_array()?
        .iter()
        .map(|model| {
            model
                .get("name")
                .and_then(serde_json::Value::as_str)
                .map(str::to_owned)
        })
        .collect()
}

/// Ollama reports an untagged model as `<name>:latest`.
fn canonical_model(name: &str) -> String {
    if name.contains(':') {
        name.to_owned()
    } else {
        format!("{name}:latest")
    }
}

/// The resident models that belong to this gateway (its configured OCR/VLM
/// models). Other clients may share the Ollama server; their models are
/// never unloaded.
pub fn owned_resident_models(resident: &[String], owned: &[String]) -> Vec<String> {
    let owned: Vec<String> = owned.iter().map(|name| canonical_model(name)).collect();
    resident
        .iter()
        .filter(|name| owned.contains(&canonical_model(name)))
        .cloned()
        .collect()
}

/// Unloads this gateway's own idle models via
/// `POST /api/generate {"model": .., "keep_alive": 0}` and waits until they
/// leave `/api/ps`. Models loaded by other clients are left alone. Called from
/// the scheduler's blocking probe thread, so it drives the async client on the
/// current runtime.
pub struct OllamaIdleEvictor {
    base_url: String,
    owned_models: Vec<String>,
    client: reqwest::Client,
}

impl OllamaIdleEvictor {
    pub fn new(base_url: &str, owned_models: Vec<String>, client: reqwest::Client) -> Self {
        Self {
            base_url: base_url.trim_end_matches('/').to_owned(),
            owned_models,
            client,
        }
    }

    async fn resident(&self) -> io::Result<Vec<String>> {
        let body = self
            .client
            .get(format!("{}/api/ps", self.base_url))
            .timeout(Duration::from_secs(2))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(io::Error::other)?
            .text()
            .await
            .map_err(io::Error::other)?;
        parse_ollama_ps_names(&body)
            .ok_or_else(|| io::Error::other("unparsable Ollama /api/ps response"))
    }

    async fn evict(&self) -> io::Result<usize> {
        let models = owned_resident_models(&self.resident().await?, &self.owned_models);
        for model in &models {
            self.client
                .post(format!("{}/api/generate", self.base_url))
                .json(&serde_json::json!({ "model": model, "keep_alive": 0 }))
                .timeout(Duration::from_secs(10))
                .send()
                .await
                .and_then(reqwest::Response::error_for_status)
                .map_err(io::Error::other)?;
        }
        for _ in 0..20 {
            if owned_resident_models(&self.resident().await?, &models).is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(250)).await;
        }
        Ok(models.len())
    }
}

impl IdleModelEvictor for OllamaIdleEvictor {
    fn evict_idle_models(&self) -> io::Result<usize> {
        let handle = tokio::runtime::Handle::try_current().map_err(io::Error::other)?;
        handle.block_on(self.evict())
    }

    fn all_owned_models_resident(&self) -> io::Result<bool> {
        let handle = tokio::runtime::Handle::try_current().map_err(io::Error::other)?;
        let resident = handle.block_on(self.resident())?;
        let mut owned: Vec<String> = self
            .owned_models
            .iter()
            .map(|m| canonical_model(m))
            .collect();
        owned.dedup();
        Ok(!owned.is_empty() && owned_resident_models(&resident, &owned).len() >= owned.len())
    }
}
