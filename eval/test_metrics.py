import json
import subprocess
import sys
from pathlib import Path

from metrics import (
    cer,
    diacritic_error_rate,
    normalize,
    score_extraction,
)

EVAL_DIR = Path(__file__).resolve().parent
REPO_ROOT = EVAL_DIR.parent


def test_score_extraction_field_f1():
    expected = {"supplier_name": "ABC", "total_amount": 1250000}
    actual = {"supplier_name": "ABC", "total_amount": 1250001}

    report = score_extraction(expected, actual)

    assert report["supplier_name_correct"] is True
    assert report["total_amount_correct"] is False
    assert report["correct_fields"] == 1
    assert report["total_fields"] == 2
    assert report["field_accuracy"] == 0.5


def test_score_extraction_treats_missing_as_wrong():
    report = score_extraction({"tax_id": "0123456789"}, {})

    assert report["tax_id_correct"] is False
    assert report["missing_fields"] == ["tax_id"]


def test_score_extraction_ignores_nfc_and_case_and_spacing():
    expected = {"supplier_name": "Công ty ABC"}
    actual = {"supplier_name": "  cÔNG   TY abc "}

    assert score_extraction(expected, actual)["supplier_name_correct"] is True


def test_score_extraction_compares_amounts_numerically():
    assert score_extraction({"total_amount": "1.250.000"}, {"total_amount": 1250000})[
        "total_amount_correct"
    ] is True


def test_cer_is_zero_for_identical_text():
    assert cer("hóa đơn", "hóa đơn") == 0.0


def test_cer_is_zero_for_nfc_equivalent_input():
    assert cer("hóa đơn", normalize("hóa đơn")) == 0.0


def test_diacritic_error_detects_missing_tone():
    assert cer("hóa đơn", "hoa don") > 0
    assert diacritic_error_rate("hóa đơn", "hoa don") > 0


def test_diacritic_error_is_zero_when_marks_match():
    assert diacritic_error_rate("hóa đơn", "hóa đơn") == 0.0


def test_manifest_has_twenty_unique_entries_with_slices():
    manifest = json.loads((EVAL_DIR / "manifest.json").read_text(encoding="utf-8"))

    entries = manifest["entries"]
    assert len(entries) == 20
    assert len({entry["id"] for entry in entries}) == 20
    slices = [entry["slice"] for entry in entries]
    assert slices.count("clean") == 8
    assert slices.count("phone_skew") == 4
    assert slices.count("small_text_table") == 4
    assert slices.count("public_sample") == 4
    for entry in entries:
        assert entry["path"].startswith("fixtures/")
        assert entry["document_type"] in {"invoice_vn", "receipt_vn"}
        assert entry["status"] in {"ready", "needs_asset"}
        if entry["status"] == "needs_asset":
            assert (EVAL_DIR / entry["path"]).exists() is False


def test_ready_fixtures_exist_and_match_recorded_digest():
    import hashlib

    manifest = json.loads((EVAL_DIR / "manifest.json").read_text(encoding="utf-8"))
    for entry in manifest["entries"]:
        if entry["status"] != "ready":
            continue
        image = EVAL_DIR / entry["path"]
        assert image.exists(), entry["id"]
        assert hashlib.sha256(image.read_bytes()).hexdigest() == entry["sha256"], entry["id"]
        truth = entry["ground_truth"]
        assert truth["document_type"] == entry["document_type"]
        for field in ("supplier_name", "issue_date", "total_amount", "currency"):
            assert truth[field] is not None, (entry["id"], field)


def test_synthetic_manifest_declares_its_provenance():
    manifest = json.loads((EVAL_DIR / "manifest.json").read_text(encoding="utf-8"))
    if any(entry.get("provenance") == "synthetic" for entry in manifest["entries"]):
        assert manifest["dataset"]["kind"] == "synthetic"


def test_report_carries_dataset_provenance(tmp_path):
    from run_eval import evaluate

    manifest_path = tmp_path / "manifest.json"
    manifest_path.write_text(
        json.dumps({"dataset": {"kind": "synthetic", "seed": 1}, "entries": []}),
        encoding="utf-8",
    )
    output = tmp_path / "report.json"
    evaluate("mock", manifest_path, output)
    report = json.loads(output.read_text(encoding="utf-8"))
    assert report["provenance"]["dataset"] == {"kind": "synthetic", "seed": 1}


