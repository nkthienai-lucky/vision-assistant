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

    def test_rejects_empty_object_that_is_not_schema_valid(self):
        result = self.check({"structured": {}})
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("non-null object", result.stderr)

    def test_rejects_null_structured_result(self):
        result = self.check({"structured": None})
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("non-null object", result.stderr)

    def test_rejects_wrong_schema_contract(self):
        result = self.check({"structured": {
            "document_type": "receipt_vn",
            "supplier_name": "Example Co",
            "issue_date": "2026-11-29",
            "total_amount": "12.00",
            "currency": "USD",
        }})
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("schema validation", result.stderr)


if __name__ == "__main__":
    unittest.main()
