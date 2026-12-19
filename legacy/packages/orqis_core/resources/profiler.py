"""Model performance profiling.

A profile records what a model actually costs on *this* machine: cold load time, VRAM
used (measured with NVML before/after loading), time to first token, prompt and
generation speed. Profiles feed the VRAM budget check now and the router in milestone 6.
"""

from __future__ import annotations

import asyncio
import json
import logging
import time
from pathlib import Path
from typing import TYPE_CHECKING, Any

from orqis_core.events import EventBus
from orqis_core.inference.base_provider import ChatParams, ProviderError

if TYPE_CHECKING:
    from orqis_core.resources.memory_manager import ModelManager
    from orqis_core.resources.monitor import ResourceMonitor

log = logging.getLogger(__name__)

PROMPT = (
    "Write a concise explanation of how a hash map handles collisions, "
    "then give a short Python example. Use about 150 words."
)


class ProfileStore:
    def __init__(self, path: Path) -> None:
        self.path = path
        try:
            self._data: dict[str, dict[str, Any]] = json.loads(path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            self._data = {}

    def get(self, model_id: str) -> dict[str, Any] | None:
        return self._data.get(model_id)

    def all(self) -> dict[str, dict[str, Any]]:
        return dict(self._data)

    def put(self, model_id: str, profile: dict[str, Any]) -> None:
        self._data[model_id] = profile
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.path.write_text(json.dumps(self._data, indent=2), encoding="utf-8")


class Profiler:
    def __init__(self, manager: ModelManager, monitor: ResourceMonitor, bus: EventBus | None, build: str | None) -> None:
        self.manager = manager
        self.monitor = monitor
        self.bus = bus
        self.build = build
        self._busy: set[str] = set()

    def busy(self, model_id: str) -> bool:
        return model_id in self._busy

    async def _vram_used(self) -> float | None:
        await asyncio.sleep(0.5)  # let the driver settle after a load/unload
        return (await asyncio.to_thread(self.monitor.sample)).vram_used_gb

    async def profile(self, model_id: str, max_tokens: int = 192) -> dict[str, Any]:
        if model_id in self._busy:
            raise ProviderError("This model is already being profiled")
        self._busy.add(model_id)
        self._publish("model.profiling", {"id": model_id, "active": True})
        mgr = self.manager
        rec = mgr.registry.get(model_id)
        was_loaded = rec.state == "loaded"
        try:
            # Cold load, so load time and VRAM are measured from scratch.
            if was_loaded:
                await mgr.unload(model_id)
            before = await self._vram_used()
            load_s = await mgr.load(model_id)
            after = await self._vram_used()
            reported = await mgr.provider.resident_vram_gb(model_id)

            stats: dict[str, Any] = {}
            params = ChatParams(max_tokens=max_tokens, temperature=0.0, thinking=False)
            async for chunk in mgr.provider.chat_stream(model_id, [{"role": "user", "content": PROMPT}], params):
                if chunk.done:
                    stats = chunk.stats
            profile = {
                "load_s": round(load_s, 2),  # includes warm-up: the real cost of switching to this model
                "warmup_s": round(mgr.last_warmup_s.get(model_id, 0.0), 2),
                # Prefer the runtime's own number; the NVML delta also catches other apps' allocations.
                "vram_gb": round(reported, 2) if reported else (round(after - before, 2) if before is not None and after is not None else None),
                "vram_source": "runtime" if reported else "nvml-delta",
                "ttft_ms": round(stats["ttft_ms"]) if stats.get("ttft_ms") else None,
                "tok_s": round(stats["tok_s"], 1) if stats.get("tok_s") else None,
                "prompt_tok_s": round(stats["prompt_tok_s"], 1) if stats.get("prompt_tok_s") else None,
                "completion_tokens": stats.get("completion_tokens"),
                "ctx": rec.ctx,
                "gpu_layers": rec.gpu_layers(mgr.runtime.gpu_layers),
                "runtime_build": self.build,
                "measured_at": time.time(),
            }
            mgr.profiles.put(model_id, profile)
            self._publish("model.profile", {"id": model_id, "profile": profile})
            log.info("Profiled %s: %s", model_id, profile)
            return profile
        finally:
            if not was_loaded and mgr.registry.get(model_id).state == "loaded":
                await mgr.unload(model_id)
            self._busy.discard(model_id)
            self._publish("model.profiling", {"id": model_id, "active": False})

    def _publish(self, type: str, data: Any) -> None:
        if self.bus is not None:
            self.bus.publish(type, data)
