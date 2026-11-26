//! Application-facing OCR contract; the outbound adapter owns all transport.
//!
//! The concrete `/api/generate` implementation lives in
//! `adapters::outgoing::provider::ocr`. This module only re-exports the domain
//! port and result types used by the extraction pipeline.

pub use crate::domain::ports::{OcrRecognizer, OcrRegion, OcrResult};
