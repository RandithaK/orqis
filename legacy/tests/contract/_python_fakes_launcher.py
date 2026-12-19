"""Subprocess launcher for the Python Orqis backend with deterministic offline test fakes.

Used by ``tests/contract/conftest.py`` when ``ORQIS_ENGINE_BIN`` is unset so the
contract suite runs completely offline without GPUs, Ollama, llama-server, or
Hugging Face / PyPI network access.
"""

from __future__ import annotations

import argparse
import asyncio
import base64
import json
import os
import struct
import sys
import time
import zlib
from collections.abc import AsyncIterator
from pathlib import Path
from typing import Any

import httpx
import uvicorn
from orqis_core.assistant.runtime import ASR_FILES, ASR_FOLDER
from orqis_core.assistant.speech_worker import ASR_MODEL, TTS_RULES
from orqis_core.config import load_hardware_config
from orqis_core.engine import Engine
from orqis_core.inference.base_provider import (
    ChatChunk,
    ChatParams,
    InferenceProvider,
    LoadOptions,
    ProviderError,
)
from orqis_core.models.registry import ModelRecord
from orqis_core.resources.monitor import GpuInfo, GpuReading, ResourceMonitor

from apps.api.main import create_app


def _make_minimal_wav() -> bytes:
    """Return a valid 44-byte header + 100ms 16 kHz mono silence PCM16 WAV."""
    pcm = b"\x00\x00" * 1600
    data_size = len(pcm)
    header = struct.pack(
        "<4sI4s4sIHHIIHH4sI",
        b"RIFF",
        36 + data_size,
        b"WAVE",
        b"fmt ",
        16,
        1,
        1,
        16000,
        32000,
        2,
        16,
        b"data",
        data_size,
    )
    return header + pcm


def _make_gguf_bytes() -> bytes:
    """Minimal valid GGUF v3 binary for offline download fakes."""
    def s(val: str) -> bytes:
        b = val.encode("utf-8")
        return struct.pack("<Q", len(b)) + b

    def kv_str(k: str, v: str) -> bytes:
        return s(k) + struct.pack("<I", 8) + s(v)

    def kv_u32(k: str, v: int) -> bytes:
        return s(k) + struct.pack("<I", 4) + struct.pack("<I", v)

    meta = (
        kv_str("general.architecture", "qwen3")
        + kv_str("general.name", "Fake Downloaded Model")
        + kv_str("general.size_label", "0.6B")
        + kv_u32("general.file_type", 7)
        + kv_u32("qwen3.context_length", 32768)
        + kv_u32("qwen3.block_count", 24)
        + kv_u32("qwen3.attention.head_count", 16)
        + kv_u32("qwen3.attention.head_count_kv", 8)
        + kv_u32("qwen3.embedding_length", 1024)
    )
    return b"GGUF" + struct.pack("<IQQ", 3, 0, 9) + meta + b"\x00" * 512


def _make_png_bytes(w: int = 8, h: int = 8, seed: int = 1) -> bytes:
    color = bytes(((seed * 37) % 256, (seed * 91) % 256, (seed * 53) % 256))
    raw = b"".join(b"\x00" + color * w for _ in range(h))

    def chunk(kind: bytes, data: bytes) -> bytes:
        return struct.pack(">I", len(data)) + kind + data + struct.pack(">I", zlib.crc32(kind + data) & 0xFFFFFFFF)

    return (
        b"\x89PNG\r\n\x1a\n"
        + chunk(b"IHDR", struct.pack(">IIBBBBB", w, h, 8, 2, 0, 0, 0))
        + chunk(b"IDAT", zlib.compress(raw))
        + chunk(b"IEND", b"")
    )


class FakeGpu:
    """Deterministic GPU backend matching SPEC §3.3 FakeGpu."""

    def info(self) -> GpuInfo:
        return GpuInfo(name="Fake RTX", vram_total_gb=8.0, driver="999.99")

    def read(self) -> GpuReading:
        return GpuReading(
            util_percent=42.0,
            vram_used_gb=3.5,
            vram_total_gb=8.0,
            temp_c=61.0,
            power_w=55.5,
            processes=[{"pid": 1234, "name": "llama-server.exe", "vram_mb": None}],
        )

    def close(self) -> None:
        pass


