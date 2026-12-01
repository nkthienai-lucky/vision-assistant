#!/usr/bin/env bash
# Local smoke test against a running gateway + Ollama.
# Scope: 3 single images only (invoice-01.png, invoice-09.jpg, receipt-01.png).
# PDF input paths are NOT covered here; they are covered by the cargo tests
# tests/pdf_input.rs and tests/documents.rs.
# Posts three evaluation images and prints metadata only — never image bytes,
# OCR text, or extracted field values.
# Usage: VLM_MODEL=<configured model id> bash scripts/smoke_local.sh
# Env: GATEWAY_URL (default http://127.0.0.1:8080),
#      OLLAMA_BASE_URL (default http://127.0.0.1:11434), VLM_MODEL (required)
# VRAM reports peak memory.used over time, using the maximum across all GPUs.
set -uo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

gateway_url="${GATEWAY_URL:-http://127.0.0.1:8080}"
ollama_url="${OLLAMA_BASE_URL:-http://127.0.0.1:11434}"
expected_model="${VLM_MODEL:-}"
if [[ -z "$expected_model" ]]; then
  printf 'VLM_MODEL must be set to the configured gateway model\n' >&2
  exit 1
fi

tmp_dir="$(mktemp -d)"
# Stop the VRAM sampler subshell AND its in-flight `sleep 1` child; killing only
# the subshell would leave that sleep orphaned for up to a second.
stop_sampler() {
  local children
  children="$(pgrep -P "$1" 2>/dev/null || true)"
  kill "$1" 2>/dev/null || true
  if [[ -n "$children" ]]; then
    # shellcheck disable=SC2086
    kill $children 2>/dev/null || true
  fi
  wait "$1" 2>/dev/null || true
}
cleanup() {
  if [[ -n "${sampler_pid:-}" ]]; then
    stop_sampler "$sampler_pid"
  fi
  rm -rf "$tmp_dir"
}
trap cleanup EXIT

if ! command -v curl >/dev/null 2>&1; then
  printf 'curl is required\n' >&2
  exit 1
fi
if ! command -v python3 >/dev/null 2>&1; then
  printf 'python3 is required\n' >&2
  exit 1
fi

if ! curl --silent --fail --max-time 5 "${ollama_url}/api/tags" >/dev/null; then
  printf 'Ollama is not reachable. Start it with: ollama serve\n' >&2
  exit 1
fi
if ! curl --silent --fail --max-time 5 "${gateway_url}/health" >/dev/null; then
  printf 'Gateway is not reachable. Start it with: cargo run\n' >&2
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
  IFS='|' read -r path schema_id label <<<"${images[$index]}"

  if ! python3 - "$path" "$schema_id" "$index" >"$tmp_dir/payload.json" <<'PY'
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
  then
    printf 'FAIL %s: could not prepare request\n' "$label" >&2
    failures=$((failures + 1))
    continue
  fi

  sample_file="$tmp_dir/vram-$index.csv"
  sampler_pid=""
  vram_available=0
  if command -v nvidia-smi >/dev/null 2>&1; then
    if nvidia-smi --query-gpu=memory.used --format=csv,noheader,nounits >/dev/null 2>&1; then
      vram_available=1
      (
        while :; do
          timestamp="$(date +%s)"
          if memory="$(nvidia-smi --query-gpu=memory.used --format=csv,noheader,nounits 2>/dev/null)"; then
            while IFS= read -r value; do
              if [[ "$value" =~ ^[0-9]+$ ]]; then
                printf '%s,%s\n' "$timestamp" "$value" >>"$sample_file"
              fi
            done <<<"$memory"
          fi
          sleep 1
        done
      ) &
      sampler_pid=$!
    fi
  fi

  # The bearer token travels through curl's stdin config, never argv, so it
  # does not show up in `ps` output.
  auth_config=""
  auth_args=()
  if [ -n "${GATEWAY_AUTH_TOKEN:-}" ]; then
    if [[ ! "$GATEWAY_AUTH_TOKEN" =~ ^[A-Za-z0-9._~+/-]+=*$ ]]; then
      printf 'GATEWAY_AUTH_TOKEN contains unsupported characters for safe curl configuration\n' >&2
      exit 2
    fi
    auth_config="header = \"Authorization: Bearer ${GATEWAY_AUTH_TOKEN}\""
    auth_args=(--config -)
  fi

  request_ok=0
  if curl --silent --show-error --fail-with-body --max-time 300 \
    "${auth_args[@]}" \
    --request POST \
    --header 'Content-Type: application/json' \
    --data-binary "@$tmp_dir/payload.json" \
    --output "$tmp_dir/response.json" \
    "${gateway_url}/v1/analyze" 2>"$tmp_dir/curl-error" <<<"$auth_config"; then
    request_ok=1
  fi

  if [[ -n "$sampler_pid" ]]; then
    stop_sampler "$sampler_pid"
    sampler_pid=""
  fi

  if [ "$vram_available" -eq 1 ]; then
    peak_mib="$(python3 - "$sample_file" <<'PY'
