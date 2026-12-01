"""Public demo backend: the same Rust gateway and Ollama models as local, on a Modal GPU.

The container runs `ollama serve` (gemma4:e4b + glm-ocr baked into the image)
and the release build of the Axum gateway. The gateway requires a bearer token
(Modal secret `vision-gateway-demo`, key GATEWAY_AUTH_TOKEN); only the
Cloudflare Worker holds it, so the Worker stays the single public entrypoint.

PDFs: PyMuPDF helpers (/opt/render_pdf.py, /opt/pdf_inspect.py) power /v1/documents;
jobs are in memory and lost when the container restarts. GATEWAY_ALLOW_REMOTE_MODEL=1
lets a request name a hosted model (SSRF-guarded). modal_app.py (legacy endpoint) uses
the separate secret `vlm-demo-auth`.

Deploy:  modal deploy modal/gateway_app.py
"""

import os
import subprocess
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
    # PDF input: PyMuPDF inspects the text layer per page (pdf_inspect.py) and renders
    # scanned pages to PNG (render_pdf.py).
    .pip_install("pymupdf==1.26.4")
    .add_local_file(REPO / "scripts" / "render_pdf.py", "/opt/render_pdf.py", copy=True)
    .add_local_file(REPO / "scripts" / "pdf_inspect.py", "/opt/pdf_inspect.py", copy=True)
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
# CUDA compiles kernels for older GPUs (e.g. T4, sm_75) at first use; the
# first inference in a fresh container was ~85 s slower. Keeping the JIT
# cache on a volume lets later cold starts reuse it.
cuda_cache = modal.Volume.from_name("vision-assistant-cuda-cache", create_if_missing=True)
CUDA_CACHE_DIR = "/cuda-cache"


def _wait_for(url: str, seconds: int) -> None:
    deadline = time.monotonic() + seconds
    while time.monotonic() < deadline:
        try:
            with urllib.request.urlopen(url, timeout=2):
                return
        except OSError:
            time.sleep(0.5)
    raise RuntimeError(f"{url} did not come up within {seconds}s")


def _page_in(directory: str) -> None:
    """Read every weight blob once, sequentially and in parallel.

    Modal serves image files lazily; Ollama mmaps weights, so the first
    inference after a cold start faulted pages in at random and ran prefill
    at 6.8 tokens/s (a 3-minute first request). One sequential pass puts the
    blobs in the page cache first.
    """
    from concurrent.futures import ThreadPoolExecutor

    def read(path: Path) -> int:
        size = 0
        with path.open("rb") as handle:
            while chunk := handle.read(16 * 1024 * 1024):
                size += len(chunk)
        return size

    blobs = [path for path in Path(directory).rglob("*") if path.is_file()]
    started = time.monotonic()
    with ThreadPoolExecutor(max_workers=8) as pool:
        total = sum(pool.map(read, blobs))
    print(f"paged in {total / 2**30:.1f} GiB in {time.monotonic() - started:.1f}s", flush=True)


def _tiny_png() -> str:
    """A 64x64 white PNG (base64), built with the standard library only."""
    import base64
    import struct
    import zlib

    width = height = 64
    raw = b"".join(b"\x00" + b"\xff" * (width * 3) for _ in range(height))

    def chunk(tag: bytes, data: bytes) -> bytes:
        body = tag + data
        return struct.pack(">I", len(data)) + body + struct.pack(">I", zlib.crc32(body))

    png = (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", width, height, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(raw))
        + chunk(b"IEND", b"")
    )
    return base64.b64encode(png).decode()


def _warm_inference(model: str, endpoint: str) -> None:
    """Run one real image inference so CUDA kernels are compiled before serving."""
    import json

    image = _tiny_png()
    if endpoint == "chat":
        body = {
            "model": model,
            "messages": [{"role": "user", "content": "Describe the image.", "images": [image]}],
            "think": False,
        }
    else:
        body = {"model": model, "prompt": "Text Recognition:", "images": [image]}
    body.update({"stream": False, "keep_alive": -1, "options": {"num_predict": 8}})
    request = urllib.request.Request(
        f"http://127.0.0.1:11434/api/{endpoint}",
        data=json.dumps(body).encode(),
        headers={"content-type": "application/json"},
    )
    started = time.monotonic()
    with urllib.request.urlopen(request, timeout=600):
        pass
    print(f"warm inference {model} in {time.monotonic() - started:.1f}s", flush=True)


def _preload(model: str) -> None:
    """Load a model into VRAM so the first demo request skips the weight load."""
    body = f'{{"model": "{model}", "keep_alive": -1}}'.encode()
    request = urllib.request.Request(
        "http://127.0.0.1:11434/api/generate",
        data=body,
        headers={"content-type": "application/json"},
    )
    started = time.monotonic()
    with urllib.request.urlopen(request, timeout=300):
        pass
    print(f"loaded {model} in {time.monotonic() - started:.1f}s", flush=True)


@app.function(
    # First type with capacity wins; every option has >=16 GB for both models.
    gpu=["L4", "A10G", "T4"],
    secrets=[modal.Secret.from_name("vision-gateway-demo")],
    # Cost guard: one GPU at most, released after two idle minutes.
    max_containers=1,
    scaledown_window=120,
    timeout=900,
    volumes={CUDA_CACHE_DIR: cuda_cache},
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
        "CUDA_CACHE_PATH": CUDA_CACHE_DIR,
        "CUDA_CACHE_MAXSIZE": str(4 * 2**30),
    }
    subprocess.Popen(["ollama", "serve"], env=ollama_env)
    _wait_for("http://127.0.0.1:11434/api/tags", 60)
    # The port opens only after both models are warm, so /health (and the
    # Worker's /v1/demo/status) reports "ready" only when a request will be
    # fast; requests that arrive earlier queue at Modal's proxy.
    _page_in(MODELS_DIR)
    _preload(VLM_MODEL)
    _preload(OCR_MODEL)
    _warm_inference(VLM_MODEL, "chat")
    _warm_inference(OCR_MODEL, "generate")
    cuda_cache.commit()

    gateway_env = {
        **os.environ,
        "VLM_MODEL": VLM_MODEL,
        "OCR_MODEL": OCR_MODEL,
        "OLLAMA_BASE_URL": "http://127.0.0.1:11434",
        # The container is the model's only tenant: pin both models (the
        # request-level keep_alive would otherwise override OLLAMA_KEEP_ALIVE),
        # and skip the gateway warm-up because _preload already loads the VLM.
        "VLM_KEEP_ALIVE": "-1m",
        "GATEWAY_WARMUP": "0",
        # Modal's proxy reaches the container over its network interface; the
        # bearer token (required by the gateway for non-loopback binds) gates it.
        "ALLOW_NON_LOOPBACK_BIND": "1",
        # Visitors may name their own hosted model; the gateway's SSRF guard
        # (https only, public addresses only) applies to every such request.
        "GATEWAY_ALLOW_REMOTE_MODEL": "1",
        "VISION_ASSISTANT_PDF_RENDER_SCRIPT": "/opt/render_pdf.py",
        "VISION_ASSISTANT_PDF_INSPECT_SCRIPT": "/opt/pdf_inspect.py",
        "BIND_HOST": "0.0.0.0",
        "PORT": str(GATEWAY_PORT),
        "LOG_LEVEL": "info",
    }
    subprocess.Popen(["/usr/local/bin/vision-assistant"], env=gateway_env)
