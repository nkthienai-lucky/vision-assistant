use std::io;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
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

/// A runner that blocks for a noticeable period, so a probe that runs on a
/// Tokio worker can be distinguished from one running on a blocking thread.
struct BlockingVramCommand {
    delay: Duration,
    thread_names: Arc<std::sync::Mutex<Vec<String>>>,
}

impl CommandRunner for BlockingVramCommand {
    fn query(&self) -> io::Result<String> {
        self.thread_names
            .lock()
            .expect("test log must not be poisoned")
            .push(thread::current().name().unwrap_or("unnamed").to_owned());
        thread::sleep(self.delay);
        Ok("4096\n".to_owned())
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

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn vram_probe_does_not_block_the_only_tokio_worker() {
    let delay = Duration::from_millis(200);
    let names = Arc::new(std::sync::Mutex::new(Vec::new()));
    let probe = NvidiaSmiProbe::with_runner(BlockingVramCommand {
        delay,
        thread_names: Arc::clone(&names),
    });
    let scheduler = GpuScheduler::with_probe(1, Arc::new(probe));

    let tick = tokio::spawn(async move {
        let mut ticks = 0;
        let deadline = tokio::time::Instant::now() + delay;
        while tokio::time::Instant::now() < deadline {
            tokio::task::yield_now().await;
            ticks += 1;
        }
        ticks
    });

    let admitted = scheduler.try_run(|| async { "ok" }).await;
    let ticks = tick.await.expect("yield task must complete");
    assert_eq!(admitted, Ok("ok"));
    assert!(
        ticks > 1,
        "probe starved the single Tokio worker (ticks: {ticks})"
    );
    let names = names.lock().expect("test log must not be poisoned");
    assert!(
        names
            .iter()
            .any(|name| !name.starts_with("tokio-runtime-worker")),
        "{names:?}"
    );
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

mod idle_eviction {
    use std::io;
    use std::sync::Arc;
    use std::sync::Mutex;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use vision_assistant::adapters::outgoing::gpu::{
        EvictingVramProbe, IdleModelEvictor, owned_resident_models, parse_ollama_ps_names,
    };
    use vision_assistant::application::gpu_scheduler::{GpuProbe, GpuScheduler, MIN_FREE_VRAM_MIB};

    /// Returns queued readings in order, repeating the last one.
    struct Readings(Mutex<Vec<u64>>);

    impl GpuProbe for Readings {
        fn free_vram_mib(&self) -> u64 {
            let mut values = self.0.lock().unwrap();
            if values.len() > 1 {
                values.remove(0)
            } else {
                values[0]
            }
        }
    }

    fn readings(values: &[u64]) -> Readings {
        Readings(Mutex::new(values.to_vec()))
    }

    struct Evictor {
        result: Result<usize, ()>,
        calls: Arc<AtomicUsize>,
        all_resident: bool,
    }

    impl IdleModelEvictor for Evictor {
        fn evict_idle_models(&self) -> io::Result<usize> {
            self.calls.fetch_add(1, Ordering::SeqCst);
            self.result.map_err(|()| io::Error::other("ollama down"))
        }

        fn all_owned_models_resident(&self) -> io::Result<bool> {
            Ok(self.all_resident)
        }
    }

    fn evictor(result: Result<usize, ()>) -> (Evictor, Arc<AtomicUsize>) {
        let calls = Arc::new(AtomicUsize::new(0));
        (
            Evictor {
                result,
                calls: calls.clone(),
                all_resident: false,
            },
            calls,
        )
    }

    #[tokio::test]
    async fn an_idle_resident_model_is_evicted_and_vram_remeasured() {
        // Observed on RTX 5060: 1635 MiB free with gemma4 idle, 6828 MiB after unload.
        let (evict, calls) = evictor(Ok(1));
        let probe = EvictingVramProbe::new(readings(&[1635, 6828]), evict);

        let scheduler = GpuScheduler::with_probe(1, Arc::new(probe));
        assert_eq!(scheduler.try_run(|| async { 7 }).await.unwrap(), 7);
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn both_models_resident_are_reused_not_evicted() {
        // OCR + VLM together leave ~300 MiB free on an 8 GB card.
        let calls = Arc::new(AtomicUsize::new(0));
        let evict = Evictor {
            result: Ok(2),
            calls: calls.clone(),
            all_resident: true,
        };
        let probe = EvictingVramProbe::new(readings(&[328]), evict);
        assert_eq!(probe.free_vram_mib(), MIN_FREE_VRAM_MIB);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn enough_free_vram_never_evicts() {
        let (evict, calls) = evictor(Ok(1));
        let probe = EvictingVramProbe::new(readings(&[MIN_FREE_VRAM_MIB]), evict);
        assert_eq!(probe.free_vram_mib(), MIN_FREE_VRAM_MIB);
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn failed_or_empty_eviction_keeps_the_first_reading() {
        let (evict, _) = evictor(Err(()));
        assert_eq!(
            EvictingVramProbe::new(readings(&[1635, 9999]), evict).free_vram_mib(),
            1635
        );
        let (evict, _) = evictor(Ok(0));
        assert_eq!(
            EvictingVramProbe::new(readings(&[1635, 9999]), evict).free_vram_mib(),
            1635
        );
    }

    #[test]
    fn a_failed_nvidia_smi_probe_stays_fail_closed() {
        let (evict, calls) = evictor(Ok(1));
        assert_eq!(
            EvictingVramProbe::new(readings(&[0, 9999]), evict).free_vram_mib(),
            0
        );
        assert_eq!(calls.load(Ordering::SeqCst), 0);
    }

    #[test]
    fn ollama_ps_model_names_are_parsed() {
        let body = r#"{"models":[{"name":"gemma4:e4b","size_vram":373565684}]}"#;
        assert_eq!(parse_ollama_ps_names(body).unwrap(), vec!["gemma4:e4b"]);
        assert_eq!(
            parse_ollama_ps_names(r#"{"models":[]}"#).unwrap(),
            Vec::<String>::new()
        );
        assert!(parse_ollama_ps_names("not json").is_none());
    }

    #[test]
    fn only_the_gateways_own_models_are_selected_for_eviction() {
        // Another session shares this Ollama server; its models must survive.
        let resident = vec![
            "qwen3.5:9b".to_owned(),
            "glm-ocr:latest".to_owned(),
            "gemma4:e4b".to_owned(),
            "qwen3-embedding:0.6b".to_owned(),
        ];
        let owned = vec!["glm-ocr".to_owned(), "gemma4:e4b".to_owned()];
        assert_eq!(
            owned_resident_models(&resident, &owned),
            vec!["glm-ocr:latest", "gemma4:e4b"]
        );
        assert!(owned_resident_models(&["qwen3.5:9b".to_owned()], &owned).is_empty());
    }
}
