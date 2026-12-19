"""The Orqis engine: owns every long-lived component and their start/stop order."""

from __future__ import annotations

import logging
import shutil
import sys
from dataclasses import asdict
from pathlib import Path
from typing import Any

from orqis_core.agents.base_agent import AgentStore
from orqis_core.assistant.runtime import WorkerClient
from orqis_core.assistant.service import AssistantService
from orqis_core.chat import ChatService
from orqis_core.computer.controller import ComputerController
from orqis_core.config import HardwareConfig, data_dir, load_hardware_config
from orqis_core.events import EventBus
from orqis_core.history.store import ConversationStore
from orqis_core.images.service import ImageService
from orqis_core.inference.base_provider import InferenceProvider
from orqis_core.inference.llama_cpp_provider import LlamaCppProvider
from orqis_core.inference.ollama_provider import OllamaProvider
from orqis_core.models.downloads import DownloadManager
from orqis_core.models.registry import (
    CatalogEntry,
    ModelRegistry,
    ModelsConfig,
    load_catalog,
    load_models_config,
    models_dir,
)
from orqis_core.orchestration.orchestrator import OrchestrationConfig, Orchestrator
from orqis_core.resources.memory_manager import ModelManager
from orqis_core.resources.monitor import ResourceMonitor
from orqis_core.resources.profiler import Profiler, ProfileStore
from orqis_core.routing.stats import RoutingStats
from orqis_core.settings import SettingsStore
from orqis_core.tools.registry import ToolRunner

log = logging.getLogger(__name__)


def make_provider(cfg: ModelsConfig, data: Path) -> InferenceProvider:
    if cfg.runtime.provider == "ollama":
        return OllamaProvider(cfg.runtime, data)
    return LlamaCppProvider(cfg.runtime, data / "logs")


