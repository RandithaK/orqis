"""llama.cpp provider: one ``llama-server`` process per resident model.

Loading a model starts a server on its own port and waits for ``/health``; unloading
terminates it. The model manager controls which models occupy VRAM. Chat goes through
the OpenAI-compatible
``/v1/chat/completions`` endpoint with streaming.
"""

from __future__ import annotations

import asyncio
import contextlib
import json
import logging
import socket
import subprocess
import sys
import time
from collections.abc import AsyncIterator
from dataclasses import dataclass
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


@dataclass
class _Server:
    model_id: str
    port: int
    proc: subprocess.Popen[bytes]
    log_path: Path

    @property
    def url(self) -> str:
        return f"http://127.0.0.1:{self.port}"


def _port_free(host: str, port: int) -> bool:
    with socket.socket(socket.AF_INET, socket.SOCK_STREAM) as s:
        try:
            s.bind((host, port))
        except OSError:
            return False
    return True


def _tail(path: Path, lines: int = 12) -> str:
    try:
        return "\n".join(path.read_text(encoding="utf-8", errors="replace").splitlines()[-lines:])
    except OSError:
        return ""


class LlamaCppProvider(InferenceProvider):
    name = "llama.cpp"

    def __init__(self, runtime: RuntimeConfig, log_dir: Path) -> None:
        self.runtime = runtime
        self.binary = runtime.server_path()
        self.log_dir = log_dir
        self.log_dir.mkdir(parents=True, exist_ok=True)
        self._servers: dict[str, _Server] = {}
        self._job = KillOnCloseJob()
        self._http = httpx.AsyncClient(timeout=httpx.Timeout(10.0, read=None))

    # ---- info --------------------------------------------------------------------
    def availability(self) -> tuple[bool, str]:
        if not self.binary.is_file():
            return False, f"llama-server not found at {self.binary}"
        return True, str(self.binary)

    async def version(self) -> str | None:
        if not self.binary.is_file():
            return None
        try:
            done = await asyncio.to_thread(
                subprocess.run, [str(self.binary), "--version"], capture_output=True, timeout=30, creationflags=_NO_WINDOW,
            )
        except (OSError, subprocess.TimeoutExpired) as e:
            raise ProviderError(f"Could not run llama-server: {e}") from e
        text = (done.stdout + done.stderr).decode(errors="replace")
        line = next((ln for ln in text.splitlines() if ln.startswith("version")), None)
        return line.split(":", 1)[1].strip() if line else text.strip().splitlines()[-1] if text.strip() else None

    def is_loaded(self, model_id: str) -> bool:
        s = self._servers.get(model_id)
        return s is not None and s.proc.poll() is None

    def server_pid(self, model_id: str) -> int | None:
        s = self._servers.get(model_id)
        return s.proc.pid if s else None

    # ---- lifecycle ---------------------------------------------------------------
    def _pick_port(self) -> int:
        used = {s.port for s in self._servers.values()}
        port = self.runtime.base_port
        while port in used or not _port_free(self.runtime.host, port):
            port += 1
        return port

    def build_args(self, model: ModelRecord, opts: LoadOptions, port: int) -> list[str]:
        rt = self.runtime
        args = [
            str(self.binary),
            "--model", str(model.path),
            "--alias", model.id,
            "--host", rt.host,
            "--port", str(port),
            "--ctx-size", str(opts.ctx),
            "--n-gpu-layers", str(opts.gpu_layers),
            "--threads", str(rt.threads),
            "--batch-size", str(rt.batch_size),
            "--parallel", "1",
            "--jinja",
            "--no-webui",
            "--flash-attn", "on" if rt.flash_attn else "off",
        ]
        if rt.kv_cache_type and rt.flash_attn:
            args += ["--cache-type-k", rt.kv_cache_type, "--cache-type-v", rt.kv_cache_type]
        return args

    async def load(self, model: ModelRecord, opts: LoadOptions) -> None:
        if self.is_loaded(model.id):
            return
        ok, detail = self.availability()
        if not ok:
            raise ProviderError(detail)
        port = self._pick_port()
        log_path = self.log_dir / f"llama-server-{model.id}.log"
        args = self.build_args(model, opts, port)
        log.info("Starting %s", " ".join(args))
        with log_path.open("wb") as log_file:
            try:
                # Popen (not asyncio subprocesses) works with every event loop, incl. uvicorn --reload on Windows.
                proc = subprocess.Popen(args, stdout=log_file, stderr=subprocess.STDOUT, stdin=subprocess.DEVNULL,  # noqa: ASYNC220
                                        creationflags=_NO_WINDOW)
            except OSError as e:
                # WinError 4551 / 1260: blocked by Smart App Control or another application control policy.
                raise ProviderError(f"Windows refused to start llama-server ({e}).") from e
        self._job.assign(proc.pid)
        server = _Server(model.id, port, proc, log_path)
        self._servers[model.id] = server
        try:
            await self._wait_healthy(server)
        except BaseException:
            await self._stop(server)
            self._servers.pop(model.id, None)
            raise

    async def _wait_healthy(self, s: _Server) -> None:
        deadline = time.monotonic() + self.runtime.startup_timeout_s
        while time.monotonic() < deadline:
            if s.proc.poll() is not None:
                raise ProviderError(f"llama-server exited with code {s.proc.returncode}.\n{_tail(s.log_path)}")
            with contextlib.suppress(httpx.HTTPError):
                r = await self._http.get(f"{s.url}/health", timeout=2)
                if r.status_code == 200:
                    return
            await asyncio.sleep(0.2)
        raise ProviderError(f"llama-server did not become ready within {self.runtime.startup_timeout_s:.0f}s.\n{_tail(s.log_path)}")

    async def _stop(self, s: _Server) -> None:
        if s.proc.poll() is None:
            s.proc.terminate()
            try:
                await asyncio.to_thread(s.proc.wait, 10)
            except subprocess.TimeoutExpired:
                s.proc.kill()
                await asyncio.to_thread(s.proc.wait)

    async def unload(self, model_id: str) -> None:
        s = self._servers.pop(model_id, None)
        if s:
            await self._stop(s)

    async def shutdown(self) -> None:
        for mid in list(self._servers):
            await self.unload(mid)
        await self._http.aclose()

    def kill_all_sync(self) -> None:
        for s in self._servers.values():
            with contextlib.suppress(OSError):
                s.proc.kill()

    # ---- inference ---------------------------------------------------------------
    @staticmethod
    def _wire(m: dict[str, Any]) -> dict[str, Any]:
        """Internal message format to OpenAI chat format (arguments as JSON strings)."""
        if m.get("role") == "tool":
            return {"role": "tool", "tool_call_id": m.get("tool_call_id", ""), "content": m.get("content", "")}
        if m.get("tool_calls"):
            return {"role": "assistant", "content": m.get("content") or None, "tool_calls": [
                {"id": c["id"], "type": "function", "function": {"name": c["name"], "arguments": json.dumps(c["arguments"])}}
                for c in m["tool_calls"]]}
        return {"role": m["role"], "content": m.get("content", "")}

    async def chat_stream(self, model_id: str, messages: list[dict[str, Any]], params: ChatParams) -> AsyncIterator[ChatChunk]:
        s = self._servers.get(model_id)
        if not s or s.proc.poll() is not None:
            raise ProviderError(f"Model '{model_id}' is not loaded")
        body: dict[str, Any] = {
            "model": model_id,
            "messages": [self._wire(m) for m in messages],
            "stream": True,
            "max_tokens": params.max_tokens,
            "temperature": params.temperature,
            "top_p": params.top_p,
            **({"seed": params.seed} if params.seed is not None else {}),
            **params.extra,
        }
        if params.stop:
            body["stop"] = params.stop
        if params.thinking is not None:
            body["chat_template_kwargs"] = {"enable_thinking": params.thinking}
        if params.tools:
            body["tools"] = params.tools
        if params.json_schema:
            body["response_format"] = {"type": "json_schema", "json_schema": {"name": "output", "schema": params.json_schema}}
        partial_calls: dict[int, dict[str, Any]] = {}  # OpenAI streams tool calls in fragments

        started = time.perf_counter()
        first_token_at: float | None = None
        finish: str | None = None
        timings: dict[str, Any] = {}
        async with self._http.stream("POST", f"{s.url}/v1/chat/completions", json=body) as r:
            if r.status_code != 200:
                raise ProviderError(f"llama-server returned {r.status_code}: {(await r.aread()).decode(errors='replace')[:500]}")
            async for line in r.aiter_lines():
                if not line.startswith("data:"):
                    continue
                payload = line[5:].strip()
                if payload == "[DONE]":
                    break
                data = json.loads(payload)
                timings = data.get("timings") or timings
                for choice in data.get("choices", []):
                    delta = choice.get("delta") or {}
                    for tc in delta.get("tool_calls") or []:
                        slot = partial_calls.setdefault(tc.get("index", 0), {"id": None, "name": "", "arguments": ""})
                        slot["id"] = tc.get("id") or slot["id"]
                        fn = tc.get("function") or {}
                        slot["name"] += fn.get("name") or ""
                        slot["arguments"] += fn.get("arguments") or ""
                    content, reasoning = delta.get("content") or "", delta.get("reasoning_content") or ""
                    finish = choice.get("finish_reason") or finish
                    if content or reasoning:
                        if first_token_at is None:
                            first_token_at = time.perf_counter()
                        yield ChatChunk(content=content, reasoning=reasoning)
        if partial_calls:
            yield ChatChunk(tool_calls=[{"id": c["id"] or f"call_{i}", "name": c["name"], "arguments": parse_arguments(c["arguments"])}
                                        for i, c in sorted(partial_calls.items())])
        end = time.perf_counter()
        yield ChatChunk(
            done=True,
            finish_reason=finish,
            stats={
                "ttft_ms": (first_token_at - started) * 1000 if first_token_at else None,
                "total_ms": (end - started) * 1000,
                "prompt_tokens": timings.get("prompt_n"),
                "completion_tokens": timings.get("predicted_n"),
                "prompt_tok_s": timings.get("prompt_per_second"),
                "tok_s": timings.get("predicted_per_second"),
            },
        )
