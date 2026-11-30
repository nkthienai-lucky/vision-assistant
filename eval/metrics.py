"""Deterministic extraction metrics for the Stage 4 evaluation harness.

Scores are computed from normalized text: Unicode NFC, case-folded, with
whitespace collapsed. Nothing here calls a model; the harness feeds it
provider output and frozen ground truth.
"""

from __future__ import annotations

import re
import statistics
import unicodedata
from typing import Any

_SPACE = re.compile(r"\s+")
# Free-text fields for which character/diacritic error rates are meaningful.
TEXT_FIELDS = {"supplier_name", "issue_date", "currency", "tax_id", "invoice_no"}
_AMOUNT_FIELDS = {"total_amount", "subtotal", "vat_amount"}
def normalize(text: str) -> str:
    """NFC-normalize, case-fold and collapse whitespace."""
    return _SPACE.sub(" ", unicodedata.normalize("NFC", text).strip()).casefold()


def _levenshtein(reference: str, hypothesis: str) -> int:
    if reference == hypothesis:
        return 0
    if not reference:
        return len(hypothesis)
    if not hypothesis:
        return len(reference)
    previous = list(range(len(hypothesis) + 1))
    for index, ref_char in enumerate(reference, start=1):
        current = [index]
        for column, hyp_char in enumerate(hypothesis, start=1):
            cost = 0 if ref_char == hyp_char else 1
            current.append(
                min(
                    previous[column] + 1,
                    current[column - 1] + 1,
                    previous[column - 1] + cost,
                )
            )
        previous = current
    return previous[-1]


def cer(reference: str, hypothesis: str) -> float:
    """Character error rate after NFC normalization; reference defines length."""
    reference = unicodedata.normalize("NFC", reference)
    hypothesis = unicodedata.normalize("NFC", hypothesis)
    if not reference:
        return 0.0 if not hypothesis else 1.0
    return _levenshtein(reference, hypothesis) / len(reference)


def _marks(text: str) -> str:
    """Keep only combining marks, in canonical order, so tones can be compared."""
    decomposed = unicodedata.normalize("NFD", text)
    return "".join(char for char in decomposed if unicodedata.combining(char))


def diacritic_error_rate(reference: str, hypothesis: str) -> float:
    """CER over diacritic marks only; catches dropped or wrong Vietnamese tones."""
    reference_marks = _marks(reference)
    hypothesis_marks = _marks(hypothesis)
    if not reference_marks:
        return 0.0 if not hypothesis_marks else 1.0
    return _levenshtein(reference_marks, hypothesis_marks) / len(reference_marks)


def _as_amount(value: Any) -> float | None:
    if isinstance(value, bool):
        return None
    if isinstance(value, (int, float)):
        return float(value)
    if not isinstance(value, str):
        return None
    cleaned = value.strip().replace(" ", "").replace("_", "")
    # Currency suffixes/prefixes are metadata, not part of the numeric value.
    cleaned = re.sub(r"(?i)(?:vnd|usd|d)$", "", cleaned)
    cleaned = re.sub(r"(?i)^(?:vnd|usd)", "", cleaned)
    if re.fullmatch(r"-?\d+", cleaned):
        return float(cleaned)
    # One separator: decimal when 1-2 trailing digits, thousands when 3.
    if re.fullmatch(r"-?\d+[.,]\d{1,2}", cleaned):
        return float(cleaned.replace(",", "."))
    if re.fullmatch(r"-?\d{1,3}(?:[.,]\d{3})+", cleaned):
        return float(re.sub(r"[.,]", "", cleaned))
    # Two separators: groups must come before the decimal mark.
    if re.fullmatch(r"-?\d{1,3}(?:\.\d{3})+(?:,\d{1,2})?", cleaned):
        return float(cleaned.replace(".", "").replace(",", "."))
    return None


def _fields_match(field: str, expected: Any, actual: Any) -> bool:
    if field in _AMOUNT_FIELDS:
        expected_amount = _as_amount(expected)
        actual_amount = _as_amount(actual)
        if expected_amount is None or actual_amount is None:
            return expected == actual
        return abs(expected_amount - actual_amount) < 1e-9
    if expected is None and actual is None:
        return True
    if expected is None or actual is None:
        return False
    if isinstance(expected, (list, dict)) or isinstance(actual, (list, dict)):
        return normalize(str(_stable(expected))) == normalize(str(_stable(actual)))
    return normalize(str(expected)) == normalize(str(actual))


def _stable(value: Any) -> str:
    import json

    return json.dumps(value, ensure_ascii=False, sort_keys=True)


def score_extraction(expected: dict[str, Any], actual: dict[str, Any]) -> dict[str, Any]:
    """Per-field correctness plus aggregate accuracy for one document."""
    report: dict[str, Any] = {}
    correct = 0
    missing: list[str] = []
    cer_values: list[float] = []
    diacritic_values: list[float] = []
    missing_text_fields = 0
    for field, expected_value in expected.items():
        present = field in actual
        matches = (
            _fields_match(field, expected_value, actual.get(field))
            if expected_value is None
            else present and _fields_match(field, expected_value, actual[field])
        )
        report[f"{field}_correct"] = matches
        if matches:
            correct += 1
        if not present:
            missing.append(field)
        if field in TEXT_FIELDS and isinstance(expected_value, str):
            actual_text = actual.get(field)
            if not isinstance(actual_text, str):
                actual_text = ""
                missing_text_fields += 1
            # Same normalization as field accuracy (NFC, case-fold, spaces):
            # capitals copied from the document are not character errors.
            reference, hypothesis = normalize(expected_value), normalize(actual_text)
            cer_values.append(cer(reference, hypothesis))
            diacritic_values.append(diacritic_error_rate(reference, hypothesis))
    total = len(expected)
    report["correct_fields"] = correct
    report["total_fields"] = total
    report["field_accuracy"] = (correct / total) if total else 0.0
    report["missing_fields"] = missing
    report["missing_text_fields"] = missing_text_fields
    if cer_values:
        report["cer"] = round(statistics.fmean(cer_values), 4)
        report["diacritic_error_rate"] = round(statistics.fmean(diacritic_values), 4)
    report["text_fields_compared"] = len(cer_values)
    return report
