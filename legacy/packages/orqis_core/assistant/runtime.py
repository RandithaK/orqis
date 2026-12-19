"""On-demand, isolated CPython runtime and bounded JSON-line worker processes."""

from __future__ import annotations

import asyncio
import contextlib
import hashlib
import json
import subprocess
import sys
import tarfile
import uuid
import zipfile
from collections import deque
from pathlib import Path
from typing import Any

import httpx

from orqis_core.assistant.speech_worker import ASR_MODEL, TTS_RULES
from orqis_core.inference.winjob import KillOnCloseJob

HERE = Path(__file__).parent
PYTHON_VERSION = "3.12.10"
PACKAGES = ["sherpa-onnx==2.0.3", "sentencepiece==0.2.1", "numpy==2.2.6", "pywinauto==0.6.9", "Pillow==12.0.0"]
RELEASE = "https://github.com/k2-fsa/sherpa-onnx/releases/download"
ASSETS = {
    "kws": (
        f"{RELEASE}/kws-models/sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01.tar.bz2",
        "sherpa-onnx-kws-zipformer-gigaspeech-3.3M-2024-01-01",
    ),
    "tts": (f"{RELEASE}/tts-models/kokoro-multi-lang-v1_0.tar.bz2", "kokoro-multi-lang-v1_0"),
    "tts_rules": (f"{RELEASE}/tts-models/english-tn.tar.bz2", "english-tn"),
    "vad": (f"{RELEASE}/asr-models/silero_vad.onnx", "silero_vad.onnx"),
}
ASR_FOLDER = f"sherpa-onnx-whisper-{ASR_MODEL}"
ASR_FILES = tuple(f"{ASR_MODEL}-{suffix}" for suffix in ("encoder.int8.onnx", "decoder.int8.onnx", "tokens.txt"))
# Download only the CPU models we use, rather than also fetching the full-precision weights.
ASR_SOURCE = (
    "https://huggingface.co/csukuangfj/sherpa-onnx-whisper-small.en"
    "/resolve/d9533f69affd85061aee349af7fea5cb2996dbbe"
)


def safe_unpack(archive: Path, target: Path) -> None:
    target = target.resolve()
    if zipfile.is_zipfile(archive):
        with zipfile.ZipFile(archive) as z:
            for name in z.namelist():
                if not (target / name).resolve().is_relative_to(target):
                    raise ValueError("Unsafe archive path")
            z.extractall(target)
    else:
        with tarfile.open(archive) as t:
            for member in t.getmembers():
                if not (target / member.name).resolve().is_relative_to(target) or not (
                    member.isfile() or member.isdir()
                ):
                    raise ValueError("Unsafe archive member")
            t.extractall(target, filter="data")


class LocalRuntime:
    def __init__(self, data: Path, models: Path, emit) -> None:
        self.root = data / "assistant-runtime"
        self.assets = models / "assistant-voice"
        self.python = self.root / "tools" / "python.exe"
        self.emit = emit

    def ready(self) -> bool:
        try:
            marker = json.loads((self.root / "ready.json").read_text(encoding="utf-8"))
            return (
                self.python.is_file()
                and isinstance(marker, dict)
                and marker.get("asr_model") == ASR_MODEL
                and marker.get("tts_rules") == TTS_RULES
                and (self.assets / TTS_RULES).is_file()
                and (self.assets / TTS_RULES).stat().st_size > 0
                and all(
                    (self.assets / ASR_FOLDER / name).is_file()
                    and (self.assets / ASR_FOLDER / name).stat().st_size > 0
                    for name in ASR_FILES
                )
            )
        except (OSError, ValueError):
            return False

    async def download(self, url: str, path: Path) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        part = path.with_suffix(path.suffix + ".part")
        async with (
            httpx.AsyncClient(follow_redirects=True, timeout=httpx.Timeout(30, read=90)) as client,
            client.stream("GET", url) as r,
        ):
            r.raise_for_status()
            received, total, last = 0, int(r.headers.get("content-length", 0)), 0.0
            digest = hashlib.sha256()
            with part.open("wb") as f:
                async for chunk in r.aiter_bytes(1 << 20):
                    f.write(chunk)
                    digest.update(chunk)
                    received += len(chunk)
                    now = asyncio.get_running_loop().time()
                    if now - last > 0.5:
                        self.emit("setup", {"stage": path.name, "received": received, "total": total})
                        last = now
            if total and received != total:
                raise RuntimeError("Incomplete download; retry setup")
        part.replace(path)
        path.with_suffix(path.suffix + ".sha256").write_text(digest.hexdigest(), encoding="ascii")

    async def setup(self) -> None:
        if sys.platform != "win32":
            raise RuntimeError("Assistant desktop setup currently supports Windows x64")
        self.root.mkdir(parents=True, exist_ok=True)
        self.assets.mkdir(parents=True, exist_ok=True)
        if not self.python.is_file():
            package = self.root / "python.nupkg"
            await self.download(
                f"https://api.nuget.org/v3-flatcontainer/python/{PYTHON_VERSION}/python.{PYTHON_VERSION}.nupkg", package
            )
            await asyncio.to_thread(safe_unpack, package, self.root)
        self.emit("setup", {"stage": "Installing speech and desktop dependencies"})
        await self.command("-m", "ensurepip", "--default-pip", timeout=60)
        await self.command(
            "-m", "pip", "install", "--disable-pip-version-check", "--no-cache-dir", *PACKAGES, timeout=600
        )
        for url, folder in ASSETS.values():
            destination = self.assets / folder
            if destination.exists() and not (
                folder == "english-tn" and (
                    not (self.assets / TTS_RULES).is_file() or (self.assets / TTS_RULES).stat().st_size == 0
                )
            ):
                continue
            if folder.endswith(".onnx"):
                await self.download(url, destination)
            else:
                archive = self.assets / (folder + ".tar.bz2")
                await self.download(url, archive)
                await asyncio.to_thread(safe_unpack, archive, self.assets)
        for name in ASR_FILES:
            destination = self.assets / ASR_FOLDER / name
            if not destination.is_file() or destination.stat().st_size == 0:
                await self.download(f"{ASR_SOURCE}/{name}", destination)
        await self.command("-I", str(HERE / "speech_worker.py"), "--check", str(self.assets), timeout=120)
        await self.command("-I", str(HERE / "desktop_worker.py"), "--check", timeout=30)
        (self.root / "ready.json").write_text(
            json.dumps({
                "python": PYTHON_VERSION, "packages": PACKAGES, "asr_model": ASR_MODEL, "tts_rules": TTS_RULES,
            }), encoding="utf-8"
        )

    async def command(self, *args: str, timeout: float) -> None:
        proc = await asyncio.create_subprocess_exec(
            str(self.python),
            *args,
            stdout=subprocess.PIPE,
            stderr=subprocess.STDOUT,
            creationflags=subprocess.CREATE_NO_WINDOW if sys.platform == "win32" else 0,
        )
        job = KillOnCloseJob()
        job.assign(proc.pid)
        try:
            output, _ = await asyncio.wait_for(proc.communicate(), timeout)
            if proc.returncode:
                raise RuntimeError(output.decode(errors="replace")[-2500:])
        finally:
            if proc.returncode is None:
                proc.kill()
                await proc.wait()
            job.close()


