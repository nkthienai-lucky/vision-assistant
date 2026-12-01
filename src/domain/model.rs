use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VisionTask {
    Caption,
    Vqa,
    Ocr,
    DocumentExtraction,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PrivacyMode {
    LocalStrict,
    MetadataOnlyCloud,
    CloudAssisted,
    ExplicitConsent,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    Mock,
    Ollama,
    LlamaCpp,
    Modal,
    WorkersAi,
    /// Any OpenAI-compatible `/chat/completions` host (OpenAI, Gemini,
    /// OpenRouter, vLLM, Ollama `/v1`). Locality is decided by its endpoint.
    OpenaiCompatible,
}

/// A hosted OpenAI-compatible model chosen for one request (a preset or a
/// key the caller brought). The key only ever travels inward: it is never
/// serialized back out, and `Debug` redacts it.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct RemoteModel {
    pub base_url: String,
    pub model: String,
    #[serde(default)]
    pub api_key: Option<String>,
    /// `json_schema`, `json_schema_strict`, `json_object` or `off`; unset
    /// tries `json_schema` and falls back when the host rejects it.
    #[serde(default)]
    pub json_mode: Option<String>,
    /// `max_tokens` or `max_completion_tokens`; unset tries both.
    #[serde(default)]
    pub max_tokens_field: Option<String>,
}

impl std::fmt::Debug for RemoteModel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("RemoteModel")
            .field("base_url", &self.base_url)
            .field("model", &self.model)
            .field("api_key", &self.api_key.as_ref().map(|_| "<redacted>"))
            .finish_non_exhaustive()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct GenerationOptions {
    pub temperature: f32,
    pub max_tokens: u32,
    pub num_ctx: u32,
    /// Per-call reasoning switch chosen by the pipeline (adaptive passes);
    /// not part of the public request contract.
    #[serde(skip)]
    pub think: Option<bool>,
    /// Run this request on a hosted model instead of the gateway's own VLM.
    /// Needs `GATEWAY_ALLOW_REMOTE_MODEL`; never serialized back out.
    #[serde(skip_serializing)]
    pub remote: Option<RemoteModel>,
    /// PDF input: 1-based page to render (default 1).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pdf_page: Option<u32>,
}

