use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant, SystemTime};

use serde::Deserialize;

const PYTHON: &str = "python3";
const MAX_DPI: &str = "250";
const HELPER_SCRIPT_ENV: &str = "VISION_ASSISTANT_OCR_SCRIPT";
const MAX_HELPER_OUTPUT_BYTES: u64 = 8 * 1024 * 1024;

pub const HELPER_TIMEOUT: Duration = Duration::from_secs(15);

#[derive(Debug, Clone, PartialEq)]
pub struct PdfTextLayerResult {
    pub text: String,
    pub confidence_hint: f32,
}

#[derive(Debug, thiserror::Error)]
pub enum PdfError {
    #[error("could not start PyMuPDF helper: {0}")]
    Spawn(io::Error),
    #[error("PyMuPDF helper failed: {0}")]
    HelperFailed(String),
    #[error("PyMuPDF helper returned invalid output: {0}")]
    InvalidOutput(String),
    #[error("PyMuPDF helper timed out")]
    Timeout,
    #[error("PyMuPDF helper output exceeds {0} bytes")]
    OutputTooLarge(u64),
    #[error("PyMuPDF helper cancelled")]
    Cancelled,
}

/// How often a waiting helper checks its cancel flag.
const CANCEL_POLL: Duration = Duration::from_millis(50);

type Captured = io::Result<(Vec<u8>, usize)>;

/// Waits for a reader thread until `deadline`, killing nothing itself.
fn wait_for(
    receiver: &Receiver<Captured>,
    deadline: Instant,
    cancel: Option<&AtomicBool>,
    what: &str,
) -> Result<(Vec<u8>, usize), PdfError> {
    loop {
        if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
            return Err(PdfError::Cancelled);
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(PdfError::Timeout);
        }
        match receiver.recv_timeout((deadline - now).min(CANCEL_POLL)) {
            Ok(Ok(value)) => return Ok(value),
            Ok(Err(error)) => return Err(PdfError::HelperFailed(error.to_string())),
            Err(RecvTimeoutError::Timeout) => {}
            Err(RecvTimeoutError::Disconnected) => {
                return Err(PdfError::HelperFailed(format!(
                    "helper {what} reader stopped"
                )));
            }
        }
    }
}

#[derive(Debug, Deserialize)]
struct HelperOutput {
    text: String,
    confidence_hint: f32,
}

/// Builds the helper invocation for an explicit script path, without a shell.
pub fn helper_command_with_script(pdf_path: &Path, script_path: &Path) -> Command {
    let mut command = Command::new(PYTHON);
    command
        .arg(script_path)
        .arg("--pdf")
        .arg(pdf_path)
        .arg("--max-dpi")
        .arg(MAX_DPI);
    command
}

/// Legacy single-call text-layer helper; whole-document reading uses `PdfFile::inspect`.
/// Uses `VISION_ASSISTANT_OCR_SCRIPT` when set, with the source-tree script as default.
pub fn helper_command(pdf_path: &Path) -> Command {
    let script = std::env::var_os(HELPER_SCRIPT_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("scripts")
                .join("ocr_text.py")
        });
    helper_command_with_script(pdf_path, &script)
}

fn read_bounded<R: Read + Send + 'static>(
    reader: R,
    sender: mpsc::Sender<io::Result<(Vec<u8>, usize)>>,
    limit: u64,
) {
    let mut buffer = Vec::new();
    let result = reader
        .take(limit.saturating_add(1))
        .read_to_end(&mut buffer);
    let _ = sender.send(result.map(|count| (buffer, count)));
}

fn abort(
    child: &mut Child,
    stdout_thread: JoinHandle<()>,
    stderr_thread: JoinHandle<()>,
    error: PdfError,
) -> PdfError {
    let _ = child.kill();
    let _ = child.wait();
    let _ = stdout_thread.join();
    let _ = stderr_thread.join();
    error
}

