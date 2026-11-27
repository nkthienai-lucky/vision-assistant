from typing import Any

from pydantic import BaseModel, ConfigDict, Field

from inference import MAX_IMAGE_BASE64_CHARS

# Use the exact cap applied before decode so schema validation and the
# inference layer reject the same oversized payloads.
MAX_PROMPT_CHARS = 8_000
MAX_TASK_CHARS = 128
MAX_REQUEST_ID_CHARS = 128
MAX_MODEL_ID_CHARS = 256


class AnalyzeRequest(BaseModel):
    model_config = ConfigDict(extra="forbid")

    image_base64: str = Field(min_length=1, max_length=MAX_IMAGE_BASE64_CHARS)
    task: str = Field(min_length=1, max_length=MAX_TASK_CHARS)
    prompt: str = Field(min_length=1, max_length=MAX_PROMPT_CHARS)
    schema_: dict[str, Any] | None = Field(
        default=None,
        validation_alias="schema",
        serialization_alias="schema",
    )
    model: str | None = Field(default=None, max_length=MAX_MODEL_ID_CHARS)
    request_id: str = Field(min_length=1, max_length=MAX_REQUEST_ID_CHARS)


class AnalyzeOut(BaseModel):
    model_config = ConfigDict(extra="forbid")

    text: str
    structured: dict[str, Any] | None = None
    model: str
    latency_ms: int = Field(ge=0)