class FakeProvider(InferenceProvider):
    """Deterministic inference provider matching SPEC §3.3 FakeProvider."""

    name = "Ollama"

    def __init__(self) -> None:
        self.loaded: dict[str, LoadOptions] = {}
        self.delay = float(os.environ.get("ORQIS_FAKE_DELAY", "0"))
        self.script: list[list[dict[str, Any]]] = []
        script_path = os.environ.get("ORQIS_FAKE_SCRIPT")
        if script_path and Path(script_path).is_file():
            raw = json.loads(Path(script_path).read_text(encoding="utf-8"))
            if isinstance(raw, list):
                self.script = raw

    def availability(self) -> tuple[bool, str]:
        return True, "fake"

    async def version(self) -> str | None:
        return "fake-1"

    async def load(self, model: ModelRecord, opts: LoadOptions) -> None:
        if not model.installed:
            raise ProviderError(f"{model.spec.name} isn't downloaded")
        self.loaded[model.id] = opts

    async def unload(self, model_id: str) -> None:
        self.loaded.pop(model_id, None)

    def is_loaded(self, model_id: str) -> bool:
        return model_id in self.loaded

    async def resident_ids(self) -> set[str] | None:
        return set(self.loaded)

    async def resident_vram_gb(self, model_id: str) -> float | None:
        return 2.0 if model_id in self.loaded else None

    async def pull_native(self, rec: ModelRecord, on_progress=None) -> None:
        if on_progress:
            on_progress({"status": "pulling manifest", "completed": 50, "total": 100})
            on_progress({"status": "success", "completed": 100, "total": 100})
        rec.path.parent.mkdir(parents=True, exist_ok=True)
        rec.path.write_text(
            json.dumps({"size_bytes": 1_000_000, "meta": {"architecture": "qwen3vl", "size_label": "4B"}}),
            encoding="utf-8",
        )

    async def chat_stream(
        self, model_id: str, messages: list[dict[str, Any]], params: ChatParams
    ) -> AsyncIterator[ChatChunk]:
        if model_id not in self.loaded:
            raise ProviderError("not loaded")
        if params.max_tokens > 1 and self.script:
            for item in self.script.pop(0):
                if self.delay:
                    await asyncio.sleep(self.delay)
                yield ChatChunk(
                    content=item.get("content", ""),
                    reasoning=item.get("reasoning", ""),
                    tool_calls=item.get("tool_calls", []),
                )
            yield ChatChunk(
                done=True,
                finish_reason="stop",
                stats={
                    "ttft_ms": 12.0,
                    "tok_s": 50.0,
                    "prompt_tok_s": 900.0,
                    "completion_tokens": 3,
                    "prompt_tokens": 12,
                },
            )
            return

        if params.json_schema:
            props = params.json_schema.get("properties") or {}
            if "steps" in props:
                plan = {
                    "title": "Contract Test Plan",
                    "steps": [
                        {
                            "id": "s1",
                            "title": "Inspect workspace",
                            "short": "Inspect workspace",
                            "agent": "data",
                            "instructions": "Review the request.",
                            "depends_on": [],
                            "checkpoint": False,
                        },
                        {
                            "id": "s2",
                            "title": "Write summary",
                            "short": "Write summary",
                            "agent": "writing",
                            "instructions": "Summarize findings.",
                            "depends_on": ["s1"],
                            "checkpoint": True,
                        },
                    ],
                }
                yield ChatChunk(content=json.dumps(plan))
            elif "preferences" in props:
                yield ChatChunk(content=json.dumps({"preferences": []}))
            else:
                yield ChatChunk(content="{}")
            yield ChatChunk(
                done=True,
                finish_reason="stop",
                stats={
                    "ttft_ms": 12.0,
                    "tok_s": 50.0,
                    "prompt_tok_s": 900.0,
                    "completion_tokens": 20,
                    "prompt_tokens": 20,
                },
            )
            return

        if params.thinking:
            yield ChatChunk(reasoning="Let me think.")
        for word in ("Hello", " world")[: params.max_tokens]:
            if self.delay:
                await asyncio.sleep(self.delay)
            yield ChatChunk(content=word)
        yield ChatChunk(
            done=True,
            finish_reason="stop",
            stats={
                "ttft_ms": 12.0,
                "tok_s": 50.0,
                "prompt_tok_s": 900.0,
                "completion_tokens": 2,
                "prompt_tokens": 10,
            },
        )

    async def shutdown(self) -> None:
        self.loaded.clear()