/// Runs a helper command with bounded output and a deadline, then parses its JSON.
pub fn run_helper_command(
    command: &mut Command,
    timeout: Duration,
) -> Result<PdfTextLayerResult, PdfError> {
    let stdout_bytes = run_helper_bytes(command, timeout)?;
    let parsed: HelperOutput = serde_json::from_slice(&stdout_bytes)
        .map_err(|error| PdfError::InvalidOutput(error.to_string()))?;
    if !parsed.confidence_hint.is_finite() || !(0.0..=1.0).contains(&parsed.confidence_hint) {
        return Err(PdfError::InvalidOutput(
            "confidence_hint out of range".to_owned(),
        ));
    }

    Ok(PdfTextLayerResult {
        text: parsed.text,
        confidence_hint: parsed.confidence_hint,
    })
}

/// Runs a helper command with bounded output and a deadline; returns stdout.
pub fn run_helper_bytes(command: &mut Command, timeout: Duration) -> Result<Vec<u8>, PdfError> {
    run_helper_bytes_limited(command, timeout, MAX_HELPER_OUTPUT_BYTES)
}

/// As [`run_helper_bytes`] with an explicit stdout limit.
pub fn run_helper_bytes_limited(
    command: &mut Command,
    timeout: Duration,
    max_output: u64,
) -> Result<Vec<u8>, PdfError> {
    run_helper_bytes_cancellable(command, timeout, max_output, None)
}

/// As [`run_helper_bytes_limited`]; when `cancel` becomes true the child is killed
/// within ~50 ms and `PdfError::Cancelled` is returned.
pub fn run_helper_bytes_cancellable(
    command: &mut Command,
    timeout: Duration,
    max_output: u64,
    cancel: Option<&AtomicBool>,
) -> Result<Vec<u8>, PdfError> {
    if cancel.is_some_and(|flag| flag.load(Ordering::Relaxed)) {
        return Err(PdfError::Cancelled);
    }
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(PdfError::Spawn)?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| PdfError::HelperFailed("helper stdout not piped".to_owned()))?;
    let stderr = child
        .stderr
        .take()
        .ok_or_else(|| PdfError::HelperFailed("helper stderr not piped".to_owned()))?;

    let (stdout_tx, stdout_rx) = mpsc::channel();
    let (stderr_tx, stderr_rx) = mpsc::channel();
    let stdout_thread = thread::spawn(move || read_bounded(stdout, stdout_tx, max_output));
    let stderr_thread =
        thread::spawn(move || read_bounded(stderr, stderr_tx, MAX_HELPER_OUTPUT_BYTES));
    let deadline = Instant::now() + timeout;

    let (stdout_bytes, stdout_count) = match wait_for(&stdout_rx, deadline, cancel, "stdout") {
        Ok(value) => value,
        Err(error) => return Err(abort(&mut child, stdout_thread, stderr_thread, error)),
    };
    if stdout_count as u64 > max_output {
        return Err(abort(
            &mut child,
            stdout_thread,
            stderr_thread,
            PdfError::OutputTooLarge(max_output),
        ));
    }

    let (stderr_bytes, stderr_count) = match wait_for(&stderr_rx, deadline, cancel, "stderr") {
        Ok(value) => value,
        Err(error) => return Err(abort(&mut child, stdout_thread, stderr_thread, error)),
    };
    if stderr_count as u64 > MAX_HELPER_OUTPUT_BYTES {
        return Err(abort(
            &mut child,
            stdout_thread,
            stderr_thread,
            PdfError::OutputTooLarge(MAX_HELPER_OUTPUT_BYTES),
        ));
    }

    let status = child.wait().map_err(PdfError::Spawn)?;
    let _ = stdout_thread.join();
    let _ = stderr_thread.join();
    if !status.success() {
        return Err(PdfError::HelperFailed(
            String::from_utf8_lossy(&stderr_bytes).trim().to_owned(),
        ));
    }

    Ok(stdout_bytes)
}

