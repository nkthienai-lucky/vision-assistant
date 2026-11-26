use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;

const PYTHON: &str = "python3";
const MAX_DPI: &str = "150";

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
}

#[derive(Debug, Deserialize)]
struct HelperOutput {
    text: String,
    confidence_hint: f32,
}

/// Builds the helper invocation without a shell; each argument stays a single value.
pub fn helper_command(pdf_path: &Path) -> Command {
    let script = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("scripts")
        .join("ocr_text.py");
    let mut command = Command::new(PYTHON);
    command
        .arg(script)
        .arg("--pdf")
        .arg(pdf_path)
        .arg("--max-dpi")
        .arg(MAX_DPI);
    command
}

/// Extracts the embedded text layer, never running OCR inside the service process.
pub fn extract_text_layer(path: &Path) -> Result<PdfTextLayerResult, PdfError> {
    let output = helper_command(path).output().map_err(PdfError::Spawn)?;
    if !output.status.success() {
        return Err(PdfError::HelperFailed(
            String::from_utf8_lossy(&output.stderr).trim().to_owned(),
        ));
    }

    let parsed: HelperOutput = serde_json::from_slice(&output.stdout)
        .map_err(|e| PdfError::InvalidOutput(e.to_string()))?;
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