impl Default for GenerationOptions {
    fn default() -> Self {
        Self {
            temperature: 0.0,
            // Room for thinking models; see the Ollama provider default.
            max_tokens: 5120,
            num_ctx: 8192,
            think: None,
            remote: None,
            pdf_page: None,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ImageInput {
    /// A JSON number array (the original contract) or a base64 string, which
    /// is ~4x smaller on the wire and far cheaper for edge runtimes to build.
    #[serde(deserialize_with = "bytes_from_array_or_base64")]
    pub bytes: Vec<u8>,
    pub mime: String,
}

fn bytes_from_array_or_base64<'de, D>(deserializer: D) -> Result<Vec<u8>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    use base64::Engine as _;

    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Wire {
        Array(Vec<u8>),
        Base64(String),
    }
    match Wire::deserialize(deserializer)? {
        Wire::Array(bytes) => Ok(bytes),
        Wire::Base64(text) => base64::engine::general_purpose::STANDARD
            .decode(text.trim())
            .map_err(|_| serde::de::Error::custom("image bytes are not valid base64")),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalyzeRequest {
    pub request_id: String,
    pub task: VisionTask,
    pub privacy_mode: PrivacyMode,
    pub image: ImageInput,
    pub prompt: String,
    #[serde(default)]
    pub schema_id: Option<String>,
    #[serde(default)]
    pub options: GenerationOptions,
    /// Document extraction only: after the VLM answers, run OCR and
    /// corroborate critical fields against it. Costs an OCR model swap.
    #[serde(default)]
    pub verify: bool,
}

/// Whether extracted fields were checked against an independent OCR pass.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verification {
    #[default]
    NotVerified,
    OcrCorroborated,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct AnalyzeResponse {
    pub request_id: String,
    pub provider: ProviderKind,
    pub model: String,
    /// Content-free provenance: schema identifier used for validation.
    #[serde(default = "default_schema_version")]
    pub schema_version: String,
    /// Content-free provenance: fixed identifier of the extraction prompt.
    #[serde(default = "default_prompt_version")]
    pub prompt_version: String,
    /// Content-free provenance: application pipeline revision.
    #[serde(default = "default_pipeline_version")]
    pub pipeline_version: String,
    pub text: String,
    #[serde(default)]
    pub structured: Option<serde_json::Value>,
    #[serde(default)]
    pub warnings: Vec<String>,
    pub latency_ms: u64,
    pub needs_review: bool,
    #[serde(default)]
    pub verification: Verification,
    /// VLM passes used: 1, or 2 when a flagged fast answer was re-read with
    /// reasoning (adaptive verify mode).
    #[serde(default = "one_pass")]
    pub vlm_passes: u8,
    /// Page count of a PDF input (the rendered page is `options.pdf_page`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_pages: Option<u32>,
}

const fn one_pass() -> u8 {
    1
}

/// Stable identifiers, not evidence of evaluation quality. No model is
/// promoted to a default without an eval report; see README.
fn default_schema_version() -> String {
    "invoice_v1".to_owned()
}

fn default_prompt_version() -> String {
    "extract-v1".to_owned()
}

fn default_pipeline_version() -> String {
    "v1".to_owned()
}

/// Emit a content-free audit record when content is sent to a remote provider
/// under explicit consent. Telemetry's `event` redaction drops unknown keys and
/// validates every allowed value, so text, bytes, prompts, URLs and field values
/// can never be logged through this path.
pub fn audit_remote_consent(provider: &ProviderKind, model: &str, privacy_mode: &PrivacyMode) {
    let timestamp = {
        use std::time::{SystemTime, UNIX_EPOCH};
        match SystemTime::now().duration_since(UNIX_EPOCH) {
            Ok(duration) => duration.as_secs().to_string(),
            Err(_) => "0".to_owned(),
        }
    };
    let provider = match provider {
        ProviderKind::Mock => "mock",
        ProviderKind::Ollama => "ollama",
        ProviderKind::LlamaCpp => "llama_cpp",
        ProviderKind::Modal => "modal",
        ProviderKind::WorkersAi => "workers_ai",
        ProviderKind::OpenaiCompatible => "openai_compatible",
    };
    let privacy_mode_label = match privacy_mode {
        PrivacyMode::LocalStrict => "local_strict",
        PrivacyMode::MetadataOnlyCloud => "metadata_only_cloud",
        PrivacyMode::CloudAssisted => "cloud_assisted",
        PrivacyMode::ExplicitConsent => "explicit_consent",
    };
    // `privacy_mode` and `consent` are not in the telemetry allowlist, so the
    // redactor would drop them. Encode both in the event name, which is always
    // preserved, and keep the payload to validated non-content metadata.
    let record = crate::adapters::outgoing::telemetry::event(
        &format!("remote_content_consent_{privacy_mode_label}"),
        serde_json::json!({
            "timestamp": timestamp,
            "provider": provider,
            "model": model,
        }),
    );
    tracing::info!(target: "audit", event = %record, "remote content consent audit");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn analyze_response_requires_content_free_provenance() {
        let json = serde_json::json!({
            "request_id": "req-1",
            "provider": "ollama",
            "model": "evaluated-model:1",
            "schema_version": "invoice_v1",
            "prompt_version": "extract-v1",
            "pipeline_version": "v1",
            "text": "ok",
            "structured": null,
            "warnings": [],
            "latency_ms": 12,
            "needs_review": true,
            "verification": "not_verified",
            "vlm_passes": 1,
        });
        let response: AnalyzeResponse = serde_json::from_value(json.clone()).unwrap();
        assert_eq!(response.schema_version, "invoice_v1");
        assert_eq!(response.prompt_version, "extract-v1");
        assert_eq!(response.pipeline_version, "v1");
        assert_eq!(response.provider, ProviderKind::Ollama);

        let encoded = serde_json::to_value(&response).unwrap();
        assert_eq!(encoded, json);
    }

    #[test]
    fn image_bytes_accept_an_array_or_base64() {
        let from_array: ImageInput =
            serde_json::from_value(serde_json::json!({"bytes": [104, 105], "mime": "image/png"}))
                .unwrap();
        let from_text: ImageInput =
            serde_json::from_value(serde_json::json!({"bytes": "aGk=", "mime": "image/png"}))
                .unwrap();
        assert_eq!(from_array.bytes, b"hi");
        assert_eq!(from_text, from_array);
        assert!(
            serde_json::from_value::<ImageInput>(
                serde_json::json!({"bytes": "***", "mime": "image/png"})
            )
            .is_err()
        );
    }

    #[test]
    fn analyze_response_provenance_defaults_when_absent() {
        let response: AnalyzeResponse = serde_json::from_value(serde_json::json!({
            "request_id": "req-2",
            "provider": "mock",
            "model": "mock-v1",
            "text": "ok",
            "latency_ms": 0,
            "needs_review": false,
        }))
        .unwrap();
        assert_eq!(response.schema_version, default_schema_version());
        assert_eq!(response.prompt_version, default_prompt_version());
        assert_eq!(response.pipeline_version, default_pipeline_version());
    }

    #[test]
    fn consent_audit_event_carries_only_content_free_metadata() {
        audit_remote_consent(
            &ProviderKind::Modal,
            "evaluated-model:1",
            &PrivacyMode::ExplicitConsent,
        );

        // Call the same redaction path with hostile extra data to prove it cannot leak.
        let record = crate::adapters::outgoing::telemetry::event(
            "remote_content_consent_explicit_consent",
            serde_json::json!({
                "timestamp": "1",
                "provider": "modal",
                "model": "evaluated-model:1",
                "privacy_mode": "explicit_consent",
                "consent": true,
                "prompt": "hoa don ABC",
                "image_bytes": [1, 2, 3],
                "signed_url": "https://example.com/signed?token=abc",
            }),
        );
        let encoded = serde_json::to_string(&record).unwrap();
        assert!(!encoded.contains("hoa don ABC"));
        assert!(!encoded.contains("example.com"));
        assert!(!encoded.contains("image_bytes"));
        assert_eq!(
            record["event"],
            serde_json::json!("remote_content_consent_explicit_consent")
        );
        assert_eq!(record["provider"], serde_json::json!("modal"));
        assert_eq!(record["model"], serde_json::json!("evaluated-model:1"));
        assert_eq!(record["timestamp"], serde_json::json!("1"));
        assert!(record.get("privacy_mode").is_none());
        assert!(record.get("consent").is_none());
    }
}