/// Extracts the embedded text layer, never running OCR inside the service process.
pub fn extract_text_layer(path: &Path) -> Result<PdfTextLayerResult, PdfError> {
    run_helper_command(&mut helper_command(path), HELPER_TIMEOUT)
}

const RENDER_SCRIPT_ENV: &str = "VISION_ASSISTANT_PDF_RENDER_SCRIPT";
const INSPECT_SCRIPT_ENV: &str = "VISION_ASSISTANT_PDF_INSPECT_SCRIPT";
/// Rendering one page is far quicker than OCR; this bounds a hostile file.
pub const RENDER_TIMEOUT: Duration = Duration::from_secs(30);
/// Stdout cap for the per-page text report (300 dense pages).
const MAX_INSPECT_OUTPUT_BYTES: u64 = 64 * 1024 * 1024;
/// Reading the text layer of up to 300 pages.
pub const INSPECT_TIMEOUT: Duration = Duration::from_secs(60);
/// Marker the helper prints when PyMuPDF is not installed (exit code 3).
const MISSING_RENDERER: &str = "PyMuPDF (import fitz) is required";

#[derive(Debug, Deserialize)]
struct RenderOutput {
    pages: u32,
    png_base64: String,
}

#[derive(Debug, Deserialize)]
struct InspectOutput {
    pages: Vec<PageText>,
}

/// One page's text layer: `usable` pages need no OCR.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
pub struct PageText {
    pub page: u32,
    pub chars: usize,
    pub usable: bool,
    pub text: String,
}

/// One rendered page and the document's page count.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenderedPage {
    pub png: Vec<u8>,
    pub pages: u32,
}

impl PdfError {
    /// The renderer is not installed: a deployment fault, not a bad upload.
    pub fn is_renderer_missing(&self) -> bool {
        match self {
            Self::Spawn(_) => true,
            Self::HelperFailed(message) => message.contains(MISSING_RENDERER),
            _ => false,
        }
    }
}

fn script_path(env_name: &str, file: &str) -> PathBuf {
    std::env::var_os(env_name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(env!("CARGO_MANIFEST_DIR"))
                .join("scripts")
                .join(file)
        })
}

/// A PDF held in a temp file for the helpers; removed when dropped.
#[derive(Debug)]
pub struct PdfFile {
    path: PathBuf,
}

impl PdfFile {
    pub fn create(pdf: &[u8]) -> Result<Self, PdfError> {
        let path = std::env::temp_dir().join(format!("va-{}.pdf", uuid::Uuid::new_v4()));
        if let Err(error) = std::fs::write(&path, pdf) {
            // A failed write (disk full) can leave a partial file behind.
            let _ = std::fs::remove_file(&path);
            return Err(PdfError::Spawn(error));
        }
        Ok(Self { path })
    }

    /// Text-layer report for every page (one helper run).
    pub fn inspect(&self) -> Result<Vec<PageText>, PdfError> {
        let mut command = Command::new(PYTHON);
        command
            .arg(script_path(INSPECT_SCRIPT_ENV, "pdf_inspect.py"))
            .arg("--pdf")
            .arg(&self.path);
        let parsed: InspectOutput = serde_json::from_slice(&run_helper_bytes_limited(
            &mut command,
            INSPECT_TIMEOUT,
            MAX_INSPECT_OUTPUT_BYTES,
        )?)
        .map_err(|error| PdfError::InvalidOutput(error.to_string()))?;
        Ok(parsed.pages)
    }

    /// Render `page` (1-based) to PNG.
    pub fn render(&self, page: u32) -> Result<RenderedPage, PdfError> {
        self.render_cancellable(page, None)
    }