def test_provider_identity_rejects_unsupported_gateway_providers(tmp_path):
    from run_eval import ProviderFailure, evaluate

    manifest_path = tmp_path / "manifest.json"
    manifest_path.write_text(json.dumps({"entries": []}), encoding="utf-8")
    for provider in ("llama-cpp", "modal"):
        try:
            evaluate(provider, manifest_path, tmp_path / f"{provider}.json")
        except ProviderFailure as error:
            assert str(error) == "unsupported_gateway_provider"
        else:
            raise AssertionError(f"{provider} must not be routed through the Ollama gateway")
        assert not (tmp_path / f"{provider}.json").exists()


def test_runner_records_actual_provider_and_frozen_runtime_provenance(tmp_path, monkeypatch):
    import run_eval

    manifest = {
        "entries": [
            {
                "id": "one",
                "path": "fixtures/one.png",
                "document_type": "invoice_vn",
                "slice": "clean",
                "status": "ready",
                "ground_truth": {"supplier_name": "ABC"},
            }
        ]
    }
    manifest_path = tmp_path / "manifest.json"
    manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
    (tmp_path / "fixtures").mkdir()
    (tmp_path / "fixtures" / "one.png").write_bytes(b"png")
    output = tmp_path / "report.json"
    sent_payloads = []

    def fake_post_json(_url, payload, _token):
        sent_payloads.append(payload)
        return {
            "provider": "ollama",
            "model": "gateway-model:7b",
            "schema_version": "invoice_v1",
            "prompt_version": "extract-v2",
            "pipeline_version": "v2",
            "structured": {"supplier_name": "ABC"},
            "latency_ms": 17,
        }

    monkeypatch.setattr(run_eval, "_post_json", fake_post_json)

    assert run_eval.evaluate("ollama", manifest_path, output) == 0
    report = json.loads(output.read_text(encoding="utf-8"))

    assert report["requested_provider"] == "ollama"
    assert report["provenance"]["actual_provider"] == "ollama"
    assert report["provenance"]["actual_model"] == "gateway-model:7b"
    assert report["provenance"]["gateway_versions"]["pipeline_version"] == "v2"
    assert report["provenance"]["runtime"]["python"]
    assert report["provenance"]["generation_config"] == {
        "temperature": 0.0,
        "max_tokens": 5120,
        "num_ctx": 8192,
    }
    assert sent_payloads[0]["options"] == report["provenance"]["generation_config"]
    assert sent_payloads[0]["options"]["max_tokens"] != 512
    assert len(report["provenance"]["manifest_sha256"]) == 64
    assert report["provenance"]["gateway_runtime_version"] == "unavailable"
    assert report["provenance"]["gateway_versions"] == {
        "schema_version": "invoice_v1",
        "prompt_version": "extract-v2",
        "pipeline_version": "v2",
    }
    assert report["results"][0]["provider"] == "ollama"
    assert report["results"][0]["model"] == "gateway-model:7b"
    assert report["results"][0]["schema_version"] == "invoice_v1"
    assert report["results"][0]["prompt_version"] == "extract-v2"
    assert report["results"][0]["pipeline_version"] == "v2"
    assert "bytes" not in json.dumps(report)


def test_runner_rejects_gateway_provider_or_model_mismatch(tmp_path, monkeypatch):
    import run_eval

    manifest = {
        "entries": [
            {
                "id": "one",
                "path": "fixtures/one.png",
                "document_type": "invoice_vn",
                "slice": "clean",
                "status": "ready",
                "ground_truth": {"supplier_name": "ABC"},
            }
        ]
    }
    manifest_path = tmp_path / "manifest.json"
    manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
    (tmp_path / "fixtures").mkdir()
    (tmp_path / "fixtures" / "one.png").write_bytes(b"png")
    output = tmp_path / "report.json"
    monkeypatch.setattr(
        run_eval,
        "_post_json",
        lambda *_args: {
            "provider": "modal",
            "model": "gateway-model:7b",
            "structured": {"supplier_name": "ABC"},
            "latency_ms": 17,
        },
    )

    assert run_eval.evaluate("ollama", manifest_path, output) == 1
    report = json.loads(output.read_text(encoding="utf-8"))
    assert report["results"][0]["status"] == "failed"
    assert report["results"][0]["error_class"] == "provider_identity_mismatch"
    assert "model" not in report["results"][0]


