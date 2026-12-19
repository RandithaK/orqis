"""Ollama provider: runs Orqis's own ``ollama serve`` and drives models explicitly.

Used where the llama.cpp binaries can't run (e.g. Windows Smart App Control blocks the
unsigned llama.cpp DLLs; Ollama's binaries are signed). Ollama uses llama.cpp internally.

Design:
- A private server on its own port and model store (``.orqis/ollama``), so it never
  touches the user's regular Ollama install, settings or models.
- GGUF files from ``models/`` are hard-linked into Ollama's blob store (no second copy on
  disk) and registered with ``/api/create``.
- Residency is explicit: load = request with ``keep_alive: -1``; unload = ``keep_alive: 0``.
  ``/api/ps`` reports the exact VRAM each resident model uses.
"""

from __future__ import annotations

import asyncio
import contextlib
import hashlib
import json
import logging
import os
import re
import shutil
import subprocess
import sys
import time
from collections.abc import AsyncIterator
from pathlib import Path
from typing import Any

import httpx

from orqis_core.inference.base_provider import (
    ChatChunk,
    ChatParams,
    InferenceProvider,
    LoadOptions,
    ProviderError,
    parse_arguments,
)
from orqis_core.inference.winjob import KillOnCloseJob
from orqis_core.models.registry import ModelRecord, RuntimeConfig

log = logging.getLogger(__name__)

_NO_WINDOW = subprocess.CREATE_NO_WINDOW if sys.platform == "win32" else 0


def find_ollama(configured: str | None) -> Path | None:
    if configured:
        p = Path(configured)
        return p if p.is_file() else None
    found = shutil.which("ollama")
    if found:
        return Path(found)
    default = Path(os.environ.get("LOCALAPPDATA", "")) / "Programs" / "Ollama" / "ollama.exe"
    return default if default.is_file() else None


def _tag(model_id: str) -> str:
    return f"orqis-{model_id}"


