"""Model lifecycle: load/unload through the provider while respecting the VRAM budget.

Milestone 2 is manual: if a model doesn't fit, loading fails with an explanation of
what to unload. Automatic eviction (residency policies) comes in milestones 5–6 and will
call ``vram_needed`` / ``loaded_ids`` from here.
"""

from __future__ import annotations

import asyncio
import logging
import time
from collections.abc import Awaitable, Callable

from orqis_core.config import HardwareConfig
from orqis_core.inference.base_provider import ChatParams, InferenceProvider, LoadOptions, ProviderError
from orqis_core.models.registry import GiB, ModelRecord, ModelRegistry, RuntimeConfig
from orqis_core.resources.profiler import ProfileStore

log = logging.getLogger(__name__)

_KV_BYTES = {"f16": 2.0, "bf16": 2.0, "q8_0": 1.0625, "q5_1": 0.75, "q5_0": 0.6875, "q4_1": 0.625, "q4_0": 0.5625}


class BudgetError(ProviderError):
    pass


class ModelManager:
    def __init__(self, registry: ModelRegistry, provider: InferenceProvider, runtime: RuntimeConfig,
                 hardware: HardwareConfig, profiles: ProfileStore) -> None:
        self.registry = registry
        self.provider = provider
        self.runtime = runtime
        self.hardware = hardware
        self.profiles = profiles
        self._locks: dict[str, asyncio.Lock] = {}
        # Other GPU users (the image worker): their VRAM counts against the budget, and they are asked to
        # free it before a language model loads.
        self.external_vram_gb: Callable[[], float] = lambda: 0.0
        self.before_load: Callable[[str], Awaitable[None]] | None = None
        self.last_load_s: dict[str, float] = {}
        self.last_warmup_s: dict[str, float] = {}

    async def _warm_up(self, model_id: str) -> None:
        """One-token request so the first real request doesn't pay GPU kernel/graph setup (seconds on a cold GPU)."""
        try:
            async for _ in self.provider.chat_stream(model_id, [{"role": "user", "content": "Hi"}],
                                                     ChatParams(max_tokens=1, temperature=0.0, thinking=False)):
                pass
        except ProviderError as e:
            log.warning("Warm-up of %s failed: %s", model_id, e)

    def _lock(self, model_id: str) -> asyncio.Lock:
        return self._locks.setdefault(model_id, asyncio.Lock())

    # ---- memory accounting ---------------------------------------------------------
    def vram_needed(self, rec: ModelRecord) -> tuple[float, str]:
        """GB the model needs on the GPU, and where the number comes from."""
        profile = self.profiles.get(rec.id)
        if profile and profile.get("vram_gb") and profile.get("ctx") == rec.ctx:
            measured = float(profile["vram_gb"])
            if profile.get("vram_source") == "runtime":
                # The runtime's resident size excludes compute buffers it also reserves while loading.
                measured += self.runtime.vram_overhead_gb
                if rec.spec.ollama_tag:
                    # Native vision runtimes report resident weights, not temporary image-processing buffers.
                    measured += 0.5
            return measured, "measured"
        weights = (rec.size_bytes or 0) / GiB
        layers = rec.meta.layers or 1
        on_gpu = min(1.0, rec.gpu_layers(self.runtime.gpu_layers) / layers)
        kv_type = self.runtime.kv_cache_type if self.runtime.flash_attn else "f16"
        kv = rec.meta.kv_cache_gb(rec.ctx, _KV_BYTES.get(kv_type, 2.0)) or 0.0
        vision_buffers = 0.5 if rec.spec.ollama_tag else 0.0
        return weights * on_gpu + kv * on_gpu + self.runtime.vram_overhead_gb + vision_buffers, "estimated"

    def loaded_ids(self) -> list[str]:
        return [r.id for r in self.registry.list() if r.state in ("loaded", "loading")]

    def vram_committed(self, exclude: str | None = None) -> float:
        return sum(self.vram_needed(self.registry.get(m))[0] for m in self.loaded_ids() if m != exclude) + self.external_vram_gb()

    async def reconcile(self) -> list[str]:
        """Sync our view with what the runtime really holds. Returns models it unloaded on its own."""
        resident = await self.provider.resident_ids()
        if resident is None:
            return []
        gone = [r.id for r in self.registry.list() if r.state == "loaded" and r.id not in resident]
        for mid in gone:
            log.warning("%s was unloaded by the runtime without Orqis asking", mid)
            self.registry.set_state(mid, "on-demand")
            self.registry.notify("model.evicted", {"id": mid, "by": "runtime",
                                                   "reason": f"{self.provider.name} unloaded it to free memory"})
        return gone

    # ---- lifecycle -----------------------------------------------------------------
    async def load(self, model_id: str) -> float:
        """Load a model; returns the load time in seconds."""
        async with self._lock(model_id):
            rec = self.registry.get(model_id)
            if rec.spec.ollama_tag and self.provider.name != "Ollama":
                raise ProviderError("This native vision model requires the Ollama runtime")
            if rec.state == "loaded" and self.provider.is_loaded(model_id):
                return 0.0
            if not rec.installed:
                raise ProviderError(f"{rec.spec.name} isn't downloaded yet")
            if self.before_load is not None:
                await self.before_load(model_id)
            need, source = self.vram_needed(rec)
            committed = self.vram_committed(exclude=model_id)
            budget = self.hardware.vram_budget_gb
            if committed + need > budget:
                others = ", ".join(self.registry.get(m).spec.name for m in self.loaded_ids() if m != model_id)
                raise BudgetError(
                    f"{rec.spec.name} needs ~{need:.1f} GB ({source}) but only {max(0.0, budget - committed):.1f} GB of the "
                    f"{budget:g} GB VRAM budget is free. Unload {others or 'another model'} first."
                )
            self.registry.set_state(model_id, "loading")
            started = time.perf_counter()
            try:
                await self.provider.load(rec, LoadOptions(ctx=rec.ctx, gpu_layers=rec.gpu_layers(self.runtime.gpu_layers)))
            except Exception as e:
                self.registry.set_state(model_id, "error", str(e))
                raise
            loaded_at = time.perf_counter()
            await self._warm_up(model_id)
            await self.reconcile()
            done = time.perf_counter()
            # The switch cost the scheduler cares about is load + warm-up: until then the model isn't really ready.
            self.last_load_s[model_id] = done - started
            self.last_warmup_s[model_id] = done - loaded_at
            self.registry.set_state(model_id, "loaded")
            log.info("Loaded %s in %.1fs (incl. %.1fs warm-up)", model_id, done - started, done - loaded_at)
            return done - started

    async def unload(self, model_id: str) -> None:
        async with self._lock(model_id):
            rec = self.registry.get(model_id)
            if rec.state not in ("loaded", "error") and not self.provider.is_loaded(model_id):
                return
            self.registry.set_state(model_id, "unloading")
            try:
                await self.provider.unload(model_id)
            finally:
                self.registry.set_state(model_id, "on-demand" if rec.installed else "not-installed")
            await self.reconcile()

    async def shutdown(self) -> None:
        await self.provider.shutdown()
