//! nvidia-smi based [`GpuProbe`] implementation.
//!
//! This adapter is deliberately fail-closed: a missing tool, a failing query or
//! an unparsable result reports zero free VRAM, so admission preflight rejects
//! work instead of assuming a GPU is available. For local development without
//! a GPU, the composition root can explicitly install `StaticProbe` via the
//! `DEV_GPU_PREFLIGHT_FAIL_OPEN` configuration flag.

use std::io;
use std::process::Command;

use tracing::warn;

use crate::application::gpu_scheduler::GpuProbe;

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
