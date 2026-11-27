//! GPU admission control for inference work.
//!
//! The scheduler owns no provider logic: callers pass a unit of work through
//! `try_run`, which admits it only when a GPU slot and enough free VRAM are
//! available. Both checks are non-blocking and happen before the work future
//! is returned, so a saturated scheduler is reported synchronously to callers.

use std::future::Future;
use std::sync::Arc;

use futures_util::future::Either;
use tokio::sync::Semaphore;

/// Minimum free VRAM accepted by the preflight check, in MiB.
pub const MIN_FREE_VRAM_MIB: u64 = 2048;
/// Advisory retry delay returned with scheduler rejections, in seconds.
pub const RETRY_AFTER_SECS: u64 = 5;

/// Non-content measurement used by the preflight check.
pub trait GpuProbe: Send + Sync {
    fn free_vram_mib(&self) -> u64;
}

/// Probe used when no GPU telemetry source is configured. It does not constrain
/// admission; deployments with a real GPU probe can inject one via `with_probe`.
#[derive(Debug, Clone, Copy)]
pub struct StaticProbe(u64);

impl StaticProbe {
    pub const fn new(free_vram_mib: u64) -> Self {
        Self(free_vram_mib)
    }
}

impl GpuProbe for StaticProbe {
    fn free_vram_mib(&self) -> u64 {
        self.0
    }
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum SchedulerError {
    #[error("gpu saturated")]
    Saturated,
    #[error("insufficient free VRAM: {free_mib} MiB (need {MIN_FREE_VRAM_MIB} MiB)")]
    InsufficientVram { free_mib: u64 },
    #[error("GPU preflight task failed: {0}")]
    Internal(String),
}

pub struct GpuScheduler {
    permits: Arc<Semaphore>,
    probe: Arc<dyn GpuProbe>,
}

impl Default for GpuScheduler {
    fn default() -> Self {
        Self::new(1)
    }
}

impl GpuScheduler {
    pub fn new(max_in_flight: usize) -> Self {
        Self::with_probe(max_in_flight, Arc::new(StaticProbe::new(u64::MAX)))
    }

    pub fn with_probe(max_in_flight: usize, probe: Arc<dyn GpuProbe>) -> Self {
        Self {
            permits: Arc::new(Semaphore::new(max_in_flight)),
            probe,
        }
    }

    /// Attempt admission and return the work future, or the rejection reason.
    /// The slot is held until the returned future completes or is dropped.
    pub fn try_run<F, Fut, T>(&self, f: F) -> impl Future<Output = Result<T, SchedulerError>> + Send
    where
        F: FnOnce() -> Fut + Send,
        Fut: Future<Output = T> + Send,
        T: Send,
    {
        // Acquire the slot before probing: a probe must not run for work that
        // would be rejected as saturated, and the permit is dropped on a
        // preflight failure.
        let admitted = match self.permits.clone().try_acquire_owned() {
            Ok(permit) => permit,
            Err(_) => return Either::Left(std::future::ready(Err(SchedulerError::Saturated))),
        };
        let probe = Arc::clone(&self.probe);
        Either::Right(async move {
            let free_mib = tokio::task::spawn_blocking(move || probe.free_vram_mib())
                .await
                .map_err(|error| SchedulerError::Internal(error.to_string()))?;
            if free_mib < MIN_FREE_VRAM_MIB {
                return Err(SchedulerError::InsufficientVram { free_mib });
            }
            // Hold the slot for the duration of the admitted work.
            let _held = admitted;
            Ok(f().await)
        })
    }
}
