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


def test_runner_exits_two_and_skips_assets_that_are_missing(tmp_path):
    output = tmp_path / "mock.json"

    result = subprocess.run(
        [
            sys.executable,
            str(EVAL_DIR / "run_eval.py"),
            "--provider",
            "mock",
            "--manifest",
            str(EVAL_DIR / "manifest.json"),
            "--output",
            str(output),
        ],
        capture_output=True,
        text=True,
        cwd=REPO_ROOT,
        check=False,
    )

    assert result.returncode == 2, result.stderr
    report = json.loads(output.read_text(encoding="utf-8"))
    assert report["provider"] == "mock"
    assert report["totals"]["completed"] == 0
    assert report["totals"]["skipped"] == 20
    assert "skipped_missing_assets" in result.stderr
