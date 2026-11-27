#!/usr/bin/env bash
# Local smoke test against a running gateway + Ollama.
#
# Posts three evaluation images (clean invoice, small text, receipt) and checks
# the response contract. It prints only metadata — never image bytes, OCR text
# or extracted field values.
#
# Usage: bash scripts/smoke_local.sh
# Env:   GATEWAY_URL (default http://127.0.0.1:8080)
#        OLLAMA_BASE_URL (default http://127.0.0.1:11434)
set -uo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

gateway_url="${GATEWAY_URL:-http://127.0.0.1:8080}"
ollama_url="${OLLAMA_BASE_URL:-http://127.0.0.1:11434}"

if ! command -v curl >/dev/null 2>&1; then
  printf 'curl is required\n' >&2
  exit 1
fi
if ! command -v python3 >/dev/null 2>&1; then
  printf 'python3 is required\n' >&2
  exit 1
fi

if ! curl --silent --fail --max-time 5 "${ollama_url}/api/tags" >/dev/null; then
  printf 'Ollama is not reachable at %s. Start it with: ollama serve\n' "$ollama_url" >&2
  exit 1
fi
if ! curl --silent --fail --max-time 5 "${gateway_url}/health" >/dev/null; then
  printf 'Gateway is not reachable at %s. Start it with: cargo run\n' "$gateway_url" >&2
  exit 1
fi

images=(
  "eval/fixtures/invoice-01.png|invoice_v1|clean invoice"
  "eval/fixtures/invoice-09.jpg|invoice_v1|small text"
  "eval/fixtures/receipt-01.png|receipt_v1|receipt"
)

missing=0
for entry in "${images[@]}"; do
  IFS='|' read -r path _ label <<<"$entry"
  if [ ! -f "$path" ]; then
    printf 'missing asset for %s: %s (see eval/fixtures/README.md)\n' "$label" "$path" >&2
    missing=1
  fi
done
if [ "$missing" -ne 0 ]; then
  printf 'Add the evaluation images before running this smoke test.\n' >&2
  exit 2
fi

failures=0
for index in "${!images[@]}"; do
  entry="${images[$index]}"
  IFS='|' read -r path schema_id label <<<"$entry"

  payload="$(
    python3 - "$path" "$schema_id" "$index" <<'PY'
import base64
import json
import sys
from pathlib import Path

path, schema_id, index = sys.argv[1], sys.argv[2], sys.argv[3]
suffix = Path(path).suffix.lower()
mime = "image/jpeg" if suffix in {".jpg", ".jpeg"} else "image/png"
print(json.dumps({
    "request_id": f"smoke-local-{index}",
    "task": "document_extraction",
    "privacy_mode": "local_strict",
    "image": {"bytes": list(Path(path).read_bytes()), "mime": mime},
    "prompt": "Extract the invoice or receipt fields as JSON.",
    "schema_id": schema_id,
}))
PY
  )"

  response="$(curl --silent --show-error --max-time 300 \
    --request POST \
    --header 'Content-Type: application/json' \
    --data "$payload" \
    "${gateway_url}/v1/analyze")"

  printf '%s' "$response" | python3 - "$label" <<'PY'
import json
import sys

label = sys.argv[1]
try:
    payload = json.load(sys.stdin)
except json.JSONDecodeError:
    raise SystemExit(f"FAIL {label}: response was not JSON")

required = {"request_id", "provider", "model", "text", "latency_ms", "needs_review"}
missing = sorted(required - payload.keys())
if missing:
    raise SystemExit(f"FAIL {label}: missing response fields {missing}")
if not isinstance(payload.get("structured"), dict):
    raise SystemExit(f"FAIL {label}: structured output is not an object")

print(
    f"PASS {label}: model={payload['model']} "
    f"latency_ms={payload['latency_ms']} "
    f"needs_review={payload['needs_review']} "
    f"warnings={len(payload.get('warnings') or [])} "
    f"schema_valid={payload['structured'] is not None}"
)
PY
  if [ $? -ne 0 ]; then
    failures=$((failures + 1))
  fi
done

printf '\nGPU memory after smoke run:\n'
if command -v nvidia-smi >/dev/null 2>&1; then
  nvidia-smi --query-gpu=name,memory.used,memory.total --format=csv,noheader || true
else
  printf 'nvidia-smi not available; VRAM not measured\n'
fi

if [ "$failures" -gt 0 ]; then
  printf '\n%d smoke case(s) failed\n' "$failures" >&2
  exit 1
fi
printf '\nAll smoke cases passed\n'
