#!/usr/bin/env bash
# Smoke test for the LEGACY modal/modal_app.py endpoint (MODAL_BASE_URL style
# /analyze). It does NOT test the gateway demo (modal/gateway_app.py + Worker).
# Needs MODAL_TOKEN_ID, MODAL_TOKEN_SECRET, MODAL_VLM_MODEL, MODAL_DEMO_TOKEN.
set -euo pipefail

required_vars=(
  MODAL_TOKEN_ID
  MODAL_TOKEN_SECRET
  MODAL_VLM_MODEL
  MODAL_DEMO_TOKEN
)

for variable_name in "${required_vars[@]}"; do
  if [[ -z "${!variable_name:-}" ]]; then
    printf 'Missing required environment variable: %s\n' "$variable_name" >&2
    exit 1
  fi
done

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

secret_file="$(mktemp)"
trap 'rm -f "$secret_file"' EXIT
python3 - "$secret_file" <<'PY'
import json
import os
import sys

with open(sys.argv[1], "w", encoding="utf-8") as output:
    json.dump(
        {
            "MODAL_AUTH_TOKEN": os.environ["MODAL_DEMO_TOKEN"],
            "MODAL_VLM_MODEL": os.environ["MODAL_VLM_MODEL"],
        },
        output,
    )
PY
chmod 600 "$secret_file"
modal secret create --force vlm-demo-auth --from-json "$secret_file" >/dev/null

deploy_output="$(modal deploy modal/modal_app.py 2>&1)"
printf '%s\n' "$deploy_output"
endpoint_url="$(printf '%s\n' "$deploy_output" | python3 -c '
import re
import sys

text = sys.stdin.read()
matches = re.findall(r"https://[^\s]+\.modal\.run", text)
if not matches:
    raise SystemExit("Modal deployment output did not contain a web endpoint URL")
print(matches[-1].rstrip(".,"))
')"

sample_image_base64="iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAQAAAC1HAwCAAAAC0lEQVR42mNk+A8AAQUBAScY42YAAAAASUVORK5CYII="
response="$(curl --fail --silent --show-error \
  --request POST \
  --header 'Content-Type: application/json' \
  --header "Authorization: Bearer ${MODAL_DEMO_TOKEN}" \
  --data "$(python3 -c '
import json
import sys

print(json.dumps({
    "image_base64": sys.argv[1],
    "task": "vqa",
    "prompt": "What is in this image?",
    "schema": None,
    "model": sys.argv[2],
    "request_id": "smoke-modal-1",
}))
' "$sample_image_base64" "$MODAL_VLM_MODEL")" \
  "${endpoint_url%/}/analyze")"

printf '%s' "$response" | python3 -c '
import json
import sys

payload = json.load(sys.stdin)
if not isinstance(payload.get("text"), str) or not payload["text"].strip():
    raise SystemExit("Modal response did not contain non-empty text")
print("Modal smoke test passed")
'
