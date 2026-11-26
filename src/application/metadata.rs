use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

use crate::domain::model::AnalyzeRequest;
use crate::domain::policy::safe_metadata_string;
use crate::domain::ports::ProviderOutput;

fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

fn insert_validated(metadata: &mut Map<String, Value>, key: &str, text: &str) {
    if let Some(value) = safe_metadata_string(key, text) {
        metadata.insert(key.to_owned(), Value::String(value));
    }
}

/// Metadata derived from a request that is safe to send in `metadata_only_cloud` mode.
/// The image, prompt and schema id never enter the result.
pub fn metadata_from_request(request: &AnalyzeRequest) -> Value {
    let mut metadata = Map::new();
    insert_validated(&mut metadata, "request_id", &request.request_id);
    metadata.insert(
        "byte_size".to_owned(),
        Value::from(request.image.bytes.len() as u64),
    );
    insert_validated(&mut metadata, "mime", &request.image.mime);
    metadata.insert(
        "content_sha256".to_owned(),
        Value::String(sha256_hex(&request.image.bytes)),
    );
    Value::Object(metadata)
}

/// Metadata derived from a provider result. The text, structured fields and any
/// bbox/crop values are intentionally excluded.
pub fn metadata_from_output(output: &ProviderOutput) -> Value {
    let mut metadata = Map::new();
    insert_validated(&mut metadata, "model", &output.model_id);
    metadata.insert("latency_ms".to_owned(), Value::from(output.latency_ms));
    if let Some(usage) = &output.usage {
        metadata.insert("prompt_tokens".to_owned(), Value::from(usage.prompt_tokens));
        metadata.insert(
            "completion_tokens".to_owned(),
            Value::from(usage.completion_tokens),
        );
        metadata.insert("total_tokens".to_owned(), Value::from(usage.total_tokens));
    }
    Value::Object(metadata)
}
