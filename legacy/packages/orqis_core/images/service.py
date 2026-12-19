"""Image generation service.

- **Runtime.** ONNX Runtime + DirectML in its own venv (``.orqis/image-venv``), installed with one click.
  Its binaries are Microsoft-signed, so Windows Smart App Control allows them (it blocks PyTorch).
- **Worker.** ``worker.py`` runs in that venv as a child process (JSON lines over stdin/stdout). The
  engine never imports onnxruntime; a crash or a cancel only costs the worker.
- **Models.** Stable Diffusion-style ONNX exports downloaded at a pinned revision into
  ``models/images/<id>/`` (plain folders; the Hugging Face cache needs symlinks Windows often refuses).
- **GPU.** One image job at a time. A job unloads the language models first; when an agent or chat
  called the tool, the models it had are reloaded afterwards. A language-model load releases the
  image model first (``ModelManager.before_load``).
"""

from __future__ import annotations

import asyncio
import contextlib
import json
import logging
import os
import random
import re
import shutil
import subprocess
import sys
import threading
import time
import uuid
from collections.abc import Callable
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING, Any

import httpx
from pydantic import BaseModel, Field

from orqis_core.config import load_yaml
from orqis_core.events import EventBus
from orqis_core.inference.winjob import KillOnCloseJob
from orqis_core.models.downloads import DownloadManager
from orqis_core.tools.python_executor import PythonSandbox

if TYPE_CHECKING:
    from orqis_core.resources.memory_manager import ModelManager

log = logging.getLogger(__name__)

WORKER = Path(__file__).with_name("worker.py")
HF = "https://huggingface.co"
_NO_WINDOW = subprocess.CREATE_NO_WINDOW if sys.platform == "win32" else 0
READY_MARKER = ".orqis-image-runtime"
COMPLETE_MARKER = ".complete"


class ImageModelSpec(BaseModel):
    id: str
    name: str
    publisher: str = ""
    description: str = ""
    repo: str
    revision: str = "main"
    include: list[str] = Field(default_factory=list)
    size_gb: float = 0.0
    vram_gb: float = 4.0
    width: int = 512
    height: int = 512
    steps: int = 1
    max_steps: int = 4
    guidance: float = 0.0
    architecture: str = "sd"            # sd (1.x/2.x) | sdxl
    sampler: str = "auto"               # auto (Euler, ancestral when steps > 1) | euler | euler_a
    timestep_spacing: str | None = None  # overrides the model's scheduler config (Hyper-SD needs "trailing")
    cpu_text_encoders: bool = True      # SDXL: text encoders on the CPU so the GPU only holds the UNet and VAE
    fp16: bool = False                  # convert the 32-bit download to 16-bit once (halves GPU memory)
    tags: list[str] = Field(default_factory=list)
    content_note: str = ""
    license: str = ""
    license_url: str = ""


class ImageConfig(BaseModel):
    runtime_packages: list[str] = Field(default_factory=lambda: ["onnxruntime-directml", "numpy", "pillow", "tokenizers"])
    output_folder: str = "images"
    idle_release_s: float = 90.0
    models: list[ImageModelSpec] = Field(default_factory=list)


def load_image_config() -> ImageConfig:
    return ImageConfig(**load_yaml("images.yaml"))


class ImageError(RuntimeError):
    pass


class ImageBusy(ImageError):
    pass


@dataclass
class ImageRequest:
    prompt: str
    model: str | None = None
    negative_prompt: str = ""
    width: int | None = None
    height: int | None = None
    steps: int | None = None
    guidance: float | None = None
    seed: int | None = None


@dataclass
class DownloadState:
    model_id: str
    received: int = 0
    total: int = 0
    bytes_per_s: float = 0.0
    file: str = ""
    status: str = "running"  # running | done | error | cancelled
    error: str | None = None


@dataclass
class _Pending:
    queue: asyncio.Queue[dict[str, Any]] = field(default_factory=asyncio.Queue)


def slugify(text: str, limit: int = 40) -> str:
    s = re.sub(r"[^a-z0-9]+", "-", text.lower()).strip("-")
    return (s[:limit].rstrip("-") or "image")


