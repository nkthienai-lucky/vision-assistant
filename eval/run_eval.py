#!/usr/bin/env python3
"""Run the frozen smoke set through one provider and write a metrics report.

Only the selected provider is contacted. `mock` performs no network calls and
returns an empty extraction, so it exercises the harness wiring without
pretending to be a quality baseline.

Exit codes: 0 all entries scored, 2 some entries were skipped (missing assets
or `status: needs_asset`), 1 at least one entry failed. A `mock` run writes
`quality_baseline: false` and no aggregates, even when its exit code is 0.
"""

from __future__ import annotations

import argparse
import base64
import hashlib
import json
import math
import os
import platform
import statistics
import sys
import urllib.error
import urllib.request
from pathlib import Path
from typing import Any

from metrics import score_extraction

SCHEMA_IDS = {"invoice_vn": "invoice_v1", "receipt_vn": "receipt_v1"}
EXPECTED_PROMPT_VERSION = "extract-v2"
EXPECTED_PIPELINE_VERSION = "v3"
PROVIDER_PRIVACY = {
    "mock": "local_strict",
    "ollama": "local_strict",
    "llama-cpp": "local_strict",
    "modal": "explicit_consent",
    # Hosted API (VLM_PROVIDER=openai): eval images are synthetic, and a
    # remote host may only receive content in a consented mode.
    "openai_compatible": "cloud_assisted",
}
PROMPT = "Extract the invoice or receipt fields as JSON."
RUNTIME_VERSION = "stage-a-eval-v1"
# Thinking models spend tokens before the JSON: qwen3.5:9b used 3436 on a
# small-text receipt and gemma4:e4b 1251 on an invoice, so 1024 cut the output.
# The prompt (image + OCR text + schema) stays under ~2400 tokens of num_ctx.
GENERATION_CONFIG = {"temperature": 0.0, "max_tokens": 5120, "num_ctx": 8192}
# Gateway error codes that are content-free and safe to put in a report.
KNOWN_GATEWAY_ERRORS = {
    "gpu_preflight",
    "gpu_saturated",
    "internal_error",
    "invalid_model_output",
    "invalid_request",
    "ocr_failed",
    "ocr_timeout",
    "output_truncated",
    "policy_denied",
    "vlm_failed",
    "vlm_timeout",
}
# Providers the gateway itself can run (VLM_PROVIDER=ollama|openai); the
# report must show the same provider the gateway actually used.
GATEWAY_PROVIDERS = {"ollama", "openai_compatible"}
# Ask the gateway for its OCR corroboration pass (costs an OCR model swap).
VERIFY = False


class ProviderFailure(RuntimeError):
    pass


def _post_json(url: str, payload: dict[str, Any], token: str | None) -> dict[str, Any]:
    body = json.dumps(payload).encode("utf-8")
    headers = {"content-type": "application/json"}
    if token:
        headers["authorization"] = f"Bearer {token}"
    request = urllib.request.Request(url, data=body, headers=headers, method="POST")
    try:
        # Must outlast the gateway's worst case: idle-model eviction (~15 s) +
        # OCR (120 s) + VLM (420 s).
        timeout = float(os.environ.get("VISION_ASSISTANT_TIMEOUT_S", "600"))
        with urllib.request.urlopen(request, timeout=timeout) as response:
            return json.loads(response.read().decode("utf-8"))
    except urllib.error.HTTPError as error:
        # Keep the status and a known error code only; never echo the body,
        # which could carry prompt or document text.
        code = None
        try:
            code = json.loads(error.read().decode("utf-8")).get("error")
        except (ValueError, AttributeError, OSError):
            pass
        suffix = f"_{code}" if code in KNOWN_GATEWAY_ERRORS else ""
        raise ProviderFailure(f"http_{error.code}{suffix}") from error
    except (urllib.error.URLError, TimeoutError) as error:
        # Never echo the response body: it can contain prompt or document text.
        raise ProviderFailure(type(error).__name__) from error


def run_mock(_path: Path, entry: dict[str, Any]) -> dict[str, Any]:
    return {
        "provider": "mock",
        "structured": {},
        "model": "mock-v1",
        "latency_ms": 0,
        "schema_version": None,
        "prompt_version": None,
        "pipeline_version": None,
    }


