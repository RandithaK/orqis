from orqis_core.events import EventBus
from orqis_core.models.registry import ModelMeta, ModelRegistry

from tests.conftest import QWEN_META, write_gguf


def test_configured_and_extra_models(models_config, model_dir, tmp_path) -> None:
    write_gguf(model_dir / "My Custom-Model.Q4.gguf", QWEN_META)
    reg = ModelRegistry(models_config, model_dir, overrides_path=tmp_path / "o.json")
    ids = {r.id: r for r in reg.list()}
    assert set(ids) == {"small", "big", "missing", "my-custom-model-q4"}
    assert ids["small"].installed and ids["small"].state == "on-demand"
    assert ids["missing"].state == "not-installed" and not ids["missing"].installed
    assert not ids["my-custom-model-q4"].configured
    assert ids["big"].meta.quantization == "Q4_K_M" and ids["big"].meta.head_dim == 128


def test_overrides_persist_and_ctx_is_clamped(models_config, model_dir, tmp_path) -> None:
    path = tmp_path / "o.json"
    reg = ModelRegistry(models_config, model_dir, overrides_path=path)
    reg.set_overrides("big", ctx=100_000, gpu_layers=20)
    assert reg.get("big").ctx == 40960  # clamped to the trained context length
    reg2 = ModelRegistry(models_config, model_dir, overrides_path=path)
    assert reg2.get("big").gpu_layers(99) == 20


def test_state_changes_publish_events(models_config, model_dir, tmp_path) -> None:
    bus = EventBus()
    q = bus.subscribe()
    reg = ModelRegistry(models_config, model_dir, bus, overrides_path=tmp_path / "o.json")
    reg.set_state("small", "loading")
    types = [q.get_nowait().type for _ in range(q.qsize())]
    assert types[-1] == "model.state"


def test_refresh_keeps_runtime_state(models_config, model_dir, tmp_path) -> None:
    reg = ModelRegistry(models_config, model_dir, overrides_path=tmp_path / "o.json")
    reg.set_state("small", "loaded")
    reg.refresh()
    assert reg.get("small").state == "loaded"


def test_kv_cache_estimate() -> None:
    meta = ModelMeta(layers=36, kv_heads=8, head_dim=128)
    # 2 (K,V) x 36 layers x 8 heads x 128 dims x 16384 positions x 2 bytes = 2.25 GiB at f16
    assert abs(meta.kv_cache_gb(16384, 2.0) - 2.25) < 1e-6
    assert ModelMeta().kv_cache_gb(1024, 2.0) is None