def _install_offline_fakes(eng: Engine) -> None:
    """Wire fake image worker, downloads, speech/desktop workers, and sandbox setup."""
    eng.images.worker_command = [sys.executable, "-u", __file__, "--fake-image-worker"]
    for spec in eng.images.config.models:
        # Skip offline FP32->FP16 conversion delay on pre-seeded models unless explicitly tested.
        spec.fp16 = False

    async def fake_image_setup() -> None:
        eng.bus.publish("images.setup", {"status": "done"})
        eng.bus.publish("images.changed", {})

    eng.images._setup = fake_image_setup  # type: ignore[method-assign]

    hf_files = {
        "model_index.json": b"{}",
        "scheduler/scheduler_config.json": b"{}",
        "tokenizer/vocab.json": b"{}",
        "text_encoder/model.onnx": b"te",
        "unet/model.onnx": b"u" * 128,
        "vae_decoder/model.onnx": b"vae",
    }

    def hf_handler(request: httpx.Request) -> httpx.Response:
        path = request.url.path
        if "/api/models/" in path:
            entries = [{"type": "file", "path": p, "size": len(b)} for p, b in hf_files.items()]
            return httpx.Response(200, json=entries)
        if "/resolve/" in path:
            rel = path.split("/resolve/")[1].split("/", 1)[1]
            data = hf_files.get(rel, b"data")
            return httpx.Response(200, content=data, headers={"content-length": str(len(data))})
        gguf = _make_gguf_bytes()
        range_hdr = request.headers.get("range")
        if range_hdr and range_hdr.startswith("bytes="):
            start = int(range_hdr.removeprefix("bytes=").split("-")[0] or 0)
            if start >= len(gguf):
                return httpx.Response(416)
            chunk = gguf[start:]
            return httpx.Response(206, content=chunk, headers={"content-length": str(len(chunk))})
        return httpx.Response(200, content=gguf, headers={"content-length": str(len(gguf))})

    eng.images._client_factory = lambda: httpx.AsyncClient(transport=httpx.MockTransport(hf_handler))
    eng.downloads._client_factory = lambda: httpx.AsyncClient(transport=httpx.MockTransport(hf_handler))

    # Fake speech / desktop workers & assistant setup
    wav_b64 = base64.b64encode(_make_minimal_wav()).decode("ascii")

    async def fake_speech_call(op: str, args: dict | None = None, timeout: float = 30) -> dict[str, Any]:
        if op == "speak":
            return {"wav": wav_b64}
        return {}

    async def fake_noop(*_args: Any, **_kwargs: Any) -> None:
        return None

    async def fake_desktop_call(op: str, args: dict | None = None, timeout: float = 30) -> dict[str, Any]:
        return {}

    eng.assistant.speech.call = fake_speech_call  # type: ignore[method-assign]
    eng.assistant.speech.send = fake_noop  # type: ignore[method-assign]
    eng.assistant.speech.stop = fake_noop  # type: ignore[method-assign]
    eng.assistant.desktop.call = fake_desktop_call  # type: ignore[method-assign]
    eng.assistant.desktop.send = fake_noop  # type: ignore[method-assign]
    eng.assistant.desktop.stop = fake_noop  # type: ignore[method-assign]

    async def fake_assistant_setup() -> None:
        rt = eng.assistant.runtime
        rt.root.mkdir(parents=True, exist_ok=True)
        rt.assets.mkdir(parents=True, exist_ok=True)
        rt.python.parent.mkdir(parents=True, exist_ok=True)
        rt.python.write_bytes(b"fake-python")
        asr_dir = rt.assets / ASR_FOLDER
        asr_dir.mkdir(parents=True, exist_ok=True)
        for fname in ASR_FILES:
            (asr_dir / fname).write_bytes(b"fake-asr")
        rules = rt.assets / TTS_RULES
        rules.parent.mkdir(parents=True, exist_ok=True)
        rules.write_bytes(b"fake-rules")
        (rt.root / "ready.json").write_text(
            json.dumps({"asr_model": ASR_MODEL, "tts_rules": TTS_RULES, "fake": True}),
            encoding="utf-8",
        )
        (rt.root / "vision-profile.json").write_text(
            json.dumps({"vram_gb": 2.0, "ctx": 8192, "width": 1280, "height": 720, "at": 1.0}),
            encoding="utf-8",
        )
        rec = eng.registry.get(eng.assistant.model_id)
        await eng.provider.pull_native(rec)  # type: ignore[attr-defined]
        eng.registry.refresh()
        eng.assistant.setup_status = {"state": "done", "stage": "Ready."}
        eng.assistant.emit("setup", eng.assistant.setup_status)

    eng.assistant._setup = fake_assistant_setup  # type: ignore[method-assign]

    def fake_sandbox_setup(packages: list[str], log_fn) -> None:
        log_fn("Fake sandbox ready")

    eng.tools.sandbox.setup = fake_sandbox_setup  # type: ignore[method-assign]


