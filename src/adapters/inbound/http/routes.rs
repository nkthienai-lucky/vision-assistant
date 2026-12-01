use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use axum::{
    Json, Router,
    extract::State,
    http::{StatusCode, header},
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};

use crate::adapters::outgoing::provider::mock::{MockOcr, MockProvider};
use crate::application::documents::DocumentStore;
use crate::application::gpu_scheduler::{
    GpuScheduler, MIN_FREE_VRAM_MIB, RETRY_AFTER_SECS, SchedulerError,
};
use crate::application::pipeline::extraction::{ExtractionPipeline, PipelineError, TraceSink};
use crate::application::pipeline::preprocess::Limits;
use crate::domain::model::{AnalyzeRequest, AnalyzeResponse, ProviderKind};
use crate::domain::ports::{OcrRecognizer, ProviderError, VisionProvider};

/// Worst-case JSON encoding of the 25 MiB image contract (4 bytes per byte).
pub const MAX_REQUEST_BODY_BYTES: usize = 128 * 1024 * 1024;

/// Dependencies shared by HTTP handlers. Adapters build this state at startup;
/// handlers only call the application pipeline through it.
pub struct AppState<O, V> {
    pipeline: Arc<ExtractionPipeline<O, V>>,
    scheduler: Arc<GpuScheduler>,
    documents: Arc<DocumentStore>,
    /// Interactive requests currently waiting for the GPU slot; document jobs
    /// hold off between pages while this is above zero.
    interactive_waiting: Arc<AtomicUsize>,
}

impl<O, V> Clone for AppState<O, V> {
    fn clone(&self) -> Self {
        Self {
            pipeline: Arc::clone(&self.pipeline),
            scheduler: Arc::clone(&self.scheduler),
            documents: Arc::clone(&self.documents),
            interactive_waiting: Arc::clone(&self.interactive_waiting),
        }
    }
}

impl<O: OcrRecognizer + 'static, V: VisionProvider + 'static> AppState<O, V> {
    pub fn new(pipeline: ExtractionPipeline<O, V>, scheduler: GpuScheduler) -> Self {
        Self {
            pipeline: Arc::new(pipeline),
            scheduler: Arc::new(scheduler),
            documents: Arc::new(DocumentStore::default()),
            interactive_waiting: Arc::new(AtomicUsize::new(0)),
        }
    }

    pub(super) fn interactive_waiting(&self) -> Arc<AtomicUsize> {
        Arc::clone(&self.interactive_waiting)
    }

    pub(super) fn documents(&self) -> Arc<DocumentStore> {
        Arc::clone(&self.documents)
    }

    pub(super) fn pipeline(&self) -> Arc<ExtractionPipeline<O, V>> {
        Arc::clone(&self.pipeline)
    }

    pub(super) fn scheduler(&self) -> Arc<GpuScheduler> {
        Arc::clone(&self.scheduler)
    }
}

struct NoopTrace;