    /// As [`Self::render`]; setting `cancel` kills the helper process promptly.
    pub fn render_cancellable(
        &self,
        page: u32,
        cancel: Option<&AtomicBool>,
    ) -> Result<RenderedPage, PdfError> {
        use base64::Engine as _;

        let mut command = Command::new(PYTHON);
        command
            .arg(script_path(RENDER_SCRIPT_ENV, "render_pdf.py"))
            .arg("--pdf")
            .arg(&self.path)
            .arg("--page")
            .arg(page.to_string());
        let parsed: RenderOutput = serde_json::from_slice(&run_helper_bytes_cancellable(
            &mut command,
            RENDER_TIMEOUT,
            MAX_HELPER_OUTPUT_BYTES,
            cancel,
        )?)
        .map_err(|error| PdfError::InvalidOutput(error.to_string()))?;
        let png = base64::engine::general_purpose::STANDARD
            .decode(parsed.png_base64)
            .map_err(|error| PdfError::InvalidOutput(error.to_string()))?;
        Ok(RenderedPage {
            png,
            pages: parsed.pages,
        })
    }
}

impl Drop for PdfFile {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}

/// Renders `page` (1-based) of a PDF to PNG in a bounded helper process.
pub fn render_page(pdf: &[u8], page: u32) -> Result<RenderedPage, PdfError> {
    PdfFile::create(pdf)?.render(page)
}

/// Temp PDFs older than this are leftovers of a crashed process.
pub const STALE_TEMP_AGE: Duration = Duration::from_secs(60 * 60);

/// Removes `va-*.pdf` files in `dir` last modified more than `max_age` ago.
pub fn sweep_stale_temp_files_in(dir: &Path, max_age: Duration) -> usize {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return 0;
    };
    let now = SystemTime::now();
    let mut removed = 0;
    for entry in entries.flatten() {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if !(name.starts_with("va-") && name.ends_with(".pdf")) {
            continue;
        }
        let stale = entry
            .metadata()
            .ok()
            .filter(|meta| meta.is_file())
            .and_then(|meta| meta.modified().ok())
            .and_then(|modified| now.duration_since(modified).ok())
            .is_some_and(|age| age > max_age);
        if stale && std::fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

/// Startup sweep of the system temp dir; returns how many files were removed.
pub fn sweep_stale_temp_files() -> usize {
    sweep_stale_temp_files_in(&std::env::temp_dir(), STALE_TEMP_AGE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sweep_removes_only_old_va_pdfs() {
        let dir = std::env::temp_dir().join(format!("va-sweep-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&dir).unwrap();
        let old = dir.join("va-old.pdf");
        let fresh = dir.join("va-fresh.pdf");
        let other = dir.join("keep-old.pdf");
        for path in [&old, &fresh, &other] {
            std::fs::write(path, b"x").unwrap();
        }
        let long_ago = SystemTime::now() - Duration::from_secs(2 * 3600);
        for path in [&old, &other] {
            std::fs::File::options()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(long_ago)
                .unwrap();
        }
        assert_eq!(sweep_stale_temp_files_in(&dir, STALE_TEMP_AGE), 1);
        assert!(!old.exists() && fresh.exists() && other.exists());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn cancel_kills_a_running_helper_promptly() {
        let cancel = std::sync::Arc::new(AtomicBool::new(false));
        let flag = std::sync::Arc::clone(&cancel);
        let setter = thread::spawn(move || {
            thread::sleep(Duration::from_millis(200));
            flag.store(true, Ordering::Relaxed);
        });
        let mut command = Command::new("sleep");
        command.arg("30");
        let started = Instant::now();
        let result = run_helper_bytes_cancellable(
            &mut command,
            Duration::from_secs(30),
            MAX_HELPER_OUTPUT_BYTES,
            Some(&cancel),
        );
        setter.join().unwrap();
        assert!(matches!(result, Err(PdfError::Cancelled)));
        assert!(started.elapsed() < Duration::from_secs(5));
    }

    #[test]
    fn helper_deadline_still_applies() {
        let mut command = Command::new("sleep");
        command.arg("30");
        let result = run_helper_bytes(&mut command, Duration::from_millis(200));
        assert!(matches!(result, Err(PdfError::Timeout)));
    }
}
