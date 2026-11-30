//! Canonical SSE events for the analyze stream.
//!
//! Provider chunks are normalized into a small vocabulary so the browser never
//! depends on a provider's wire format. Event payloads carry answer text only:
//! prompts, OCR text and raw provider errors never reach the client.
//!
//! The pipeline is not token-streaming yet, so a successful run emits one
//! `delta` carrying the final answer. The event contract is stable either way.

use std::convert::Infallible;
use std::pin::Pin;
use std::sync::Arc;
use std::task::{Context, Poll};

use axum::Json;
use axum::extract::State;
use axum::extract::rejection::JsonRejection;
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures_util::Stream;
use serde::Serialize;
use serde_json::Value;
use tokio::sync::mpsc;

use super::routes::AppState;
use crate::application::gpu_scheduler::{GpuScheduler, SchedulerError};
use crate::application::pipeline::extraction::ExtractionPipeline;
use crate::application::pipeline::extraction::PipelineError;
use crate::domain::model::AnalyzeRequest;
use crate::domain::ports::{OcrRecognizer, VisionProvider};

/// Bounded stream capacity between the worker task and the response body.
pub const STREAM_BUFFER: usize = 64;

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum StreamEvent {
    Started {
        request_id: String,
    },
    Delta {
        content: String,
    },
    Usage {
        prompt_tokens: u64,
        completion_tokens: u64,
        total_tokens: u64,
    },
    /// The validated verdict, the same fields `/v1/analyze` returns.
    Result {
        structured: Option<Value>,
        needs_review: bool,
        warnings: Vec<String>,
    },
    Completed,
    Error {
        error_class: String,
    },
}

impl StreamEvent {
    pub fn started(request_id: impl Into<String>) -> Self {
        Self::Started {
            request_id: request_id.into(),
        }
    }

    pub fn delta(content: impl Into<String>) -> Self {
        Self::Delta {
            content: content.into(),
        }
    }

    pub const fn completed() -> Self {
        Self::Completed
    }

    pub const fn usage(prompt_tokens: u64, completion_tokens: u64, total_tokens: u64) -> Self {
        Self::Usage {
            prompt_tokens,
            completion_tokens,
            total_tokens,
        }
    }

    pub fn error(error_class: impl Into<String>) -> Self {
        Self::Error {
            error_class: error_class.into(),
        }
    }

    fn name(&self) -> &'static str {
        match self {
            Self::Started { .. } => "started",
            Self::Delta { .. } => "delta",
            Self::Usage { .. } => "usage",
            Self::Result { .. } => "result",
            Self::Completed => "completed",
            Self::Error { .. } => "error",
        }
    }
}

/// Normalize one OpenAI-compatible streaming chunk into canonical events.
pub fn parse_provider_chunk(chunk: &str) -> Vec<StreamEvent> {
    let chunk = chunk.trim();
    if chunk.is_empty() {
        return Vec::new();
    }
    if chunk == "[DONE]" {
        return vec![StreamEvent::completed()];
    }
    let Ok(value) = serde_json::from_str::<Value>(chunk) else {
        return vec![StreamEvent::error("invalid_response")];
    };
    if let Some(error) = value.get("error") {
        return vec![StreamEvent::error(error_class(error))];
    }

    let mut events = Vec::new();
    if let Some(choices) = value.get("choices").and_then(Value::as_array) {
        for choice in choices {
            if let Some(content) = choice
                .get("delta")
                .and_then(|delta| delta.get("content"))
                .and_then(Value::as_str)
                && !content.is_empty()
            {
                events.push(StreamEvent::delta(content));
            }
            if choice
                .get("finish_reason")
                .is_some_and(|reason| !reason.is_null())
            {
                events.push(StreamEvent::completed());
            }
        }
    }
    if let Some(usage) = value.get("usage") {
        events.push(StreamEvent::usage(
            usage
                .get("prompt_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            usage
                .get("completion_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
            usage
                .get("total_tokens")
                .and_then(Value::as_u64)
                .unwrap_or(0),
        ));
    }
    events
}

/// Only a stable identifier leaves the process; provider messages may contain
/// prompt or document text.
fn error_class(error: &Value) -> String {
    let raw = error
        .get("type")
        .or_else(|| error.get("code"))
        .and_then(Value::as_str)
        .unwrap_or_default();
    // Provider messages and arbitrary codes may quote document content.
    // Only a fixed canonical vocabulary may leave the process.
    const CANONICAL: &[&str] = &[
        "invalid_request",
        "rate_limit_exceeded",
        "server_error",
        "context_length_exceeded",
        "authentication_error",
        "permission_error",
        "not_found",
        "unsupported_media_type",
    ];
    CANONICAL
        .iter()
        .find(|code| *code == &raw)
        .map(|code| (*code).to_owned())
        .unwrap_or_else(|| "provider_error".to_owned())
}

fn pipeline_error_class(error: &PipelineError) -> &'static str {
    error.code()
}

fn scheduler_error_class(error: SchedulerError) -> &'static str {
    match error {
        SchedulerError::Saturated => "gpu_saturated",
        SchedulerError::InsufficientVram { .. } => "gpu_preflight",
        SchedulerError::Internal(_) => "gpu_preflight",
    }
}

