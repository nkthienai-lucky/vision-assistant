use serde_json::{Map, Value};
use tracing::Level;

use crate::domain::policy::{
    is_allowed_metadata_key, is_numeric_metadata_key, safe_metadata_string,
};

/// Install the process-wide JSON log subscriber. Unknown or invalid levels fall
/// back to `info`; installing twice returns an error instead of panicking.
pub fn init_logging(log_level: &str) -> Result<(), String> {
    let level = log_level.parse::<Level>().unwrap_or(Level::INFO);
    tracing_subscriber::fmt()
        .json()
        .with_max_level(level)
        .with_current_span(false)
        .with_span_list(false)
        .try_init()
        .map_err(|error| error.to_string())
}

fn redact_field(key: &str, value: &Value) -> Option<Value> {
    if !is_allowed_metadata_key(key) {
        return None;
    }
    match value {
        Value::String(text) => safe_metadata_string(key, text).map(Value::String),
        Value::Number(number) if is_numeric_metadata_key(key) => {
            Some(Value::Number(number.clone()))
        }
        // Metadata keys are scalar by contract; containers and booleans are dropped.
        _ => None,
    }
}

fn redact_object(fields: &Map<String, Value>) -> Map<String, Value> {
    fields
        .iter()
        .filter_map(|(key, value)| redact_field(key, value).map(|value| (key.clone(), value)))
        .collect()
}

/// Build a log event that carries only validated non-content metadata from `data`.
/// Unknown keys and containers are dropped; the event name cannot be overridden.
pub fn event(name: &str, data: Value) -> Value {
    let mut event = match data {
        Value::Object(fields) => redact_object(&fields),
        _ => Map::new(),
    };
    event.insert("event".to_owned(), Value::String(name.to_owned()));
    Value::Object(event)
}
