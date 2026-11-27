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
    post_delay = 0
    post_count = 0
    use_request_schema = False

    def do_GET(self):
        self.send_response(200)
        self.end_headers()
        self.wfile.write(b'{"models":[]}')

    def do_POST(self):
        type(self).post_count += 1
        if type(self).use_request_schema:
            body = json.loads(self.rfile.read(int(self.headers.get("Content-Length", "0"))))
            response = json.loads(self.response_body)
            response["schema_version"] = body["schema_id"]
            self.response_body = json.dumps(response).encode()
        if self.post_delay:
            import time
            time.sleep(self.post_delay)
        self.send_response(self.status)
        self.send_header("Content-Type", "application/json")
        self.end_headers()
        self.wfile.write(self.response_body)

    def log_message(self, *_args):
        pass


class SmokeLocalContractTests(unittest.TestCase):
    def run_smoke(self, status=200, body=None, fake_nvidia=None, fake_sleep=None, post_delay=0):
        use_request_schema = body is None
        if body is None:
            body = {
                "request_id": "smoke-local-0",
                "provider": "ollama",
                "model": "smoke-test-model",
                "schema_version": "invoice_v1",
                "text": SENSITIVE,
                "structured": {"secret": SENSITIVE},
                "warnings": [SENSITIVE],
                "latency_ms": 17,
                "needs_review": False,
            }
        FakeHandler.status = status
        FakeHandler.post_delay = post_delay
        FakeHandler.post_count = 0
        FakeHandler.use_request_schema = use_request_schema
        FakeHandler.response_body = body if isinstance(body, bytes) else json.dumps(body).encode()
        server = http.server.ThreadingHTTPServer(("127.0.0.1", 0), FakeHandler)
        thread = threading.Thread(target=server.serve_forever, daemon=True)
        thread.start()
        try:
            with tempfile.TemporaryDirectory() as temporary:
                root = Path(temporary)
                scripts = root / "scripts"
                scripts.mkdir()
                pid_file = root / "sampler-pids.txt"
                if fake_nvidia or fake_sleep:
                    bin_dir = root / "bin"
                    bin_dir.mkdir()
                    if fake_nvidia:
                        fake_path = bin_dir / "nvidia-smi"
                        fake_path.write_text(fake_nvidia, encoding="utf-8")
                        fake_path.chmod(0o755)
                    if fake_sleep:
                        sleep_path = bin_dir / "sleep"
                        sleep_path.write_text(fake_sleep, encoding="utf-8")
                        sleep_path.chmod(0o755)
                    env_path = f"{bin_dir}:{os.environ['PATH']}"
                else:
                    env_path = os.environ["PATH"]
                shutil.copy2(SOURCE_SCRIPT, scripts / "smoke_local.sh")
                fixtures = root / "eval" / "fixtures"
                fixtures.mkdir(parents=True)
                for name in ("invoice-01.png", "invoice-09.jpg", "receipt-01.png"):
                    (fixtures / name).write_bytes(b"not-a-real-image")
                base = f"http://127.0.0.1:{server.server_port}"
                env = dict(os.environ, GATEWAY_URL=base, OLLAMA_BASE_URL=base,
                           VLM_MODEL="smoke-test-model", PATH=env_path,
                           SAMPLER_PID_FILE=str(pid_file))
                result = subprocess.run(
                    ["bash", str(scripts / "smoke_local.sh")], cwd=root, env=env,
                    text=True, capture_output=True, timeout=10,
                )
                if fake_sleep:
                    pids = {int(line) for line in pid_file.read_text(encoding="utf-8").splitlines()}
                    for pid in pids:
                        with self.assertRaises(ProcessLookupError):
                            os.kill(pid, 0)
                return result
        finally:
            server.shutdown()
            server.server_close()
            thread.join(timeout=2)

    def assert_no_sensitive_output(self, result):
        self.assertNotIn(SENSITIVE, result.stdout + result.stderr)

    def test_missing_request_id_fails(self):
        response = {
            "provider": "ollama", "model": "smoke-test-model", "text": SENSITIVE,
            "structured": {"secret": SENSITIVE}, "warnings": [], "latency_ms": 17,
            "needs_review": False,
        }
        result = self.run_smoke(body=response)
        self.assertNotEqual(result.returncode, 0)
        self.assert_no_sensitive_output(result)

    def test_response_schema_version_must_match_requested_schema(self):
        response = {
            "request_id": "smoke-local-0",
            "provider": "ollama",
            "model": "smoke-test-model",
            "schema_version": "receipt_v1",
            "text": "ok",
            "structured": {"document_type": "invoice_vn"},
            "warnings": [],
            "latency_ms": 17,
            "needs_review": False,
        }
        result = self.run_smoke(body=response)
        self.assertNotEqual(result.returncode, 0)
        self.assertIn("FAIL clean invoice", result.stderr)
        self.assert_no_sensitive_output(result)

    def test_missing_response_schema_version_fails(self):
        response = {
            "request_id": "smoke-local-0",
            "provider": "ollama",
            "model": "smoke-test-model",
            "text": "ok",
            "structured": {"document_type": "invoice_vn"},
            "warnings": [],
            "latency_ms": 17,
            "needs_review": False,
        }
        result = self.run_smoke(body=response)
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("schema_status=valid", result.stdout)
        self.assert_no_sensitive_output(result)

    def test_schema_failure_warning_reports_invalid_schema(self):
        response = {
            "request_id": "smoke-local-0", "provider": "ollama",
            "model": "smoke-test-model", "text": SENSITIVE, "structured": {},
            "warnings": ["schema invoice_v1 version v1 validation failed: " + SENSITIVE],
            "latency_ms": 17, "needs_review": True,
        }
        result = self.run_smoke(body=response)
        self.assertNotEqual(result.returncode, 0)
        self.assertNotIn("schema_status=valid", result.stdout)
        self.assert_no_sensitive_output(result)

    def test_invalid_structured_shape_fails(self):
        response = {
            "request_id": "smoke-local-0", "provider": "ollama",
            "model": "smoke-test-model", "text": SENSITIVE, "structured": None,
            "warnings": [], "latency_ms": 17, "needs_review": False,
        }
        result = self.run_smoke(body=response)
        self.assertNotEqual(result.returncode, 0)
        self.assert_no_sensitive_output(result)

    def test_multi_gpu_sampler_reports_peak_and_child_exits_after_request(self):
        fake_nvidia = '''#!/usr/bin/env bash
set -e
if [[ "$1" == "--query-gpu=memory.used" ]]; then
  if [[ "$2" == "--format=csv,noheader,nounits" ]]; then
    printf '100\\n250\\n'
  fi
fi
'''
        fake_sleep = '''#!/usr/bin/env bash
printf '%s\\n' "$$" >> "$SAMPLER_PID_FILE"
exec /bin/sleep "$@"
'''
        result = self.run_smoke(
            body=None, fake_nvidia=fake_nvidia, fake_sleep=fake_sleep, post_delay=1.3
        )
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("peak_vram_mib=250", result.stdout)
        self.assert_no_sensitive_output(result)

    def test_valid_response_reports_only_contract_metadata(self):
        result = self.run_smoke()
        self.assertEqual(result.returncode, 0, result.stderr)
        self.assertIn("model=smoke-test-model", result.stdout)
        self.assertIn("provider=ollama", result.stdout)
        self.assertIn("latency_ms=17", result.stdout)
        self.assertIn("needs_review=False", result.stdout)
        self.assertIn("schema_status=valid", result.stdout)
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

    def test_missing_expected_model_fails_before_gateway_or_inference(self):
        FakeHandler.status = 200
        FakeHandler.post_count = 0
        FakeHandler.response_body = json.dumps({
            "request_id": "smoke-local-0",
            "provider": "ollama",
            "model": "smoke-test-model",
            "text": "ok",
            "structured": {},
            "warnings": [],
            "latency_ms": 17,
            "needs_review": False,
        }).encode()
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
                result = subprocess.run(
                    ["bash", str(scripts / "smoke_local.sh")],
                    cwd=root,
                    env=dict(os.environ, GATEWAY_URL=base, OLLAMA_BASE_URL=base,
                             VLM_MODEL="", PATH=os.environ["PATH"]),
                    text=True,
                    capture_output=True,
                    timeout=10,
                )
                self.assertNotEqual(result.returncode, 0)
                self.assertIn("VLM_MODEL must be set", result.stderr)
                self.assertEqual(FakeHandler.post_count, 0)
                self.assertEqual(server.RequestHandlerClass.post_count, 0)
        finally:
            server.shutdown()
            server.server_close()
            thread.join(timeout=2)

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