/// Drives one streamed analysis. The GPU slot is released as soon as the
/// client disconnects, so an abandoned stream cannot starve the single slot.
async fn run_stream<O, V>(
    sender: mpsc::Sender<StreamEvent>,
    request_id: String,
    request: AnalyzeRequest,
    scheduler: Arc<GpuScheduler>,
    pipeline: Arc<ExtractionPipeline<O, V>>,
) where
    O: OcrRecognizer + 'static,
    V: VisionProvider + 'static,
{
    if sender.send(StreamEvent::started(request_id)).await.is_err() {
        return;
    }
    let work = scheduler.try_run(move || {
        let pipeline = pipeline;
        async move { pipeline.run(request).await }
    });

    let outcome = tokio::select! {
        _ = sender.closed() => return,
        outcome = work => outcome,
    };

    let events = match outcome {
        Ok(Ok(response)) => vec![
            StreamEvent::delta(response.text),
            StreamEvent::Result {
                structured: response.structured,
                needs_review: response.needs_review,
                warnings: response.warnings,
            },
            StreamEvent::completed(),
        ],
        Ok(Err(error)) => {
            tracing::warn!(error = error.code(), "streamed analysis failed");
            vec![StreamEvent::error(pipeline_error_class(&error))]
        }
        Err(error) => vec![StreamEvent::error(scheduler_error_class(error))],
    };
    for event in events {
        if sender.send(event).await.is_err() {
            return;
        }
    }
}

struct EventStream {
    receiver: mpsc::Receiver<StreamEvent>,
}

impl Stream for EventStream {
    type Item = Result<Event, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        match self.receiver.poll_recv(cx) {
            Poll::Ready(Some(event)) => {
                let name = event.name();
                match Event::default().event(name).json_data(event) {
                    Ok(event) => Poll::Ready(Some(Ok(event))),
                    // Canonical events are plain data; a serialization failure
                    // ends the stream rather than emitting malformed frames.
                    Err(_) => Poll::Ready(None),
                }
            }
            Poll::Ready(None) => Poll::Ready(None),
            Poll::Pending => Poll::Pending,
        }
    }
}

