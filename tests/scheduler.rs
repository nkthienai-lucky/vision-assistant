use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::time::sleep;
use vision_assistant::application::gpu_scheduler::{
    GpuProbe, GpuScheduler, MIN_FREE_VRAM_MIB, SchedulerError,
};

struct FixedProbe(u64);

impl GpuProbe for FixedProbe {
    fn free_vram_mib(&self) -> u64 {
        self.0
    }
}

#[tokio::test]
async fn second_gpu_request_is_rejected_when_slot_busy() {
    let scheduler = GpuScheduler::new(1);
    let first = scheduler.try_run(|| async {
        sleep(Duration::from_millis(200)).await;
        "ok"
    });
    let second = scheduler.try_run(|| async { "should not run" });
    assert_eq!(first.await.unwrap(), "ok");
    assert!(matches!(second.await, Err(SchedulerError::Saturated)));
}

#[tokio::test]
async fn slot_is_released_after_the_first_run_completes() {
    let scheduler = GpuScheduler::new(1);

    assert_eq!(scheduler.try_run(|| async { 1 }).await.unwrap(), 1);
    assert_eq!(scheduler.try_run(|| async { 2 }).await.unwrap(), 2);
}

#[tokio::test]
async fn preflight_rejects_below_threshold_without_running_work() {
    let ran = Arc::new(AtomicBool::new(false));
    let flag = ran.clone();
    let scheduler = GpuScheduler::with_probe(1, Arc::new(FixedProbe(MIN_FREE_VRAM_MIB - 1)));

    let result = scheduler
        .try_run(|| async move {
            flag.store(true, Ordering::SeqCst);
            "should not run"
        })
        .await;

    assert_eq!(
        result,
        Err(SchedulerError::InsufficientVram {
            free_mib: MIN_FREE_VRAM_MIB - 1
        })
    );
    assert!(!ran.load(Ordering::SeqCst));
}

#[tokio::test]
async fn threshold_boundary_allows_work() {
    let scheduler = GpuScheduler::with_probe(1, Arc::new(FixedProbe(MIN_FREE_VRAM_MIB)));

    assert_eq!(scheduler.try_run(|| async { "ok" }).await.unwrap(), "ok");
}