def test_runner_rejects_gateway_schema_version_mismatch(tmp_path, monkeypatch):
    import run_eval

    manifest = {
        "entries": [
            {
                "id": "one",
                "path": "fixtures/one.png",
                "document_type": "invoice_vn",
                "slice": "clean",
                "status": "ready",
                "ground_truth": {"supplier_name": "ABC"},
            }
        ]
    }
    manifest_path = tmp_path / "manifest.json"
    manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
    (tmp_path / "fixtures").mkdir()
    (tmp_path / "fixtures" / "one.png").write_bytes(b"png")
    output = tmp_path / "report.json"

    response = {
        "provider": "ollama",
        "model": "gateway-model:7b",
        "schema_version": "invoice_v2",
        "prompt_version": "extract-v2",
        "pipeline_version": "v2",
        "structured": {"supplier_name": "ABC"},
        "latency_ms": 17,
    }
    monkeypatch.setattr(run_eval, "_post_json", lambda *_args: response)

    assert run_eval.evaluate("ollama", manifest_path, output) == 1
    report = json.loads(output.read_text(encoding="utf-8"))
    assert report["quality_baseline"] is False
    assert report["results"][0]["error_class"] == "schema_version_mismatch"


def test_runner_does_not_score_gateway_response_without_latency(tmp_path, monkeypatch):
    import run_eval

    manifest = {
        "entries": [
            {
                "id": "one",
                "path": "fixtures/one.png",
                "document_type": "invoice_vn",
                "slice": "clean",
                "status": "ready",
                "ground_truth": {"supplier_name": "ABC"},
            }
        ]
    }
    manifest_path = tmp_path / "manifest.json"
    manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
    (tmp_path / "fixtures").mkdir()
    (tmp_path / "fixtures" / "one.png").write_bytes(b"png")
    output = tmp_path / "report.json"
    monkeypatch.setattr(
        run_eval,
        "_post_json",
        lambda *_args: {
            "provider": "ollama",
            "model": "gateway-model:7b",
            "schema_version": "invoice_v1",
            "prompt_version": "extract-v2",
            "pipeline_version": "v2",
            "structured": {"supplier_name": "ABC"},
        },
    )

    assert run_eval.evaluate("ollama", manifest_path, output) == 1
    report = json.loads(output.read_text(encoding="utf-8"))
    assert report["quality_baseline"] is False
    assert report["results"][0]["error_class"] == "invalid_gateway_response"


def test_runner_does_not_score_gateway_response_with_null_latency(tmp_path, monkeypatch):
    import run_eval

    manifest = {
        "entries": [
            {
                "id": "one",
                "path": "fixtures/one.png",
                "document_type": "invoice_vn",
                "slice": "clean",
                "status": "ready",
                "ground_truth": {"supplier_name": "ABC"},
            }
        ]
    }
    manifest_path = tmp_path / "manifest.json"
    manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
    (tmp_path / "fixtures").mkdir()
    (tmp_path / "fixtures" / "one.png").write_bytes(b"png")
    output = tmp_path / "report.json"
    monkeypatch.setattr(
        run_eval,
        "_post_json",
        lambda *_args: {
            "provider": "ollama",
            "model": "gateway-model:7b",
            "schema_version": "invoice_v1",
            "prompt_version": "extract-v2",
            "pipeline_version": "v2",
            "structured": {"supplier_name": "ABC"},
            "latency_ms": None,
        },
    )

    assert run_eval.evaluate("ollama", manifest_path, output) == 1
    report = json.loads(output.read_text(encoding="utf-8"))
    assert report["quality_baseline"] is False
    assert report["results"][0]["error_class"] == "invalid_gateway_response"


def test_empty_gateway_manifest_cannot_qualify_as_quality_baseline(tmp_path):
    manifest_path = tmp_path / "manifest.json"
    manifest_path.write_text(json.dumps({"entries": []}), encoding="utf-8")
    output = tmp_path / "report.json"

    from run_eval import evaluate

    result = evaluate("ollama", manifest_path, output)
    report = json.loads(output.read_text(encoding="utf-8"))

    assert result == 0
    assert report["quality_baseline"] is False
    assert report["complete"] is True
    assert report["totals"]["completed"] == 0
    assert report["aggregate"] == {}


def _run_cli(manifest_path, output):
    return subprocess.run(
        [
            sys.executable,
            str(EVAL_DIR / "run_eval.py"),
            "--provider",
            "mock",
            "--manifest",
            str(manifest_path),
            "--output",
            str(output),
        ],
        capture_output=True,
        text=True,
        cwd=REPO_ROOT,
        check=False,
    )


