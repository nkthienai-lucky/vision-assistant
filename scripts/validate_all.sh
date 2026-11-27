#!/usr/bin/env bash
# Full validation for the vision-assistant repo.
#
# Every step either passes or is reported as SKIPPED with the reason. A missing
# external tool never counts as a pass, and the exit code is non-zero when any
# step fails.
set -uo pipefail

repo_root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$repo_root"

export PATH="$HOME/.cargo/bin:$PATH"

passed=0
skipped=0
failed=0
declare -a skipped_steps=()

run_step() {
  local name="$1"
  shift
  printf '\n==> %s\n' "$name"
  if "$@"; then
    passed=$((passed + 1))
    printf '<== PASS: %s\n' "$name"
  else
    local status=$?
    failed=$((failed + 1))
    printf '<== FAIL (%d): %s\n' "$status" "$name" >&2
  fi
}

skip_step() {
  local name="$1" reason="$2"
  printf '\n==> %s\n<== SKIPPED: %s (%s)\n' "$name" "$name" "$reason"
  skipped=$((skipped + 1))
  skipped_steps+=("$name: $reason")
}

has() { command -v "$1" >/dev/null 2>&1; }

if has cargo; then
  run_step "cargo fmt --check" cargo fmt --check
  if cargo clippy --version >/dev/null 2>&1; then
    run_step "cargo clippy --all-targets -- -D warnings" \
      cargo clippy --all-targets -- -D warnings
  else
    skip_step "cargo clippy --all-targets -- -D warnings" \
      "clippy component is not installed for this toolchain (rustup component add clippy)"
  fi
  run_step "cargo test --all" cargo test --all
else
  skip_step "cargo fmt/clippy/test" "cargo is not on PATH"
fi

# Python suites: modal inference contract and the eval harness.
if has pytest; then
  python_runner=(pytest)
elif has uvx; then
  python_runner=(uvx --from pytest --with pydantic pytest)
else
  python_runner=()
fi
if [ ${#python_runner[@]} -gt 0 ]; then
  run_step "pytest -q modal eval" "${python_runner[@]}" -q modal eval
else
  skip_step "pytest -q modal eval" "neither pytest nor uvx is installed"
fi

# Edge Worker: tests + dry-run bundle.
if has npm; then
  if [ -d edge/node_modules ]; then
    run_step "edge npm test" bash -c "cd edge && npm test"
    run_step "edge npm run build" bash -c "cd edge && npm run build"
  else
    skip_step "edge npm test/build" "edge/node_modules is missing (run: cd edge && npm install)"
  fi
else
  skip_step "edge npm test/build" "npm is not installed"
fi

# UI: unit tests + production bundle.
if has npm; then
  if [ -d ui/node_modules ]; then
    run_step "ui npm test" bash -c "cd ui && npm test"
    run_step "ui npm run build" bash -c "cd ui && npm run build"
  else
    skip_step "ui npm test/build" "ui/node_modules is missing (run: cd ui && npm install)"
  fi
else
  skip_step "ui npm test/build" "npm is not installed"
fi

printf '\n=== summary: %d passed, %d failed, %d skipped ===\n' "$passed" "$failed" "$skipped"
for step in "${skipped_steps[@]}"; do
  printf 'skipped: %s\n' "$step"
done

if [ "$failed" -gt 0 ]; then
  exit 1
fi
if [ "$skipped" -gt 0 ]; then
  printf 'Some checks did not run; this run does not certify the full suite.\n'
fi
exit 0