def _run_fake_image_worker() -> None:
    """In-file fake image worker speaking the JSON-lines protocol."""
    delay = float(os.environ.get("FAKE_IMAGE_DELAY", "0"))
    loaded: str | None = None

    def emit(**event: Any) -> None:
        sys.stdout.write(json.dumps(event) + "\n")
        sys.stdout.flush()

    emit(id=None, event="ready", pid=os.getpid())
    for line in sys.stdin:
        msg = json.loads(line)
        rid, cmd = msg.get("id"), msg.get("cmd")
        if cmd == "release":
            loaded = None
            emit(id=rid, event="released")
        elif cmd == "ping":
            emit(id=rid, event="pong", loaded=loaded)
        elif cmd == "quit":
            emit(id=rid, event="bye")
            return
        elif cmd == "generate":
            if msg.get("prompt") == "crash":
                os._exit(3)
            if not os.path.isdir(msg["model_dir"]):
                emit(id=rid, event="error", message=f"no model at {msg['model_dir']}")
                continue
            load_s = 0.0
            if loaded != msg["model_dir"]:
                emit(id=rid, event="loading")
                loaded, load_s = msg["model_dir"], 0.01
            steps = int(msg["steps"])
            for i in range(steps):
                if delay:
                    time.sleep(delay)
                emit(id=rid, event="progress", step=i + 1, steps=steps)
            out_path = msg["out"]
            os.makedirs(os.path.dirname(out_path) or ".", exist_ok=True)
            with open(out_path + ".part", "wb") as f:
                f.write(_make_png_bytes(8, 8, int(msg.get("seed", 1))))
            os.replace(out_path + ".part", out_path)
            emit(id=rid, event="done", path=out_path, load_s=load_s, generate_s=0.01, device="Fake")


def build_app():
    def factory() -> Engine:
        hw = load_hardware_config()
        eng = Engine.create(
            monitor=ResourceMonitor(hw, gpu=FakeGpu()),
            provider=FakeProvider(),
        )
        _install_offline_fakes(eng)
        return eng

    return create_app(engine_factory=factory)


def main() -> None:
    parser = argparse.ArgumentParser()
    parser.add_argument("--fake-image-worker", action="store_true")
    parser.add_argument("--host", default="127.0.0.1")
    parser.add_argument("--port", type=int, default=int(os.environ.get("ORQIS_BACKEND_PORT", "8765")))
    args = parser.parse_args()
    if args.fake_image_worker:
        _run_fake_image_worker()
        return
    uvicorn.run(build_app(), host=args.host, port=args.port, log_level="warning")


if __name__ == "__main__":
    main()
