use vision_assistant::domain::validator::{
    INVOICE_SCHEMA_ID, RECEIPT_SCHEMA_ID, ValidationError, schema_json, validate_document,
};

fn valid_invoice() -> serde_json::Value {
    serde_json::json!({
      "document_type":"invoice_vn",
      "supplier_name":"Công ty ABC",
      "tax_id":"0123456789",
      "invoice_no":"HD-001",
      "issue_date":"2026-11-26",
      "subtotal":1_000_000,
      "vat_rate":"8",
      "vat_amount":80_000,
      "line_items":[{"name":"widget","quantity":2}],
      "buyer_name":"Người mua",
      "total_amount":1_080_000,
      "currency":"VND"
    })
}

#[test]
fn schema_json_exposes_the_same_resources_validation_uses() {
    for schema_id in [INVOICE_SCHEMA_ID, RECEIPT_SCHEMA_ID] {
        let source = schema_json(schema_id).expect("known schema id must have a source");
        let value: serde_json::Value = serde_json::from_str(source).unwrap();
        assert_eq!(value["title"], schema_id);
        assert!(validate_document(&value, schema_id).is_ok());
    }
    assert!(schema_json("invoice_v2").is_none());
}

#[test]
fn normalizes_vietnamese_date_and_amount() {
    let value = serde_json::json!({
      "document_type":"invoice_vn",
      "supplier_name":"Công ty ABC",
      "tax_id":"0123456789",
      "issue_date":"26/11/2026",
      "total_amount":"1.250.000đ",
      "currency":"VND"
    });
    let report = validate_document(&value, "invoice_v1").unwrap();
    assert!(report.schema_valid);
    let doc = report.normalized.unwrap();
    assert_eq!(doc.issue_date.as_deref(), Some("2026-11-26"));
    assert_eq!(doc.total_amount, Some(1_250_000.0));
}

#[test]
fn total_mismatch_sets_needs_review() {
    let value = serde_json::json!({
      "document_type":"invoice_vn",
      "supplier_name":"Công ty ABC",
      "tax_id":"0123456789",
      "issue_date":"2026-11-26",
      "subtotal":1_000_000,
      "vat_amount":80_000,
      "total_amount":2_000_000,
      "currency":"VND"
    });
    let report = validate_document(&value, "invoice_v1").unwrap();
    assert!(report.needs_review);
    assert!(report.warnings.iter().any(|w| w.contains("total_amount")));
}

#[test]
fn normalizes_iso_and_single_digit_dates() {
    let mut value = valid_invoice();
    for (raw, expected) in [("2026-01-05", "2026-01-05"), ("5/1/2026", "2026-01-05")] {
        value["issue_date"] = serde_json::json!(raw);
        let report = validate_document(&value, "invoice_v1").unwrap();
        assert!(report.schema_valid);
        assert_eq!(
            report.normalized.unwrap().issue_date.as_deref(),
            Some(expected)
        );
    }
}

#[test]
fn invalid_date_is_nulled_and_flagged() {
    let mut value = valid_invoice();
    value["issue_date"] = serde_json::json!("31/02/2026");
    let report = validate_document(&value, "invoice_v1").unwrap();
    assert!(report.schema_valid);
    assert!(report.needs_review);
    assert!(report.warnings.iter().any(|w| w.contains("issue_date")));
    assert_eq!(report.normalized.unwrap().issue_date, None);
}

#[test]
fn strips_vnd_currency_marker_and_whitespace() {
    let mut value = valid_invoice();
    value["total_amount"] = serde_json::json!("2 500 000 VND");
    let report = validate_document(&value, "invoice_v1").unwrap();
    assert!(report.schema_valid);
    assert_eq!(report.normalized.unwrap().total_amount, Some(2_500_000.0));
}

#[test]
fn invalid_tax_id_becomes_null_and_is_flagged() {
    let mut value = valid_invoice();
    value["tax_id"] = serde_json::json!("123");
    let report = validate_document(&value, "invoice_v1").unwrap();
    assert!(!report.schema_valid);
    assert!(report.needs_review);
    assert!(report.warnings.iter().any(|w| w.contains("tax_id")));
    assert_eq!(report.normalized.unwrap().tax_id, None);
}

#[test]
fn unknown_currency_becomes_null_and_is_flagged() {
    for (schema_id, document_type) in [("invoice_v1", "invoice_vn"), ("receipt_v1", "receipt_vn")] {
        let mut value = valid_invoice();
        value["document_type"] = serde_json::json!(document_type);
        value["currency"] = serde_json::json!("EUR");
        let report = validate_document(&value, schema_id).unwrap();
        assert!(!report.schema_valid, "{schema_id} must reject EUR");
        assert!(report.needs_review);
        assert!(report.warnings.iter().any(|w| w.contains("currency")));
        assert_eq!(report.normalized.unwrap().currency, None);
    }
}

#[test]
fn unknown_schema_id_is_an_error() {
    let error = validate_document(&serde_json::json!({}), "invoice_v2").unwrap_err();
    assert_eq!(
        error,
        ValidationError::UnsupportedSchema("invoice_v2".to_owned())
    );
}

