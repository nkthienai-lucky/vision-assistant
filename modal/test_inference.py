import base64
import pytest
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


def test_image_validation_rejects_oversized_payload(monkeypatch):
    monkeypatch.setattr(inference, "MAX_IMAGE_BYTES", 8)

    with pytest.raises(ValueError, match="image_too_large"):
        inference.validate_image_bytes(b"\x89PNG\r\n\x1a\n\x00")


def test_image_validation_rejects_non_image_bytes():
    with pytest.raises(ValueError, match="unsupported_image"):
        inference.validate_image_bytes(b"<html>not an image</html>")


def test_image_validation_accepts_png_signature():
    inference.validate_image_bytes(base64.b64decode(small_png_b64()))


def test_resolve_model_refuses_a_caller_chosen_model():
    assert inference.resolve_model(None, "configured-vlm") == "configured-vlm"
    assert inference.resolve_model("configured-vlm", "configured-vlm") == "configured-vlm"
    with pytest.raises(ValueError, match="model_not_allowed"):
        inference.resolve_model("someone-elses-model", "configured-vlm")


def test_schema_caps_encoded_payload_length():
    huge = "A" * (25 * 1024 * 1024 * 2)
    with pytest.raises(Exception) as error:
        AnalyzeRequest(
            image_base64=huge,
            task="vqa",
            prompt="x",
            model=None,
            request_id="req-huge",
        )
    assert "image_base64" in str(error.value)


def test_schema_caps_prompt_length():
    with pytest.raises(Exception) as error:
        AnalyzeRequest(
            image_base64=small_png_b64(),
            task="vqa",
            prompt="x" * 20000,
            model=None,
            request_id="req-long-prompt",
        )
    assert "prompt" in str(error.value)


def test_encoded_image_size_is_rejected_before_decode(monkeypatch):
    decoded = []

    def forbidden_decode(*_args, **_kwargs):
        decoded.append(True)
        return b""

    monkeypatch.setattr(inference.base64, "b64decode", forbidden_decode)
    with pytest.raises(ValueError, match="image_too_large"):
        inference.run_model(
            InferInput(image_b64="A" * (25 * 1024 * 1024 * 2), prompt="x", model="m")
        )
    assert decoded == []


def test_missing_authorization_is_401(monkeypatch):
    import sys
    import types

    fake_fastapi = types.ModuleType("fastapi")
    fake_fastapi.HTTPException = type(
        "HTTPException", (Exception,), {"__init__": lambda self, status_code, **kw: setattr(self, "status_code", status_code)}
    )
    fake_fastapi.HTTPAuthorizationCredentials = type(
        "HTTPAuthorizationCredentials", (), {"__init__": lambda self, scheme, credentials: None}
    )
    fake_fastapi.Depends = lambda dep: dep
    fake_security = types.ModuleType("fastapi.security")
    fake_security.HTTPBearer = type("HTTPBearer", (), {"__init__": lambda self, auto_error=True: None})
    fake_security.HTTPAuthorizationCredentials = fake_fastapi.HTTPAuthorizationCredentials
    fake_status = types.ModuleType("fastapi.status")
    fake_status.HTTP_401_UNAUTHORIZED = 401
    fake_status.HTTP_400_BAD_REQUEST = 400
    fake_status.HTTP_503_SERVICE_UNAVAILABLE = 503
    fake_fastapi.status = fake_status
    fake_fastapi.security = fake_security
    monkeypatch.setitem(sys.modules, "fastapi", fake_fastapi)
    monkeypatch.setitem(sys.modules, "fastapi.security", fake_security)
    monkeypatch.setitem(sys.modules, "fastapi.status", fake_status)
    fake_modal = types.ModuleType("modal")
    fake_modal.Image = type("Image", (), {"debian_slim": lambda *a, **k: type("ImageBuilder", (), {"pip_install_from_requirements": lambda self, p: None})(), "pip_install_from_requirements": lambda self, p: None})
    fake_modal.App = lambda name, image=None: type("App", (), {"function": lambda self, **kw: (lambda f: f), "fastapi_endpoint": lambda self, **kw: (lambda f: f)})()
    fake_modal.Secret = type("Secret", (), {"from_name": staticmethod(lambda name: name)})
    fake_modal.fastapi_endpoint = lambda **kwargs: (lambda func: func)
    monkeypatch.setitem(sys.modules, "modal", fake_modal)
    import modal_app

    with pytest.raises(Exception) as error:
        modal_app.require_credentials(None)
    assert error.value.status_code == 401


def test_analyze_reports_stable_invalid_base64_code(monkeypatch):
    """The endpoint maps a decode failure to a stable 400 invalid_base64."""
    import sys
    import types

    class FakeHTTPException(Exception):
        def __init__(self, status_code, detail=None, headers=None):
            super().__init__(str(detail))
            self.status_code = status_code
            self.detail = detail

    class FakeCredentials:
        def __init__(self, scheme, credentials):
            self.credentials = credentials

    fake_fastapi = types.ModuleType("fastapi")
    fake_fastapi.HTTPException = FakeHTTPException
    fake_fastapi.HTTPAuthorizationCredentials = FakeCredentials
    fake_fastapi.Depends = lambda dep: dep
    fake_security = types.ModuleType("fastapi.security")
    fake_security.HTTPBearer = lambda **kwargs: None
    fake_security.HTTPAuthorizationCredentials = FakeCredentials
    fake_status = types.ModuleType("fastapi.status")
    fake_status.HTTP_401_UNAUTHORIZED = 401
    fake_status.HTTP_400_BAD_REQUEST = 400
    fake_status.HTTP_503_SERVICE_UNAVAILABLE = 503
    fake_fastapi.status = fake_status
    fake_fastapi.security = fake_security
    monkeypatch.setitem(sys.modules, "fastapi", fake_fastapi)
    monkeypatch.setitem(sys.modules, "fastapi.security", fake_security)
    monkeypatch.setitem(sys.modules, "fastapi.status", fake_status)

    class FakeBuilder:
        def pip_install_from_requirements(self, path):
            return self

    class FakeApp:
        def function(self, **kwargs):
            return lambda func: func

        def fastapi_endpoint(self, **kwargs):
            return lambda func: func

    fake_modal = types.ModuleType("modal")
    fake_modal.Image = type("Image", (), {"debian_slim": staticmethod(lambda **kwargs: FakeBuilder())})
    fake_modal.App = lambda name, image=None: FakeApp()
    fake_modal.Secret = type("Secret", (), {"from_name": staticmethod(lambda name: name)})
    fake_modal.fastapi_endpoint = lambda **kwargs: (lambda func: func)
    monkeypatch.setitem(sys.modules, "modal", fake_modal)

    # Re-import under a fresh name so decorators see the stubs.
    import importlib.util

    spec = importlib.util.spec_from_file_location(
        "modal_app_test", Path(__file__).parent / "modal_app.py"
    )
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    monkeypatch.setenv("MODAL_VLM_MODEL", "configured-model")
    monkeypatch.setenv("MODAL_AUTH_TOKEN", "secret-token")

    def bad_decode(*_args, **_kwargs):
        raise TypeError("bad base64")

    monkeypatch.setattr(inference.base64, "b64decode", bad_decode)
    with pytest.raises(FakeHTTPException) as error:
        module.analyze(
            AnalyzeRequest(
                image_base64=small_png_b64(),
                task="vqa",
                prompt="x",
                model="configured-model",
                request_id="req-1",
            ),
            FakeCredentials("Bearer", "secret-token"),
        )
    assert error.value.status_code == 400
    assert error.value.detail == "invalid_base64"
