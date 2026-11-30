//! Provider-neutral pieces of structured extraction: the prompt template
//! (`extract-v3`) and the strict JSON grammar derived from a shared schema.
//! Every VLM adapter uses the same text so results stay comparable.

use serde_json::Value;

/// Field conventions for structured extraction (prompt `extract-v3`). Each
/// rule fixes an error measured on the smoke set: day-first dates, dropped
/// diacritics, missing tax ids, guessed values, and (v3) a null currency on
/// Vietnamese receipts that print no currency mark, which a model that
/// follows "never guess" strictly returned for 6 of 8 receipts.
pub const EXTRACTION_RULES: &str = "Rules: copy names exactly as printed, keeping every Vietnamese \
diacritic. issue_date as YYYY-MM-DD. Amounts as plain numbers without separators \
(1.250.000 -> 1250000). currency: ISO 4217 code; a Vietnamese invoice or receipt that \
prints no currency is VND. tax_id: the seller's Mã số thuế / MST digits. Use null for any \
other field that is not printed; never guess.";

/// The extraction prompt: caller instruction, field rules, then the schema.
pub fn extraction_prompt(user_prompt: &str, schema: &str) -> String {
    format!(
        "{user_prompt}\n{EXTRACTION_RULES}\nReturn a single JSON object matching this schema:\n{schema}"
    )
}

/// Grammar for Ollama's `format`: every schema key must be present (null when
/// not printed) and no other key is allowed. The validation schema stays
/// lenient; without this the model emitted keys such as `invoice_no_`, so the
/// validator never saw the invoice number.
pub fn strict_format(schema: &Value) -> Value {
    let mut format = schema.clone();
    let Some(properties) = format.get_mut("properties").and_then(Value::as_object_mut) else {
        return format;
    };
    let keys: Vec<Value> = properties.keys().cloned().map(Value::String).collect();
    for property in properties.values_mut() {
        let Some(object) = property.as_object_mut() else {
            continue;
        };
        match object.get("type").cloned() {
            Some(Value::String(kind)) if kind != "null" => {
                object.insert("type".to_owned(), serde_json::json!([kind, "null"]));
            }
            Some(Value::Array(mut kinds)) if !kinds.contains(&Value::from("null")) => {
                kinds.push(Value::from("null"));
                object.insert("type".to_owned(), Value::Array(kinds));
            }
            _ => {}
        }
        // Allowed values stay as given; null is added only to the type.
        if let Some(Value::Array(values)) = object.get_mut("enum")
            && !values.contains(&Value::Null)
        {
            values.push(Value::Null);
        }
    }
    if let Some(object) = format.as_object_mut() {
        object.insert("required".to_owned(), Value::Array(keys));
        object.insert("additionalProperties".to_owned(), Value::Bool(false));
    }
    format
}
