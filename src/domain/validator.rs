//! Pure schema v1 validation and normalization for extracted documents.
//!
//! This module has no runtime IO, async, or framework dependencies: schemas are
//! embedded at compile time and `jsonschema` is used only for in-memory validation.

use std::sync::OnceLock;

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Schema identifiers accepted by [`validate_document`].
pub const INVOICE_SCHEMA_ID: &str = "invoice_v1";
pub const RECEIPT_SCHEMA_ID: &str = "receipt_v1";
/// Version of the schema resources shipped with this crate.
pub const SCHEMA_VERSION: &str = "v1";

const INVOICE_SCHEMA: &str = include_str!("../../schemas/invoice_v1.json");
const RECEIPT_SCHEMA: &str = include_str!("../../schemas/receipt_v1.json");

/// JSON schema source for `schema_id`, shared by validation and providers.
pub fn schema_json(schema_id: &str) -> Option<&'static str> {
    match schema_id {
        INVOICE_SCHEMA_ID => Some(INVOICE_SCHEMA),
        RECEIPT_SCHEMA_ID => Some(RECEIPT_SCHEMA),
        _ => None,
    }
}

#[derive(Debug, Clone, thiserror::Error, PartialEq, Eq)]
pub enum ValidationError {
    #[error("unsupported schema id: {0}")]
    UnsupportedSchema(String),
}

/// Canonical document shape for schema v1. Absent or unparsable fields are `None`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct ExtractedDocument {
    // Common fields.
    pub document_type: Option<String>,
    pub supplier_name: Option<String>,
    pub issue_date: Option<String>,
    pub total_amount: Option<f64>,
    pub currency: Option<String>,
    // Invoice core fields.
    pub tax_id: Option<String>,
    pub invoice_no: Option<String>,
    // Invoice extended fields.
    pub subtotal: Option<f64>,
    pub vat_rate: Option<f64>,
    pub vat_amount: Option<f64>,
    pub line_items: Option<Vec<Value>>,
    pub buyer_name: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct ValidationReport {
    pub schema_valid: bool,
    pub needs_review: bool,
    pub warnings: Vec<String>,
    pub normalized: Option<ExtractedDocument>,
}

struct CompiledSchema {
    validator: Option<jsonschema::Validator>,
    failure: Option<String>,
}

fn compile_schema(schema_id: &str, source: &str) -> CompiledSchema {
    let schema: Value = match serde_json::from_str(source) {
        Ok(schema) => schema,
        Err(error) => {
            return CompiledSchema {
                validator: None,
                failure: Some(format!(
                    "schema {schema_id} version {SCHEMA_VERSION} parse failed: {error}"
                )),
            };
        }
    };
    match jsonschema::validator_for(&schema) {
        Ok(validator) => CompiledSchema {
            validator: Some(validator),
            failure: None,
        },
        Err(error) => CompiledSchema {
            validator: None,
            failure: Some(format!(
                "schema {schema_id} version {SCHEMA_VERSION} compilation failed: {error}"
            )),
        },
    }
}

fn compiled_schema(schema_id: &str) -> &'static CompiledSchema {
    static INVOICE: OnceLock<CompiledSchema> = OnceLock::new();
    static RECEIPT: OnceLock<CompiledSchema> = OnceLock::new();
    let source =
        schema_json(schema_id).expect("unknown schema ids are rejected before compilation");
    match schema_id {
        INVOICE_SCHEMA_ID => INVOICE.get_or_init(|| compile_schema(INVOICE_SCHEMA_ID, source)),
        RECEIPT_SCHEMA_ID => RECEIPT.get_or_init(|| compile_schema(RECEIPT_SCHEMA_ID, source)),
        _ => unreachable!("unknown schema ids are rejected before compilation"),
    }
}

/// Validate provider output against a schema v1 resource and normalize its fields.
///
/// The schema result and the normalization result are reported independently:
/// `needs_review` is set for schema failures, unparsable critical fields, and
/// business-rule violations. An object input is still normalized when the schema
/// fails so callers can inspect what could be recovered; a non-object input has
/// no normalized document.
pub fn validate_document(
    value: &Value,
    schema_id: &str,
) -> Result<ValidationReport, ValidationError> {
    if schema_id != INVOICE_SCHEMA_ID && schema_id != RECEIPT_SCHEMA_ID {
        return Err(ValidationError::UnsupportedSchema(schema_id.to_owned()));
    }

    let compiled = compiled_schema(schema_id);
    let mut warnings = Vec::new();
    let mut needs_review = false;

    let schema_valid = match &compiled.validator {
        Some(validator) => {
            let valid = validator.is_valid(value);
            if !valid {
                needs_review = true;
                let detail = validator
                    .validate(value)
                    .err()
                    .map(|error| error.to_string())
                    .unwrap_or_else(|| "unspecified schema violation".to_owned());
                warnings.push(format!(
                    "schema {schema_id} version {SCHEMA_VERSION} validation failed: {detail}"
                ));
            }
            valid
        }
        None => {
            needs_review = true;
            warnings.push(compiled.failure.clone().unwrap_or_else(|| {
                format!("schema {schema_id} version {SCHEMA_VERSION} unavailable")
            }));
            false
        }
    };

    let normalized = if value.is_object() {
        Some(normalize(
            value,
            schema_id,
            &mut warnings,
            &mut needs_review,
        ))
    } else {
        needs_review = true;
        None
    };

    Ok(ValidationReport {
        schema_valid,
        needs_review,
        warnings,
        normalized,
    })
}

