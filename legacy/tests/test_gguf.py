import pytest
from orqis_core.models.gguf import GGUFError, read_gguf

from tests.conftest import QWEN_META, write_gguf


def test_reads_metadata_and_skips_big_arrays(tmp_path) -> None:
    info = read_gguf(write_gguf(tmp_path / "m.gguf", QWEN_META), keep_array_limit=64)
    assert info.architecture == "qwen3"
    assert info.quantization == "Q4_K_M"
    assert info.context_length == 40960 and info.block_count == 36
    assert info.size_label == "8B"
    assert info.get("tokenizer.ggml.tokens") == {"skipped_array": 500}


def test_rejects_non_gguf(tmp_path) -> None:
    (tmp_path / "x.gguf").write_bytes(b"nope" * 10)
    with pytest.raises(GGUFError):
        read_gguf(tmp_path / "x.gguf")


def test_truncated_file(tmp_path) -> None:
    p = write_gguf(tmp_path / "m.gguf", QWEN_META)
    p.write_bytes(p.read_bytes()[:40])
    with pytest.raises(GGUFError):
        read_gguf(p)
