#!/usr/bin/env python3
"""Deterministic generator for synthetic GGUF v3 test fixtures (`small.gguf`, `big.gguf`)."""

from __future__ import annotations

import argparse
import struct
from pathlib import Path
from typing import Any

MAGIC = b"GGUF"
VERSION = 3

_UINT32 = 4
_STRING = 8
_ARRAY = 9


def _gguf_str(s: str) -> bytes:
    encoded = s.encode("utf-8")
    return struct.pack("<Q", len(encoded)) + encoded


def _gguf_kv(key: str, value: Any) -> bytes:
    out = _gguf_str(key)
    if isinstance(value, str):
        return out + struct.pack("<I", _STRING) + _gguf_str(value)
    if isinstance(value, list):
        return (
            out
            + struct.pack("<I", _ARRAY)
            + struct.pack("<IQ", _STRING, len(value))
            + b"".join(_gguf_str(v) for v in value)
        )
    if isinstance(value, int):
        return out + struct.pack("<I", _UINT32) + struct.pack("<I", value)
    raise TypeError(f"Unsupported GGUF fixture value type for {key}: {type(value)!r}")


def write_gguf(path: Path, meta: dict[str, Any], padding: int = 0) -> Path:
    body = b"".join(_gguf_kv(k, v) for k, v in meta.items())
    header = MAGIC + struct.pack("<IQQ", VERSION, 0, len(meta))
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_bytes(header + body + (b"\x00" * padding))
    return path


SMALL_META: dict[str, Any] = {
    "general.architecture": "qwen3",
    "general.name": "Qwen3 1.7B Test",
    "general.size_label": "1.7B",
    "general.file_type": 7,  # Q8_0
    "qwen3.context_length": 32768,
    "qwen3.block_count": 28,
    "qwen3.attention.head_count": 16,
    "qwen3.attention.head_count_kv": 8,
    "qwen3.embedding_length": 2048,
    "tokenizer.ggml.tokens": [f"tok{i}" for i in range(500)],
}

BIG_META: dict[str, Any] = {
    "general.architecture": "qwen3",
    "general.name": "Qwen3 8B Test",
    "general.size_label": "8B",
    "general.file_type": 15,  # Q4_K_M
    "qwen3.context_length": 40960,
    "qwen3.block_count": 36,
    "qwen3.attention.head_count": 32,
    "qwen3.attention.head_count_kv": 8,
    "qwen3.embedding_length": 4096,
    "tokenizer.ggml.tokens": [f"tok{i}" for i in range(500)],
}


def generate_all(out_dir: Path) -> None:
    write_gguf(out_dir / "small.gguf", SMALL_META, padding=1024)
    write_gguf(out_dir / "big.gguf", BIG_META, padding=4096)


def main() -> None:
    parser = argparse.ArgumentParser(description="Generate deterministic synthetic GGUF v3 fixtures.")
    parser.add_argument("--out", type=Path, default=Path(__file__).resolve().parent, help="Output directory")
    args = parser.parse_args()
    generate_all(args.out)


if __name__ == "__main__":
    main()
