"""Interface every inference backend implements (llama.cpp today, Ollama as a fallback)."""

from __future__ import annotations

import json
from abc import ABC, abstractmethod
from collections.abc import AsyncIterator
from dataclasses import dataclass, field
from typing import Any

from orqis_core.models.registry import ModelRecord


class ProviderError(RuntimeError):
    pass


@dataclass
class LoadOptions:
    ctx: int
    gpu_layers: int


@dataclass
class ChatChunk:
    """One streamed piece of a reply. The final chunk has ``done=True`` and the stats."""

    content: str = ""
    reasoning: str = ""
    tool_calls: list[dict[str, Any]] = field(default_factory=list)  # [{"id", "name", "arguments": dict}]
    done: bool = False
    finish_reason: str | None = None
    stats: dict[str, Any] = field(default_factory=dict)


@dataclass
class ChatParams:
    max_tokens: int = 1024
    temperature: float = 0.7
    top_p: float = 0.95
    thinking: bool | None = None  # Qwen3: None = model default, False = /no_think
    stop: list[str] | None = None
    tools: list[dict[str, Any]] | None = None  # OpenAI-style function schemas
    json_schema: dict[str, Any] | None = None  # constrain the reply to JSON matching this schema
    seed: int | None = None  # sampling seed for reproducible output
    extra: dict[str, Any] = field(default_factory=dict)


def parse_arguments(raw: Any) -> dict[str, Any]:
    """Tool-call arguments arrive as a dict (Ollama) or a JSON string (OpenAI-style)."""
    if isinstance(raw, dict):
        return raw
    if isinstance(raw, str) and raw.strip():
        try:
            value = json.loads(raw)
            return value if isinstance(value, dict) else {"value": value}
        except ValueError:
            return {"_raw": raw}
    return {}


# Conversation messages use one internal format for tool use:
#   {"role": "assistant", "content": str, "tool_calls": [{"id", "name", "arguments": dict}]}
#   {"role": "tool", "tool_call_id": str, "name": str, "content": str}
# Providers translate it to their own wire format.


class InferenceProvider(ABC):
    name: str

    @abstractmethod
    def availability(self) -> tuple[bool, str]:
        """(usable, human-readable detail)."""

    @abstractmethod
    async def version(self) -> str | None: ...

    @abstractmethod
    async def load(self, model: ModelRecord, opts: LoadOptions) -> None:
        """Make the model resident. Raises ProviderError with a readable message on failure."""

    @abstractmethod
    async def unload(self, model_id: str) -> None: ...

    @abstractmethod
    def is_loaded(self, model_id: str) -> bool: ...

    @abstractmethod
    def chat_stream(self, model_id: str, messages: list[dict[str, Any]], params: ChatParams) -> AsyncIterator[ChatChunk]: ...

    @abstractmethod
    async def shutdown(self) -> None:
        """Unload everything (normal engine shutdown)."""

    async def resident_ids(self) -> set[str] | None:
        """Models the runtime actually holds right now, or None if it can't tell (then our own state is trusted)."""
        return None

    async def resident_vram_gb(self, model_id: str) -> float | None:
        """Exact VRAM the runtime reports for a resident model, if it can tell."""
        return None

    def kill_all_sync(self) -> None:
        """Last-resort synchronous cleanup used right before a hard exit."""