def unique_path(p: Path) -> Path:
    """p itself if free, else p-2, p-3, … (images never overwrite anything)."""
    if not p.exists():
        return p
    for n in range(2, 10_000):
        cand = p.with_name(f"{p.stem}-{n}{p.suffix}")
        if not cand.exists():
            return cand
    raise ImageError(f"No free file name near {p.name}")


class ImageService:
    def __init__(self, data: Path, models_root: Path, bus: EventBus, manager: ModelManager, config: ImageConfig | None = None,
                 *, worker_command: list[str] | None = None,
                 client_factory: Callable[[], httpx.AsyncClient] | None = None) -> None:
        self.data = data
        self.dir = models_root / "images"
        self.bus = bus
        self.manager = manager
        self.config = config or load_image_config()
        self.runtime = PythonSandbox(data / "image-venv", data / "image-runs", data / "cache")
        self.gallery_path = data / "images" / "gallery.jsonl"
        self.worker_command = worker_command  # tests run a fake worker with the engine's Python
        self._client_factory = client_factory or (lambda: httpx.AsyncClient(follow_redirects=True,
                                                                             timeout=httpx.Timeout(30.0, read=120.0)))
        self._proc: subprocess.Popen[str] | None = None
        self._job = KillOnCloseJob()
        self._pending: dict[str, _Pending] = {}
        self._io = asyncio.Lock()       # one worker command at a time
        self._jobs = asyncio.Lock()     # one image job at a time
        self._cancelled = False
        self._idle: asyncio.TimerHandle | None = None
        self.active: dict[str, Any] | None = None
        self.resident: str | None = None  # model the worker holds on the GPU
        self.last_device: str | None = None
        self.setup_task: asyncio.Task[None] | None = None
        self.setup_log: list[str] = []
        self.setup_error: str | None = None
        self.downloads: dict[str, DownloadState] = {}
        self._download_tasks: dict[str, asyncio.Task[None]] = {}
        self._optimizing: dict[str, asyncio.Task[None]] = {}
        self.gpu_busy_elsewhere: Callable[[], bool] = lambda: False  # set by the engine

    # ---- state ----------------------------------------------------------------------------------
    def spec(self, model_id: str) -> ImageModelSpec:
        for m in self.config.models:
            if m.id == model_id:
                return m
        raise KeyError(f"Unknown image model '{model_id}'")

    def model_dir(self, model_id: str) -> Path:
        return self.dir / model_id

    def installed(self, model_id: str) -> bool:
        return (self.model_dir(model_id) / COMPLETE_MARKER).is_file()

    def _marker(self, model_id: str) -> dict[str, Any]:
        with contextlib.suppress(OSError, json.JSONDecodeError):
            return json.loads((self.model_dir(model_id) / COMPLETE_MARKER).read_text(encoding="utf-8")) or {}
        return {}

    def optimized(self, model_id: str) -> bool:
        return bool(self._marker(model_id).get("fp16"))

    def needs_optimizing(self, model_id: str) -> bool:
        return self.spec(model_id).fp16 and self.installed(model_id) and not self.optimized(model_id)

    def runtime_ready(self) -> bool:
        if self.worker_command is not None:
            return True
        return self.runtime.ready() and (self.runtime.venv / READY_MARKER).is_file()

    def ready(self) -> bool:
        """Can generate now: runtime installed and at least one model downloaded."""
        return self.runtime_ready() and any(self.installed(m.id) for m in self.config.models)

    def default_model(self) -> str | None:
        return next((m.id for m in self.config.models if self.installed(m.id)), None)

    def resident_vram_gb(self) -> float:
        if not self.resident:
            return 0.0
        with contextlib.suppress(KeyError):
            return self.spec(self.resident).vram_gb
        return 0.0

    def view(self) -> dict[str, Any]:
        return {
            "runtime": {
                "ready": self.runtime_ready(),
                "setting_up": self.setup_task is not None and not self.setup_task.done(),
                "error": self.setup_error,
                "log": self.setup_log[-40:],
                "packages": self.config.runtime_packages,
                "path": str(self.runtime.venv),
            },
            "models": [{**m.model_dump(), "installed": self.installed(m.id), "optimized": not self.needs_optimizing(m.id),
                        "optimizing": m.id in self._optimizing and not self._optimizing[m.id].done(),
                        "download": asdict(self.downloads[m.id]) if m.id in self.downloads and self.downloads[m.id].status == "running" else None}
                       for m in self.config.models],
            "ready": self.ready(),
            "default_model": self.default_model(),
            "active": self.active,
            "resident": self.resident,
            "device": self.last_device,
            "output_folder": self.config.output_folder,
        }

    # ---- runtime setup --------------------------------------------------------------------------
    def start_setup(self) -> None:
        if self.setup_task is not None and not self.setup_task.done():
            return
        self.setup_log, self.setup_error = [], None
        self.setup_task = asyncio.get_running_loop().create_task(self._setup(), name="image-runtime-setup")

    async def _setup(self) -> None:
        loop = asyncio.get_running_loop()

        def log_line(line: str) -> None:
            loop.call_soon_threadsafe(self._setup_line, line)

        self.bus.publish("images.setup", {"status": "running", "line": "Setting up image generation…"})
        try:
            await asyncio.to_thread(self.runtime.setup, self.config.runtime_packages, log_line)
            check = await asyncio.to_thread(
                subprocess.run, [str(self.runtime.python), "-I", "-c",
                                 "import onnxruntime as o; print(','.join(o.get_available_providers()))"],
                capture_output=True, text=True, env=self.runtime.env(), timeout=120, check=False, creationflags=_NO_WINDOW)
            providers = check.stdout.strip()
            if check.returncode != 0:
                raise ImageError(f"onnxruntime doesn't load: {check.stderr.strip().splitlines()[-1:]}")
            if "DmlExecutionProvider" not in providers:
                self._setup_line("DirectML isn't available on this PC; images will be generated on the CPU (slow).")
            (self.runtime.venv / READY_MARKER).write_text(json.dumps({"providers": providers, "at": time.time()}), encoding="utf-8")
            self._setup_line(f"✓ Image runtime ready ({providers.replace(',', ', ')})")
            self.bus.publish("images.setup", {"status": "done"})
            for m in self.config.models:
                if self.needs_optimizing(m.id):
                    self.start_optimize(m.id)
        except Exception as e:  # noqa: BLE001 - shown in the app
            self.setup_error = str(e)
            self._setup_line(f"✗ {e}")
            self.bus.publish("images.setup", {"status": "error", "error": str(e)})
        finally:
            self.bus.publish("images.changed", {})

    def _setup_line(self, line: str) -> None:
        self.setup_log.append(line)
        self.setup_log = self.setup_log[-200:]
        self.bus.publish("images.setup", {"status": "running", "line": line})

    # ---- model downloads ------------------------------------------------------------------------
    def start_download(self, model_id: str) -> DownloadState:
        spec = self.spec(model_id)
        task = self._download_tasks.get(model_id)
        if task and not task.done():
            return self.downloads[model_id]
        st = DownloadState(model_id=model_id)
        self.downloads[model_id] = st
        self._download_tasks[model_id] = asyncio.get_running_loop().create_task(self._download(spec, st), name=f"image-download-{model_id}")
        return st

    async def cancel_download(self, model_id: str) -> bool:
        task = self._download_tasks.get(model_id)
        if not task or task.done():
            return False
        task.cancel()
        with contextlib.suppress(asyncio.CancelledError):
            await task
        return True

    async def _list_files(self, spec: ImageModelSpec) -> list[tuple[str, int]]:
        async with self._client_factory() as client:
            r = await client.get(f"{HF}/api/models/{spec.repo}/tree/{spec.revision}", params={"recursive": "true"})
            if r.status_code != 200:
                raise ImageError(f"Hugging Face answered {r.status_code} for {spec.repo}")
            entries = r.json()
        files = []
        for e in entries:
            path = e.get("path", "")
            if e.get("type") != "file":
                continue
            if spec.include and not any(path == inc or (inc.endswith("/") and path.startswith(inc)) for inc in spec.include):
                continue
            files.append((path, int((e.get("lfs") or {}).get("size") or e.get("size") or 0)))
        if not files:
            raise ImageError(f"No model files found in {spec.repo}")
        return files

    async def _download(self, spec: ImageModelSpec, st: DownloadState) -> None:
        target = self.model_dir(spec.id)
        ticker: asyncio.Task[None] | None = None
        try:
            files = await self._list_files(spec)
            st.total = sum(size for _, size in files)
            done_bytes = 0
            current: dict[str, Any] = {}

            async def tick() -> None:
                last, last_t = 0, time.monotonic()
                while True:
                    await asyncio.sleep(0.5)
                    cur = current.get("status")
                    st.received = done_bytes + (cur.received if cur else 0)
                    now = time.monotonic()
                    if now - last_t >= 1.0:
                        st.bytes_per_s, last, last_t = (st.received - last) / (now - last_t), st.received, now
                    self.bus.publish("images.download", asdict(st))

            ticker = asyncio.get_running_loop().create_task(tick())
            for path, size in files:
                dest = target / path
                if dest.is_file() and (not size or dest.stat().st_size == size):
                    done_bytes += size
                    continue
                dest.parent.mkdir(parents=True, exist_ok=True)
                st.file = path
                dm = DownloadManager(dest.parent, None, client_factory=self._client_factory)
                current["status"] = dm.start(path, f"{HF}/{spec.repo}/resolve/{spec.revision}/{path}", dest.name)
                result = await dm.wait(path)
                current.pop("status", None)
                if result.status != "done":
                    raise ImageError(f"{path}: {result.error or result.status}")
                done_bytes += size or result.received
            (target / COMPLETE_MARKER).write_text(json.dumps({"repo": spec.repo, "revision": spec.revision}), encoding="utf-8")
            st.received, st.status = st.total, "done"
            if spec.fp16 and self.runtime_ready():
                self.start_optimize(spec.id)
        except asyncio.CancelledError:
            st.status = "cancelled"
            raise
        except Exception as e:  # noqa: BLE001 - shown in the app
            st.status, st.error = "error", str(e)
            log.warning("Image model download %s failed: %s", spec.id, e)
        finally:
            if ticker:
                ticker.cancel()
            self.bus.publish("images.download", asdict(st))
            self.bus.publish("images.changed", {})

    async def delete_model(self, model_id: str) -> None:
        self.spec(model_id)
        if self.active and self.active.get("model") == model_id:
            raise ImageBusy("That model is generating an image right now")
        await self.cancel_download(model_id)
        if self.resident == model_id:
            await self.release()
        await asyncio.to_thread(shutil.rmtree, self.model_dir(model_id), True)
        self.bus.publish("images.changed", {})

    # ---- one-time 16-bit conversion ------------------------------------------------------------------
    def start_optimize(self, model_id: str) -> asyncio.Task[None]:
        task = self._optimizing.get(model_id)
        if task is None or task.done():
            task = asyncio.get_running_loop().create_task(self._optimize(model_id), name=f"image-optimize-{model_id}")
            self._optimizing[model_id] = task
        return task

    async def ensure_optimized(self, model_id: str) -> None:
        if self.needs_optimizing(model_id) or (model_id in self._optimizing and not self._optimizing[model_id].done()):
            await self.start_optimize(model_id)
        if self.needs_optimizing(model_id):
            raise ImageError(f"Couldn't optimize {self.spec(model_id).name}; see .orqis/logs/image-worker.log")

    async def _optimize(self, model_id: str) -> None:
        if not self.needs_optimizing(model_id):
            return
        spec = self.spec(model_id)
        self.bus.publish("images.optimize", {"model_id": model_id, "status": "running", "step": 0, "steps": 3})
        try:
            if self.resident == model_id:
                self.resident = None
            ev = await self._command({"cmd": "optimize", "model_dir": str(self.model_dir(model_id))},
                                     on_event=lambda e: self.bus.publish("images.optimize", {
                                         "model_id": model_id, "status": "running", "step": e.get("step", 0),
                                         "steps": e.get("steps", 3), "part": e.get("part")}), timeout=3600)
            marker = {**self._marker(model_id), "fp16": True}
            (self.model_dir(model_id) / COMPLETE_MARKER).write_text(json.dumps(marker), encoding="utf-8")
            log.info("Optimized %s to 16-bit in %ss", spec.name, ev.get("seconds"))
            self.bus.publish("images.optimize", {"model_id": model_id, "status": "done", "seconds": ev.get("seconds")})
        except ImageError as e:
            log.warning("Optimizing %s failed: %s", spec.name, e)
            self.bus.publish("images.optimize", {"model_id": model_id, "status": "error", "error": str(e)})
        finally:
            self.bus.publish("images.changed", {})

    # ---- worker process -------------------------------------------------------------------------
    async def _ensure_worker(self) -> None:
        if self._proc is not None and self._proc.poll() is None:
            return
        cmd = self.worker_command or [str(self.runtime.python), "-I", str(WORKER)]
        env = {**(self.runtime.env() if self.worker_command is None else os.environ), "PYTHONIOENCODING": "utf-8", "PYTHONUNBUFFERED": "1"}
        logs = self.data / "logs"
        logs.mkdir(parents=True, exist_ok=True)
        stderr = (logs / "image-worker.log").open("a", encoding="utf-8")
        # Popen + a reader thread, not asyncio subprocesses: those don't exist on the selector event loop that
        # uvicorn --reload uses on Windows.
        self._proc = subprocess.Popen(cmd, stdin=subprocess.PIPE, stdout=subprocess.PIPE, stderr=stderr, text=True,  # noqa: ASYNC220
                                      encoding="utf-8", env=env, creationflags=_NO_WINDOW)
        stderr.close()
        self._job.assign(self._proc.pid)
        self.resident = None
        ready = _Pending()
        self._pending["__ready__"] = ready
        loop = asyncio.get_running_loop()
        proc = self._proc

        def read() -> None:
            assert proc.stdout is not None
            # RuntimeError: the event loop closed first (engine shutdown); nobody is waiting any more.
            with contextlib.suppress(RuntimeError, ValueError, OSError):
                for line in proc.stdout:
                    with contextlib.suppress(json.JSONDecodeError):
                        loop.call_soon_threadsafe(self._on_message, json.loads(line))
                loop.call_soon_threadsafe(self._on_exit, proc)

        threading.Thread(target=read, name="image-worker-reader", daemon=True).start()
        try:
            msg = await asyncio.wait_for(ready.queue.get(), timeout=120)
        finally:
            self._pending.pop("__ready__", None)
        if msg.get("event") != "ready":
            raise ImageError("The image worker didn't start; see .orqis/logs/image-worker.log")

    def _on_message(self, msg: dict[str, Any]) -> None:
        key = msg.get("id") or ("__ready__" if msg.get("event") == "ready" else None)
        pending = self._pending.get(key) if key else None
        if pending:
            pending.queue.put_nowait(msg)

    def _on_exit(self, proc: subprocess.Popen[str]) -> None:
        if proc is not self._proc:
            return
        self._proc, self.resident = None, None
        for p in self._pending.values():
            p.queue.put_nowait({"event": "exit"})

    async def _command(self, msg: dict[str, Any], on_event: Callable[[dict[str, Any]], None] | None = None,
                       timeout: float = 900) -> dict[str, Any]:
        async with self._io:
            await self._ensure_worker()
            rid = uuid.uuid4().hex[:12]
            pending = _Pending()
            self._pending[rid] = pending
            try:
                assert self._proc is not None and self._proc.stdin is not None
                self._proc.stdin.write(json.dumps({**msg, "id": rid}) + "\n")
                self._proc.stdin.flush()
                deadline = time.monotonic() + timeout
                while True:
                    ev = await asyncio.wait_for(pending.queue.get(), timeout=max(1.0, deadline - time.monotonic()))
                    kind = ev.get("event")
                    if kind in ("done", "released", "pong", "bye"):
                        return ev
                    if kind == "error":
                        raise ImageError(ev.get("message") or "Image generation failed")
                    if kind == "exit":
                        raise ImageError("Cancelled" if self._cancelled else
                                         "The image worker stopped unexpectedly; see .orqis/logs/image-worker.log")
                    if on_event:
                        on_event(ev)
            except (BrokenPipeError, OSError) as e:
                raise ImageError(f"The image worker isn't responding: {e}") from e
            finally:
                self._pending.pop(rid, None)

    async def release(self) -> None:
        """Free the GPU memory the image model holds (the worker stays up)."""
        if self._idle:
            self._idle.cancel()
            self._idle = None
        if self.resident is None or self._proc is None or self._proc.poll() is not None:
            self.resident = None
            return
        with contextlib.suppress(ImageError, TimeoutError):
            await self._command({"cmd": "release"}, timeout=60)
        self.resident = None
        self.bus.publish("images.changed", {})

    async def before_llm_load(self, _model_id: str) -> None:
        """ModelManager hook: a language model is about to load, so give the GPU back."""
        if self.resident is not None:
            await self.release()

    def _schedule_idle_release(self) -> None:
        if self._idle:
            self._idle.cancel()
        loop = asyncio.get_running_loop()
        self._idle = loop.call_later(self.config.idle_release_s,
                                     lambda: loop.create_task(self.release()) if not self._jobs.locked() else None)

    async def cancel(self) -> bool:
        if not self.active or self._proc is None:
            return False
        self._cancelled = True
        with contextlib.suppress(OSError):
            self._proc.kill()
        return True

    async def shutdown(self) -> None:
        if self._idle:
            self._idle.cancel()
        for model_id in list(self._download_tasks):
            await self.cancel_download(model_id)
        if self.setup_task and not self.setup_task.done():
            self.setup_task.cancel()
            with contextlib.suppress(asyncio.CancelledError, Exception):
                await self.setup_task
        proc = self._proc
        self._proc = None
        if proc is not None and proc.poll() is None:
            with contextlib.suppress(OSError):
                proc.kill()

    # ---- generation -----------------------------------------------------------------------------
    def resolve_request(self, req: ImageRequest) -> tuple[ImageModelSpec, dict[str, Any]]:
        model_id = req.model or self.default_model()
        if not model_id:
            raise ImageError("No image model is downloaded yet. Download one on the Images page.")
        spec = self.spec(model_id)
        if not self.installed(model_id):
            raise ImageError(f"{spec.name} isn't downloaded yet")
        prompt = (req.prompt or "").strip()
        if not prompt:
            raise ValueError("The prompt is empty")

        def size(v: int | None, default: int) -> int:
            v = int(v or default)
            return max(256, min(1536, round(v / 64) * 64))

        params = {
            "prompt": prompt[:1000],
            "negative_prompt": (req.negative_prompt or "")[:1000],
            "width": size(req.width, spec.width),
            "height": size(req.height, spec.height),
            "steps": max(1, min(spec.max_steps, int(req.steps or spec.steps))),
            "guidance": float(spec.guidance if req.guidance is None else req.guidance),
            "seed": int(req.seed) if req.seed is not None else random.randrange(2**31),
        }
        return spec, params

    async def generate(self, req: ImageRequest, outputs: list[Path], *, owner: str = "page",
                       extra: dict[str, Any] | None = None) -> list[dict[str, Any]]:
        """Generate len(outputs) images (seeds seed, seed+1, …).

        owner "page": a job from the Images page; refused while chat, a task or the assistant uses the GPU, and the
        image model stays warm for a while afterwards. Any other owner (an agent or chat calling the tool) gets the
        language models it had back afterwards.
        """
        if owner == "page" and self.gpu_busy_elsewhere():
            raise ImageBusy("A chat reply, agent task or assistant turn is using the GPU. Wait for it to finish or stop it first.")
        if self._jobs.locked():
            raise ImageBusy("Another image is being generated")
        spec, params = self.resolve_request(req)
        async with self._jobs:
            job_id = uuid.uuid4().hex[:12]
            self._cancelled = False
            self.active = {"id": job_id, "model": spec.id, "owner": owner, "count": len(outputs), "index": 0,
                           "step": 0, "steps": params["steps"], "prompt": params["prompt"], "started_at": time.time()}
            self.bus.publish("image.started", self.active)
            if self._idle:
                self._idle.cancel()
                self._idle = None
            restore = list(self.manager.loaded_ids())
            results: list[dict[str, Any]] = []
            error: str | None = None
            try:
                if self.needs_optimizing(spec.id) or (spec.id in self._optimizing and not self._optimizing[spec.id].done()):
                    self.bus.publish("image.progress", {**self.active, "phase": "optimizing"})
                    await self.ensure_optimized(spec.id)
                for m in restore:
                    await self.manager.unload(m)
                for i, out in enumerate(outputs):
                    seed = params["seed"] + i
                    self.active.update(index=i, step=0)

                    def progress(ev: dict[str, Any]) -> None:
                        if ev.get("event") == "loading":
                            self.bus.publish("image.progress", {**(self.active or {}), "phase": "loading"})
                        elif ev.get("event") == "progress" and self.active:
                            self.active.update(step=ev.get("step", 0), steps=ev.get("steps", params["steps"]))
                            self.bus.publish("image.progress", {**self.active, "phase": "generating"})

                    meta = {**params, "seed": seed, "model": spec.id, "model_name": spec.name, "software": "Orqis"}
                    options = {"sampler": spec.sampler, "timestep_spacing": spec.timestep_spacing,
                               "cpu_text_encoders": spec.cpu_text_encoders}
                    ev = await self._command({"cmd": "generate", "model_dir": str(self.model_dir(spec.id)), **params,
                                              "seed": seed, "out": str(out), "metadata": meta, "options": options},
                                             on_event=progress)
                    self.resident = spec.id
                    self.last_device = ev.get("device")
                    entry = {"id": uuid.uuid4().hex[:12], "path": str(out), **{k: v for k, v in meta.items() if k != "software"},
                             "load_s": ev.get("load_s"), "generate_s": ev.get("generate_s"), "device": ev.get("device"),
                             "source": owner, "created_at": time.time(), **(extra or {})}
                    self._append_gallery(entry)
                    results.append(entry)
                    self.bus.publish("image.created", entry)
                return results
            except ImageError as e:
                error = str(e)
                raise
            finally:
                if owner == "page" and error is None:
                    self._schedule_idle_release()
                else:
                    await self.release()
                if owner != "page":
                    for m in restore:
                        try:
                            await self.manager.load(m)
                        except Exception as e:  # noqa: BLE001 - the caller reloads on demand anyway
                            log.warning("Couldn't reload %s after generating an image: %s", m, e)
                self.active = None
                self.bus.publish("image.done", {"id": job_id, "status": "error" if error else "done", "error": error,
                                                "images": results})

    # ---- gallery --------------------------------------------------------------------------------
    def _append_gallery(self, entry: dict[str, Any]) -> None:
        self.gallery_path.parent.mkdir(parents=True, exist_ok=True)
        with self.gallery_path.open("a", encoding="utf-8") as f:
            f.write(json.dumps(entry) + "\n")

    def delete_image(self, image_id: str) -> bool:
        """Remove one gallery entry and its picture file. False when no entry has this id."""
        if not self.gallery_path.is_file():
            return False
        kept: list[str] = []
        found: dict[str, Any] | None = None
        for line in self.gallery_path.read_text(encoding="utf-8").splitlines():
            with contextlib.suppress(json.JSONDecodeError):
                if found is None and json.loads(line).get("id") == image_id:
                    found = json.loads(line)
                    continue
            kept.append(line)
        if found is None:
            return False
        tmp = self.gallery_path.with_suffix(".jsonl.tmp")
        tmp.write_text("".join(line + "\n" for line in kept), encoding="utf-8")
        tmp.replace(self.gallery_path)
        with contextlib.suppress(OSError):
            Path(found.get("path", "")).unlink(missing_ok=True)
        return True

    def gallery(self, folder: str | None = None, limit: int = 200) -> list[dict[str, Any]]:
        if not self.gallery_path.is_file():
            return []
        within = Path(folder).resolve() if folder else None
        out = []
        for line in reversed(self.gallery_path.read_text(encoding="utf-8").splitlines()):
            with contextlib.suppress(json.JSONDecodeError):
                e = json.loads(line)
                p = Path(e.get("path", ""))
                if not p.is_file():
                    continue
                if within is not None and within not in p.resolve().parents:
                    continue
                out.append(e)
                if len(out) >= limit:
                    break
        return out
