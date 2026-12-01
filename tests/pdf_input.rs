//! PDF input is rendered to one PNG page by the helper before the VLM runs.
//! The renderer is replaced by a stub script so no PyMuPDF is needed.

mod support;

use base64::Engine as _;
use support::fixtures::{document_request, valid_png_fixture};
use support::scripted::pipeline;
use vision_assistant::application::pipeline::extraction::PipelineError;

#[tokio::test]
async fn a_pdf_page_is_rendered_and_analysed_as_an_image() {
    let dir = std::env::temp_dir().join(format!("va-pdf-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = valid_png_fixture(32, 32);
    let encoded = base64::engine::general_purpose::STANDARD.encode(&png);
    let script = dir.join("render.py");
    std::fs::write(
        &script,
        format!(
            "import argparse, json, sys\n\
             p = argparse.ArgumentParser(); p.add_argument('--pdf'); p.add_argument('--page', type=int)\n\
             a = p.parse_args()\n\
             if a.page > 3:\n    print('page out of range', file=sys.stderr); sys.exit(2)\n\
             print(json.dumps({{'pages': 3, 'page': a.page, 'png_base64': '{encoded}'}}))\n"
        ),
    )
    .unwrap();
    // Single test in this binary, so nothing else reads the variable concurrently.
    unsafe { std::env::set_var("VISION_ASSISTANT_PDF_RENDER_SCRIPT", &script) };

    let (pipeline, seen) = pipeline();
    let mut request = document_request();
    request.schema_id = Some("invoice_v1".to_owned());
    request.image.bytes = b"%PDF-1.7 not really".to_vec();
    request.image.mime = "application/pdf".to_owned();
    request.options.pdf_page = Some(2);

    let response = pipeline.run(request.clone()).await.unwrap();

    assert_eq!(response.source_pages, Some(3));
    {
        let seen = seen.lock().unwrap();
        assert_eq!(seen[0].1, png, "the VLM must see the rendered page");
        assert_eq!(seen[0].2, "image/png");
    }

    request.options.pdf_page = Some(9);
    let error = pipeline.run(request).await.unwrap_err();
    assert!(matches!(error, PipelineError::Preprocess(_)), "{error:?}");
    assert_eq!(error.code(), "invalid_image");

    let _ = std::fs::remove_dir_all(dir);
}
