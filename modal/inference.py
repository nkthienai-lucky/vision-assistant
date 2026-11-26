import base64
import json
import time
from dataclasses import dataclass
from io import BytesIO
from typing import Any

from schemas import AnalyzeOut


@dataclass(frozen=True)
class InferInput:
    image_b64: str
    prompt: str
    model: str
    task: str = "vqa"
    schema: dict[str, Any] | None = None


def run_model(request: InferInput) -> tuple[str, dict[str, Any] | None]:
    """Run the configured VLM and return raw text plus optional structured data."""
    from PIL import Image
    from transformers import AutoModelForImageTextToText, AutoProcessor

    image_bytes = base64.b64decode(request.image_b64, validate=True)
    image = Image.open(BytesIO(image_bytes)).convert("RGB")
    prompt = request.prompt
    if request.schema is not None:
        prompt = (
            f"{prompt}\nReturn a single JSON object matching this schema:\n"
            f"{json.dumps(request.schema)}"
        )

    processor = AutoProcessor.from_pretrained(request.model)
    model = AutoModelForImageTextToText.from_pretrained(request.model).eval().cuda()
    messages = [
        {
            "role": "user",
            "content": [
                {"type": "image"},
                {"type": "text", "text": prompt},
            ],
        }
    ]
    chat = processor.apply_chat_template(
        messages,
        tokenize=False,
        add_generation_prompt=True,
    )
    inputs = processor(text=[chat], images=[image], return_tensors="pt")
    inputs = {
        key: value.cuda() if hasattr(value, "cuda") else value
        for key, value in inputs.items()
    }
    generated = model.generate(**inputs, max_new_tokens=512, do_sample=False)
    text = processor.batch_decode(generated, skip_special_tokens=True)[0].strip()
    return text, None


def infer(request: InferInput) -> AnalyzeOut:
    started = time.monotonic()
    raw_text, structured = run_model(request)
    text = raw_text.strip()
    if request.schema is not None and structured is None:
        try:
            candidate = json.loads(text)
        except json.JSONDecodeError:
            candidate = None
        if isinstance(candidate, dict):
            structured = candidate
    latency_ms = int((time.monotonic() - started) * 1000)
    return AnalyzeOut(
        text=text,
        structured=structured,
        model=request.model,
        latency_ms=latency_ms,
    )