impl TraceSink for NoopTrace {
    fn record(&self, _event: &'static str) {}
}

/// Router backed by an offline mock stack. Production wiring uses
/// [`router_with_state`] with the configured providers.
pub fn router() -> Router {
    let pipeline = ExtractionPipeline::new(
        ProviderKind::Mock,
        MockOcr,
        MockProvider::new(),
        Limits::default(),
        Arc::new(NoopTrace),
    );
    router_with_state(AppState::new(pipeline, GpuScheduler::default()))
}

/// Offline mock router with an owner token configured. Used by auth tests and
/// by any deployment that exposes the gateway outside loopback.
pub fn router_with_token(token: String) -> Router {
    let pipeline = ExtractionPipeline::new(
        ProviderKind::Mock,
        MockOcr,
        MockProvider::new(),
        Limits::default(),
        Arc::new(NoopTrace),
    );
    router_with_state_and_token(
        AppState::new(pipeline, GpuScheduler::default()),
        Some(token),
    )
}

pub fn router_with_state<O, V>(state: AppState<O, V>) -> Router
where
    O: OcrRecognizer + 'static,
    V: VisionProvider + 'static,
{
    router_with_state_and_token(state, None)
}

pub fn router_with_state_and_token<O, V>(state: AppState<O, V>, token: Option<String>) -> Router
where
    O: OcrRecognizer + 'static,
    V: VisionProvider + 'static,
{
    let token = Arc::new(token);
    Router::new()
        .route("/health", get(health))
        .route("/v1/analyze", post(analyze::<O, V>))
        .route(
            "/v1/analyze/stream",
            post(super::sse::analyze_stream::<O, V>),
        )
        .route("/v1/documents", post(super::documents::start::<O, V>))
        .route(
            "/v1/documents/{id}",
            get(super::documents::progress::<O, V>).delete(super::documents::cancel::<O, V>),
        )
        .route(
            "/v1/documents/{id}/result",
            get(super::documents::result::<O, V>),
        )
        .layer(axum::middleware::from_fn(super::trace::trace_layer))
        .layer(axum::middleware::from_fn(
            move |request: axum::extract::Request, next: axum::middleware::Next| {
                let gate = Arc::clone(&token);
                async move { require_token(gate.as_deref(), request, next).await }
            },
        ))
        // The contract sends image bytes as a JSON number array, so a 25 MiB
        // image can be ~100 MiB on the wire. Preflight still enforces the
        // decoded byte and pixel caps; this limit only stops unbounded bodies.
        .layer(axum::extract::DefaultBodyLimit::max(MAX_REQUEST_BODY_BYTES))
        .with_state(state)
}

async fn require_token(
    expected: Option<&str>,
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let Some(expected) = expected else {
        return next.run(request).await;
    };
    // Health stays public so uptime probes work without credentials.
    if request.uri().path() == "/health" {
        return next.run(request).await;
    }
    let supplied = request
        .headers()
        .get(header::AUTHORIZATION)
        .and_then(|value| value.to_str().ok())
        .and_then(|value| value.strip_prefix("Bearer "))
        .unwrap_or_default();
    if constant_time_eq(expected.as_bytes(), supplied.as_bytes()) {
        next.run(request).await
    } else {
        (
            StatusCode::UNAUTHORIZED,
            Json(json!({ "error": "unauthorized" })),
        )
            .into_response()
    }
}

fn constant_time_eq(expected: &[u8], supplied: &[u8]) -> bool {
    // Compare every byte of the expected token; length mismatch still costs a
    // full pass so the response time does not reveal the token length.
    let mut difference = (expected.len() ^ supplied.len()) as u8;
    for (index, byte) in expected.iter().enumerate() {
        let other = supplied.get(index).copied().unwrap_or(0);
        difference |= byte ^ other;
    }
    difference == 0
}

async fn health() -> Json<Value> {
    Json(json!({ "status": "ok" }))
}

async fn analyze<O, V>(
    State(state): State<AppState<O, V>>,
    Json(request): Json<AnalyzeRequest>,
) -> Result<Json<AnalyzeResponse>, ApiError>
where
    O: OcrRecognizer + 'static,
    V: VisionProvider + 'static,
{
    let request_id = request.request_id.clone();
    let response = run_with_priority(&state, request)
        .await
        .map_err(ApiError::from)?;
    let response = response.map_err(|error| {
        // Code only: provider messages can quote prompt or document text.
        tracing::warn!(request_id = %request_id, error = error.code(), "analysis failed");
        ApiError::from(error)
    })?;
    Ok(Json(response))
}

/// How long an interactive request waits for the GPU while a document job runs.
const INTERACTIVE_WAIT: Duration = Duration::from_secs(20);
const INTERACTIVE_POLL: Duration = Duration::from_millis(100);

/// Registers a waiting interactive request; unregisters on drop (also on cancel).
struct WaitGuard(Arc<AtomicUsize>);

impl WaitGuard {
    fn new(counter: Arc<AtomicUsize>) -> Self {
        counter.fetch_add(1, Ordering::Relaxed);
        Self(counter)
    }
}

impl Drop for WaitGuard {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

/// Admit an interactive request. When the GPU is busy only because a document
/// job holds it, wait (the job yields between pages) instead of failing fast;
/// with no job running a saturated GPU is still reported immediately.
async fn run_with_priority<O, V>(
    state: &AppState<O, V>,
    request: AnalyzeRequest,
) -> Result<Result<AnalyzeResponse, PipelineError>, SchedulerError>
where
    O: OcrRecognizer + 'static,
    V: VisionProvider + 'static,
{
    let request = Arc::new(request);
    let deadline = Instant::now() + INTERACTIVE_WAIT;
    let mut waiting = None;
    loop {
        let (pipeline, shared) = (Arc::clone(&state.pipeline), Arc::clone(&request));
        let attempt = state
            .scheduler
            .try_run(move || async move { pipeline.run((*shared).clone()).await })
            .await;
        match attempt {
            Err(SchedulerError::Saturated)
                if state.documents.running_count() > 0 && Instant::now() < deadline =>
            {
                waiting
                    .get_or_insert_with(|| WaitGuard::new(Arc::clone(&state.interactive_waiting)));
                tokio::time::sleep(INTERACTIVE_POLL).await;
            }
            other => return other,
        }
    }
}

/// Content-free structured errors. Provider and validation details stay in
/// logs instead of being echoed back to the caller.
struct ApiError {
    status: StatusCode,
    body: Value,
}

impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.status, Json(self.body)).into_response()
    }
}

