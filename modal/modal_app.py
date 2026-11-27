import binascii
import os
import secrets

import modal
from fastapi import Depends, HTTPException, status
from fastapi.security import HTTPAuthorizationCredentials, HTTPBearer

from inference import InferInput, infer, resolve_model
from schemas import AnalyzeOut, AnalyzeRequest

image = modal.Image.debian_slim(python_version="3.12").pip_install_from_requirements(
    "modal/requirements.txt"
)

app = modal.App("vision-assistant-vlm", image=image)
auth_scheme = HTTPBearer()


@app.function(
    gpu="L40S",
    timeout=600,
    secrets=[modal.Secret.from_name("vlm-demo-auth")],
)
@modal.fastapi_endpoint(method="POST")
def analyze(
    request: AnalyzeRequest,
    credentials: HTTPAuthorizationCredentials = Depends(auth_scheme),
) -> AnalyzeOut:
    configured_model = os.environ.get("MODAL_VLM_MODEL")
    if not configured_model:
        raise HTTPException(
            status_code=status.HTTP_503_SERVICE_UNAVAILABLE,
            detail="MODAL_VLM_MODEL is not configured",
        )

    expected_token = os.environ.get("MODAL_AUTH_TOKEN")
    if not expected_token:
        raise HTTPException(
            status_code=status.HTTP_503_SERVICE_UNAVAILABLE,
            detail="MODAL_AUTH_TOKEN is not configured",
        )
    if not secrets.compare_digest(credentials.credentials, expected_token):
        raise HTTPException(
            status_code=status.HTTP_401_UNAUTHORIZED,
            detail="invalid bearer token",
            headers={"WWW-Authenticate": "Bearer"},
        )

    try:
        model = resolve_model(request.model, configured_model)
    except ValueError:
        raise HTTPException(
            status_code=status.HTTP_400_BAD_REQUEST,
            detail="model_not_allowed",
        ) from None
    try:
        return infer(
            InferInput(
                image_b64=request.image_base64,
                prompt=request.prompt,
                model=model,
                task=request.task,
                schema=request.schema_,
            )
        )
    except (ValueError, binascii.Error) as error:
        # Reject before the GPU does any work; the message is a stable code.
        raise HTTPException(
            status_code=status.HTTP_400_BAD_REQUEST,
            detail=str(error),
        ) from None