class WorkerClient:
    def __init__(self, runtime: LocalRuntime, name: str, on_event=None) -> None:
        self.runtime, self.name, self.on_event = runtime, name, on_event
        self.proc: asyncio.subprocess.Process | None = None
        self.pending: dict[str, asyncio.Future] = {}
        self.reader: asyncio.Task | None = None
        self.job = KillOnCloseJob(allow_breakaway=name == "desktop")
        self.lock = asyncio.Lock()
        self.lifecycle = asyncio.Lock()
        self.events: set[asyncio.Task] = set()
        self.stderr: deque[str] = deque(maxlen=12)
        self.stderr_reader: asyncio.Task | None = None

    async def start(self) -> None:
        async with self.lifecycle:
            await self._start()

    async def _start(self) -> None:
        if self.proc and self.proc.returncode is None:
            return
        if not self.runtime.ready():
            raise RuntimeError("Run Assistant setup first")
        self.proc = await asyncio.create_subprocess_exec(
            str(self.runtime.python),
            "-I",
            str(HERE / f"{self.name}_worker.py"),
            str(self.runtime.assets),
            stdin=subprocess.PIPE,
            stdout=subprocess.PIPE,
            stderr=subprocess.PIPE,
            limit=16 << 20,
            creationflags=subprocess.CREATE_NO_WINDOW if sys.platform == "win32" else 0,
        )
        self.job.assign(self.proc.pid)
        self.stderr.clear()
        self.stderr_reader = asyncio.create_task(self._read_stderr())
        self.reader = asyncio.create_task(self._read())

    async def _read_stderr(self) -> None:
        while self.proc and self.proc.stderr:
            line = await self.proc.stderr.readline()
            if not line:
                break
            self.stderr.append(line.decode(errors="replace")[-500:])

    async def _read(self) -> None:
        try:
            while self.proc and self.proc.stdout:
                line = await self.proc.stdout.readline()
                if not line:
                    break
                item = json.loads(line)
                future = self.pending.get(item.get("id"))
                if future and not future.done():
                    if item.get("error"):
                        future.set_exception(RuntimeError(item["error"]))
                    else:
                        future.set_result(item.get("result", {}))
                elif item.get("event") and self.on_event:
                    task = asyncio.create_task(self.on_event(item))
                    self.events.add(task)
                    task.add_done_callback(self.events.discard)
        except (OSError, ValueError) as e:
            error = str(e)
        else:
            error = f"{self.name.capitalize()} worker stopped: " + (
                "".join(self.stderr)[-2000:] or "restart the assistant"
            )
        finally:
            for future in self.pending.values():
                if not future.done():
                    future.set_exception(RuntimeError(locals().get("error", "Worker stopped")))

    async def send(self, item: dict) -> None:
        await self.start()
        assert self.proc and self.proc.stdin
        async with self.lock:
            self.proc.stdin.write((json.dumps(item) + "\n").encode())
            await self.proc.stdin.drain()

    async def call(self, op: str, args: dict | None = None, timeout=30) -> dict[str, Any]:
        key = uuid.uuid4().hex
        future = asyncio.get_running_loop().create_future()
        self.pending[key] = future
        try:
            await self.send({"id": key, "op": op, **(args or {})})
            return await asyncio.wait_for(future, timeout)
        except (TimeoutError, asyncio.CancelledError):
            if self.name == "desktop":
                await self.stop()
            raise
        finally:
            self.pending.pop(key, None)

    async def stop(self) -> None:
        async with self.lifecycle:
            await self._stop()

    async def _stop(self) -> None:
        if self.proc and self.proc.returncode is None:
            self.proc.kill()
            await self.proc.wait()
        if self.reader and self.reader is not asyncio.current_task():
            self.reader.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await self.reader
        if self.stderr_reader:
            self.stderr_reader.cancel()
            with contextlib.suppress(asyncio.CancelledError):
                await self.stderr_reader
        self.proc = None
        for task in list(self.events):
            if task is not asyncio.current_task():
                task.cancel()
        self.job.close()
        self.job = KillOnCloseJob(allow_breakaway=self.name == "desktop")
