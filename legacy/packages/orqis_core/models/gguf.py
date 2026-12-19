"""Minimal GGUF header reader (metadata only, no tensors).

Spec: https://github.com/ggml-org/ggml/blob/master/docs/gguf.md
Only the key/value metadata section is parsed; large arrays (e.g. tokenizer vocabularies)
are skipped without being kept in memory.
"""

from __future__ import annotations

import struct
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, BinaryIO

MAGIC = b"GGUF"

# GGUF metadata value types
_UINT8, _INT8, _UINT16, _INT16, _UINT32, _INT32, _FLOAT32, _BOOL, _STRING, _ARRAY, _UINT64, _INT64, _FLOAT64 = range(13)
_SCALAR = {
    _UINT8: "<B", _INT8: "<b", _UINT16: "<H", _INT16: "<h", _UINT32: "<I", _INT32: "<i",
    _FLOAT32: "<f", _BOOL: "<?", _UINT64: "<Q", _INT64: "<q", _FLOAT64: "<d",
}

# llama.cpp `general.file_type` (enum llama_ftype) → quantisation name
FILE_TYPES = {
    0: "F32", 1: "F16", 2: "Q4_0", 3: "Q4_1", 7: "Q8_0", 8: "Q5_0", 9: "Q5_1", 10: "Q2_K",
    11: "Q3_K_S", 12: "Q3_K_M", 13: "Q3_K_L", 14: "Q4_K_S", 15: "Q4_K_M", 16: "Q5_K_S",
    17: "Q5_K_M", 18: "Q6_K", 19: "IQ2_XXS", 20: "IQ2_XS", 21: "Q2_K_S", 22: "IQ3_XS",
    23: "IQ3_XXS", 24: "IQ1_S", 25: "IQ4_NL", 26: "IQ3_S", 27: "IQ3_M", 28: "IQ2_S",
    29: "IQ2_M", 30: "IQ4_XS", 31: "IQ1_M", 32: "BF16", 36: "TQ1_0", 37: "TQ2_0", 38: "MXFP4",
}


class GGUFError(ValueError):
    pass


@dataclass
class GGUFInfo:
    version: int
    tensor_count: int
    metadata: dict[str, Any] = field(default_factory=dict)

    def get(self, key: str, default: Any = None) -> Any:
        return self.metadata.get(key, default)

    @property
    def architecture(self) -> str | None:
        return self.get("general.architecture")

    @property
    def name(self) -> str | None:
        return self.get("general.name")

    @property
    def context_length(self) -> int | None:
        arch = self.architecture
        return self.get(f"{arch}.context_length") if arch else None

    @property
    def block_count(self) -> int | None:
        arch = self.architecture
        return self.get(f"{arch}.block_count") if arch else None

    @property
    def quantization(self) -> str | None:
        ft = self.get("general.file_type")
        return FILE_TYPES.get(ft, f"type {ft}") if ft is not None else None

    @property
    def size_label(self) -> str | None:
        """e.g. "8B", from metadata when the converter wrote it."""
        return self.get("general.size_label")


def _read(f: BinaryIO, fmt: str) -> Any:
    size = struct.calcsize(fmt)
    data = f.read(size)
    if len(data) != size:
        raise GGUFError("unexpected end of file")
    return struct.unpack(fmt, data)[0]


def _read_str(f: BinaryIO) -> str:
    n = _read(f, "<Q")
    if n > 1 << 24:
        raise GGUFError(f"implausible string length {n}")
    return f.read(n).decode("utf-8", errors="replace")


def _read_value(f: BinaryIO, vtype: int, keep_array_limit: int) -> Any:
    if vtype in _SCALAR:
        return _read(f, _SCALAR[vtype])
    if vtype == _STRING:
        return _read_str(f)
    if vtype == _ARRAY:
        item_type = _read(f, "<I")
        count = _read(f, "<Q")
        if count <= keep_array_limit:
            return [_read_value(f, item_type, keep_array_limit) for _ in range(count)]
        # Skip big arrays (tokenizer tables) without materialising them.
        if item_type in _SCALAR:
            f.seek(struct.calcsize(_SCALAR[item_type]) * count, 1)
        elif item_type == _STRING:
            for _ in range(count):
                f.seek(_read(f, "<Q"), 1)
        else:
            for _ in range(count):
                _read_value(f, item_type, 0)
        return {"skipped_array": count}
    raise GGUFError(f"unknown metadata type {vtype}")


def read_gguf(path: str | Path, keep_array_limit: int = 64) -> GGUFInfo:
    with open(path, "rb") as f:
        if f.read(4) != MAGIC:
            raise GGUFError(f"{path} is not a GGUF file")
        version = _read(f, "<I")
        if version < 2:
            raise GGUFError(f"GGUF v{version} is not supported")
        tensor_count = _read(f, "<Q")
        kv_count = _read(f, "<Q")
        meta: dict[str, Any] = {}
        for _ in range(kv_count):
            key = _read_str(f)
            meta[key] = _read_value(f, _read(f, "<I"), keep_array_limit)
        return GGUFInfo(version=version, tensor_count=tensor_count, metadata=meta)