class Engine:
    def __init__(self, *, bus: EventBus, hardware: HardwareConfig, models_config: ModelsConfig, monitor: ResourceMonitor,
                 registry: ModelRegistry, provider: InferenceProvider, profiles: ProfileStore,
                 catalog: list[CatalogEntry], directory: Path, history: ConversationStore, tools: ToolRunner,
                 data: Path, images: ImageService | None = None) -> None:
        self.bus = bus
        self.hardware = hardware
        self.models_config = models_config
        self.monitor = monitor
        self.registry = registry
        self.provider = provider
        self.profiles = profiles
        self.catalog = catalog
        self.models_dir = directory
        # Saved Settings-page changes, applied on top of configs/*.yaml before anything uses them.
        self.settings = SettingsStore(data / "settings.json", hardware, models_config.runtime, [monitor.config])
        self.manager = ModelManager(registry, provider, models_config.runtime, hardware, profiles)
        self.profiler = Profiler(self.manager, monitor, bus, models_config.runtime.build)
        self.downloads = DownloadManager(directory, bus, on_finish=self._download_finished)
        self.history = history
        self.tools = tools
        self.chat = ChatService(self.manager, history, bus, tools)
        self.data = data
        self.agents = AgentStore(data / "agents.json")
        self.orchestrator = Orchestrator(self.manager, tools, self.agents, history, bus,
                                         OrchestrationConfig.load(data / "orchestration.json"),
                                         RoutingStats(data / "routing_stats.json"))
        # Image generation runs in its own worker and shares the GPU: language models are unloaded for an image
        # job, and a language-model load first frees the image model.
        self.images = images or ImageService(data, directory, bus, self.manager)
        self.manager.before_load = self.images.before_llm_load
        self.manager.external_vram_gb = self.images.resident_vram_gb
        self.tools.images = self.images
        self.assistant = AssistantService(self)
        # One desktop controller for every mode. Its worker runs in the Assistant's private Python runtime,
        # which Assistant setup installs (pywinauto, Pillow).
        self.computer = ComputerController(WorkerClient(self.assistant.runtime, "desktop"))
        # One GPU: a chat reply, an agent task, an image from the Images page and an assistant turn can't run at the same
        # time. (Images an agent or chat asks for run inside that agent's turn.)
        def page_image() -> bool:
            return self.images.active is not None and self.images.active.get("owner") == "page"

        self.chat.gpu_busy_elsewhere = lambda: self.orchestrator.active is not None or page_image() or self.assistant.active
        self.orchestrator.gpu_busy_elsewhere = lambda: self.chat.active is not None or page_image() or self.assistant.active
        self.images.gpu_busy_elsewhere = lambda: (self.chat.active is not None or self.orchestrator.active is not None
                                                  or self.assistant.active)
        self.runtime_version: str | None = None

    @classmethod
    def create(cls, bus: EventBus | None = None, *, monitor: ResourceMonitor | None = None,
               provider: InferenceProvider | None = None, directory: Path | None = None,
               models_config: ModelsConfig | None = None, data: Path | None = None,
               tools: ToolRunner | None = None, history: ConversationStore | None = None) -> Engine:
        bus = bus or EventBus()
        hardware = load_hardware_config()
        cfg = models_config or load_models_config()
        directory = directory or models_dir()
        data = data or data_dir()
        return cls(
            bus=bus,
            hardware=hardware,
            models_config=cfg,
            monitor=monitor or ResourceMonitor(hardware, bus),
            registry=ModelRegistry(cfg, directory, bus, overrides_path=data / "model_overrides.json"),
            provider=provider or make_provider(cfg, data),
            profiles=ProfileStore(data / "profiles.json"),
            catalog=load_catalog(),
            directory=directory,
            history=history or ConversationStore(data / "orqis.db"),
            tools=tools or ToolRunner(data / "tools.json", data, bus),
            data=data,
        )

    def _download_finished(self, st) -> None:
        if st.status != "done" and st.key in {r.id for r in self.registry.list()}:
            self.registry.set_state(st.key, "not-installed", st.error)
        self.registry.refresh()

    async def start(self) -> None:
        self.monitor.bus = self.bus
        self.monitor.start()
        gpu = self.monitor.system_info().gpu
        if gpu is not None:
            # Never plan for more VRAM than models can really get. On Windows the display driver (WDDM)
            # keeps ~1.2 GB of the card out of CUDA's reach and the runtime keeps ~0.45 GB free; measured
            # on an 8 GB RTX 5070 Laptop GPU: 7.96 GB total, 6.4 GB available to Ollama with nothing loaded.
            margin = 1.6 if sys.platform == "win32" else 0.6
            ceiling = round(gpu.vram_total_gb - margin, 1)
            if self.hardware.vram_budget_gb > ceiling:
                log.info("VRAM budget %.1f GB exceeds what %s can hold; using %.1f GB", self.hardware.vram_budget_gb, gpu.name, ceiling)
            self.settings.set_ceiling(ceiling)
        try:
            self.runtime_version = await self.provider.version()
        except Exception as e:  # noqa: BLE001 - surfaced through /api/runtime
            log.warning("Inference runtime check failed: %s", e)
        self.profiler.build = self.runtime_build

    @property
    def runtime_build(self) -> str | None:
        """Identifies the inference runtime in model profiles."""
        if self.models_config.runtime.provider == "llama_cpp":
            return f"llama.cpp-{self.models_config.runtime.build}" if self.models_config.runtime.build else "llama.cpp"
        return f"{self.provider.name.lower()}-{self.runtime_version}" if self.runtime_version else self.provider.name.lower()

    async def stop(self) -> None:
        await self.assistant.shutdown()
        await self.computer.stop()
        await self.images.shutdown()
        await self.orchestrator.shutdown()
        await self.chat.shutdown()
        await self.downloads.shutdown()
        await self.manager.shutdown()
        await self.monitor.stop()
        self.history.close()

    def kill_sync(self) -> None:
        self.assistant.speech.job.close()
        self.computer.worker.job.close()
        self.provider.kill_all_sync()

    # ---- views for the API -------------------------------------------------------------
    def runtime_info(self) -> dict[str, Any]:
        ok, detail = self.provider.availability()
        return {
            "provider": self.provider.name,
            "available": ok,
            "detail": detail,
            "version": self.runtime_version,
            "build": self.runtime_build,
            "kv_cache_type": self.models_config.runtime.kv_cache_type if self.models_config.runtime.flash_attn else "f16",
            "vram_overhead_gb": self.models_config.runtime.vram_overhead_gb,
            "default_gpu_layers": self.models_config.runtime.gpu_layers,
        }

    def model_view(self, model_id: str) -> dict[str, Any]:
        rec = self.registry.get(model_id)
        need, source = self.manager.vram_needed(rec) if rec.installed else (None, None)
        dl = self.downloads.status.get(model_id)
        return {
            **rec.to_dict(),
            "vram_gb": need,
            "vram_source": source,
            "profile": self.profiles.get(model_id),
            "profiling": self.profiler.busy(model_id),
            "download": asdict(dl) if dl and dl.status == "running" else None,
        }

    def models_view(self) -> list[dict[str, Any]]:
        return [self.model_view(r.id) for r in self.registry.list()]

    def catalog_view(self) -> list[dict[str, Any]]:
        out = []
        for c in self.catalog:
            dl = self.downloads.status.get(f"catalog:{c.id}")
            out.append({
                **c.model_dump(),
                "installed": (self.models_dir / c.file).is_file(),
                "download": asdict(dl) if dl and dl.status == "running" else None,
            })
        return out

    def storage_view(self) -> dict[str, Any]:
        usage = shutil.disk_usage(self.models_dir)
        files = []
        for path in sorted(self.models_dir.iterdir()):
            if path.is_file() and path.suffix.lower() in (".gguf", ".part"):
                rec = self.registry.find_by_file(path.name)
                files.append({"file": path.name, "size_gb": path.stat().st_size / 1024**3,
                              "model_id": rec.id if rec else None, "partial": path.suffix == ".part"})
        return {
            "directory": str(self.models_dir),
            "files": files,
            "used_gb": sum(f["size_gb"] for f in files),
            "disk_free_gb": usage.free / 1024**3,
            "disk_total_gb": usage.total / 1024**3,
        }
