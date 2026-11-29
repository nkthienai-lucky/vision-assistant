#!/usr/bin/env python3
"""Validate the public extraction response contract for the local smoke test."""

import json
import sys
from pathlib import Path

import jsonschema

ROOT = Path(__file__).resolve().parents[1]
SCHEMAS = {
    "invoice_v1": ROOT / "schemas" / "invoice_v1.json",
    "receipt_v1": ROOT / "schemas" / "receipt_v1.json",
}


def validate(payload, label, schema_id):
    schema_path = SCHEMAS.get(schema_id)
    if schema_path is None:
        raise ValueError(f"unsupported schema contract {schema_id}")
    schema = json.loads(schema_path.read_text())
    if not isinstance(payload, dict):
        raise ValueError("response was not a JSON object")
    required_response_fields = {"request_id", "provider", "model", "text", "latency_ms", "needs_review", "structured"}
    missing = sorted(required_response_fields - payload.keys())
    if missing:
        raise ValueError(f"missing response fields {missing}")
    if not all(isinstance(payload[field], str) and payload[field].strip() for field in ("provider", "model")):
        raise ValueError("response provider/model fields must be non-empty strings")
    if not isinstance(payload["text"], str) or not isinstance(payload["needs_review"], bool):
        raise ValueError("response text/needs_review fields have invalid types")
    if isinstance(payload["latency_ms"], bool) or not isinstance(payload["latency_ms"], int):
        raise ValueError("response latency_ms field has invalid type")
    if payload["latency_ms"] < 0:
        raise ValueError("response latency_ms field must be non-negative")
    structured = payload.get("structured")
    if not isinstance(structured, dict) or not structured:
        raise ValueError("structured output must be a non-null object with fields")
    errors = list(jsonschema.Draft202012Validator(schema).iter_errors(structured))
    if errors:
        raise ValueError(f"structured output failed {schema_id} schema validation")
    warnings = payload["warnings"] if "warnings" in payload else []
    if not isinstance(warnings, list):
        raise ValueError("warnings must be an array when present")
    if any(isinstance(warning, str) and warning.startswith(f"schema {schema_id} ") for warning in warnings):
        raise ValueError(f"structured output failed {schema_id} schema validation")
    print(f"PASS {label}: schema_valid=True")


def main():
    label = sys.argv[1]
    schema_id = sys.argv[2]
    try:
        payload = json.load(sys.stdin)
        validate(payload, label, schema_id)
    except (json.JSONDecodeError, ValueError) as error:
        raise SystemExit(f"FAIL {label}: {error}") from error


if __name__ == "__main__":
    main()