def run_gateway(path: Path, entry: dict[str, Any], provider: str) -> dict[str, Any]:
    if provider not in GATEWAY_PROVIDERS:
        raise ProviderFailure("unsupported_gateway_provider")
    base_url = os.environ.get("VISION_ASSISTANT_GATEWAY", "http://127.0.0.1:8080")
    token = os.environ.get("VISION_ASSISTANT_TOKEN")
    payload = {
        "request_id": f"eval-{provider}-{entry['id']}",
        "task": "document_extraction",
        "privacy_mode": PROVIDER_PRIVACY[provider],
        "image": {
            "bytes": list(path.read_bytes()),
            "mime": "image/jpeg" if path.suffix.lower() in {".jpg", ".jpeg"} else "image/png",
        },
        "prompt": PROMPT,
        "schema_id": SCHEMA_IDS[entry["document_type"]],
        "options": GENERATION_CONFIG,
        "verify": VERIFY,
    }
    response = _post_json(f"{base_url.rstrip('/')}/v1/analyze", payload, token)
    actual_provider = response.get("provider")
    actual_model = response.get("model")
    if actual_provider != provider or not isinstance(actual_model, str) or not actual_model:
        raise ProviderFailure("provider_identity_mismatch")
    latency_ms = response.get("latency_ms")
    if not isinstance(latency_ms, int) or isinstance(latency_ms, bool) or latency_ms < 0:
        raise ProviderFailure("invalid_gateway_response")
    for field in ("schema_version", "prompt_version", "pipeline_version"):
        if not isinstance(response.get(field), str) or not response[field]:
            raise ProviderFailure("invalid_gateway_response")
    if response["schema_version"] != SCHEMA_IDS[entry["document_type"]]:
        raise ProviderFailure("schema_version_mismatch")
    return {
        "provider": actual_provider,
        "structured": response.get("structured") or {},
        "model": actual_model,
        "latency_ms": latency_ms,
        "schema_version": response.get("schema_version"),
        "prompt_version": response.get("prompt_version"),
        "pipeline_version": response.get("pipeline_version"),
        "needs_review": response.get("needs_review"),
        "verification": response.get("verification"),
        "vlm_passes": response.get("vlm_passes", 1),
    }


def load_manifest(path: Path) -> dict[str, Any]:
    return json.loads(path.read_text(encoding="utf-8"))


def aggregate(scored: list[dict[str, Any]]) -> dict[str, Any]:
    """Mean accuracy, latency and text error rates over completed entries."""
    if not scored:
        return {}
    latencies = [
        r["latency_ms"]
        for r in scored
        if isinstance(r.get("latency_ms"), (int, float))
        and not isinstance(r.get("latency_ms"), bool)
        and math.isfinite(r["latency_ms"])
    ]
    result: dict[str, Any] = {
        "mean_field_accuracy": round(
            statistics.fmean(r["field_accuracy"] for r in scored), 4
        ),
        "missing_latency_count": len(scored) - len(latencies),
    }
    if latencies:
        result["mean_latency_ms"] = round(statistics.fmean(latencies), 1)
    cer_values = [r["cer"] for r in scored if "cer" in r]
    if cer_values:
        result["mean_cer"] = round(statistics.fmean(cer_values), 4)
        result["mean_diacritic_error_rate"] = round(
            statistics.fmean(
                r["diacritic_error_rate"]
                for r in scored
                if "diacritic_error_rate" in r
            ),
            4,
        )
        result["text_fields_compared"] = sum(
            r.get("text_fields_compared", 0) for r in scored
        )
    return result


