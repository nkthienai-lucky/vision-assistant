use std::sync::Arc;

use axum::{
    Json, Router,
    extract::State,
    http::StatusCode,
    response::{IntoResponse, Response},
    routing::{get, post},
};
use serde_json::{Value, json};

use crate::adapters::outgoing::provider::mock::{MockOcr, MockProvider};
use crate::application::gpu_scheduler::{
    GpuScheduler, MIN_FREE_VRAM_MIB, RETRY_AFTER_SECS, SchedulerError,
};
use crate::application::pipeline::extraction::{ExtractionPipeline, PipelineError, TraceSink};
use crate::application::pipeline::preprocess::Limits;
use crate::domain::model::{AnalyzeRequest, AnalyzeResponse, ProviderKind};
use crate::domain::ports::{OcrRecognizer, VisionProvider};

/// Worst-case JSON encoding of the 25 MiB image contract (4 bytes per byte).
pub const MAX_REQUEST_BODY_BYTES: usize = 128 * 1024 * 1024;

/// Dependencies shared by HTTP handlers. Adapters build this state at startup;
/// handlers only call the application pipeline through it.
pub struct AppState<O, V> {
    pipeline: Arc<ExtractionPipeline<O, V>>,
    scheduler: Arc<GpuScheduler>,
}

impl<O, V> Clone for AppState<O, V> {
    fn clone(&self) -> Self {
        Self {
            pipeline: Arc::clone(&self.pipeline),
            scheduler: Arc::clone(&self.scheduler),
        }
    }
}

impl<O: OcrRecognizer + 'static, V: VisionProvider + 'static> AppState<O, V> {
    pub fn new(pipeline: ExtractionPipeline<O, V>, scheduler: GpuScheduler) -> Self {
        Self {
            pipeline: Arc::new(pipeline),
            scheduler: Arc::new(scheduler),
        }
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

pub fn router_with_state<O, V>(state: AppState<O, V>) -> Router
where
    O: OcrRecognizer + 'static,
    V: VisionProvider + 'static,
{
    Router::new()
        .route("/health", get(health))
        .route("/v1/analyze", post(analyze::<O, V>))
        .route(
            "/v1/analyze/stream",
            post(super::sse::analyze_stream::<O, V>),
        )
        .layer(axum::middleware::from_fn(super::trace::trace_layer))
        // The contract sends image bytes as a JSON number array, so a 25 MiB
        // image can be ~100 MiB on the wire. Preflight still enforces the
        // decoded byte and pixel caps; this limit only stops unbounded bodies.
        .layer(axum::extract::DefaultBodyLimit::max(MAX_REQUEST_BODY_BYTES))
        .with_state(state)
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
    let pipeline = Arc::clone(&state.pipeline);
    let response = state
        .scheduler
        .try_run(move || {
            let pipeline = Arc::clone(&pipeline);
            async move { pipeline.run(request).await }
        })
        .await
        .map_err(ApiError::from)?;
    let response = response.map_err(ApiError::from)?;
    Ok(Json(response))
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
        }
    }
}

impl From<PipelineError> for ApiError {
    fn from(error: PipelineError) -> Self {
        let bad_request = matches!(
            error,
            PipelineError::Policy(_) | PipelineError::Preprocess(_) | PipelineError::Validation(_)
        );
        Self {
            status: if bad_request {
                StatusCode::BAD_REQUEST
            } else {
                StatusCode::BAD_GATEWAY
            },
            body: json!({
                "error": if bad_request { "invalid_request" } else { "pipeline_failed" }
            }),
        }
    }
}
