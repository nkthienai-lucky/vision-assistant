#!/usr/bin/env python3
"""Contract tests for the local smoke script using a fake HTTP gateway."""
import http.server
import json
import os
from pathlib import Path
import shutil
import subprocess
import tempfile
import threading
import unittest

SOURCE_SCRIPT = Path(__file__).resolve().parents[1] / "smoke_local.sh"
SENSITIVE = "SENSITIVE-DO-NOT-PRINT"


class FakeHandler(http.server.BaseHTTPRequestHandler):
    status = 200
    response_body = b""

    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b'{"models":[]}')

    def do_POST(self):
        self.send_response(self.status)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(self.response_body)

    def log_message(self, *_args):
        pass


class SmokeLocalContractTests(unittest.TestCase):
    def run_smoke(self, status=200, body=None):
        if body is None:
            body = {
                "request_id": "smoke-local-0",
                "provider": "ollama",
                "model": "smoke-test-model",
                "text": SENSITIVE,
                "structured": {"secret": SENSITIVE},
                "warnings": [SENSITIVE],
                "latency_ms": 17,
                "needs_review": False,
            }
        FakeHandler.status = status
        FakeHandler.response_body = body if isinstance(body, bytes) else json.dumps(body).encode()
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), FakeHandler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            with tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                scripts = root / "scripts"
                scripts.mkdir()
                shutil.copy2(SOURCE_SCRIPT, scripts / "smoke_local.sh")
                fixtures = root / "eval" / "fixtures"
                fixtures.mkdir(parents=True)
                for name in ("invoice-01.png", "invoice-09.jpg", "receipt-01.png"):
                    (fixtures / name).write_bytes(b"not-a-real-image")
                base = f"http://127.0.0.1:{server.server_port}"
                env = dict(os.environ, GATEWAY_URL=base, OLLAMA_BASE_URL=base,
                           VLM_MODEL="smoke-test-model")
                return subprocess.run(
                    ["bash", str(scripts / "smoke_local.sh")], cwd=root, env=env,
                    text=True, capture_output=True, timeout=10,
                )
        finally:
            server.shutdown()
            server.server_close()
            thread.join(timeout=2)

    def assert_no_sensitive_output(self, result):
        self.assertNotIn(SENSITIVE, result.stdout + result.stderr)

    def test_valid_response_reports_only_contract_metadata(self):
        result = self.run_smoke()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("model=smoke-test-model", result.stdout)
        self.assertIn("provider=ollama", result.stdout)
        self.assertIn("latency_ms=17", result.stdout)
        self.assertIn("needs_review=False", result.stdout)
        self.assertIn("schema_valid=True", result.stdout)
        self.assert_no_sensitive_output(result)

    def test_non_2xx_response_fails_without_body(self):
        result = self.run_smoke(status=500, body={"error": SENSITIVE})
        self.assertNotEqual(result.returncode, 0)
        self.assert_no_sensitive_output(result)

    def test_malformed_json_fails_without_body(self):
        result = self.run_smoke(body=b"not-json-" + SENSITIVE.encode())
        self.assertNotEqual(result.returncode, 0)
        self.assert_no_sensitive_output(result)

    def test_wrong_provider_fails(self):
        result = self.run_smoke(body={
            "request_id": "smoke-local-0", "provider": "modal",
            "model": "smoke-test-model", "structured": {}, "warnings": [],
            "latency_ms": 17, "needs_review": False,
        })
        self.assertNotEqual(result.returncode, 0)
        self.assert_no_sensitive_output(result)

    def test_wrong_model_fails(self):
        result = self.run_smoke(body={
            "request_id": "smoke-local-0", "provider": "ollama",
            "model": "unexpected-model", "structured": {}, "warnings": [],
            "latency_ms": 17, "needs_review": False,
        })
        self.assertNotEqual(result.returncode, 0)
        self.assert_no_sensitive_output(result)


if __name__ == "__main__":
    unittest.main()
