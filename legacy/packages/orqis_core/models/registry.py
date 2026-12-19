"""Model registry: configured roles + GGUF files on disk, with lifecycle state.

A model is *installed* when its GGUF file exists in ``models/``. Files dropped into that
folder (or imported/downloaded through the app) that aren't in ``configs/models.yaml`` are
registered as extra models with an id derived from the file name.
"""

from __future__ import annotations

import json
import logging
import re
from dataclasses import dataclass, field
from pathlib import Path
from typing import Any, Literal

from pydantic import BaseModel, Field

from orqis_core.config import REPO_ROOT, data_dir, load_yaml, models_dir  # noqa: F401 - models_dir re-exported
from orqis_core.events import EventBus
from orqis_core.models.gguf import GGUFError, read_gguf

log = logging.getLogger(__name__)

GiB = 1024**3

ModelState = Literal["not-installed", "downloading", "on-demand", "loading", "loaded", "unloading", "error"]


class ModelSource(BaseModel):
    repo: str
    file: str

    @property
    def url(self) -> str:
        return f"https://huggingface.co/{self.repo}/resolve/main/{self.file}"


class ModelSpec(BaseModel):
    id: str
    name: str
    file: str
    source: ModelSource | None = None
    ctx: int = 8192
    caps: list[str] = Field(default_factory=list)
    ollama_tag: str | None = None  # native model (including its vision projector), cached at `file`


class RuntimeConfig(BaseModel):
    provider: Literal["llama_cpp", "ollama"] = "llama_cpp"
    llama_server: str = "runtime/llama.cpp/llama-server.exe"
    build: str | None = None
    host: str = "127.0.0.1"
    base_port: int = 8801
    gpu_layers: int = 99
    flash_attn: bool = True
    kv_cache_type: str = "q8_0"
    threads: int = 8
    batch_size: int = 512
    startup_timeout_s: float = 180
    vram_overhead_gb: float = 0.35
    ollama_binary: str | None = None  # None = find on PATH / default install location
    ollama_port: int = 11500

    def server_path(self) -> Path:
        p = Path(self.llama_server)
        return p if p.is_absolute() else REPO_ROOT / p


class ModelsConfig(BaseModel):
    runtime: RuntimeConfig = Field(default_factory=RuntimeConfig)
    models: list[ModelSpec] = Field(default_factory=list)


class CatalogEntry(BaseModel):
    id: str
    name: str
    publisher: str
    params: str
    quant: str
    repo: str
    file: str
    size_gb: float
    ctx: int
    caps: list[str] = Field(default_factory=list)

    @property
    def source(self) -> ModelSource:
        return ModelSource(repo=self.repo, file=self.file)


def load_models_config() -> ModelsConfig:
    return ModelsConfig(**load_yaml("models.yaml"))


def load_catalog() -> list[CatalogEntry]:
    raw = load_yaml("catalog.yaml")
    return [CatalogEntry(**e) for e in (raw if isinstance(raw, list) else [])]


def slugify(stem: str) -> str:
    return re.sub(r"[^a-z0-9]+", "-", stem.lower()).strip("-") or "model"


