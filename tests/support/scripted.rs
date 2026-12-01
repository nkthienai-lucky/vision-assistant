//! Shared fakes for pipeline tests that need a scripted VLM and OCR.
#![allow(dead_code)]

use std::future::Future;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use vision_assistant::application::pipeline::extraction::{ExtractionPipeline, TraceSink};
use vision_assistant::application::pipeline::preprocess::Limits;
use vision_assistant::domain::model::{AnalyzeRequest, ProviderKind};
use vision_assistant::domain::ports::{
    Capabilities, OcrRecognizer, OcrResult, ProviderError, ProviderOutput, Usage, VisionProvider,
};

pub const OCR_TEXT: &str = "CÔNG TY ABC\nMã số thuế: 0101234567\nSố: 123\nNgày 14/05/2026\n\
Tổng cộng tiền thanh toán: 1.250.000 VND";

pub fn clean() -> Value {
    json!({
        "document_type": "invoice_vn",
        "supplier_name": "CÔNG TY ABC",
        "issue_date": "2026-05-14",
        "total_amount": 1250000,
        "currency": "VND",
        "tax_id": "0101234567",
        "invoice_no": "123"
    })
}

pub type Seen = Arc<Mutex<Vec<(Option<bool>, Vec<u8>, String)>>>;

/// Answers `clean()` every time and records what each request carried.
pub struct EchoVlm {
    pub seen: Seen,
}

impl VisionProvider for EchoVlm {
    fn analyze(
        &self,
        request: AnalyzeRequest,
    ) -> impl Future<Output = Result<ProviderOutput, ProviderError>> + Send {
        self.seen.lock().unwrap().push((
            request.options.think,
            request.image.bytes.clone(),
            request.image.mime.clone(),
        ));
        async move {
            let value = clean();
            Ok(ProviderOutput {
                text: value.to_string(),
                structured: Some(value),
                usage: Some(Usage::default()),
                model_id: "fake-vlm".to_owned(),
                latency_ms: 10,
            })
        }
    }

    fn endpoint_is_local(&self) -> bool {
        true
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            supports_structured_output: true,
            supports_streaming: false,
            max_image_bytes: 1024 * 1024,
        }
    }
}

pub struct FixedOcr;

impl OcrRecognizer for FixedOcr {
    async fn recognize(&self, _image: &[u8]) -> Result<OcrResult, ProviderError> {
        Ok(OcrResult {
            text: OCR_TEXT.to_owned(),
            regions: Vec::new(),
            model_id: "fake-ocr".to_owned(),
            latency_ms: 5,
        })
    }

    fn endpoint_is_local(&self) -> bool {
        true
    }
}

pub struct NoTrace;

impl TraceSink for NoTrace {
    fn record(&self, _event: &'static str) {}
}

pub fn pipeline() -> (ExtractionPipeline<FixedOcr, EchoVlm>, Seen) {
    let seen: Seen = Arc::default();
    let pipeline = ExtractionPipeline::new(
        ProviderKind::Mock,
        FixedOcr,
        EchoVlm { seen: seen.clone() },
        Limits::default(),
        Arc::new(NoTrace),
    );
    (pipeline, seen)
}

/// OCR that takes a fixed time, to hold the GPU slot like a real page does.
pub struct SlowOcr(pub std::time::Duration);

impl OcrRecognizer for SlowOcr {
    async fn recognize(&self, _image: &[u8]) -> Result<OcrResult, ProviderError> {
        tokio::time::sleep(self.0).await;
        Ok(OcrResult {
            text: OCR_TEXT.to_owned(),
            regions: Vec::new(),
            model_id: "slow-ocr".to_owned(),
            latency_ms: self.0.as_millis() as u64,
        })
    }

    fn endpoint_is_local(&self) -> bool {
        true
    }
}

pub fn pipeline_with_slow_ocr(delay_ms: u64) -> ExtractionPipeline<SlowOcr, EchoVlm> {
    ExtractionPipeline::new(
        ProviderKind::Mock,
        SlowOcr(std::time::Duration::from_millis(delay_ms)),
        EchoVlm {
            seen: Seen::default(),
        },
        Limits::default(),
        Arc::new(NoTrace),
    )
}
