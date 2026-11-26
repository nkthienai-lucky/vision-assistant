use serde_json::{Map, Value};

use crate::domain::policy::{is_allowed_metadata_key, is_string_metadata_key};

/// Keys that must never appear in an event, even as a nested container.
const CONTENT_KEYS: &[&str] = &[
    "bytes",
    "image",
    "images",
    "base64",
    "image_b64",
    "prompt",
    "prompts",
    "text",
    "ocr",
    "result",
    "results",
    "output",
    "response",
    "raw",
    "body",
    "content",
    "structured",
    "fields",
    "field_value",
    "bbox",
    "boxes",
    "crop",
    "crops",
    "filename",
    "file_name",
    "file_path",
    "path",
    "signed_url",
    "presigned_url",
    "url",
    "uri",
];

const MAX_SAFE_STRING_LEN: usize = 256;

fn safe_string(text: &str) -> Option<Value> {
    if text.len() <= MAX_SAFE_STRING_LEN
        && !text.chars().any(char::is_control)
        && !text.contains("://")
    {
        Some(Value::String(text.to_owned()))
    } else {
        None
    }
}

fn redact_object(fields: &Map<String, Value>) -> Map<String, Value> {
    fields
        .iter()
        .filter_map(|(key, value)| redact_field(key, value).map(|value| (key.clone(), value)))
        .collect()
}

fn redact_array(items: &[Value]) -> Vec<Value> {
    items
        .iter()
        .filter_map(|item| match item {
            Value::Object(fields) => Some(Value::Object(redact_object(fields))),
            _ => None,
        })
        .collect()
}

fn redact_field(key: &str, value: &Value) -> Option<Value> {
    if CONTENT_KEYS.contains(&key) {
        return None;
    }
    match value {
        Value::Object(fields) => Some(Value::Object(redact_object(fields))),
        Value::Array(items) => Some(Value::Array(redact_array(items))),
        Value::String(text) if is_string_metadata_key(key) => safe_string(text),
        Value::Number(_) | Value::Bool(_) if is_allowed_metadata_key(key) => Some(value.clone()),
        _ => None,
    }
}

/// Build a log event that carries only non-content metadata from `data`.
/// Keys that are not on the metadata allow-list are dropped unless they are
/// containers holding further allow-listed fields.
pub fn event(name: &str, data: Value) -> Value {
    let mut event = Map::new();
    event.insert("event".to_owned(), Value::String(name.to_owned()));
    if let Value::Object(fields) = data {
        event.extend(redact_object(&fields));
    }
    Value::Object(event)
}
