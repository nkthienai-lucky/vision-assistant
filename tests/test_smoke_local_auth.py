import json
import os
import shutil
import subprocess
import tempfile
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[1]


class SmokeLocalAuthTests(unittest.TestCase):
    def run_smoke(self, token):
        with tempfile.TemporaryDirectory() as temporary:
            temp = Path(temporary)
            repo = temp / "repo"
            (repo / "scripts").mkdir(parents=True)
            (repo / "schemas").mkdir()
            (repo / "eval/fixtures").mkdir(parents=True)
            shutil.copy(ROOT / "scripts/smoke_local.sh", repo / "scripts/smoke_local.sh")
            shutil.copy(ROOT / "scripts/check_smoke_response.py", repo / "scripts/check_smoke_response.py")
            shutil.copy(ROOT / "schemas/invoice_v1.json", repo / "schemas/invoice_v1.json")
            shutil.copy(ROOT / "schemas/receipt_v1.json", repo / "schemas/receipt_v1.json")
            for name in ("invoice-01.png", "invoice-09.jpg", "receipt-01.png"):
                (repo / "eval/fixtures" / name).write_bytes(b"stub-image")

            bin_dir = temp / "bin"
            bin_dir.mkdir()
            curl_log = temp / "curl-args.jsonl"
            curl = bin_dir / "curl"
            curl.write_text(
                "#!/usr/bin/env python3\n"
                "import json, os, sys\n"
                "config = sys.stdin.read() if '--config' in sys.argv else ''\n"
                "with open(os.environ['CURL_LOG'], 'a') as log: log.write(json.dumps({'args': sys.argv[1:], 'config': config}) + '\\n')\n"
                "if '/api/tags' in sys.argv[-1]: print('{\\\"models\\\":[]}')\n"
                "elif '/health' in sys.argv[-1]: print('{\\\"ok\\\":true}')\n"
                "elif '/v1/analyze' in sys.argv[-1]:\n"
                " data = next(a for a in sys.argv if a.startswith('@'))[1:]\n"
                " schema_id = json.load(open(data))['schema_id']\n"
                " body = json.dumps({'request_id':'x','provider':'ollama','model':'test','text':'','latency_ms':1,'needs_review':False,'warnings':[],'schema_version':schema_id,'structured':{'document_type':'receipt_vn' if schema_id == 'receipt_v1' else 'invoice_vn','supplier_name':'x','issue_date':'2026-11-29','total_amount':'1','currency':'USD'}})\n"
                " out = sys.argv[sys.argv.index('--output') + 1]\n"
                " open(out, 'w').write(body)\n"
            )
            curl.chmod(0o755)
            env = os.environ.copy()
            env.update(
                {"PATH": f"{bin_dir}:{env['PATH']}", "CURL_LOG": str(curl_log), "VLM_MODEL": "test"}
            )
            env.pop("GATEWAY_AUTH_TOKEN", None)
            if token is not None:
                env["GATEWAY_AUTH_TOKEN"] = token
            result = subprocess.run(
                ["bash", str(repo / "scripts/smoke_local.sh")],
                cwd=repo,
                env=env,
                text=True,
                capture_output=True,
                check=False,
            )
            calls = [json.loads(line) for line in curl_log.read_text().splitlines()]
            return result, [call['args'] for call in calls], [call['config'] for call in calls]

    def test_configured_token_is_sent_only_as_analyze_bearer_header(self):
        token = "smoke-test-secret"
        result, calls, configs = self.run_smoke(token)
        self.assertEqual(result.returncode, 0, result.stderr)
        requests = [(args, config) for args, config in zip(calls, configs) if args[-1].endswith("/v1/analyze")]
        self.assertEqual(len(requests), 3)
        for args, config in requests:
            self.assertNotIn(token, " ".join(args))
            self.assertIn('header = "Authorization: Bearer smoke-test-secret"', config)
        self.assertNotIn(token, result.stdout + result.stderr)

    def test_unsafe_token_is_rejected_without_echoing_it(self):
        token = 'unsafe"\\token'
        result, calls, _ = self.run_smoke(token)
        self.assertEqual(result.returncode, 2)
        self.assertNotIn(token, result.stdout + result.stderr)
        self.assertNotIn("unsafe", result.stdout + result.stderr)
        self.assertFalse(any(call[-1].endswith("/v1/analyze") for call in calls))

    def test_no_token_keeps_analyze_request_unauthenticated(self):
        result, calls, configs = self.run_smoke(None)
        self.assertEqual(result.returncode, 0, result.stderr)
        requests = [call for call in calls if call[-1].endswith("/v1/analyze")]
        self.assertEqual(len(requests), 3)
        self.assertFalse(any("Authorization:" in arg for request in requests for arg in request))
        self.assertFalse(any("--config" in request for request in requests))


if __name__ == "__main__":
    unittest.main()
