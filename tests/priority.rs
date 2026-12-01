//! A running document job must not starve interactive requests: they wait for
//! the next page boundary instead of being refused as `gpu_saturated`.

mod support;

use axum::body::Body;
use axum::http::{Request, StatusCode, header};
use base64::Engine as _;
use serde_json::{Value, json};
use support::fixtures::{document_request, valid_png_fixture};
use support::scripted::pipeline_with_slow_ocr;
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

#[tokio::test]
async fn an_interactive_request_gets_in_between_pages() {
    let dir = std::env::temp_dir().join(format!("va-prio-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let png = base64::engine::general_purpose::STANDARD.encode(valid_png_fixture(40, 40));
    std::fs::write(
        dir.join("stub_inspect.py"),
        "import json\nprint(json.dumps({'pages': [{'page': n, 'chars': 0, 'usable': False, 'text': ''} for n in range(1, 7)]}))\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("stub_render.py"),
        format!(
            "import argparse, json\n\
             p = argparse.ArgumentParser(); p.add_argument('--pdf'); p.add_argument('--page', type=int)\n\
             a = p.parse_args()\n\
             print(json.dumps({{'pages': 6, 'page': a.page, 'png_base64': '{png}'}}))\n"
        ),
    )
    .unwrap();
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
    // Six scanned pages, 400 ms each: the job holds the slot for ~2.4 s.
    let app = router_with_state(AppState::new(
        pipeline_with_slow_ocr(400),
        GpuScheduler::default(),
    ));

    let (status, started) = call(
        &app,
        "POST",
        "/v1/documents",
        Some(json!({
            "privacy_mode": "local_strict",
            "file": { "bytes": base64::engine::general_purpose::STANDARD.encode(b"%PDF-1.7 stub"), "mime": "application/pdf" },
        })),
    )
    .await;
    assert_eq!(status, StatusCode::ACCEPTED, "{started}");
    let id = started["job_id"].as_str().unwrap().to_owned();
    tokio::time::sleep(std::time::Duration::from_millis(250)).await;

    // The slot is held by the job now; an interactive request must still succeed.
    let mut analyze = document_request();
    analyze.schema_id = Some("invoice_v1".to_owned());
    let (status, body) = call(
        &app,
        "POST",
        "/v1/analyze",
        Some(serde_json::to_value(&analyze).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::OK, "{body}");

    // ...and it got in before the job finished.
    let (_, progress) = call(&app, "GET", &format!("/v1/documents/{id}"), None).await;
    assert_eq!(
        progress["status"], "running",
        "the request should not have waited for the whole job: {progress}"
    );

    // The job still completes afterwards.
    for _ in 0..200 {
        let (_, progress) = call(&app, "GET", &format!("/v1/documents/{id}"), None).await;
        if progress["status"] == "done" {
            assert_eq!(progress["pages_done"], 6);
            let _ = std::fs::remove_dir_all(dir);
            return;
        }
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    }
    panic!("job did not finish");
}

#[tokio::test]
async fn without_a_job_a_saturated_gpu_is_still_refused_at_once() {
    // No document job registered: the fast-fail contract is unchanged.
    let app = router_with_state(AppState::new(
        pipeline_with_slow_ocr(0),
        GpuScheduler::new(0),
    ));
    let mut analyze = document_request();
    analyze.schema_id = Some("invoice_v1".to_owned());
    let started = std::time::Instant::now();
    let (status, body) = call(
        &app,
        "POST",
        "/v1/analyze",
        Some(serde_json::to_value(&analyze).unwrap()),
    )
    .await;
    assert_eq!(status, StatusCode::SERVICE_UNAVAILABLE, "{body}");
    assert_eq!(body["error"], "gpu_saturated");
    assert!(started.elapsed() < std::time::Duration::from_secs(1));
}
