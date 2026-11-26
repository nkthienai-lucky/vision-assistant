use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use tokio::time::sleep;
use vision_assistant::adapters::outgoing::gpu::{
    CommandRunner, NvidiaSmiProbe, nvidia_smi_command,
};
use vision_assistant::application::gpu_scheduler::{
    GpuProbe, GpuScheduler, MIN_FREE_VRAM_MIB, SchedulerError,
};

struct FixedProbe(u64);

struct FakeVramCommand {
    output: &'static str,
    fail: bool,
}

impl CommandRunner for FakeVramCommand {
    fn query(&self) -> io::Result<String> {
        if self.fail {
            Err(io::Error::other("nvidia-smi unavailable"))
        } else {
            Ok(self.output.to_owned())
        }
    }
}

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

#[test]
fn nvidia_smi_command_uses_csv_nounits_free_vram_query() {
    let command = nvidia_smi_command();

    assert_eq!(command.get_program(), "nvidia-smi");
    assert_eq!(
        command.get_args().collect::<Vec<_>>(),
        vec!["--query-gpu=memory.free", "--format=csv,noheader,nounits"]
    );
}

#[test]
fn nvidia_smi_probe_uses_the_lowest_reported_gpu_vram() {
    let probe = NvidiaSmiProbe::with_runner(FakeVramCommand {
        output: "8192\n2048\n4096\n",
        fail: false,
    });

    assert_eq!(probe.free_vram_mib(), MIN_FREE_VRAM_MIB);
}

#[tokio::test]
async fn nvidia_smi_probe_fails_closed_when_query_fails_or_is_unparsable() {
    for fake in [
        FakeVramCommand {
            output: "",
            fail: true,
        },
        FakeVramCommand {
            output: "N/A\n",
            fail: false,
        },
    ] {
        let scheduler = GpuScheduler::with_probe(1, Arc::new(NvidiaSmiProbe::with_runner(fake)));

        assert_eq!(
            scheduler.try_run(|| async { "must not run" }).await,
            Err(SchedulerError::InsufficientVram { free_mib: 0 })
        );
    }
}