fn normalize(
    value: &Value,
    schema_id: &str,
    warnings: &mut Vec<String>,
    needs_review: &mut bool,
) -> ExtractedDocument {
    let mut document = ExtractedDocument {
        document_type: string_field(value, "document_type"),
        supplier_name: string_field(value, "supplier_name"),
        issue_date: None,
        total_amount: None,
        currency: None,
        tax_id: None,
        invoice_no: string_field(value, "invoice_no"),
        subtotal: None,
        vat_rate: None,
        vat_amount: None,
        line_items: match value.get("line_items") {
            Some(Value::Array(items)) => Some(items.clone()),
            _ => None,
        },
        buyer_name: string_field(value, "buyer_name"),
    };

    document.issue_date = match value.get("issue_date") {
        None | Some(Value::Null) => None,
        Some(raw) => match raw.as_str().and_then(parse_date) {
            Some(date) => Some(date),
            None => {
                invalid_field("issue_date", warnings, needs_review);
                None
            }
        },
    };

    document.total_amount = match value.get("total_amount") {
        None | Some(Value::Null) => None,
        Some(raw) => match parse_amount(raw) {
            Some(amount) => Some(amount),
            None => {
                invalid_field("total_amount", warnings, needs_review);
                None
            }
        },
    };

    document.currency = match value.get("currency") {
        None | Some(Value::Null) => None,
        Some(Value::String(raw)) => match raw.trim() {
            "VND" | "USD" => Some(raw.trim().to_owned()),
            _ => {
                invalid_field("currency", warnings, needs_review);
                None
            }
        },
        Some(_) => {
            invalid_field("currency", warnings, needs_review);
            None
        }
    };

    if schema_id == INVOICE_SCHEMA_ID {
        document.tax_id = match value.get("tax_id") {
            None | Some(Value::Null) => None,
            Some(Value::String(raw)) => {
                let tax_id = raw.trim();
                if (tax_id.len() == 10 || tax_id.len() == 13)
                    && tax_id.bytes().all(|byte| byte.is_ascii_digit())
                {
                    Some(tax_id.to_owned())
                } else {
                    invalid_field("tax_id", warnings, needs_review);
                    None
                }
            }
            Some(_) => {
                invalid_field("tax_id", warnings, needs_review);
                None
            }
        };

        document.subtotal = numeric_field(value, "subtotal", parse_amount, warnings, needs_review);
        document.vat_rate = numeric_field(value, "vat_rate", parse_rate, warnings, needs_review);
        document.vat_amount =
            numeric_field(value, "vat_amount", parse_amount, warnings, needs_review);
    }

    check_total(&document, warnings, needs_review);
    document
}

fn string_field(value: &Value, field: &str) -> Option<String> {
    match value.get(field) {
        Some(Value::String(raw)) => Some(raw.clone()),
        _ => None,
    }
}

fn numeric_field(
    value: &Value,
    field: &str,
    parser: fn(&Value) -> Option<f64>,
    warnings: &mut Vec<String>,
    needs_review: &mut bool,
) -> Option<f64> {
    match value.get(field) {
        None | Some(Value::Null) => None,
        Some(raw) => match parser(raw) {
            Some(amount) => Some(amount),
            None => {
                invalid_field(field, warnings, needs_review);
                None
            }
        },
    }
}

fn invalid_field(field: &str, warnings: &mut Vec<String>, needs_review: &mut bool) {
    warnings.push(format!("invalid {field}"));
    *needs_review = true;
}

/// Accepts ISO `YYYY-MM-DD` and day-first `d/m/yyyy`, `dd-mm-yyyy` or
/// `dd.mm.yyyy` (Vietnamese order) and returns ISO `YYYY-MM-DD`.
fn parse_date(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let parts: Vec<&str> = raw.split(['/', '-', '.']).collect();
    if parts.len() != 3 {
        return None;
    }
    let is_iso = parts[0].len() == 4;
    if parts[if is_iso { 0 } else { 2 }].len() != 4 {
        return None;
    }
    let (year, month, day) = if is_iso {
        (
            parts[0].parse::<i32>().ok()?,
            parts[1].parse::<u32>().ok()?,
            parts[2].parse::<u32>().ok()?,
        )
    } else {
        (
            parts[2].parse::<i32>().ok()?,
            parts[1].parse::<u32>().ok()?,
            parts[0].parse::<u32>().ok()?,
        )
    };
    if !(1..=9999).contains(&year) || !(1..=12).contains(&month) || day == 0 {
        return None;
    }
    if day > days_in_month(year, month) {
        return None;
    }
    Some(format!("{year:04}-{month:02}-{day:02}"))
}

