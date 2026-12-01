//! Whole-document reading: every page of a PDF, text layer first.
//!
//! A digital PDF already contains its text, so those pages cost nothing. Only
//! pages without a usable text layer (scans) are rendered and OCR'd, one at a
//! time on the GPU, with the next page rendering while the current one is read.
//! Jobs live in memory (one gateway process) and are swept after a while.

use std::collections::HashMap;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant};

use serde::Serialize;

use crate::application::gpu_scheduler::{GpuScheduler, SchedulerError};
use crate::application::pipeline::extraction::ExtractionPipeline;
use crate::application::pipeline::pdf::{PageText, PdfError, PdfFile};
use crate::domain::ports::{OcrRecognizer, VisionProvider};

/// Finished jobs stay readable this long.
pub const KEEP_FINISHED: Duration = Duration::from_secs(30 * 60);
/// Jobs kept in memory (running or finished).
pub const MAX_JOBS: usize = 16;
/// Jobs reading at once; the GPU serialises them anyway.
pub const MAX_RUNNING: usize = 2;
/// A page waits at most this long for a free GPU slot.
const SLOT_WAIT: Duration = Duration::from_secs(300);
/// Pages that fail in a row before the job gives up (OCR is down).
const MAX_CONSECUTIVE_FAILURES: u32 = 3;
/// While an interactive request waits for the GPU, the job holds off between pages
/// (bounded, so a stuck counter can never stall a job for long).
const MAX_YIELD: Duration = Duration::from_secs(20);
const YIELD_POLL: Duration = Duration::from_millis(100);
/// Whole-job bound: a running job can never hold a slot longer than this.
pub const JOB_TIMEOUT: Duration = Duration::from_secs(40 * 60);
/// A job whose pages stop completing for this long is failed.
pub const STALL_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const WATCHDOG_POLL: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum PageSource {
    TextLayer,
    Ocr,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct PageResult {
    pub page: u32,
    pub source: PageSource,
    pub text: String,
    pub chars: usize,
    /// Stable error code for a failed page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum JobStatus {
    Running,
    Done,
    Cancelled,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct Progress {
    pub job_id: String,
    pub status: JobStatus,
    pub pages_total: usize,
    pub pages_done: usize,
    pub text_layer_pages: usize,
    pub ocr_pages: usize,
    pub ocr_done: usize,
    pub failed_pages: usize,
    pub elapsed_ms: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

struct Inner {
    status: JobStatus,
    results: Vec<PageResult>,
    ocr_done: usize,
    finished: Option<Instant>,
    last_progress: Instant,
    error: Option<String>,
}

pub struct Job {
    id: String,
    started: Instant,
    pages_total: usize,
    text_layer_pages: usize,
    ocr_pages: usize,
    cancel: Arc<AtomicBool>,
    inner: Mutex<Inner>,
}

impl Job {
    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }

    pub fn progress(&self) -> Progress {
        let inner = self.lock();
        Progress {
            job_id: self.id.clone(),
            status: inner.status,
            pages_total: self.pages_total,
            pages_done: inner.results.len(),
            text_layer_pages: self.text_layer_pages,
            ocr_pages: self.ocr_pages,
            ocr_done: inner.ocr_done,
            failed_pages: inner
                .results
                .iter()
                .filter(|page| page.source == PageSource::Failed)
                .count(),
            elapsed_ms: u64::try_from(
                inner
                    .finished
                    .unwrap_or_else(Instant::now)
                    .duration_since(self.started)
                    .as_millis(),
            )
            .unwrap_or(u64::MAX),
            error: inner.error.clone(),
        }
    }

    /// Pages in document order.
    pub fn pages(&self) -> Vec<PageResult> {
        let mut pages = self.lock().results.clone();
        pages.sort_by_key(|page| page.page);
        pages
    }

    fn push(&self, page: PageResult) {
        let mut inner = self.lock();
        if page.source == PageSource::Ocr || page.source == PageSource::Failed {
            inner.ocr_done += 1;
        }
        inner.last_progress = Instant::now();
        inner.results.push(page);
    }

    pub fn fail(&self, code: &str) {
        let mut inner = self.lock();
        if inner.status == JobStatus::Running {
            inner.status = JobStatus::Failed;
            inner.error = Some(code.to_owned());
            inner.finished = Some(Instant::now());
            drop(inner);
            // Stop any helper process still rendering for this job.
            self.cancel.store(true, Ordering::Relaxed);
        }
    }

    pub fn finish_done(&self) {
        self.finish(JobStatus::Done, None);
    }

    fn finish(&self, status: JobStatus, error: Option<String>) {
        let mut inner = self.lock();
        // A job already failed (e.g. by the watchdog) keeps its first outcome.
        if inner.status != JobStatus::Running {
            return;
        }
        inner.status = status;
        inner.error = error;
        inner.finished = Some(Instant::now());
        drop(inner);
        // Stop any prefetched render still running for this job.
        self.cancel.store(true, Ordering::Relaxed);
    }

    /// Why the watchdog should fail this job now, if it should.
    fn watchdog_reason(
        &self,
        job_timeout: Duration,
        stall_timeout: Duration,
    ) -> Option<&'static str> {
        let inner = self.lock();
        if inner.status != JobStatus::Running {
            return None;
        }
        if self.started.elapsed() >= job_timeout || inner.last_progress.elapsed() >= stall_timeout {
            Some("job_timeout")
        } else {
            None
        }
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum StartError {
    #[error("too many document jobs")]
    Busy,
}

#[derive(Default)]
pub struct DocumentStore {
    jobs: Mutex<HashMap<String, Arc<Job>>>,
}

impl DocumentStore {
    fn lock(&self) -> MutexGuard<'_, HashMap<String, Arc<Job>>> {
        self.jobs
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    pub fn get(&self, id: &str) -> Option<Arc<Job>> {
        self.lock().get(id).cloned()
    }

    /// Ask a running job to stop after its current page.
    pub fn cancel(&self, id: &str) -> bool {
        match self.get(id) {
            Some(job) => {
                job.cancel.store(true, Ordering::Relaxed);
                true
            }
            None => false,
        }
    }

    /// Jobs currently reading pages.
    pub fn running_count(&self) -> usize {
        self.lock()
            .values()
            .filter(|job| job.lock().status == JobStatus::Running)
            .count()
    }

    /// Whether a new job could start now (cheap pre-check before inspecting a PDF).
    pub fn has_capacity(&self) -> bool {
        self.lock()
            .values()
            .filter(|job| job.lock().status == JobStatus::Running)
            .count()
            < MAX_RUNNING
    }

    /// Register a job whose text-layer pages are already read.
    pub fn start(&self, pages: &[PageText], first: u32, last: u32) -> Result<Arc<Job>, StartError> {
        let mut jobs = self.lock();
        let now = Instant::now();
        jobs.retain(|_, job| {
            job.lock()
                .finished
                .is_none_or(|finished| now.duration_since(finished) < KEEP_FINISHED)
        });
        let running = jobs
            .values()
            .filter(|job| job.lock().status == JobStatus::Running)
            .count();
        if running >= MAX_RUNNING {
            return Err(StartError::Busy);
        }
        // Finished jobs are only a cache: make room by dropping the oldest.
        while jobs.len() >= MAX_JOBS {
            let oldest = jobs
                .iter()
                .filter_map(|(id, job)| job.lock().finished.map(|at| (at, id.clone())))
                .min()
                .map(|(_, id)| id);
            match oldest {
                Some(id) => {
                    jobs.remove(&id);
                }
                None => return Err(StartError::Busy),
            }
        }
        let selected: Vec<&PageText> = pages
            .iter()
            .filter(|page| page.page >= first && page.page <= last)
            .collect();
        let results: Vec<PageResult> = selected
            .iter()
            .filter(|page| page.usable)
            .map(|page| PageResult {
                page: page.page,
                source: PageSource::TextLayer,
                chars: page.chars,
                text: page.text.clone(),
                error: None,
            })
            .collect();
        let text_layer_pages = results.len();
        let id = uuid::Uuid::new_v4().simple().to_string();
        let job = Arc::new(Job {
            id: id.clone(),
            started: now,
            pages_total: selected.len(),
            text_layer_pages,
            ocr_pages: selected.len() - text_layer_pages,
            cancel: Arc::new(AtomicBool::new(false)),
            inner: Mutex::new(Inner {
                status: JobStatus::Running,
                results,
                ocr_done: 0,
                finished: None,
                last_progress: now,
                error: None,
            }),
        });
        jobs.insert(id, Arc::clone(&job));
        Ok(job)
    }
}

/// Pages that still need OCR in `[first, last]`.
pub fn scan_pages(pages: &[PageText], first: u32, last: u32) -> Vec<u32> {
    pages
        .iter()
        .filter(|page| !page.usable && page.page >= first && page.page <= last)
        .map(|page| page.page)
        .collect()
}

type Render = tokio::task::JoinHandle<Result<Vec<u8>, String>>;

fn render(pdf: &Arc<PdfFile>, cancel: &Arc<AtomicBool>, page: u32) -> Render {
    let pdf = Arc::clone(pdf);
    let cancel = Arc::clone(cancel);
    tokio::task::spawn_blocking(move || {
        pdf.render_cancellable(page, Some(&cancel))
            .map(|rendered| rendered.png)
            .map_err(|error| {
                if matches!(error, PdfError::Cancelled) {
                    return "cancelled".to_owned();
                }
                tracing::warn!(error = %error, "page render failed");
                if error.is_renderer_missing() {
                    "internal_error".to_owned()
                } else {
                    "invalid_pdf".to_owned()
                }
            })
    })
}

/// Fails the job with `job_timeout` once it overruns or stops making progress.
async fn watchdog(job: &Job, job_timeout: Duration, stall_timeout: Duration, poll: Duration) {
    loop {
        tokio::time::sleep(poll).await;
        if let Some(code) = job.watchdog_reason(job_timeout, stall_timeout) {
            tracing::error!(job = %job.id, "document job exceeded its time bounds");
            job.fail(code);
            return;
        }
    }
}

/// Read every scanned page; the next page renders while the current one is OCR'd.
/// A watchdog fails the job if it overruns [`JOB_TIMEOUT`] or stalls for [`STALL_TIMEOUT`].
pub async fn run<O, V>(
    job: Arc<Job>,
    pdf: Arc<PdfFile>,
    scans: Vec<u32>,
    pipeline: Arc<ExtractionPipeline<O, V>>,
    scheduler: Arc<GpuScheduler>,
    interactive_waiting: Arc<AtomicUsize>,
) where
    O: OcrRecognizer + 'static,
    V: VisionProvider + 'static,
{
    let reading = read_pages(
        Arc::clone(&job),
        pdf,
        scans,
        pipeline,
        scheduler,
        interactive_waiting,
    );
    tokio::select! {
        () = reading => {}
        () = watchdog(&job, JOB_TIMEOUT, STALL_TIMEOUT, WATCHDOG_POLL) => {}
    }
}

async fn read_pages<O, V>(
    job: Arc<Job>,
    pdf: Arc<PdfFile>,
    scans: Vec<u32>,
    pipeline: Arc<ExtractionPipeline<O, V>>,
    scheduler: Arc<GpuScheduler>,
    interactive_waiting: Arc<AtomicUsize>,
) where
    O: OcrRecognizer + 'static,
    V: VisionProvider + 'static,
{
    let mut upcoming = scans.iter().copied();
    let mut current = upcoming
        .next()
        .map(|page| (page, render(&pdf, &job.cancel, page)));
    let mut failures = 0u32;
    while let Some((page, rendering)) = current.take() {
        if job.cancelled() {
            rendering.abort();
            job.finish(JobStatus::Cancelled, None);
            return;
        }
        current = upcoming
            .next()
            .map(|next| (next, render(&pdf, &job.cancel, next)));
        let outcome = match rendering.await {
            Ok(Ok(png)) => ocr_page(&job, &pipeline, &scheduler, &interactive_waiting, png).await,
            Ok(Err(code)) => Err(code),
            Err(_) => Err("internal_error".to_owned()),
        };
        match outcome {
            Ok(text) => {
                failures = 0;
                job.push(PageResult {
                    page,
                    source: PageSource::Ocr,
                    chars: text.chars().filter(|c| !c.is_whitespace()).count(),
                    text,
                    error: None,
                });
            }
            Err(code) if code == "cancelled" => {
                if let Some((_, pending)) = current.take() {
                    pending.abort();
                }
                job.finish(JobStatus::Cancelled, None);
                return;
            }
            Err(code) => {
                failures += 1;
                tracing::warn!(page, error = %code, "document page failed");
                job.push(PageResult {
                    page,
                    source: PageSource::Failed,
                    chars: 0,
                    text: String::new(),
                    error: Some(code),
                });
                if failures >= MAX_CONSECUTIVE_FAILURES {
                    if let Some((_, pending)) = current.take() {
                        pending.abort();
                    }
                    job.finish(JobStatus::Failed, Some("ocr_unavailable".to_owned()));
                    return;
                }
            }
        }
    }
    if job.cancelled() {
        job.finish(JobStatus::Cancelled, None);
    } else {
        job.finish(JobStatus::Done, None);
    }
}

/// OCR one page, waiting for a GPU slot (interactive requests share it).
async fn ocr_page<O, V>(
    job: &Job,
    pipeline: &Arc<ExtractionPipeline<O, V>>,
    scheduler: &GpuScheduler,
    interactive_waiting: &AtomicUsize,
    png: Vec<u8>,
) -> Result<String, String>
where
    O: OcrRecognizer + 'static,
    V: VisionProvider + 'static,
{
    let png = Arc::new(png);
    let deadline = Instant::now() + SLOT_WAIT;
    loop {
        if job.cancelled() {
            return Err("cancelled".to_owned());
        }
        // Interactive requests go first: hold off while one is waiting for the slot.
        let yielding_since = Instant::now();
        while interactive_waiting.load(Ordering::Relaxed) > 0
            && yielding_since.elapsed() < MAX_YIELD
        {
            tokio::time::sleep(YIELD_POLL).await;
        }
        let (pipeline, png) = (Arc::clone(pipeline), Arc::clone(&png));
        match scheduler
            .try_run(move || async move { pipeline.ocr_png(&png).await })
            .await
        {
            Ok(Ok(result)) => return Ok(result.text),
            Ok(Err(error)) => return Err(error.code().to_owned()),
            Err(SchedulerError::Saturated | SchedulerError::InsufficientVram { .. }) => {
                if Instant::now() >= deadline {
                    return Err("gpu_saturated".to_owned());
                }
                tokio::time::sleep(Duration::from_millis(500)).await;
            }
            Err(SchedulerError::Internal(_)) => return Err("internal_error".to_owned()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text_page(page: u32) -> PageText {
        PageText {
            page,
            chars: 100,
            usable: true,
            text: format!("page {page}"),
        }
    }

    #[test]
    fn a_full_store_drops_the_oldest_finished_job_instead_of_refusing() {
        let store = DocumentStore::default();
        let pages = [text_page(1)];
        let mut first = None;
        for _ in 0..MAX_JOBS {
            let job = store.start(&pages, 1, 1).unwrap();
            job.finish_done();
            first.get_or_insert_with(|| job.id().to_owned());
        }
        let extra = store.start(&pages, 1, 1).expect("room is made");
        assert!(store.get(extra.id()).is_some());
        assert!(
            store.get(first.as_deref().unwrap()).is_none(),
            "oldest dropped"
        );
    }

    #[test]
    fn running_jobs_are_limited_and_never_evicted() {
        let store = DocumentStore::default();
        let pages = [text_page(1)];
        for _ in 0..MAX_RUNNING {
            store.start(&pages, 1, 1).unwrap();
        }
        assert!(!store.has_capacity());
        assert_eq!(store.start(&pages, 1, 1).err(), Some(StartError::Busy));
    }

    #[tokio::test]
    async fn watchdog_fails_a_stalled_job_and_frees_its_slot() {
        let store = DocumentStore::default();
        let job = store.start(&[text_page(1)], 1, 1).unwrap();
        // Manually Running with no progress: stall bound trips.
        watchdog(
            &job,
            Duration::from_secs(60),
            Duration::from_millis(30),
            Duration::from_millis(10),
        )
        .await;
        let progress = job.progress();
        assert_eq!(progress.status, JobStatus::Failed);
        assert_eq!(progress.error.as_deref(), Some("job_timeout"));
        assert!(job.cancelled(), "helper processes are told to stop");
        assert_eq!(store.running_count(), 0);
    }

    #[tokio::test]
    async fn watchdog_honours_the_whole_job_bound_despite_progress() {
        let store = DocumentStore::default();
        let job = store.start(&[text_page(1)], 1, 1).unwrap();
        watchdog(
            &job,
            Duration::from_millis(30),
            Duration::from_secs(60),
            Duration::from_millis(10),
        )
        .await;
        assert_eq!(job.progress().error.as_deref(), Some("job_timeout"));
    }

    #[test]
    fn finishing_never_overwrites_a_failed_job() {
        let store = DocumentStore::default();
        let job = store.start(&[text_page(1)], 1, 1).unwrap();
        job.fail("job_timeout");
        job.finish_done();
        assert_eq!(job.progress().status, JobStatus::Failed);
    }

    #[test]
    fn a_finished_job_signals_cancel_to_stop_prefetched_renders() {
        let store = DocumentStore::default();
        let job = store.start(&[text_page(1)], 1, 1).unwrap();
        assert!(!job.cancelled());
        job.finish(JobStatus::Cancelled, None);
        assert!(job.cancelled());
    }

    #[test]
    fn a_failed_supervisor_marks_the_job_failed_once() {
        let store = DocumentStore::default();
        let job = store.start(&[text_page(1)], 1, 1).unwrap();
        job.fail("internal_error");
        job.fail("other");
        let progress = job.progress();
        assert_eq!(progress.status, JobStatus::Failed);
        assert_eq!(progress.error.as_deref(), Some("internal_error"));
    }
}
