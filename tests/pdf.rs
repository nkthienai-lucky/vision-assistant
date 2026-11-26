use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use vision_assistant::application::pipeline::pdf::{
    PdfError, helper_command, helper_command_with_script, run_helper_command,
};

#[test]
fn helper_command_passes_pdf_path_and_bounded_dpi_as_separate_args() {
    let pdf = Path::new("/tmp/a pdf with spaces.pdf");
    let command = helper_command(pdf);

    assert_eq!(command.get_program(), OsStr::new("python3"));
    let args: Vec<_> = command.get_args().collect();
    assert_eq!(
        args.len(),
        5,
        "expected: script --pdf <path> --max-dpi <dpi>"
    );

    let script = PathBuf::from(args[0]);
    assert!(script.is_absolute());
    assert!(script.ends_with("scripts/ocr_text.py"));
    assert_eq!(args[1], "--pdf");
    assert_eq!(args[2], pdf.as_os_str());
    assert_eq!(args[3], "--max-dpi");
    assert_eq!(args[4], "250");
}

#[test]
fn helper_command_uses_explicit_script_override() {
    let pdf = Path::new("doc.pdf");
    let script = Path::new("/opt/vision/ocr_text.py");
    let command = helper_command_with_script(pdf, script);

    let args: Vec<_> = command.get_args().collect();
    assert_eq!(args[0], script.as_os_str());
    assert_eq!(args[1], "--pdf");
    assert_eq!(args[2], pdf.as_os_str());
}

#[test]
fn helper_output_is_bounded() {
    let mut command = Command::new("python3");
    command.arg("-c").arg("print('x' * (9 * 1024 * 1024))");

    let error = run_helper_command(&mut command, Duration::from_secs(5))
        .expect_err("oversized helper output must fail");
    assert!(matches!(error, PdfError::OutputTooLarge(_)));
}

#[test]
fn helper_run_times_out_slow_processes() {
    let mut command = Command::new("python3");
    command.arg("-c").arg("import time; time.sleep(5)");

    let error = run_helper_command(&mut command, Duration::from_millis(200))
        .expect_err("a slow helper must time out");
    assert!(matches!(error, PdfError::Timeout));
}

#[test]
fn helper_run_parses_valid_json() {
    let mut command = Command::new("python3");
    command
        .arg("-c")
        .arg("print('{\"text\":\"hello\",\"confidence_hint\":0.5}')");

    let result = run_helper_command(&mut command, Duration::from_secs(5))
        .expect("valid helper JSON must parse");
    assert_eq!(result.text, "hello");
    assert_eq!(result.confidence_hint, 0.5);
}