@dataclass
class ModelMeta:
    """Facts read from the GGUF header."""

    architecture: str | None = None
    size_label: str | None = None
    quantization: str | None = None
    ctx_train: int | None = None
    layers: int | None = None
    kv_heads: int | None = None
    head_dim: int | None = None

    @classmethod
    def from_file(cls, path: Path) -> ModelMeta:
        info = read_gguf(path)
        arch = info.architecture
        heads = info.get(f"{arch}.attention.head_count")
        embd = info.get(f"{arch}.embedding_length")
        key_len = info.get(f"{arch}.attention.key_length")
        kv = info.get(f"{arch}.attention.head_count_kv", heads)
        head_dim = key_len or (embd // heads if embd and heads else None)
        return cls(
            architecture=arch,
            size_label=info.size_label,
            quantization=info.quantization,
            ctx_train=info.context_length,
            layers=info.block_count,
            kv_heads=kv if isinstance(kv, int) else None,
            head_dim=head_dim,
        )

    def kv_cache_gb(self, ctx: int, bytes_per_value: float) -> float | None:
        """K and V for every layer, KV head and position."""
        if not (self.layers and self.kv_heads and self.head_dim):
            return None
        return 2 * self.layers * self.kv_heads * self.head_dim * ctx * bytes_per_value / GiB


@dataclass
class ModelRecord:
    spec: ModelSpec
    path: Path
    configured: bool
    state: ModelState = "not-installed"
    error: str | None = None
    meta: ModelMeta = field(default_factory=ModelMeta)
    size_bytes: int | None = None
    overrides: dict[str, Any] = field(default_factory=dict)

    @property
    def id(self) -> str:
        return self.spec.id

    @property
    def installed(self) -> bool:
        return self.size_bytes is not None

    @property
    def ctx(self) -> int:
        ctx = int(self.overrides.get("ctx") or self.spec.ctx)
        return min(ctx, self.meta.ctx_train) if self.meta.ctx_train else ctx

    def gpu_layers(self, default: int) -> int:
        return int(self.overrides.get("gpu_layers", default))

    def to_dict(self) -> dict[str, Any]:
        return {
            "id": self.id,
            "name": self.spec.name,
            "file": self.spec.file,
            "configured": self.configured,
            "installed": self.installed,
            "state": self.state,
            "error": self.error,
            "size_gb": self.size_bytes / GiB if self.size_bytes else None,
            "ctx": self.ctx,
            "caps": self.spec.caps,
            "params": self.meta.size_label,
            "quant": self.meta.quantization,
            "architecture": self.meta.architecture,
            "ctx_train": self.meta.ctx_train,
            "layers": self.meta.layers,
            "kv_values_per_token": (2 * self.meta.layers * self.meta.kv_heads * self.meta.head_dim
                                    if self.meta.layers and self.meta.kv_heads and self.meta.head_dim else None),
            "overrides": self.overrides,
            "source": self.spec.source.model_dump() if self.spec.source else None,
            "source_kind": "ollama" if self.spec.ollama_tag else "gguf",
            "ollama_tag": self.spec.ollama_tag,
        }


class ModelRegistry:
    def __init__(self, config: ModelsConfig, directory: Path, bus: EventBus | None = None,
                 overrides_path: Path | None = None) -> None:
        self.config = config
        self.directory = directory
        self.bus = bus
        self.overrides_path = overrides_path or data_dir() / "model_overrides.json"
        self._records: dict[str, ModelRecord] = {}
        self.refresh()

    # ---- discovery -------------------------------------------------------------
    def _load_overrides(self) -> dict[str, dict[str, Any]]:
        try:
            return json.loads(self.overrides_path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return {}

    def refresh(self) -> None:
        """Re-scan models/. Keeps lifecycle state of models that are still present."""
        overrides = self._load_overrides()
        specs = list(self.config.models)
        known_files = {s.file.lower() for s in specs}
        taken = {s.id for s in specs}
        for path in sorted(self.directory.glob("*.gguf")):
            if path.name.lower() in known_files:
                continue
            mid = slugify(path.stem)
            while mid in taken:
                mid += "-x"
            taken.add(mid)
            specs.append(ModelSpec(id=mid, name=path.stem, file=path.name))

        records: dict[str, ModelRecord] = {}
        for spec in specs:
            path = self.directory / spec.file
            prev = self._records.get(spec.id)
            rec = ModelRecord(spec=spec, path=path, configured=spec in self.config.models,
                              overrides=overrides.get(spec.id, {}))
            if path.is_file():
                if spec.ollama_tag:
                    try:
                        cached = json.loads(path.read_text(encoding="utf-8"))
                        rec.size_bytes = int(cached["size_bytes"])
                        rec.meta = ModelMeta(**cached["meta"])
                        rec.state = prev.state if prev and prev.state in ("loading", "loaded", "unloading") else "on-demand"
                    except (OSError, ValueError, KeyError, TypeError):
                        rec.state, rec.error = "error", "Native model metadata is incomplete; rerun Assistant setup."
                    records[spec.id] = rec
                    continue
                rec.size_bytes = path.stat().st_size
                try:
                    rec.meta = ModelMeta.from_file(path)
                except (GGUFError, OSError) as e:
                    rec.state, rec.error = "error", f"Unreadable GGUF: {e}"
                if rec.state != "error":
                    keep = prev and prev.state in ("loading", "loaded", "unloading")
                    rec.state = prev.state if keep else "on-demand"
            elif prev and prev.state == "downloading":
                rec.state = "downloading"
            records[spec.id] = rec
        self._records = records
        self._publish("models.changed", {"models": self.list_dicts()})

    # ---- access ----------------------------------------------------------------
    def get(self, model_id: str) -> ModelRecord:
        try:
            return self._records[model_id]
        except KeyError:
            raise KeyError(f"Unknown model '{model_id}'") from None

    def list(self) -> list[ModelRecord]:
        return list(self._records.values())

    def list_dicts(self) -> list[dict[str, Any]]:
        return [r.to_dict() for r in self._records.values()]

    def find_by_file(self, file: str) -> ModelRecord | None:
        return next((r for r in self._records.values() if r.spec.file.lower() == file.lower()), None)

    # ---- mutation --------------------------------------------------------------
    def set_state(self, model_id: str, state: ModelState, error: str | None = None) -> None:
        rec = self.get(model_id)
        rec.state, rec.error = state, error
        self._publish("model.state", {"id": model_id, "state": state, "error": error})

    def set_overrides(self, model_id: str, **values: Any) -> ModelRecord:
        rec = self.get(model_id)
        rec.overrides.update({k: v for k, v in values.items() if v is not None})
        all_overrides = self._load_overrides()
        all_overrides[model_id] = rec.overrides
        self.overrides_path.parent.mkdir(parents=True, exist_ok=True)
        self.overrides_path.write_text(json.dumps(all_overrides, indent=2), encoding="utf-8")
        self._publish("models.changed", {"models": self.list_dicts()})
        return rec

    def notify(self, type: str, data: Any) -> None:
        self._publish(type, data)

    def _publish(self, type: str, data: Any) -> None:
        if self.bus is not None:
            try:
                self.bus.publish(type, data)
            except RuntimeError:  # no running loop (e.g. sync tests): nobody is listening
                pass