import sys
from pathlib import Path
try:
    values = [int(line.rstrip().split(",", 1)[1]) for line in Path(sys.argv[1]).read_text().splitlines()]
except (FileNotFoundError, IndexError, ValueError):
    values = []
print(max(values) if values else "unavailable")
PY
)"
  else
    peak_mib="unavailable"
  fi

  if [ "$request_ok" -ne 1 ]; then
    printf 'FAIL %s: HTTP request failed; peak_vram_mib=%s\n' "$label" "$peak_mib" >&2
    failures=$((failures + 1))
    continue
  fi

  if python3 - "$tmp_dir/response.json" "$expected_model" "$schema_id" <<'PY'
import json
import sys

try:
    with open(sys.argv[1], encoding="utf-8") as response_file:
        payload = json.load(response_file)
except (json.JSONDecodeError, UnicodeDecodeError, OSError):
    raise SystemExit("invalid JSON response")
if not isinstance(payload, dict):
    raise SystemExit("invalid response object")
if not isinstance(payload.get("request_id"), str) or not payload["request_id"]:
    raise SystemExit("invalid request_id")
if payload.get("provider") != "ollama":
    raise SystemExit("unexpected provider")
if not isinstance(payload.get("model"), str) or not payload["model"]:
    raise SystemExit("invalid model")
if sys.argv[2] and payload["model"] != sys.argv[2]:
    raise SystemExit("unexpected model")
if payload.get("schema_version") != sys.argv[3]:
    raise SystemExit("unexpected schema version")
if not isinstance(payload.get("text"), str):
    raise SystemExit("invalid text field")
if not isinstance(payload.get("latency_ms"), int) or isinstance(payload["latency_ms"], bool):
    raise SystemExit("invalid latency")
if not isinstance(payload.get("needs_review"), bool):
    raise SystemExit("invalid needs_review")
if not isinstance(payload.get("warnings"), list) or not all(isinstance(item, str) for item in payload["warnings"]):
    raise SystemExit("invalid warnings")
if not isinstance(payload.get("structured"), dict):
    raise SystemExit("invalid structured output")
if any(
    warning.startswith("schema ") and (
        " validation failed:" in warning or " unavailable" in warning
    )
    for warning in payload["warnings"]
):
    raise SystemExit("schema validation failed")
PY
  then
    printf 'PASS %s: ' "$label"
    python3 - "$tmp_dir/response.json" <<'PY'
import json
import sys
with open(sys.argv[1], encoding="utf-8") as response_file:
    payload = json.load(response_file)
print(
    f"provider=ollama model={payload['model']} latency_ms={payload['latency_ms']} "
    f"needs_review={payload['needs_review']} warnings={len(payload.get('warnings') or [])} "
    "schema_status=valid" if not any(
        warning.startswith("schema ") and (
            " validation failed:" in warning or " unavailable" in warning
        ) for warning in payload.get("warnings", [])
    ) else "schema_status=invalid"
)
PY
    printf '  peak_vram_mib=%s\n' "$peak_mib"
  else
    # Deliberately suppress parser diagnostics, which may contain response data.
    printf 'FAIL %s: invalid response contract; peak_vram_mib=%s\n' "$label" "$peak_mib" >&2
    failures=$((failures + 1))
  fi
done

if [ "$failures" -gt 0 ]; then
  printf '\n%d smoke case(s) failed\n' "$failures" >&2
  exit 1
fi
printf '\nAll smoke cases passed\n'