class OllamaProvider(InferenceProvider):
    name = "Ollama"

    def __init__(self, runtime: RuntimeConfig, data_dir: Path) -> None:
        self.runtime = runtime
        self.binary = find_ollama(runtime.ollama_binary)
        self.store = data_dir / "ollama"
        self.log_path = data_dir / "logs" / "ollama-serve.log"
        self.base_url = f"http://{runtime.host}:{runtime.ollama_port}"
        self._digests_path = self.store / "digests.json"
        self._proc: subprocess.Popen[bytes] | None = None
        self._job = KillOnCloseJob()
        self._http = httpx.AsyncClient(base_url=self.base_url, timeout=httpx.Timeout(15.0, read=None))
        self._loaded: dict[str, LoadOptions] = {}
        self._caps: dict[str, list[str]] = {}
        self._server_lock = asyncio.Lock()
        self._version: str | None = None

    # ---- server process --------------------------------------------------------------
    def availability(self) -> tuple[bool, str]:
        if not self.binary:
            return False, "Ollama is not installed (install it from ollama.com, or set runtime.ollama_binary)"
        return True, str(self.binary)

    async def _ensure_server(self) -> None:
        async with self._server_lock:
            if self._proc and self._proc.poll() is None:
                return
            ok, detail = self.availability()
            if not ok:
                raise ProviderError(detail)
            with contextlib.suppress(httpx.HTTPError):
                if (await self._http.get("/api/version", timeout=1)).status_code == 200:
                    raise ProviderError(f"Port {self.runtime.ollama_port} is already used by another Ollama server. "
                                        "Change runtime.ollama_port in configs/models.yaml.")
            (self.store / "blobs").mkdir(parents=True, exist_ok=True)
            self.log_path.parent.mkdir(parents=True, exist_ok=True)
            env = {
                **os.environ,
                "OLLAMA_HOST": f"{self.runtime.host}:{self.runtime.ollama_port}",
                "OLLAMA_MODELS": str(self.store),
                "OLLAMA_FLASH_ATTENTION": "1" if self.runtime.flash_attn else "0",
                "OLLAMA_KV_CACHE_TYPE": self.runtime.kv_cache_type if self.runtime.flash_attn else "f16",
                "OLLAMA_MAX_LOADED_MODELS": "4",
                "OLLAMA_NUM_PARALLEL": "1",
                "OLLAMA_KEEP_ALIVE": "-1",  # Orqis decides when models leave VRAM
                "OLLAMA_NOPRUNE": "1",
                "OLLAMA_NO_CLOUD": "1",
            }
            with self.log_path.open("ab") as log_file:
                self._proc = subprocess.Popen(  # noqa: ASYNC220 - spawning is instant; waits run off-loop
                    [str(self.binary), "serve"], env=env, stdout=log_file, stderr=subprocess.STDOUT,
                                              stdin=subprocess.DEVNULL, creationflags=_NO_WINDOW)
            self._job.assign(self._proc.pid)
            deadline = time.monotonic() + max(30, self.runtime.startup_timeout_s)
            while time.monotonic() < deadline:
                if self._proc.poll() is not None:
                    raise ProviderError(f"ollama serve exited with code {self._proc.returncode}. See {self.log_path}")
                with contextlib.suppress(httpx.HTTPError):
                    r = await self._http.get("/api/version", timeout=1)
                    if r.status_code == 200:
                        self._version = r.json().get("version")
                        log.info("Ollama %s serving on %s (store %s)", self._version, self.base_url, self.store)
                        return
                await asyncio.sleep(0.2)
            raise ProviderError(f"ollama serve did not start within {max(30, self.runtime.startup_timeout_s):g}s")

    async def version(self) -> str | None:
        await self._ensure_server()
        return self._version

    # ---- model registration ------------------------------------------------------------
    def _digest(self, path: Path) -> str:
        """sha256 of the GGUF, cached by path/size/mtime (hashing 5 GB takes a few seconds)."""
        st = path.stat()
        key = f"{path}|{st.st_size}|{st.st_mtime_ns}"
        try:
            cache = json.loads(self._digests_path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            cache = {}
        if key in cache:
            return cache[key]
        h = hashlib.sha256()
        with path.open("rb") as f:
            while chunk := f.read(8 << 20):
                h.update(chunk)
        cache[key] = h.hexdigest()
        self._digests_path.parent.mkdir(parents=True, exist_ok=True)
        self._digests_path.write_text(json.dumps(cache, indent=1), encoding="utf-8")
        return cache[key]

    def _link_blob(self, path: Path, digest: str) -> None:
        blob = self.store / "blobs" / f"sha256-{digest}"
        if blob.exists():
            return
        try:
            os.link(path, blob)  # same volume: no extra disk space
        except OSError:
            shutil.copyfile(path, blob)

    async def _ensure_created(self, model: ModelRecord) -> None:
        tag = _tag(model.id)
        r = await self._http.post("/api/show", json={"model": tag})
        if r.status_code == 200:
            self._caps[model.id] = r.json().get("capabilities", [])
            return
        if model.spec.ollama_tag:
            raise ProviderError("The assistant model is missing from Orqis's private Ollama store. Run Assistant setup.")
        digest = await asyncio.to_thread(self._digest, model.path)
        await asyncio.to_thread(self._link_blob, model.path, digest)
        r = await self._http.post("/api/create", json={"model": tag, "files": {model.path.name: f"sha256:{digest}"}, "stream": False},
                                  timeout=httpx.Timeout(15.0, read=600.0))
        if r.status_code != 200:
            raise ProviderError(f"Ollama could not register {model.path.name}: {r.text[:400]}")
        r = await self._http.post("/api/show", json={"model": tag})
        self._caps[model.id] = r.json().get("capabilities", []) if r.status_code == 200 else []
        log.info("Registered %s with Ollama as %s (capabilities: %s)", model.path.name, tag, self._caps[model.id])

    @staticmethod
    def _wire(m: dict[str, Any]) -> dict[str, Any]:
        """Internal message format to Ollama's /api/chat format."""
        if m.get("role") == "tool":
            return {"role": "tool", "content": m.get("content", ""), "tool_name": m.get("name", "")}
        if m.get("tool_calls"):
            return {"role": "assistant", "content": m.get("content", ""),
                    "tool_calls": [{"function": {"name": c["name"], "arguments": c["arguments"]}} for c in m["tool_calls"]]}
        out = {"role": m["role"], "content": m.get("content", "")}
        if m.get("images"):
            out["images"] = m["images"]
        return out

    async def pull_native(self, model: ModelRecord, progress) -> None:
        """Pull into our private store, alias it, and cache metadata for the synchronous registry."""
        from dataclasses import asdict

        from orqis_core.models.registry import ModelMeta

        await self._ensure_server()
        version = tuple(int(x) for x in re.findall(r"\d+", self._version or "0")[:3])
        if version < (0, 12, 7):
            raise ProviderError("Assistant vision needs Ollama 0.12.7 or newer.")
        async with self._http.stream("POST", "/api/pull", json={"model": model.spec.ollama_tag, "stream": True}) as r:
            r.raise_for_status()
            async for line in r.aiter_lines():
                if not line:
                    continue
                item = json.loads(line)
                if item.get("error"):
                    raise ProviderError(item["error"])
                progress(item)
        r = await self._http.post("/api/copy", json={"source": model.spec.ollama_tag, "destination": _tag(model.id)})
        r.raise_for_status()
        r = await self._http.post("/api/show", json={"model": _tag(model.id)})
        r.raise_for_status()
        detail = r.json()
        caps = detail.get("capabilities", [])
        if not {"vision", "tools"} <= set(caps):
            raise ProviderError("The assistant model must support both vision and tool calls.")
        tags = (await self._http.get("/api/tags")).json().get("models", [])
        entry = next(x for x in tags if x["name"].split(":")[0] == _tag(model.id))
        info = detail.get("model_info", {})
        arch = info.get("general.architecture", "qwen3vl")
        heads = info.get(f"{arch}.attention.head_count", 32)
        meta = ModelMeta(architecture=arch, size_label=detail.get("details", {}).get("parameter_size"),
                         quantization=detail.get("details", {}).get("quantization_level"),
                         ctx_train=info.get(f"{arch}.context_length"), layers=info.get(f"{arch}.block_count", 36),
                         kv_heads=info.get(f"{arch}.attention.head_count_kv", 8),
                         head_dim=info.get(f"{arch}.attention.key_length") or info.get(f"{arch}.embedding_length", 2560) // heads)
        model.path.parent.mkdir(parents=True, exist_ok=True)
        part = model.path.with_suffix(".part")
        part.write_text(json.dumps({"size_bytes": entry["size"], "digest": entry["digest"], "meta": asdict(meta),
                                    "capabilities": caps}), encoding="utf-8")
        part.replace(model.path)
        self._caps[model.id] = caps

    def capabilities(self, model_id: str) -> list[str]:
        return self._caps.get(model_id, [])

    # ---- lifecycle ---------------------------------------------------------------------
    def _options(self, opts: LoadOptions) -> dict[str, Any]:
        return {"num_ctx": opts.ctx, "num_gpu": opts.gpu_layers, "num_thread": self.runtime.threads,
                "num_batch": self.runtime.batch_size}

    async def load(self, model: ModelRecord, opts: LoadOptions) -> None:
        await self._ensure_server()
        await self._ensure_created(model)
        r = await self._http.post("/api/generate", json={"model": _tag(model.id), "keep_alive": -1, "options": self._options(opts)},
                                  timeout=httpx.Timeout(15.0, read=self.runtime.startup_timeout_s))
        if r.status_code != 200:
            raise ProviderError(f"Ollama failed to load {model.spec.name}: {r.text[:500]}")
        self._loaded[model.id] = opts

    async def unload(self, model_id: str) -> None:
        if model_id not in self._loaded:
            return
        with contextlib.suppress(httpx.HTTPError):
            await self._http.post("/api/generate", json={"model": _tag(model_id), "keep_alive": 0})
            # Wait until Ollama has actually released the memory.
            deadline = time.monotonic() + 15
            while time.monotonic() < deadline and _tag(model_id) in await self._resident_names():
                await asyncio.sleep(0.2)
        self._loaded.pop(model_id, None)

    def is_loaded(self, model_id: str) -> bool:
        return model_id in self._loaded

    async def _ps(self) -> list[dict[str, Any]]:
        r = await self._http.get("/api/ps", timeout=5)
        return r.json().get("models", []) if r.status_code == 200 else []

    async def _resident_names(self) -> set[str]:
        return {m.get("name", "").split(":")[0] for m in await self._ps()}

    async def resident_ids(self) -> set[str] | None:
        try:
            names = await self._resident_names()
        except httpx.HTTPError:
            return None
        ids = {n[len("orqis-"):] for n in names if n.startswith("orqis-")}
        for mid in list(self._loaded):
            if mid not in ids:  # Ollama's own scheduler evicted it
                self._loaded.pop(mid, None)
        return ids

    async def resident_vram_gb(self, model_id: str) -> float | None:
        with contextlib.suppress(httpx.HTTPError):
            for m in await self._ps():
                if m.get("name", "").split(":")[0] == _tag(model_id):
                    return m.get("size_vram", 0) / 1024**3
        return None

    async def shutdown(self) -> None:
        for mid in list(self._loaded):
            await self.unload(mid)
        if self._proc and self._proc.poll() is None:
            self._proc.terminate()
            with contextlib.suppress(subprocess.TimeoutExpired):
                await asyncio.to_thread(self._proc.wait, 10)
        await self._http.aclose()

    def kill_all_sync(self) -> None:
        if self._proc and self._proc.poll() is None:
            with contextlib.suppress(OSError):
                self._proc.kill()

    # ---- inference -------------------------------------------------------------------------
    async def chat_stream(self, model_id: str, messages: list[dict[str, Any]], params: ChatParams) -> AsyncIterator[ChatChunk]:
        opts = self._loaded.get(model_id)
        if opts is None:
            raise ProviderError(f"Model '{model_id}' is not loaded")
        body: dict[str, Any] = {
            "model": _tag(model_id),
            "messages": [self._wire(m) for m in messages],
            "stream": True,
            "keep_alive": -1,
            # Same num_ctx/num_gpu as the load, or Ollama would silently reload the model.
            "options": {**self._options(opts), "temperature": params.temperature, "top_p": params.top_p,
                        "num_predict": params.max_tokens, **({"stop": params.stop} if params.stop else {}),
                        **({"seed": params.seed} if params.seed is not None else {})},
            **params.extra,
        }
        if params.thinking is not None and "thinking" in self.capabilities(model_id):
            body["think"] = params.thinking
        if params.tools:
            body["tools"] = params.tools
        if params.json_schema:
            body["format"] = params.json_schema

        started = time.perf_counter()
        first: float | None = None
        final: dict[str, Any] = {}
        async with self._http.stream("POST", "/api/chat", json=body) as r:
            if r.status_code != 200:
                raise ProviderError(f"Ollama returned {r.status_code}: {(await r.aread()).decode(errors='replace')[:500]}")
            async for line in r.aiter_lines():
                if not line.strip():
                    continue
                data = json.loads(line)
                if data.get("error"):
                    raise ProviderError(str(data["error"]))
                msg = data.get("message") or {}
                content, reasoning = msg.get("content") or "", msg.get("thinking") or ""
                calls = [{"id": tc.get("id") or f"call_{i}_{int(time.time() * 1000)}", "name": tc["function"]["name"],
                          "arguments": parse_arguments(tc["function"].get("arguments"))}
                         for i, tc in enumerate(msg.get("tool_calls") or []) if tc.get("function")]
                if content or reasoning or calls:
                    if first is None:
                        first = time.perf_counter()
                    yield ChatChunk(content=content, reasoning=reasoning, tool_calls=calls)
                if data.get("done"):
                    final = data
        end = time.perf_counter()
        ns = 1e9
        eval_n, eval_d = final.get("eval_count"), final.get("eval_duration")
        p_n, p_d = final.get("prompt_eval_count"), final.get("prompt_eval_duration")
        yield ChatChunk(
            done=True,
            finish_reason=final.get("done_reason"),
            stats={
                "ttft_ms": (first - started) * 1000 if first else None,
                "total_ms": (end - started) * 1000,
                "prompt_tokens": p_n,
                "completion_tokens": eval_n,
                "prompt_tok_s": p_n / (p_d / ns) if p_n and p_d else None,
                "tok_s": eval_n / (eval_d / ns) if eval_n and eval_d else None,
                "reload_ms": final.get("load_duration", 0) / 1e6 if final.get("load_duration") else None,
            },
        )