/// Stable client contract for GPU admission failures on `POST /v1/analyze`:
/// saturation is `503 {"error":"gpu_saturated","retry_after":5}`; preflight
/// is `503 {"error":"gpu_preflight","retry_after":5,"free_vram_mib":<u64>,"required_vram_mib":<u64>}`.
/// Field names and MiB units are client-visible; `tests/local_e2e.rs` pins them.
impl From<SchedulerError> for ApiError {
    fn from(error: SchedulerError) -> Self {
        match error {
            SchedulerError::Saturated => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                body: json!({ "error": "gpu_saturated", "retry_after": RETRY_AFTER_SECS }),
            },
            SchedulerError::InsufficientVram { free_mib } => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                body: json!({
                    "error": "gpu_preflight",
                    "retry_after": RETRY_AFTER_SECS,
                    "free_vram_mib": free_mib,
                    "required_vram_mib": MIN_FREE_VRAM_MIB,
                }),
            },
            SchedulerError::Internal(_) => Self {
                status: StatusCode::SERVICE_UNAVAILABLE,
                body: json!({ "error": "gpu_preflight", "retry_after": RETRY_AFTER_SECS }),
            },
        }
    }
}

impl From<PipelineError> for ApiError {
    fn from(error: PipelineError) -> Self {
        // A consent refusal is not a malformed request: the client can fix it
        // by choosing a consented privacy mode, so it gets its own code.
        if matches!(error, PipelineError::Policy(_)) {
            return Self {
                status: StatusCode::FORBIDDEN,
                body: json!({ "error": "policy_denied" }),
            };
        }
        // Fixable by the caller, so each gets its own stable code.
        if matches!(error, PipelineError::RemoteModel(_)) {
            return Self {
                status: StatusCode::BAD_REQUEST,
                body: json!({ "error": "remote_model_rejected" }),
            };
        }
        if matches!(
            error,
            PipelineError::Preprocess(
                crate::application::pipeline::preprocess::PreprocessError::Pdf(_)
            )
        ) {
            return Self {
                status: StatusCode::BAD_REQUEST,
                body: json!({ "error": "invalid_pdf" }),
            };
        }
        if error.is_bad_request() {
            return Self {
                status: StatusCode::BAD_REQUEST,
                body: json!({ "error": "invalid_request" }),
            };
        }
        let status = match &error {
            PipelineError::Ocr(ProviderError::Timeout(_))
            | PipelineError::Provider(ProviderError::Timeout(_)) => StatusCode::GATEWAY_TIMEOUT,
            PipelineError::Provider(ProviderError::RateLimited(_)) => StatusCode::TOO_MANY_REQUESTS,
            PipelineError::Internal(_) => StatusCode::INTERNAL_SERVER_ERROR,
            _ => StatusCode::BAD_GATEWAY,
        };
        Self {
            status,
            body: json!({ "error": error.code() }),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn each_failure_has_its_own_stable_error_code() {
        let cases = [
            (
                PipelineError::Provider(ProviderError::Truncated("x".into())),
                StatusCode::BAD_GATEWAY,
                "output_truncated",
            ),
            (
                PipelineError::Provider(ProviderError::Timeout("x".into())),
                StatusCode::GATEWAY_TIMEOUT,
                "vlm_timeout",
            ),
            (
                PipelineError::Ocr(ProviderError::Timeout("x".into())),
                StatusCode::GATEWAY_TIMEOUT,
                "ocr_timeout",
            ),
            (
                PipelineError::Ocr(ProviderError::Request("x".into())),
                StatusCode::BAD_GATEWAY,
                "ocr_failed",
            ),
            (
                PipelineError::Provider(ProviderError::InvalidResponse("x".into())),
                StatusCode::BAD_GATEWAY,
                "invalid_model_output",
            ),
            (
                PipelineError::Provider(ProviderError::Request("x".into())),
                StatusCode::BAD_GATEWAY,
                "vlm_failed",
            ),
            (
                PipelineError::Internal("x".into()),
                StatusCode::INTERNAL_SERVER_ERROR,
                "internal_error",
            ),
        ];
        for (error, status, code) in cases {
            let api = ApiError::from(error);
            assert_eq!(api.status, status, "{code}");
            assert_eq!(api.body, json!({ "error": code }));
        }
        let denied = ApiError::from(PipelineError::Policy("x".into()));
        assert_eq!(denied.status, StatusCode::FORBIDDEN);
        assert_eq!(denied.body, json!({ "error": "policy_denied" }));
        let bad = ApiError::from(PipelineError::Validation(
            crate::domain::validator::ValidationError::UnsupportedSchema("x".into()),
        ));
        assert_eq!(bad.status, StatusCode::BAD_REQUEST);
        assert_eq!(bad.body, json!({ "error": "invalid_request" }));
    }
}