fn days_in_month(year: i32, month: u32) -> u32 {
    match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 4 == 0 && (year % 100 != 0 || year % 400 == 0) => 29,
        2 => 28,
        _ => 0,
    }
}

/// Accepts a JSON number or a plain numeric string (rates must keep their decimal point).
fn parse_rate(raw: &Value) -> Option<f64> {
    match raw {
        Value::String(text) => {
            let trimmed = text.trim();
            let bare = trimmed.strip_suffix('%').unwrap_or(trimmed).trim();
            plain_number(&Value::String(bare.to_owned()))
        }
        _ => plain_number(raw),
    }
}

/// Accepts a JSON number or a decorated string such as `1.250.000đ`, `1.250.000 VND`
/// or `12.50 USD`.
///
/// Dots and commas are ambiguous across locales, so the separator that is only
/// followed by a group of three digits is read as grouping and the other one as
/// the decimal point. A lone separator with one or two trailing digits is a
/// decimal; with three it is grouping (`1.250` -> 1250).
/// [`parse_amount`] for raw OCR text such as `1.250.000` or `12,50`.
pub fn parse_amount_text(text: &str) -> Option<f64> {
    parse_amount(&Value::String(text.to_owned()))
}

fn parse_amount(raw: &Value) -> Option<f64> {
    let text = match raw {
        Value::Number(_) => return plain_number(raw).filter(|value| *value >= 0.0),
        Value::String(text) => text,
        _ => return None,
    };
    // A leading sign is never part of an invoice total. Reject it rather
    // than stripping '-' and turning a negative amount into a positive one.
    if !text
        .trim_start()
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_digit() || c == '.')
    {
        return None;
    }
    let mut cleaned: String = text
        .chars()
        .filter(|character| {
            character.is_ascii_digit()
                || matches!(character, '.' | ',')
                || character.is_ascii_alphabetic()
        })
        .collect();
    for marker in ["VND", "USD", "đ", "Đ", "d", "D"] {
        cleaned = cleaned.replace(marker, "");
    }
    if cleaned.is_empty()
        || !cleaned
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | ','))
    {
        return None;
    }

    let last_dot = cleaned.rfind('.');
    let last_comma = cleaned.rfind(',');
    let digits_after = |index: usize| {
        cleaned[index + 1..]
            .chars()
            .filter(char::is_ascii_digit)
            .count()
    };

    let normalized = match (last_dot, last_comma) {
        (Some(dot), Some(comma)) => {
            let (decimal, other) = if dot > comma { ('.', ',') } else { (',', '.') };
            cleaned.replace(other, "").replace(decimal, ".")
        }
        (Some(index), None) | (None, Some(index)) => {
            let separator = cleaned.as_bytes()[index] as char;
            let tail = digits_after(index);
            let separators = cleaned.matches(separator).count();
            if separators > 1 || tail == 3 {
                cleaned.replace(separator, "")
            } else {
                cleaned.replace(separator, ".")
            }
        }
        (None, None) => cleaned,
    };

    normalized
        .parse::<f64>()
        .ok()
        .filter(|value| value.is_finite())
}

fn plain_number(raw: &Value) -> Option<f64> {
    match raw {
        Value::Number(number) => number.as_f64().filter(|value| value.is_finite()),
        Value::String(text) => text
            .trim()
            .parse::<f64>()
            .ok()
            .filter(|value| value.is_finite()),
        _ => None,
    }
}

fn check_total(document: &ExtractedDocument, warnings: &mut Vec<String>, needs_review: &mut bool) {
    if let (Some(subtotal), Some(vat_amount), Some(total_amount)) = (
        document.subtotal,
        document.vat_amount,
        document.total_amount,
    ) {
        // Keep the relative allowance for ordinary rounding, but cap it so a
        // percentage of a very large total cannot swallow a real discrepancy.
        let tolerance = 1000.0_f64.max(0.01 * total_amount.abs()).min(100_000.0);
        if (subtotal + vat_amount - total_amount).abs() > tolerance {
            warnings.push(format!(
                "total_amount mismatch: subtotal + vat_amount differs by more than {tolerance}"
            ));
            *needs_review = true;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn schema_compilation_failure_reports_schema_version() {
        let compiled = compile_schema(INVOICE_SCHEMA_ID, "{ not valid json");
        let failure = compiled.failure.expect("compilation should fail");
        assert!(failure.contains(INVOICE_SCHEMA_ID));
        assert!(failure.contains(SCHEMA_VERSION));
    }
}