def test_runner_exits_two_and_skips_assets_that_are_missing(tmp_path):
    manifest_path = tmp_path / "manifest.json"
    manifest_path.write_text(
        json.dumps(
            {
                "entries": [
                    {
                        "id": "absent",
                        "path": "fixtures/absent.png",
                        "document_type": "receipt_vn",
                        "slice": "clean",
                        "status": "ready",
                        "ground_truth": {"document_type": "receipt_vn"},
                    }
                ]
            }
        ),
        encoding="utf-8",
    )
    output = tmp_path / "mock.json"

    result = _run_cli(manifest_path, output)

    assert result.returncode == 2, result.stderr
    report = json.loads(output.read_text(encoding="utf-8"))
    assert report["provider"] == "mock"
    assert report["totals"]["completed"] == 0
    assert report["totals"]["skipped"] == 1
    assert "skipped_missing_assets" in result.stderr
    assert report["quality_baseline"] is False
    assert report["aggregate"] == {}


def test_mock_run_over_the_frozen_manifest_completes_without_a_baseline(tmp_path):
    output = tmp_path / "mock.json"

    result = _run_cli(EVAL_DIR / "manifest.json", output)

    assert result.returncode == 0, result.stderr
    report = json.loads(output.read_text(encoding="utf-8"))
    assert report["totals"]["completed"] == 20
    assert report["totals"]["skipped"] == 0
    assert report["quality_baseline"] is False
    assert report["provenance"]["dataset"]["kind"] == "synthetic"


def test_amount_parser_rejects_ambiguous_separators():
    from metrics import _as_amount

    assert _as_amount("1,250.50") is None
    assert _as_amount("1,250.5") is None
    assert _as_amount("12.34.56") is None
    assert _as_amount("1.250,50") == 1250.5
    assert _as_amount("1,250") == 1250.0
    assert _as_amount("250,5") == 250.5
    assert _as_amount("1250.50") == 1250.5
    assert _as_amount("1.250.000 VND") == 1250000.0
    assert _as_amount("USD 250,5") == 250.5


def test_text_metrics_are_published_per_entry():
    expected = {"supplier_name": "Công ty ABC", "total_amount": 1250000}
    actual = {"supplier_name": "Cong ty ABC", "total_amount": "1.250.000"}

    report = score_extraction(expected, actual)

    assert report["cer"] > 0
    assert report["diacritic_error_rate"] > 0
    assert report["text_fields_compared"] == 1


def test_text_metrics_are_absent_when_no_ground_truth_text():
    report = score_extraction({"total_amount": 1250000}, {"total_amount": 1250000})

    assert "cer" not in report
    assert "diacritic_error_rate" not in report
    assert report["text_fields_compared"] == 0


def test_runner_accepts_ground_truth_with_explicit_absent_fields(tmp_path):
    manifest = {
        "entries": [
            {
                "id": "empty",
                "path": "fixtures/empty.png",
                "document_type": "invoice_vn",
                "slice": "clean",
                "status": "ready",
                "ground_truth": {"supplier_name": None, "total_amount": None},
            }
        ]
    }
    manifest_path = tmp_path / "manifest.json"
    manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
    (tmp_path / "fixtures").mkdir()
    (tmp_path / "fixtures" / "empty.png").write_bytes(b"png")
    output = tmp_path / "report.json"

    from run_eval import evaluate

    result = evaluate("mock", manifest_path, output)
    report = json.loads(output.read_text(encoding="utf-8"))

    assert result == 0
    assert report["totals"]["completed"] == 1
    assert report["results"][0]["status"] == "completed"
    assert report["results"][0]["total_fields"] == 2
    assert report["results"][0]["field_accuracy"] == 1.0


def test_score_extraction_counts_explicit_null_as_known_absence():
    report = score_extraction({"tax_id": None}, {"tax_id": None})
    omitted = score_extraction({"tax_id": None}, {})
    hallucinated = score_extraction({"tax_id": None}, {"tax_id": "1234567890"})

    assert report["tax_id_correct"] is True
    assert omitted["tax_id_correct"] is True
    assert report["total_fields"] == 1
    assert hallucinated["tax_id_correct"] is False


def test_score_extraction_omits_unknown_ground_truth_fields():
    report = score_extraction({"supplier_name": "ABC"}, {"supplier_name": "ABC", "tax_id": "123"})

    assert report["total_fields"] == 1
    assert "tax_id_correct" not in report


