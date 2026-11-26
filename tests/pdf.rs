use std::ffi::OsStr;
use std::path::{Path, PathBuf};

use vision_assistant::application::pipeline::pdf::helper_command;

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
    assert_eq!(args[4], "150");
}