def evaluate(provider: str, manifest_path: Path, output_path: Path) -> int:
    if provider != "mock" and provider not in GATEWAY_PROVIDERS:
        raise ProviderFailure("unsupported_gateway_provider")
    manifest_bytes = manifest_path.read_bytes()
    manifest = json.loads(manifest_bytes.decode("utf-8"))
    root = manifest_path.parent
    results: list[dict[str, Any]] = []
    skipped = 0
    failed = 0
    eligible = 0

    for entry in manifest["entries"]:
        image_path = root / entry["path"]
        if entry.get("status") == "needs_asset" or not image_path.exists():
            skipped += 1
            results.append({"id": entry["id"], "status": "skipped", "reason": "needs_asset"})
            continue
        eligible += 1
        expected = dict(entry["ground_truth"])
        if not expected:
            failed += 1
            results.append(
                {
                    "id": entry["id"],
                    "status": "failed",
                    "error_class": "missing_ground_truth",
                }
            )
            continue
        try:
            if provider == "mock":
                output = run_mock(image_path, entry)
            else:
                output = run_gateway(image_path, entry, provider)
        except ProviderFailure as error:
            failed += 1
            results.append(
                {"id": entry["id"], "status": "failed", "error_class": str(error)}
            )
            continue
        latency = output.get("latency_ms")
        if latency is not None and (
            isinstance(latency, bool)
            or not isinstance(latency, (int, float))
            or not math.isfinite(latency)
        ):
            failed += 1
            results.append(
                {"id": entry["id"], "status": "failed", "error_class": "invalid_latency"}
            )
            continue
        actual = output["structured"] if isinstance(output["structured"], dict) else {}
        score = score_extraction(expected, actual)
        results.append(
            {
                "id": entry["id"],
                "status": "completed",
                "slice": entry["slice"],
                "document_type": entry["document_type"],
                "provider": output.get("provider", "mock"),
                "model": output.get("model"),
                "latency_ms": output.get("latency_ms"),
                "schema_version": output.get("schema_version"),
                "prompt_version": output.get("prompt_version"),
                "pipeline_version": output.get("pipeline_version"),
                "needs_review": output.get("needs_review"),
                "verification": output.get("verification"),
                "vlm_passes": output.get("vlm_passes", 1),
                **score,
            }
        )

    scored = [result for result in results if result["status"] == "completed"]
    actual_providers = sorted({result["provider"] for result in scored})
    actual_models = sorted({result["model"] for result in scored if result.get("model")})
    actual_schema_versions = sorted(
        {result["schema_version"] for result in scored if result.get("schema_version")}
    )
    actual_prompt_versions = sorted(
        {result["prompt_version"] for result in scored if result.get("prompt_version")}
    )
    actual_pipeline_versions = sorted(
        {result["pipeline_version"] for result in scored if result.get("pipeline_version")}
    )
    actual_provider: str | list[str] | None = (
        actual_providers[0] if len(actual_providers) == 1 else actual_providers or None
    )
    actual_model: str | list[str] | None = (
        actual_models[0] if len(actual_models) == 1 else actual_models or None
    )

    def observed_identity(values: list[str]) -> str | list[str] | None:
        return values[0] if len(values) == 1 else values or None
    report = {
        "schema_version": 1,
        "provider": provider,
        "requested_provider": provider,
        "manifest": str(manifest_path),
        "provenance": {
            "actual_provider": actual_provider,
            "actual_model": actual_model,
            "gateway_runtime_version": "unavailable",
            "gateway_versions": {
                "schema_version": observed_identity(actual_schema_versions) or "unavailable",
                "prompt_version": observed_identity(actual_prompt_versions) or "unavailable",
                "pipeline_version": observed_identity(actual_pipeline_versions) or "unavailable",
            },
            "runtime": {
                "evaluator_version": RUNTIME_VERSION,
                "python": platform.python_version(),
            },
            "generation_config": GENERATION_CONFIG,
            "verify": VERIFY,
            "manifest_sha256": hashlib.sha256(manifest_bytes).hexdigest(),
            "dataset": manifest.get("dataset", "undeclared"),
        },
        "totals": {
            "entries": len(manifest["entries"]),
            "completed": len(scored),
            "skipped": skipped,
            "failed": failed,
        },
        "coverage": {
            "completed": len(scored),
            "eligible": eligible,
            "total": len(manifest["entries"]),
            "skipped": skipped,
            "failed": failed,
        },
        "complete": len(scored) == eligible == len(manifest["entries"]),
        # A mock run exercises wiring only; publishing numeric aggregates for
        # it invites readers to mistake empty extractions for a quality score.
        "quality_baseline": (
            provider != "mock"
            and bool(scored)
            and len(scored) == eligible == len(manifest["entries"])
        ),
        "aggregate": aggregate(scored) if provider != "mock" else {},
        "results": results,
    }

    output_path.parent.mkdir(parents=True, exist_ok=True)
    output_path.write_text(
        json.dumps(report, ensure_ascii=False, indent=2) + "\n", encoding="utf-8"
    )

    if skipped:
        print(
            f"skipped_missing_assets: {skipped}/{len(manifest['entries'])} entries "
            "have status needs_asset or a missing file",
            file=sys.stderr,
        )
    if failed:
        print(f"failed: {failed} entries could not be scored", file=sys.stderr)
        return 1
    return 2 if skipped else 0


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument(
        "--provider",
        required=True,
        choices=sorted(PROVIDER_PRIVACY),
        help="provider to evaluate; only this one is contacted",
    )
    parser.add_argument("--manifest", type=Path, required=True)
    parser.add_argument("--output", type=Path, required=True)
    parser.add_argument(
        "--verify",
        action="store_true",
        help="ask the gateway to corroborate fields against an OCR pass",
    )
    args = parser.parse_args(argv)
    global VERIFY
    VERIFY = args.verify
    return evaluate(args.provider, args.manifest, args.output)


if __name__ == "__main__":
    raise SystemExit(main())
