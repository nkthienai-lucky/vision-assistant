"""Public demo backend: the same Rust gateway and Ollama models as local, on a Modal GPU.

The container runs `ollama serve` (gemma4:e4b + glm-ocr baked into the image)
and the release build of the Axum gateway. The gateway requires a bearer token
(Modal secret `vision-gateway-demo`, key GATEWAY_AUTH_TOKEN); only the
Cloudflare Worker holds it, so the Worker stays the single public entrypoint.

Deploy:  modal deploy modal/gateway_app.py
"""

import os
import subprocess
import threading
import time
import urllib.request
from pathlib import Path

import modal

OLLAMA_VERSION = "0.40.14"
VLM_MODEL = "gemma4:e4b"
OCR_MODEL = "glm-ocr:latest"
MODELS_DIR = "/models"
GATEWAY_PORT = 8080
REPO = Path(__file__).resolve().parent.parent

image = (
    modal.Image.debian_slim(python_version="3.12")
    .apt_install("curl", "ca-certificates", "build-essential", "pkg-config", "zstd")
    .run_commands(f"curl -fsSL https://ollama.com/install.sh | OLLAMA_VERSION={OLLAMA_VERSION} sh")
    .env({"OLLAMA_MODELS": MODELS_DIR})
    # Weights live in the image so a cold container never downloads them.
    .run_commands(
        "ollama serve > /tmp/ollama-build.log 2>&1 & "
        "for i in $(seq 1 30); do curl -sf http://127.0.0.1:11434/api/tags >/dev/null && break; sleep 1; done; "
        f"ollama pull {VLM_MODEL} && ollama pull {OCR_MODEL}"
    )
    .run_commands(
        "curl -sSf https://sh.rustup.rs | sh -s -- -y --profile minimal --default-toolchain stable"
    )
    .add_local_file(REPO / "Cargo.toml", "/build/Cargo.toml", copy=True)
    .add_local_file(REPO / "Cargo.lock", "/build/Cargo.lock", copy=True)
    .add_local_dir(REPO / "src", "/build/src", copy=True)
    .add_local_dir(REPO / "schemas", "/build/schemas", copy=True)
    .run_commands(
        "cd /build && /root/.cargo/bin/cargo build --release --locked --bin vision-assistant "
        "&& cp target/release/vision-assistant /usr/local/bin/vision-assistant "
        "&& rm -rf /build/target"
    )
)

app = modal.App("vision-assistant-gateway", image=image)


def _wait_for(url: str, seconds: int) -> None:
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        try:
            with urllib.request.urlopen(url, timeout=2):
                return
        except OSError:
            time.sleep(0.5)
    raise RuntimeError(f"{url} did not come up within {seconds}s")


def _preload(model: str) -> None:
    """Load the VLM into VRAM so the first demo request skips the weight load."""
    body = f'{{"model": "{model}", "keep_alive": -1}}'.encode()
    request = urllib.request.Request(
        "http://127.0.0.1:11434/api/generate",
        data=body,
        headers={"content-type": "application/json"},
    )
    with urllib.request.urlopen(request, timeout=300):
        pass


@app.function(
    # First type with capacity wins; every option has >=16 GB for both models.
    gpu=["L4", "A10G", "T4"],
    secrets=[modal.Secret.from_name("vision-gateway-demo")],
    # Cost guard: one GPU at most, released after two idle minutes.
    max_containers=1,
    scaledown_window=120,
    timeout=900,
)
@modal.concurrent(max_inputs=8)
@modal.web_server(GATEWAY_PORT, startup_timeout=600)
def gateway() -> None:
    if not os.environ.get("GATEWAY_AUTH_TOKEN"):
        raise RuntimeError("GATEWAY_AUTH_TOKEN missing from the vision-gateway-demo secret")
    ollama_env = {
        **os.environ,
        "OLLAMA_MODELS": MODELS_DIR,
        # 16-24 GB fits both models, so verify mode never swaps weights.
        "OLLAMA_MAX_LOADED_MODELS": "2",
        "OLLAMA_NUM_PARALLEL": "1",
        "OLLAMA_KEEP_ALIVE": "-1",
    }
    subprocess.Popen(["ollama", "serve"], env=ollama_env)
    _wait_for("http://127.0.0.1:11434/api/tags", 60)
    # Load weights in the background so the port (and /health) opens at once;
    # a request that arrives first simply waits for Ollama's own load.
    threading.Thread(target=_preload, args=(VLM_MODEL,), daemon=True).start()

    gateway_env = {
        **os.environ,
        "VLM_MODEL": VLM_MODEL,
        "OCR_MODEL": OCR_MODEL,
        "OLLAMA_BASE_URL": "http://127.0.0.1:11434",
        # Modal's proxy reaches the container over its network interface; the
        # bearer token (required by the gateway for non-loopback binds) gates it.
        "ALLOW_NON_LOOPBACK_BIND": "1",
        "BIND_HOST": "0.0.0.0",
        "PORT": str(GATEWAY_PORT),
        "LOG_LEVEL": "info",
    }
    subprocess.Popen(["/usr/local/bin/vision-assistant"], env=gateway_env)
