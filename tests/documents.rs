//! Whole-document jobs: text-layer pages are free, scanned pages are OCR'd.
//! The PDF helpers are replaced by stub scripts, so no PyMuPDF is needed.

mod support;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use base64::Engine as _;
use serde_json::{Value, json};
use support::fixtures::valid_png_fixture;
use support::scripted::pipeline;
use tower::ServiceExt;
use vision_assistant::adapters::inbound::http::routes::{AppState, router_with_state};
use vision_assistant::application::gpu_scheduler::GpuScheduler;

async fn call(
    app: &axum::Router,
    method: &str,
    uri: &str,
    body: Option<Value>,
) -> (StatusCode, Value) {
    let mut builder = Request::builder().method(method).uri(uri);
    let body = match body {
        Some(value) => {
            builder = builder.header(header::CONTENT_TYPE, "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    let response = app
        .clone()
        .oneshot(builder.body(body).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = axum::body::to_bytes(response.into_body(), usize::MAX)
        .await
        .unwrap();
    (
        status,
        serde_json::from_slice(&bytes).unwrap_or(Value::Null),
    )
}

fn start_body(extra: Value) -> Value {
    let mut body = json!({
        "privacy_mode": "local_strict",
        "file": { "bytes": base64::engine::general_purpose::STANDARD.encode(b"%PDF-1.7 stub"), "mime": "application/pdf" },
    });
    for (key, value) in extra.as_object().unwrap() {
        body[key] = value.clone();
    }
    body
}

async fn wait_done(app: &axum::Router, id: &str) -> Value {
    for _ in 0..200 {
        let (_, progress) = call(app, "GET", &format!("/v1/documents/{id}"), None).await;
        if progress["status"] != "running" {
            return progress;
        }
        tokio::time::sleep(std::time::Duration::from_millis(25)).await;
    }
    panic!("job did not finish");
}

#[tokio::test]
async fn text_layer_pages_are_free_and_scans_are_ocrd_in_order() {
    let dir = std::env::temp_dir().join(format!("va-doc-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = base64::engine::general_purpose::STANDARD.encode(valid_png_fixture(40, 40));
    // Pages 1 and 3 have a usable text layer; 2, 4 and 5 are scans.
    std::fs::write(
        dir.join("stub_inspect.py"),
        "import json\n\
         pages = [{'page': n, 'chars': 200 if n in (1, 3) else 0, 'usable': n in (1, 3),\n\
                   'text': f'layer {n}' if n in (1, 3) else ''} for n in range(1, 6)]\n\
         print(json.dumps({'pages': pages}))\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("stub_render.py"),
        format!(
            "import argparse, json\n\
             p = argparse.ArgumentParser(); p.add_argument('--pdf'); p.add_argument('--page', type=int)\n\
             a = p.parse_args()\n\
             print(json.dumps({{'pages': 5, 'page': a.page, 'png_base64': '{png}'}}))\n"
        ),
    )
    .unwrap();
    // Single test in this binary, so nothing else reads the variables concurrently.
    unsafe {
        std::env::set_var(
            "VISION_ASSISTANT_PDF_INSPECT_SCRIPT",
            dir.join("stub_inspect.py"),
        );
        std::env::set_var(
            "VISION_ASSISTANT_PDF_RENDER_SCRIPT",
            dir.join("stub_render.py"),
        );
    }
    let (pipeline, _) = pipeline();
    let app = router_with_state(AppState::new(pipeline, GpuScheduler::default()));

    // The cap is checked before any OCR runs.
    let (status, body) = call(
        &app,
        "POST",
        "/v1/documents",
        Some(start_body(json!({"max_ocr_pages": 2}))),
    )
    .await;
    assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE, "{body}");
    assert_eq!(body["error"], "too_many_pages");
    assert_eq!(body["ocr_pages"], 3);

    let (status, started) = call(&app, "POST", "/v1/documents", Some(start_body(json!({})))).await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    assert_eq!(started["pages_total"], 5);
    assert_eq!(started["text_layer_pages"], 2);
    assert_eq!(started["ocr_pages"], 3);
    let id = started["job_id"].as_str().unwrap().to_owned();

    let progress = wait_done(&app, &id).await;
    if progress["status"] != "done" {
        let (_, r) = call(&app, "GET", &format!("/v1/documents/{id}/result"), None).await;
        panic!("{progress} {r}");
    }
    assert_eq!(progress["pages_done"], 5);
    assert_eq!(progress["ocr_done"], 3);
    assert_eq!(progress["failed_pages"], 0);

    let (_, result) = call(&app, "GET", &format!("/v1/documents/{id}/result"), None).await;
    let pages = result["pages"].as_array().unwrap();
    let order: Vec<u64> = pages.iter().map(|p| p["page"].as_u64().unwrap()).collect();
    assert_eq!(order, [1, 2, 3, 4, 5]);
    assert_eq!(pages[0]["source"], "text_layer");
    assert_eq!(pages[0]["text"], "layer 1");
    assert_eq!(pages[1]["source"], "ocr");
    assert!(pages[1]["text"].as_str().unwrap().contains("CÔNG TY ABC"));

    // A page range limits the work.
    let (_, ranged) = call(
        &app,
        "POST",
        "/v1/documents",
        Some(start_body(json!({"page_from": 3, "page_to": 4}))),
    )
    .await;
    assert_eq!(ranged["pages_total"], 2);
    assert_eq!(ranged["text_layer_pages"], 1);
    assert_eq!(ranged["ocr_pages"], 1);

    // Anything that is not a PDF is refused, and unknown jobs are 404.
    let mut not_pdf = start_body(json!({}));
    not_pdf["file"]["bytes"] = json!(base64::engine::general_purpose::STANDARD.encode(b"hello"));
    let (status, body) = call(&app, "POST", "/v1/documents", Some(not_pdf)).await;
    assert_eq!(
        (status, body["error"].as_str()),
        (StatusCode::BAD_REQUEST, Some("invalid_pdf"))
    );
    let (status, _) = call(&app, "GET", "/v1/documents/nope", None).await;
    assert_eq!(status, StatusCode::NOT_FOUND);

    let _ = std::fs::remove_dir_all(dir);
}
