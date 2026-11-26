import base64
import sys
from pathlib import Path

sys.path.insert(0, str(Path(__file__).parent))

import inference
from inference import InferInput, infer
from schemas import AnalyzeOut, AnalyzeRequest


def small_png_b64() -> str:
    return base64.b64encode(
        b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01"
        b"\x00\x00\x00\x01\x08\x06\x00\x00\x00\x1f\x15\xc4\x89"
        b"\x00\x00\x00\rIDAT\x08\xd7c\xf8\xcf\xc0\xf0\x1f\x00\x05"
        b"\x00\x01\xff\x89\x99=\x1d\x00\x00\x00\x00IEND\xaeB`\x82"
    ).decode("ascii")


def test_request_and_response_schema_contract():
    request = AnalyzeRequest(
        image_base64=small_png_b64(),
        task="vqa",
        prompt="What is this?",
        schema=None,
        model="test-model",
        request_id="req-1",
    )
    assert request.model_dump(by_alias=True) == {
        "image_base64": small_png_b64(),
        "task": "vqa",
        "prompt": "What is this?",
        "schema": None,
        "model": "test-model",
        "request_id": "req-1",
    }

    response = AnalyzeOut(
        text="answer",
        structured={"count": 1},
        model="test-model",
        latency_ms=3,
    )
    assert response.model_dump()["text"] == "answer"


def test_infer_normalizes_output(monkeypatch):
    def fake_run_model(request):
        assert request.image_b64 == small_png_b64()
        assert request.prompt == "Trích xuất"
        assert request.model == "test-model"
        return "  extracted text  ", {"total": 42}

    monkeypatch.setattr(inference, "run_model", fake_run_model)
    out = infer(
        InferInput(image_b64=small_png_b64(), prompt="Trích xuất", model="test-model")
    )

    assert out.text == "extracted text"
    assert out.structured == {"total": 42}
    assert out.model == "test-model"
    assert out.latency_ms >= 0