#[test]
fn receipt_schema_accepts_receipt_document_type() {
    let value = serde_json::json!({
      "document_type":"receipt_vn",
      "supplier_name":"Quán ABC",
      "issue_date":"26/11/2026",
      "total_amount":"250.000đ",
      "currency":"VND"
    });
    let report = validate_document(&value, "receipt_v1").unwrap();
    assert!(report.schema_valid);
    assert!(!report.needs_review);
    let doc = report.normalized.unwrap();
    assert_eq!(doc.document_type.as_deref(), Some("receipt_vn"));
    assert_eq!(doc.total_amount, Some(250_000.0));
    assert_eq!(doc.tax_id, None);
}

#[test]
fn invoice_schema_rejects_receipt_document_type() {
    let mut value = valid_invoice();
    value["document_type"] = serde_json::json!("receipt_vn");
    let report = validate_document(&value, "invoice_v1").unwrap();
    assert!(!report.schema_valid);
    assert!(report.needs_review);
    assert!(report.warnings.iter().any(|w| w.contains("invoice_v1")));
}

#[test]
fn total_tolerance_boundary_is_accepted() {
    let mut value = valid_invoice();
    value["total_amount"] = serde_json::json!(1_081_000);
    let report = validate_document(&value, "invoice_v1").unwrap();
    assert!(report.schema_valid);
    assert!(!report.needs_review);
    assert!(report.warnings.is_empty());
}

#[test]
fn missing_optional_fields_are_null_without_guesses() {
    let value = serde_json::json!({
      "document_type":"invoice_vn",
      "supplier_name":"Công ty ABC",
      "issue_date":"2026-11-26",
      "total_amount":500_000,
      "currency":"USD"
    });
    let report = validate_document(&value, "invoice_v1").unwrap();
    assert!(report.schema_valid);
    assert!(!report.needs_review);
    let doc = report.normalized.unwrap();
    assert_eq!(doc.tax_id, None);
    assert_eq!(doc.invoice_no, None);
    assert_eq!(doc.subtotal, None);
    assert_eq!(doc.vat_rate, None);
    assert_eq!(doc.vat_amount, None);
    assert_eq!(doc.line_items, None);
    assert_eq!(doc.buyer_name, None);
}

#[test]
fn missing_required_field_is_invalid_and_null() {
    let mut value = valid_invoice();
    value.as_object_mut().unwrap().remove("supplier_name");
    let report = validate_document(&value, "invoice_v1").unwrap();
    assert!(!report.schema_valid);
    assert!(report.needs_review);
    assert_eq!(report.normalized.unwrap().supplier_name, None);
}

#[test]
fn decimal_vat_rate_keeps_its_fraction() {
    let mut value = valid_invoice();
    value["vat_rate"] = serde_json::json!("8.5");
    let report = validate_document(&value, "invoice_v1").unwrap();
    assert!(report.schema_valid);
    assert_eq!(report.normalized.unwrap().vat_rate, Some(8.5));
}

#[test]
fn clean_invoice_has_no_warnings() {
    let report = validate_document(&valid_invoice(), "invoice_v1").unwrap();
    assert!(report.schema_valid);
    assert!(!report.needs_review);
    assert!(report.warnings.is_empty());
    let doc = report.normalized.unwrap();
    assert_eq!(doc.invoice_no.as_deref(), Some("HD-001"));
    assert_eq!(doc.vat_rate, Some(8.0));
    assert_eq!(doc.vat_amount, Some(80_000.0));
    assert_eq!(doc.buyer_name.as_deref(), Some("Người mua"));
    assert_eq!(doc.line_items.unwrap().len(), 1);
}

#[test]
fn huge_relative_tolerance_does_not_hide_an_invoice_total_mismatch() {
    let mut value = valid_invoice();
    // 1% of 1,000,000,000 is 10,000,000 — larger than the whole discrepancy.
    // The relative allowance must be capped so the mismatch is still caught.
    value["total_amount"] = serde_json::json!(1_000_000_000);
    value["subtotal"] = serde_json::json!(990_000_000);
    value["vat_amount"] = serde_json::json!(0);
    let report = validate_document(&value, "invoice_v1").unwrap();
    assert!(report.needs_review, "wat: {:?}", report.warnings);
    assert!(
        report.warnings.iter().any(|w| w.contains("total_amount")),
        "wat: {:?}",
        report.warnings
    );
}

#[test]
fn amount_parser_keeps_decimal_fractions() {
    for (raw, expected) in [
        ("12.50", 12.5_f64),
        ("12,50", 12.5),
        ("1250.5", 1250.5),
        ("1,234.56", 1234.56),
    ] {
        let mut value = valid_invoice();
        value["currency"] = serde_json::json!("USD");
        value["total_amount"] = serde_json::json!(raw);
        value["subtotal"] = serde_json::Value::Null;
        value["vat_amount"] = serde_json::Value::Null;
        let report = validate_document(&value, "invoice_v1").unwrap();
        let document = report.normalized.expect("normalized document");
        assert_eq!(document.total_amount, Some(expected), "raw amount {raw}");
    }
}

