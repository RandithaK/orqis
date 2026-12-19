"""Configuration loading for Orqis.

YAML files live in ``configs/`` at the repository root. Set ``ORQIS_CONFIG_DIR`` to
point somewhere else (tests do this). The writable folders can be moved too, which the
installed app does (it puts them in the user's app-data folder):

- ``ORQIS_DATA_DIR``: database, settings, snapshots, sandbox venv (default ``.orqis/``)
- ``ORQIS_MODELS_DIR``: GGUF weights (default ``models/``)
"""

from __future__ import annotations

import os
from pathlib import Path
from typing import Any

import yaml
from pydantic import BaseModel, Field

REPO_ROOT = Path(__file__).resolve().parents[2]


def config_dir() -> Path:
    return Path(os.environ.get("ORQIS_CONFIG_DIR", REPO_ROOT / "configs"))


def data_dir() -> Path:
    """Local, git-ignored state: database, model profiles, snapshots, sandbox venv."""
    path = Path(os.environ.get("ORQIS_DATA_DIR", REPO_ROOT / ".orqis"))
    path.mkdir(parents=True, exist_ok=True)
    return path


def models_dir() -> Path:
    path = Path(os.environ.get("ORQIS_MODELS_DIR", REPO_ROOT / "models"))
    path.mkdir(parents=True, exist_ok=True)
    return path


def load_yaml(name: str) -> dict[str, Any]:
    path = config_dir() / name
    if not path.exists():
        return {}
    with path.open(encoding="utf-8") as f:
        return yaml.safe_load(f) or {}


class HardwareConfig(BaseModel):
    gpu_index: int = 0
    vram_budget_gb: float = Field(8.0, gt=0)
    ram_budget_gb: float = Field(32.0, gt=0)
    sample_interval_s: float = Field(1.0, gt=0)
    history_len: int = Field(90, ge=2)


def load_hardware_config() -> HardwareConfig:
    return HardwareConfig(**load_yaml("hardware.yaml"))
