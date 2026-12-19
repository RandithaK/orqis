from orqis_core.inference.base_provider import LoadOptions
from orqis_core.inference.llama_cpp_provider import LlamaCppProvider
from orqis_core.models.registry import ModelRegistry, RuntimeConfig


def test_build_args(models_config, model_dir, tmp_path) -> None:
    reg = ModelRegistry(models_config, model_dir, overrides_path=tmp_path / "o.json")
    provider = LlamaCppProvider(RuntimeConfig(threads=6, kv_cache_type="q8_0"), tmp_path / "logs")
    args = provider.build_args(reg.get("big"), LoadOptions(ctx=8192, gpu_layers=99), port=8805)
    joined = " ".join(args)
    assert "--model" in args and str(model_dir / "big.gguf") in args
    for expected in ("--port 8805", "--ctx-size 8192", "--n-gpu-layers 99", "--threads 6", "--jinja",
                     "--flash-attn on", "--cache-type-k q8_0", "--host 127.0.0.1", "--alias big"):
        assert expected in joined


def test_no_quantised_kv_without_flash_attention(models_config, model_dir, tmp_path) -> None:
    reg = ModelRegistry(models_config, model_dir, overrides_path=tmp_path / "o.json")
    provider = LlamaCppProvider(RuntimeConfig(flash_attn=False), tmp_path / "logs")
    args = provider.build_args(reg.get("small"), LoadOptions(ctx=2048, gpu_layers=0), port=8801)
    assert "--cache-type-k" not in args and "--flash-attn" in args


def test_unavailable_binary(tmp_path) -> None:
    provider = LlamaCppProvider(RuntimeConfig(llama_server=str(tmp_path / "nope.exe")), tmp_path / "logs")
    ok, detail = provider.availability()
    assert not ok and "not found" in detail
