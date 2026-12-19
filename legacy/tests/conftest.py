from __future__ import annotations

import asyncio
import struct
from collections.abc import AsyncIterator
from pathlib import Path
from typing import Any

import pytest
from orqis_core.config import HardwareConfig
from orqis_core.inference.base_provider import ChatChunk, ChatParams, InferenceProvider, LoadOptions, ProviderError
from orqis_core.models.registry import ModelRecord, ModelsConfig, ModelSpec
from orqis_core.resources.monitor import GpuInfo, GpuReading


class FakeGpu:
    """Deterministic stand-in for NVML."""

    def __init__(self) -> None:
        self.closed = False
        self.reads = 0

    def info(self) -> GpuInfo:
        return GpuInfo(name="Fake RTX", vram_total_gb=8.0, driver="999.99")

    def read(self) -> GpuReading:
        self.reads += 1
        return GpuReading(util_percent=42.0, vram_used_gb=3.5, vram_total_gb=8.0, temp_c=61.0, power_w=55.5,
                          processes=[{"pid": 1234, "name": "llama-server.exe", "vram_mb": None}])

    def close(self) -> None:
        self.closed = True


class FakeProvider(InferenceProvider):
    name = "fake"

    def __init__(self, fail_load: bool = False, delay: float = 0.0, words: tuple[str, ...] = ("Hello", " world")) -> None:
        self.loaded: dict[str, LoadOptions] = {}
        self.fail_load = fail_load
        self.calls: list[str] = []
        self.delay = delay  # seconds between streamed chunks (to test cancellation)
        self.words = words
        self.last_messages: list[dict[str, Any]] = []
        self.last_params: ChatParams | None = None
        # Scripted replies: each chat call (except warm-ups) pops the next list of chunks.
        self.script: list[list[ChatChunk]] = []
        self.calls_seen: list[list[dict[str, Any]]] = []

    def availability(self) -> tuple[bool, str]:
        return True, "fake"

    async def version(self) -> str | None:
        return "fake-1"

    async def load(self, model: ModelRecord, opts: LoadOptions) -> None:
        self.calls.append(f"load:{model.id}")
        if self.fail_load:
            raise ProviderError("boom")
        self.loaded[model.id] = opts

    async def unload(self, model_id: str) -> None:
        self.calls.append(f"unload:{model_id}")
        self.loaded.pop(model_id, None)

    def is_loaded(self, model_id: str) -> bool:
        return model_id in self.loaded

    async def resident_ids(self) -> set[str] | None:
        return set(self.loaded)

    async def chat_stream(self, model_id: str, messages: list[dict[str, Any]], params: ChatParams) -> AsyncIterator[ChatChunk]:
        if model_id not in self.loaded:
            raise ProviderError("not loaded")
        if params.max_tokens > 1:  # ignore warm-up requests
            self.last_messages, self.last_params = messages, params
            self.calls_seen.append(list(messages))
            if self.script:
                for chunk in self.script.pop(0):
                    yield chunk
                yield ChatChunk(done=True, finish_reason="stop", stats={"ttft_ms": 5.0, "tok_s": 40.0, "completion_tokens": 3})
                return
        if params.thinking:
            yield ChatChunk(reasoning="Let me think.")
        for word in self.words[: params.max_tokens]:
            if self.delay:
                await asyncio.sleep(self.delay)
            yield ChatChunk(content=word)
        yield ChatChunk(done=True, finish_reason="stop",
                        stats={"ttft_ms": 12.0, "tok_s": 50.0, "prompt_tok_s": 900.0, "completion_tokens": 2})

    async def shutdown(self) -> None:
        self.loaded.clear()


# ---- synthetic GGUF files -------------------------------------------------------------
def _gguf_str(s: str) -> bytes:
    b = s.encode()
    return struct.pack("<Q", len(b)) + b


def _gguf_kv(key: str, value: Any) -> bytes:
    out = _gguf_str(key)
    if isinstance(value, str):
        return out + struct.pack("<I", 8) + _gguf_str(value)
    if isinstance(value, list):  # array of strings
        return out + struct.pack("<I", 9) + struct.pack("<IQ", 8, len(value)) + b"".join(_gguf_str(v) for v in value)
    return out + struct.pack("<I", 4) + struct.pack("<I", value)  # uint32


def write_gguf(path: Path, meta: dict[str, Any], padding: int = 0) -> Path:
    body = b"".join(_gguf_kv(k, v) for k, v in meta.items())
    path.write_bytes(b"GGUF" + struct.pack("<IQQ", 3, 0, len(meta)) + body + b"\0" * padding)
    return path


QWEN_META: dict[str, Any] = {
    "general.architecture": "qwen3",
    "general.name": "Qwen3 Test",
    "general.size_label": "8B",
    "general.file_type": 15,
    "qwen3.context_length": 40960,
    "qwen3.block_count": 36,
    "qwen3.attention.head_count": 32,
    "qwen3.attention.head_count_kv": 8,
    "qwen3.embedding_length": 4096,
    "tokenizer.ggml.tokens": [f"tok{i}" for i in range(500)],
}


@pytest.fixture
def fake_gpu() -> FakeGpu:
    return FakeGpu()


@pytest.fixture
def hw_config() -> HardwareConfig:
    return HardwareConfig(sample_interval_s=0.05, history_len=5)


@pytest.fixture
def models_config() -> ModelsConfig:
    return ModelsConfig(models=[
        ModelSpec(id="small", name="Small", file="small.gguf", ctx=8192, caps=["fast"]),
        ModelSpec(id="big", name="Big", file="big.gguf", ctx=16384, caps=["reasoning"]),
        ModelSpec(id="missing", name="Missing", file="missing.gguf",
                  source={"repo": "acme/missing-GGUF", "file": "missing.gguf"}),
    ])


@pytest.fixture
def model_dir(tmp_path: Path) -> Path:
    d = tmp_path / "models"
    d.mkdir()
    write_gguf(d / "small.gguf", {**QWEN_META, "general.size_label": "1.7B", "qwen3.block_count": 28}, padding=1024)
    write_gguf(d / "big.gguf", QWEN_META, padding=4096)
    return d
