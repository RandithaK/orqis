import pytest
from orqis_core.config import HardwareConfig
from orqis_core.events import EventBus
from orqis_core.inference.base_provider import ProviderError
from orqis_core.models.registry import ModelRegistry, RuntimeConfig
from orqis_core.resources.memory_manager import BudgetError, ModelManager
from orqis_core.resources.profiler import ProfileStore

from tests.conftest import FakeProvider


def make(models_config, model_dir, tmp_path, budget=8.0, provider=None):
    reg = ModelRegistry(models_config, model_dir, overrides_path=tmp_path / "o.json")
    provider = provider or FakeProvider()
    mgr = ModelManager(reg, provider, RuntimeConfig(), HardwareConfig(vram_budget_gb=budget), ProfileStore(tmp_path / "p.json"))
    return mgr, reg, provider


async def test_load_unload(models_config, model_dir, tmp_path) -> None:
    mgr, reg, provider = make(models_config, model_dir, tmp_path)
    await mgr.load("small")
    assert reg.get("small").state == "loaded" and provider.loaded["small"].ctx == 8192
    assert mgr.loaded_ids() == ["small"]
    await mgr.unload("small")
    assert reg.get("small").state == "on-demand" and not provider.loaded


async def test_budget_blocks_second_model(models_config, model_dir, tmp_path) -> None:
    mgr, reg, _ = make(models_config, model_dir, tmp_path)
    mgr.profiles.put("big", {"vram_gb": 6.0, "ctx": 16384})
    mgr.profiles.put("small", {"vram_gb": 2.5, "ctx": 8192})
    await mgr.load("big")
    with pytest.raises(BudgetError, match="Unload Big"):
        await mgr.load("small")
    assert reg.get("small").state == "on-demand"


async def test_measured_profile_beats_estimate(models_config, model_dir, tmp_path) -> None:
    mgr, reg, _ = make(models_config, model_dir, tmp_path)
    est, source = mgr.vram_needed(reg.get("big"))
    assert source == "estimated" and est > 0
    mgr.profiles.put("big", {"vram_gb": 4.2, "ctx": 16384})
    assert mgr.vram_needed(reg.get("big")) == (4.2, "measured")
    mgr.profiles.put("big", {"vram_gb": 4.2, "ctx": 4096})  # profiled at another ctx: fall back to the estimate
    assert mgr.vram_needed(reg.get("big"))[1] == "estimated"


async def test_runtime_reported_size_gets_compute_margin(models_config, model_dir, tmp_path) -> None:
    mgr, reg, _ = make(models_config, model_dir, tmp_path)
    mgr.profiles.put("big", {"vram_gb": 4.0, "ctx": 16384, "vram_source": "runtime"})
    need, source = mgr.vram_needed(reg.get("big"))
    assert source == "measured" and need == pytest.approx(4.0 + RuntimeConfig().vram_overhead_gb)


async def test_native_vision_profile_keeps_image_buffer_headroom(models_config, model_dir, tmp_path) -> None:
    mgr, reg, provider = make(models_config, model_dir, tmp_path, budget=6.4)
    provider.name = "Ollama"
    reg.get("small").spec.ollama_tag = "qwen3-vl:4b"
    mgr.profiles.put("small", {"vram_gb": 3.35, "ctx": 8192, "vram_source": "runtime"})
    mgr.profiles.put("big", {"vram_gb": 2.3, "ctx": 16384, "vram_source": "runtime"})
    await mgr.load("small")
    with pytest.raises(BudgetError, match="Unload Small"):
        await mgr.load("big")
    assert reg.get("big").state == "on-demand"


async def test_failed_load_sets_error(models_config, model_dir, tmp_path) -> None:
    mgr, reg, _ = make(models_config, model_dir, tmp_path, provider=FakeProvider(fail_load=True))
    with pytest.raises(ProviderError):
        await mgr.load("small")
    assert reg.get("small").state == "error" and reg.get("small").error == "boom"


async def test_reconcile_detects_runtime_eviction(models_config, model_dir, tmp_path) -> None:
    bus = EventBus()
    q = bus.subscribe()
    reg = ModelRegistry(models_config, model_dir, bus, overrides_path=tmp_path / "o.json")
    provider = FakeProvider()
    mgr = ModelManager(reg, provider, RuntimeConfig(), HardwareConfig(), ProfileStore(tmp_path / "p.json"))
    await mgr.load("small")
    await mgr.load("big")
    provider.loaded.pop("small")  # the runtime drops a model behind our back
    assert await mgr.reconcile() == ["small"]
    assert reg.get("small").state == "on-demand" and reg.get("big").state == "loaded"
    events = [q.get_nowait() for _ in range(q.qsize())]
    assert any(e.type == "model.evicted" and e.data["id"] == "small" for e in events)


async def test_warm_up_runs_after_load(models_config, model_dir, tmp_path) -> None:
    mgr, _, _ = make(models_config, model_dir, tmp_path)
    await mgr.load("small")
    assert "small" in mgr.last_warmup_s and mgr.last_load_s["small"] >= mgr.last_warmup_s["small"]


async def test_cannot_load_missing_file(models_config, model_dir, tmp_path) -> None:
    mgr, _, _ = make(models_config, model_dir, tmp_path)
    with pytest.raises(ProviderError, match="downloaded"):
        await mgr.load("missing")