#[test]
fn signed_amount_strings_are_rejected_not_unwrapped() {
    let mut value = valid_invoice();
    for raw in ["-5.00", "-1250000", "-1,250.000", "-5000 VND"] {
        value["total_amount"] = serde_json::json!(raw);
        value["subtotal"] = serde_json::Value::Null;
        value["vat_amount"] = serde_json::Value::Null;
        let report = validate_document(&value, "invoice_v1").unwrap();
        let document = report.normalized.expect("normalized document");
        assert_eq!(document.total_amount, None, "raw amount {raw}");
        assert!(report.needs_review, "raw amount {raw}");
        assert!(
            report.warnings.iter().any(|w| w.contains("total_amount")),
            "raw amount {raw}: {:?}",
            report.warnings
        );
    }
}

#[test]
fn negative_json_number_total_is_rejected() {
    let mut value = valid_invoice();
    value["total_amount"] = serde_json::json!(-5.0);
    value["subtotal"] = serde_json::Value::Null;
    value["vat_amount"] = serde_json::Value::Null;
    let report = validate_document(&value, "invoice_v1").unwrap();
    let document = report.normalized.expect("normalized document");
    assert_eq!(document.total_amount, None);
    assert!(report.needs_review);
}

#[test]
fn amount_parser_still_reads_vietnamese_grouping() {
    for (raw, expected) in [
        ("1.250.000", 1_250_000_f64),
        ("1.250.000đ", 1_250_000.0),
        ("1.250.000 VND", 1_250_000.0),
        ("1,250,000", 1_250_000.0),
        ("1.250", 1_250.0),
    ] {
        let mut value = valid_invoice();
        value["total_amount"] = serde_json::json!(raw);
        value["subtotal"] = serde_json::Value::Null;
        value["vat_amount"] = serde_json::Value::Null;
        let report = validate_document(&value, "invoice_v1").unwrap();
        let document = report.normalized.expect("normalized document");
        assert_eq!(document.total_amount, Some(expected), "raw amount {raw}");
    }
}

#[test]
fn explicit_null_optional_fields_are_not_flagged() {
    // Schema-constrained decoding emits absent optional fields as null.
    let mut value = valid_invoice();
    for field in [
        "tax_id",
        "invoice_no",
        "subtotal",
        "vat_rate",
        "vat_amount",
        "buyer_name",
    ] {
        value[field] = serde_json::Value::Null;
    }
    value["line_items"] = serde_json::Value::Null;
    let report = validate_document(&value, "invoice_v1").unwrap();
    assert!(report.schema_valid, "{:?}", report.warnings);
    assert!(!report.needs_review, "{:?}", report.warnings);
    let doc = report.normalized.unwrap();
    assert_eq!(doc.tax_id, None);
    assert_eq!(doc.subtotal, None);
}

#[test]
fn null_required_field_still_needs_review() {
    let mut value = valid_invoice();
    value["issue_date"] = serde_json::Value::Null;
    let report = validate_document(&value, "invoice_v1").unwrap();
    assert!(report.needs_review);
    assert_eq!(report.normalized.unwrap().issue_date, None);
}

#[test]
fn percent_vat_rate_is_accepted() {
    let mut value = valid_invoice();
    value["vat_rate"] = serde_json::json!("8%");
    let report = validate_document(&value, "invoice_v1").unwrap();
    assert!(!report.needs_review, "{:?}", report.warnings);
    assert_eq!(report.normalized.unwrap().vat_rate, Some(8.0));
}

#[test]
fn vietnamese_day_first_dates_with_dash_or_dot_are_parsed() {
    for raw in [
        "26-11-2026",
        "26.11.2026",
        "26/11/2026",
        "2026-11-26",
        "6-1-2026",
    ] {
        let mut value = valid_invoice();
        value["issue_date"] = serde_json::json!(raw);
        let report = validate_document(&value, "invoice_v1").unwrap();
        let expected = if raw == "6-1-2026" {
            "2026-01-06"
        } else {
            "2026-11-26"
        };
        assert_eq!(
            report.normalized.unwrap().issue_date.as_deref(),
            Some(expected),
            "{raw}: {:?}",
            report.warnings
        );
    }
}

#[test]
fn receipt_tax_id_is_validated_like_an_invoice_tax_id() {
    let value = serde_json::json!({
      "document_type":"receipt_vn",
      "supplier_name":"Quán Phở",
      "issue_date":"2026-11-26",
      "total_amount":162000,
      "currency":"VND",
      "tax_id":"9910443390"
    });
    let report = validate_document(&value, "receipt_v1").unwrap();
    assert!(report.schema_valid, "{:?}", report.warnings);
    assert_eq!(
        report.normalized.unwrap().tax_id.as_deref(),
        Some("9910443390")
    );

    let mut bad = value.clone();
    bad["tax_id"] = serde_json::json!("12");
    assert!(validate_document(&bad, "receipt_v1").unwrap().needs_review);
}