def test_score_extraction_scores_missing_text_as_empty_string():
    report = score_extraction({"supplier_name": "ABC"}, {})

    assert report["cer"] == 1.0
    assert report["diacritic_error_rate"] == 0.0
    assert report["text_fields_compared"] == 1
    assert report["missing_text_fields"] == 1


def test_aggregate_omits_unavailable_latency_and_counts_it():
    from run_eval import aggregate

    report = aggregate([
        {"field_accuracy": 1.0, "latency_ms": None},
        {"field_accuracy": 1.0, "latency_ms": float("nan")},
        {"field_accuracy": 1.0, "latency_ms": float("inf")},
        {"field_accuracy": 0.5, "latency_ms": 20.0},
    ])

    assert report["mean_latency_ms"] == 20.0
    assert report["missing_latency_count"] == 3


def test_evaluation_rejects_nonfinite_latency(tmp_path, monkeypatch):
    manifest = {
        "entries": [
            {
                "id": "one",
                "path": "fixtures/one.png",
                "document_type": "invoice_vn",
                "slice": "clean",
                "status": "ready",
                "ground_truth": {"supplier_name": "ABC"},
            }
        ]
    }
    manifest_path = tmp_path / "manifest.json"
    manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
    (tmp_path / "fixtures").mkdir()
    (tmp_path / "fixtures" / "one.png").write_bytes(b"png")
    output = tmp_path / "report.json"

    import run_eval

    monkeypatch.setattr(
        run_eval,
        "run_gateway",
        lambda *_args: {
            "structured": {"supplier_name": "ABC"},
            "model": "test",
            "latency_ms": float("nan"),
        },
    )

    assert run_eval.evaluate("ollama", manifest_path, output) == 1
    report = json.loads(output.read_text(encoding="utf-8"))
    assert report["totals"]["failed"] == 1
    assert report["results"][0]["error_class"] == "invalid_latency"
    assert report["quality_baseline"] is False


def test_evaluation_marks_partial_coverage_as_incomplete(tmp_path):
    manifest = {
        "entries": [
            {
                "id": "ready",
                "path": "fixtures/ready.png",
                "document_type": "invoice_vn",
                "slice": "clean",
                "status": "ready",
                "ground_truth": {"tax_id": None},
            },
            {
                "id": "missing",
                "path": "fixtures/missing.png",
                "document_type": "invoice_vn",
                "slice": "clean",
                "status": "needs_asset",
                "ground_truth": {"tax_id": None},
            },
        ]
    }
    manifest_path = tmp_path / "manifest.json"
    manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
    (tmp_path / "fixtures").mkdir()
    (tmp_path / "fixtures" / "ready.png").write_bytes(b"png")
    output = tmp_path / "report.json"

    from run_eval import evaluate

    assert evaluate("mock", manifest_path, output) == 2
    report = json.loads(output.read_text(encoding="utf-8"))
    assert report["quality_baseline"] is False
    assert report["complete"] is False
    assert report["coverage"] == {
        "completed": 1,
        "eligible": 1,
        "total": 2,
        "skipped": 1,
        "failed": 0,
    }


def test_mock_run_marks_report_as_non_quality_baseline(tmp_path):
    manifest = {
        "entries": [
            {
                "id": "one",
                "path": "fixtures/one.png",
                "document_type": "invoice_vn",
                "slice": "clean",
                "status": "ready",
                "ground_truth": {"supplier_name": "ABC", "total_amount": 1000},
            }
        ]
    }
    manifest_path = tmp_path / "manifest.json"
    manifest_path.write_text(json.dumps(manifest), encoding="utf-8")
    (tmp_path / "fixtures").mkdir()
    (tmp_path / "fixtures" / "one.png").write_bytes(b"png")
    output = tmp_path / "report.json"

    from run_eval import evaluate

    result = evaluate("mock", manifest_path, output)
    report = json.loads(output.read_text(encoding="utf-8"))

    assert result == 0
    assert report["quality_baseline"] is False
    assert report["aggregate"] == {}
    assert report["totals"]["completed"] == 1


