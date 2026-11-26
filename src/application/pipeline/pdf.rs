use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::{self, JoinHandle};
use std::time::Duration;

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
) {
    let mut buffer = Vec::new();
    let result = reader
        .take(MAX_HELPER_OUTPUT_BYTES.saturating_add(1))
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
    let stdout_thread = thread::spawn(move || read_bounded(stdout, stdout_tx));
    let stderr_thread = thread::spawn(move || read_bounded(stderr, stderr_tx));

    let (stdout_bytes, stdout_count) = match stdout_rx.recv_timeout(timeout) {
        Ok(Ok(value)) => value,
        Ok(Err(error)) => {
            return Err(abort(
                &mut child,
                stdout_thread,
                stderr_thread,
                PdfError::HelperFailed(error.to_string()),
            ));
        }
        Err(RecvTimeoutError::Timeout) => {
            return Err(abort(
                &mut child,
                stdout_thread,
                stderr_thread,
                PdfError::Timeout,
            ));
        }
        Err(RecvTimeoutError::Disconnected) => {
            return Err(abort(
                &mut child,
                stdout_thread,
                stderr_thread,
                PdfError::HelperFailed("helper stdout reader stopped".to_owned()),
            ));
        }
    };
    if stdout_count as u64 > MAX_HELPER_OUTPUT_BYTES {
        return Err(abort(
            &mut child,
            stdout_thread,
            stderr_thread,
            PdfError::OutputTooLarge(MAX_HELPER_OUTPUT_BYTES),
        ));
    }

    let (stderr_bytes, stderr_count) = match stderr_rx.recv_timeout(timeout) {
        Ok(Ok(value)) => value,
        Ok(Err(error)) => {
            return Err(abort(
                &mut child,
                stdout_thread,
                stderr_thread,
                PdfError::HelperFailed(error.to_string()),
            ));
        }
        Err(RecvTimeoutError::Timeout) => {
            return Err(abort(
                &mut child,
                stdout_thread,
                stderr_thread,
                PdfError::Timeout,
            ));
        }
        Err(RecvTimeoutError::Disconnected) => {
            return Err(abort(
                &mut child,
                stdout_thread,
                stderr_thread,
                PdfError::HelperFailed("helper stderr reader stopped".to_owned()),
            ));
        }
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

/// Extracts the embedded text layer, never running OCR inside the service process.
pub fn extract_text_layer(path: &Path) -> Result<PdfTextLayerResult, PdfError> {
    run_helper_command(&mut helper_command(path), HELPER_TIMEOUT)
}
