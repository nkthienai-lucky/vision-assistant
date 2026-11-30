import json
import subprocess
import sys
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]
CHECKER = ROOT / "scripts" / "check_smoke_response.py"


class SmokeContractTests(unittest.TestCase):
    def check(self, response, schema_id="invoice_v1"):
        payload = {
            "request_id": "fixture",
            "provider": "ollama",
            "model": "test-model",
            "text": "fixture",
            "latency_ms": 1,
            "needs_review": False,
            **response,
        }
        return subprocess.run(
            [sys.executable, str(CHECKER), "fixture", schema_id],
            input=json.dumps(payload),
            text=True,
            capture_output=True,
            cwd=ROOT,
        )

    def test_accepts_non_null_structured_object_matching_schema(self):
        result = self.check({"structured": {
            "document_type": "invoice_vn",
            "supplier_name": "Example Co",
            "issue_date": "2026-11-29",
            "total_amount": "12.00",
            "currency": "USD",
        }})
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("schema_valid=True", result.stdout)

    def test_accepts_missing_warnings_as_empty(self):
        result = self.check({"structured": {
            "document_type": "invoice_vn",
            "supplier_name": "Example Co",
            "issue_date": "2026-11-29",
            "total_amount": "12.00",
            "currency": "USD",
        }})
        self.assertEqual(result.returncode, 0, result.stderr)

    def test_rejects_empty_object_that_is_not_schema_valid(self):
        result = self.check({"structured": {}})
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("non-null object", result.stderr)

    def test_rejects_null_structured_result(self):
        result = self.check({"structured": None})
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("non-null object", result.stderr)

    def test_rejects_wrong_schema_contract_without_printing_invalid_value(self):
        invalid_value = "PRIVATE-EXTRACTED-VALUE"
        result = self.check({"structured": {
            "document_type": "invoice_vn",
            "supplier_name": "Example Co",
            "issue_date": "2026-11-29",
            "total_amount": "12.00",
            "currency": invalid_value,
        }})
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("schema validation", result.stderr)
        self.assertNotIn(invalid_value, result.stderr)

    def test_rejects_missing_or_blank_provider_and_model(self):
        for field in ("provider", "model"):
            for value in ("", "   ", None, 7):
                with self.subTest(field=field, value=value):
                    result = self.check({"structured": {
                        "document_type": "invoice_vn",
                        "supplier_name": "Example Co",
                        "issue_date": "2026-11-29",
                        "total_amount": "12.00",
                        "currency": "USD",
                    }, field: value})
                    self.assertNotEqual(result.returncode, 0)
                    self.assertIn(field, result.stderr)

    def test_rejects_negative_latency(self):
        result = self.check({"structured": {
            "document_type": "invoice_vn",
            "supplier_name": "Example Co",
            "issue_date": "2026-11-29",
            "total_amount": "12.00",
            "currency": "USD",
        }, "latency_ms": -1})
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("latency_ms", result.stderr)

    def test_rejects_present_non_array_warnings(self):
        for warnings in (None, "", "warning"):
            with self.subTest(warnings=warnings):
                result = self.check({"structured": {
                    "document_type": "invoice_vn",
                    "supplier_name": "Example Co",
                    "issue_date": "2026-11-29",
                    "total_amount": "12.00",
                    "currency": "USD",
                }, "warnings": warnings})
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("warnings", result.stderr)


if __name__ == "__main__":
    unittest.main()