def _serve_once(status, body):
    import http.server
    import threading

    class Handler(http.server.BaseHTTPRequestHandler):
        def do_POST(self):
            self.rfile.read(int(self.headers.get("content-length", 0)))
            payload = json.dumps(body).encode("utf-8")
            self.send_response(status)
            self.send_header("content-type", "application/json")
            self.send_header("content-length", str(len(payload)))
            self.end_headers()
            self.wfile.write(payload)

        def log_message(self, *_args):
            pass

    server = http.server.HTTPServer(("127.0.0.1", 0), Handler)
    threading.Thread(target=server.handle_request, daemon=True).start()
    return f"http://127.0.0.1:{server.server_port}/v1/analyze"


def test_gateway_http_failures_keep_status_and_known_error_code_only():
    from run_eval import ProviderFailure, _post_json
    import pytest

    url = _serve_once(502, {"error": "output_truncated"})
    with pytest.raises(ProviderFailure) as known:
        _post_json(url, {}, None)
    assert str(known.value) == "http_502_output_truncated"

    # Unknown codes or extra fields may carry document text; only the status survives.
    url = _serve_once(502, {"error": "Công ty TNHH bí mật", "detail": "OCR text"})
    with pytest.raises(ProviderFailure) as unknown:
        _post_json(url, {}, None)
    assert str(unknown.value) == "http_502"


def test_generation_budget_leaves_room_for_thinking_models():
    from run_eval import GENERATION_CONFIG

    # qwen3.5:9b used 3436 tokens on a small-text receipt (thinking + JSON).
    assert GENERATION_CONFIG["max_tokens"] >= 4096
    assert GENERATION_CONFIG["max_tokens"] + 2400 <= GENERATION_CONFIG["num_ctx"]


def test_text_field_cer_ignores_case_like_field_accuracy():
    # Receipts print the store name in capitals; the model copying them is not
    # a character error, and field accuracy already treats it as correct.
    expected = {"supplier_name": "Quán Phở Gánh Hàng Rong"}
    report = score_extraction(expected, {"supplier_name": "QUÁN PHỞ GÁNH HÀNG RONG"})
    assert report["supplier_name_correct"] is True
    assert report["cer"] == 0.0
    assert report["diacritic_error_rate"] == 0.0

    wrong = score_extraction(expected, {"supplier_name": "QUAN PHO GANH HANG RONG"})
    assert wrong["cer"] > 0
    assert wrong["diacritic_error_rate"] == 1.0


def test_gateway_payload_states_whether_ocr_verification_is_requested(tmp_path, monkeypatch):
    import run_eval

    image = tmp_path / "doc.png"
    image.write_bytes(b"\x89PNG\r\n\x1a\nstub")
    seen = {}

    def fake_post_json(_url, payload, _token):
        seen.update(payload)
        return {
            "provider": "ollama",
            "model": "m",
            "latency_ms": 1,
            "schema_version": "receipt_v1",
            "prompt_version": "extract-v2",
            "pipeline_version": "v2",
            "structured": {},
        }

    monkeypatch.setattr(run_eval, "_post_json", fake_post_json)
    entry = {"id": "r", "document_type": "receipt_vn"}
    run_eval.run_gateway(image, entry, "ollama")
    assert seen["verify"] is False
    monkeypatch.setattr(run_eval, "VERIFY", True)
    run_eval.run_gateway(image, entry, "ollama")
    assert seen["verify"] is True


def test_report_records_review_flag_and_verification_per_entry(tmp_path, monkeypatch):
    import run_eval

    fixture = tmp_path / "fixtures" / "a.png"
    fixture.parent.mkdir()
    fixture.write_bytes(b"\x89PNG\r\n\x1a\nstub")
    manifest = tmp_path / "manifest.json"
    manifest.write_text(json.dumps({"entries": [{
        "id": "a", "path": "fixtures/a.png", "document_type": "receipt_vn",
        "slice": "clean", "status": "ready",
        "ground_truth": {"document_type": "receipt_vn"},
    }]}), encoding="utf-8")
    monkeypatch.setattr(run_eval, "_post_json", lambda *_a: {
        "provider": "ollama", "model": "m", "latency_ms": 1,
        "schema_version": "receipt_v1", "prompt_version": "extract-v2",
        "pipeline_version": "v2", "structured": {"document_type": "receipt_vn"},
        "needs_review": True, "verification": "ocr_corroborated",
    })
    output = tmp_path / "r.json"
    run_eval.evaluate("ollama", manifest, output)
    result = json.loads(output.read_text())["results"][0]
    assert result["needs_review"] is True
    assert result["verification"] == "ocr_corroborated"