pub async fn analyze_stream<O, V>(
    State(state): State<AppState<O, V>>,
    body: Result<Json<AnalyzeRequest>, JsonRejection>,
) -> Response
where
    O: OcrRecognizer + 'static,
    V: VisionProvider + 'static,
{
    let Json(request) = match body {
        Ok(body) => body,
        Err(_) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(serde_json::json!({ "error": "invalid_request" })),
            )
                .into_response();
        }
    };

    let (sender, receiver) = mpsc::channel::<StreamEvent>(STREAM_BUFFER);
    let request_id = request.request_id.clone();
    let scheduler = state.scheduler();
    let pipeline = state.pipeline();

    tokio::spawn(run_stream(sender, request_id, request, scheduler, pipeline));

    Sse::new(EventStream { receiver })
        .keep_alive(KeepAlive::default())
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    use crate::application::pipeline::preprocess::Limits;
    use crate::domain::model::{ImageInput, PrivacyMode, ProviderKind, VisionTask};
    use crate::domain::ports::{Capabilities, ProviderError, ProviderOutput};

    struct SlowVlm;

    impl VisionProvider for SlowVlm {
        async fn analyze(&self, _request: AnalyzeRequest) -> Result<ProviderOutput, ProviderError> {
            tokio::time::sleep(Duration::from_secs(30)).await;
            Ok(ProviderOutput {
                text: "late".to_owned(),
                structured: None,
                usage: None,
                model_id: "slow-v1".to_owned(),
                latency_ms: 30_000,
            })
        }

        fn capabilities(&self) -> Capabilities {
            Capabilities {
                supports_structured_output: false,
                supports_streaming: false,
                max_image_bytes: 1024,
            }
        }

        fn endpoint_is_local(&self) -> bool {
            true
        }
    }

    struct NoopOcr;

    impl OcrRecognizer for NoopOcr {
        async fn recognize(
            &self,
            _image: &[u8],
        ) -> Result<crate::domain::ports::OcrResult, ProviderError> {
            Ok(crate::domain::ports::OcrResult {
                text: "ocr".to_owned(),
                regions: Vec::new(),
                model_id: "noop-ocr".to_owned(),
                latency_ms: 0,
            })
        }

        fn endpoint_is_local(&self) -> bool {
            true
        }
    }

    struct NoopTrace;

    impl crate::application::pipeline::extraction::TraceSink for NoopTrace {
        fn record(&self, _event: &'static str) {}
    }

    fn request() -> AnalyzeRequest {
        let image = image::DynamicImage::ImageRgb8(image::RgbImage::new(8, 8));
        let mut bytes = Vec::new();
        image
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .expect("fixture png");
        AnalyzeRequest {
            request_id: "req-cancel".to_owned(),
            task: VisionTask::Vqa,
            privacy_mode: PrivacyMode::LocalStrict,
            image: ImageInput {
                bytes,
                mime: "image/png".to_owned(),
            },
            prompt: "prompt".to_owned(),
            schema_id: None,
            options: Default::default(),
            verify: false,
        }
    }

    fn slow_pipeline() -> Arc<ExtractionPipeline<NoopOcr, SlowVlm>> {
        Arc::new(ExtractionPipeline::new(
            ProviderKind::Mock,
            NoopOcr,
            SlowVlm,
            Limits::default(),
            Arc::new(NoopTrace),
        ))
    }

    #[tokio::test]
    async fn dropping_the_client_releases_the_gpu_slot() {
        let scheduler = Arc::new(GpuScheduler::new(1));
        let (sender, mut receiver) = mpsc::channel::<StreamEvent>(STREAM_BUFFER);

        let worker = tokio::spawn(run_stream(
            sender,
            "req-cancel".to_owned(),
            request(),
            Arc::clone(&scheduler),
            slow_pipeline(),
        ));

        let first = receiver.recv().await.expect("started event");
        assert!(matches!(first, StreamEvent::Started { .. }));

        // The worker acquires the slot just after emitting `started`.
        let held = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                // try_run indicates saturation synchronously at admission time.
                let probe = scheduler.try_run(|| async {});
                let outcome = futures_util::FutureExt::now_or_never(probe);
                if matches!(outcome, Some(Err(SchedulerError::Saturated))) {
                    break;
                }
                tokio::task::yield_now().await;
                tokio::time::sleep(Duration::from_millis(2)).await;
            }
        })
        .await;
        assert!(held.is_ok(), "the running stream never held the GPU slot");

        drop(receiver);

        // The probe is asynchronous and cannot be polled to completion with
        // now_or_never. Poll the whole future under a timeout instead: while
        // the stream holds the slot, this attempt fails immediately as
        // saturated; once the client disconnect releases the slot, it
        // completes successfully.
        let released = tokio::time::timeout(Duration::from_secs(2), async {
            loop {
                match scheduler.try_run(|| async {}).await {
                    Ok(()) => break,
                    Err(SchedulerError::Saturated) => {
                        tokio::time::sleep(Duration::from_millis(10)).await;
                    }
                    Err(error) => panic!("unexpected admission error: {error}"),
                }
            }
        })
        .await;
        assert!(released.is_ok(), "abandoned stream never released its slot");
        worker.abort();
    }
}
