use crate::domain::model::PrivacyMode;

/// Non-content metadata keys that may leave the machine in any privacy mode.
pub const ALLOWED_METADATA_KEYS: &[&str] = &[
    "request_id",
    "trace_id",
    "timestamp",
    "timestamps",
    "status",
    "byte_size",
    "mime",
    "width",
    "height",
    "content_sha256",
    "provider",
    "model",
    "schema_version",
    "prompt_version",
    "pipeline_version",
    "latency_ms",
    "prompt_tokens",
    "completion_tokens",
    "total_tokens",
    "error_class",
];

/// Allowed metadata keys whose values are strings; all other keys are numeric.
pub const STRING_METADATA_KEYS: &[&str] = &[
    "request_id",
    "trace_id",
    "timestamp",
    "timestamps",
    "status",
    "mime",
    "content_sha256",
    "provider",
    "model",
    "schema_version",
    "prompt_version",
    "pipeline_version",
    "error_class",
];

pub fn is_allowed_metadata_key(key: &str) -> bool {
    ALLOWED_METADATA_KEYS.contains(&key)
}

pub fn is_string_metadata_key(key: &str) -> bool {
    STRING_METADATA_KEYS.contains(&key)
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct PolicyGate;

impl PolicyGate {
    pub fn new() -> Self {
        Self
    }

    /// Only consented modes may send image/prompt/result content to a remote provider.
    /// `LocalStrict` makes no cloud calls and `MetadataOnlyCloud` sends metadata alone.
    pub fn cloud_content_allowed(&self, mode: PrivacyMode) -> bool {
        matches!(
            mode,
            PrivacyMode::CloudAssisted | PrivacyMode::ExplicitConsent
        )
    }
}
