//! Whole-document reading over HTTP: start a job, poll progress, fetch pages.

use std::sync::Arc;

use axum::{
    Json,
    extract::{Path, State},
    http::StatusCode,
    response::{IntoResponse, Response},
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::routes::AppState;
use crate::application::documents::{self, StartError, scan_pages};
use crate::application::pipeline::pdf::PdfFile;
use crate::domain::model::{ImageInput, PrivacyMode};
use crate::domain::policy::PolicyGate;
use crate::domain::ports::{OcrRecognizer, VisionProvider};

/// Rough seconds per scanned page, for the estimate shown to callers.
const ESTIMATE_SECS_PER_OCR_PAGE: usize = 6;
const MAX_PDF_BYTES: usize = 25 * 1024 * 1024;

#[derive(Debug, Deserialize)]
pub(super) struct StartRequest {
    privacy_mode: PrivacyMode,
    file: ImageInput,
    #[serde(default)]
    page_from: Option<u32>,
    #[serde(default)]
    page_to: Option<u32>,
    /// Refuse the job when more scanned pages than this need OCR.
    #[serde(default)]
    max_ocr_pages: Option<u32>,
}

fn error(status: StatusCode, body: Value) -> Response {
    (status, Json(body)).into_response()
}

pub(super) async fn start<O, V>(
    State(state): State<AppState<O, V>>,
    Json(request): Json<StartRequest>,
) -> Response
where
    O: OcrRecognizer + 'static,
    V: VisionProvider + 'static,
{
    let pipeline = state.pipeline();
    if pipeline.ocr_is_remote() && !PolicyGate::new().cloud_content_allowed(request.privacy_mode) {
        return error(StatusCode::FORBIDDEN, json!({ "error": "policy_denied" }));
    }
    if !state.documents().has_capacity() {
        return error(
            StatusCode::TOO_MANY_REQUESTS,
            json!({ "error": "documents_busy", "retry_after": 15 }),
        );
    }
    let bytes = request.file.bytes;
    if !bytes.starts_with(b"%PDF-") || bytes.len() > MAX_PDF_BYTES {
        return error(StatusCode::BAD_REQUEST, json!({ "error": "invalid_pdf" }));
    }
    let inspected = tokio::task::spawn_blocking(move || {
        let file = PdfFile::create(&bytes)?;
        let pages = file.inspect()?;
        Ok::<_, crate::application::pipeline::pdf::PdfError>((file, pages))
    })
    .await;
    let (file, pages) = match inspected {
        Ok(Ok(done)) => done,
        Ok(Err(failure)) if failure.is_renderer_missing() => {
            tracing::error!(error = %failure, "PDF helper unavailable");
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "internal_error" }),
            );
        }
        Ok(Err(_)) => return error(StatusCode::BAD_REQUEST, json!({ "error": "invalid_pdf" })),
        Err(_) => {
            return error(
                StatusCode::INTERNAL_SERVER_ERROR,
                json!({ "error": "internal_error" }),
            );
        }
    };

    let total = u32::try_from(pages.len()).unwrap_or(u32::MAX);
    let first = request.page_from.unwrap_or(1).max(1);
    let last = request.page_to.unwrap_or(total).min(total);
    if first > last {
        return error(StatusCode::BAD_REQUEST, json!({ "error": "invalid_pdf" }));
    }
    let scans = scan_pages(&pages, first, last);
    if let Some(max) = request.max_ocr_pages
        && scans.len() > max as usize
    {
        return error(
            StatusCode::PAYLOAD_TOO_LARGE,
            json!({
                "error": "too_many_pages",
                "ocr_pages": scans.len(),
                "max_ocr_pages": max,
            }),
        );
    }
    let store = state.documents();
    let job = match store.start(&pages, first, last) {
        Ok(job) => job,
        Err(StartError::Busy) => {
            return error(
                StatusCode::TOO_MANY_REQUESTS,
                json!({ "error": "documents_busy", "retry_after": 15 }),
            );
        }
    };
    let progress = job.progress();
    if scans.is_empty() {
        job.finish_done();
    } else {
        let worker = tokio::spawn(documents::run(
            Arc::clone(&job),
            Arc::new(file),
            scans.clone(),
            pipeline,
            state.scheduler(),
            state.interactive_waiting(),
        ));
        // A panic inside the job must not leave it "running" forever.
        let watched = Arc::clone(&job);
        tokio::spawn(async move {
            if worker.await.is_err() {
                watched.fail("internal_error");
            }
        });
    }
    (
        StatusCode::ACCEPTED,
        Json(json!({
            "job_id": job.id(),
            "pages_total": progress.pages_total,
            "text_layer_pages": progress.text_layer_pages,
            "ocr_pages": progress.ocr_pages,
            "estimated_seconds": scans.len() * ESTIMATE_SECS_PER_OCR_PAGE,
        })),
    )
        .into_response()
}

fn not_found() -> Response {
    error(StatusCode::NOT_FOUND, json!({ "error": "job_not_found" }))
}

pub(super) async fn progress<O, V>(
    State(state): State<AppState<O, V>>,
    Path(id): Path<String>,
) -> Response
where
    O: OcrRecognizer + 'static,
    V: VisionProvider + 'static,
{
    match state.documents().get(&id) {
        Some(job) => Json(job.progress()).into_response(),
        None => not_found(),
    }
}

pub(super) async fn result<O, V>(
    State(state): State<AppState<O, V>>,
    Path(id): Path<String>,
) -> Response
where
    O: OcrRecognizer + 'static,
    V: VisionProvider + 'static,
{
    match state.documents().get(&id) {
        Some(job) => {
            Json(json!({ "progress": job.progress(), "pages": job.pages() })).into_response()
        }
        None => not_found(),
    }
}

pub(super) async fn cancel<O, V>(
    State(state): State<AppState<O, V>>,
    Path(id): Path<String>,
) -> Response
where
    O: OcrRecognizer + 'static,
    V: VisionProvider + 'static,
{
    if state.documents().cancel(&id) {
        (
            StatusCode::ACCEPTED,
            Json(json!({ "status": "cancelling" })),
        )
            .into_response()
    } else {
        not_found()
    }
}
