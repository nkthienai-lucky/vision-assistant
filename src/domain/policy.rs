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

const NUMERIC_METADATA_KEYS: &[&str] = &[
    "byte_size",
    "width",
    "height",
    "latency_ms",
    "prompt_tokens",
    "completion_tokens",
    "total_tokens",
];

const FORBIDDEN_CONTENT_MARKERS: &[&str] = &[
    "total_amount",
    "supplier_name",
    "tax_id",
    "invoice_no",
    "line_items",
    "document_type",
    "issue_date",
    "field_value",
    "bbox",
    "signed_url",
    "filename",
    "hoa-don",
    "hoa_don",
];

const CONTENT_FILE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "tif", "tiff", "pdf", "doc", "docx", "xls", "xlsx",
    "txt", "csv", "json", "xml", "html", "md", "parquet", "zip", "gz",
];

pub fn is_allowed_metadata_key(key: &str) -> bool {
    ALLOWED_METADATA_KEYS.contains(&key)
}

pub fn is_string_metadata_key(key: &str) -> bool {
    STRING_METADATA_KEYS.contains(&key)
}

pub fn is_numeric_metadata_key(key: &str) -> bool {
    NUMERIC_METADATA_KEYS.contains(&key)
}

fn ascii_scalar(text: &str, max_len: usize) -> bool {
    !text.is_empty()
        && text.len() <= max_len
        && text.is_ascii()
        && !text.bytes().any(|byte| byte.is_ascii_control())
}

fn has_path_separator(text: &str) -> bool {
    text.contains('/') || text.contains('\\')
}

fn has_content_file_extension(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    CONTENT_FILE_EXTENSIONS
        .iter()
        .any(|extension| lower.ends_with(&format!(".{extension}")))
}

fn has_content_marker(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    FORBIDDEN_CONTENT_MARKERS
        .iter()
        .any(|marker| lower.contains(marker))
}

fn matches_identifier(
    text: &str,
    allow_hyphen: bool,
    lowercase_only: bool,
    max_len: usize,
) -> bool {
    ascii_scalar(text, max_len)
        && !has_path_separator(text)
        && text.bytes().any(|byte| byte.is_ascii_alphanumeric())
        && text.bytes().enumerate().all(|(index, byte)| {
            let allowed =
                byte.is_ascii_alphanumeric() || byte == b'_' || (allow_hyphen && byte == b'-');
            allowed
                && !(index == 0 && !byte.is_ascii_alphabetic())
                && !(lowercase_only && byte.is_ascii_uppercase())
        })
}

fn matches_version(text: &str) -> bool {
    ascii_scalar(text, 64)
        && !has_path_separator(text)
        && text.bytes().any(|byte| byte.is_ascii_alphanumeric())
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-'))
}

fn matches_model_id(text: &str) -> bool {
    ascii_scalar(text, 128)
        && !has_path_separator(text)
        && text.bytes().any(|byte| byte.is_ascii_alphanumeric())
        && text.bytes().all(|byte| {
            byte.is_ascii_alphanumeric() || matches!(byte, b'.' | b'_' | b'-' | b':' | b'+')
        })
}

fn matches_sha256(text: &str) -> bool {
    ascii_scalar(text, 128)
        && text.bytes().any(|byte| byte.is_ascii_hexdigit())
        && text.bytes().all(|byte| byte.is_ascii_hexdigit())
}

fn matches_timestamp(text: &str) -> bool {
    ascii_scalar(text, 64)
        && text.bytes().any(|byte| byte.is_ascii_digit())
        && text.bytes().all(|byte| {
            byte.is_ascii_digit() || matches!(byte, b'-' | b':' | b'.' | b'T' | b'Z' | b'+')
        })
}

fn matches_mime(text: &str) -> bool {
    let valid_part = |part: &str| {
        !part.is_empty()
            && part.len() <= 64
            && part
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || b"!#$&^_.+-".contains(&byte))
    };
    let mut parts = text.split('/');
    match (parts.next(), parts.next(), parts.next()) {
        (Some(top), Some(sub), None) => valid_part(top) && valid_part(sub),
        _ => false,
    }
}

/// Validate a string before it can be placed under an allowed metadata key.
/// Per-key formats prevent a caller from relabelling OCR text, filenames or
/// paths as IDs, statuses, model names or hashes.
pub fn safe_metadata_string(key: &str, text: &str) -> Option<String> {
    let matches = match key {
        "request_id" | "trace_id" => matches_identifier(text, true, false, 128),
        "status" | "provider" => matches_identifier(text, false, true, 64),
        "error_class" => matches_identifier(text, false, false, 64),
        "model" => matches_model_id(text),
        "schema_version" | "prompt_version" | "pipeline_version" => matches_version(text),
        "mime" => matches_mime(text),
        "content_sha256" => matches_sha256(text),
        "timestamp" | "timestamps" => matches_timestamp(text),
        _ => false,
    };

    let safe = matches
        && (key == "mime" || !has_path_separator(text))
        && !has_content_file_extension(text)
        && !has_content_marker(text);
    safe.then(|| text.to_owned())
}

/// True only for loopback OCR endpoints. Anything else is treated as remote
/// content egress, including empty/invalid URLs and unspecified schemes.
pub fn is_local_endpoint(base_url: &str) -> bool {
    let trimmed = base_url.trim();
    let authority = trimmed
        .split_once("://")
        .map(|(_, rest)| rest)
        .unwrap_or(trimmed)
        .split('/')
        .next()
        .unwrap_or_default();
    let host = if let Some(end) = authority.find(']') {
        authority.get(1..end).unwrap_or_default()
    } else {
        authority.split(':').next().unwrap_or_default()
    };
    host.eq_ignore_ascii_case("localhost")
        || host
            .parse::<std::net::IpAddr>()
            .is_ok_and(|address| address.is_loopback())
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
