"""User-adjustable engine settings, saved in ``.orqis/settings.json``.

The YAML files in ``configs/`` hold the defaults; anything the user changes in Orqis Studio's
Settings page is stored here and applied on top of them, both at startup and live.

- Hardware budgets apply immediately (the next load is checked against them).
- GPU layers, threads and batch size apply the next time a model is loaded.
- Flash attention applies to llama.cpp on the next load; Ollama reads it when its server starts,
  so with Ollama it takes effect after Orqis restarts.
"""

from __future__ import annotations

import json
import logging
from pathlib import Path
from typing import Any

from pydantic import BaseModel, Field

from orqis_core.config import HardwareConfig
from orqis_core.models.registry import RuntimeConfig

log = logging.getLogger(__name__)


class SettingsPatch(BaseModel):
    vram_budget_gb: float | None = Field(None, gt=0, le=512)
    ram_budget_gb: float | None = Field(None, gt=0, le=4096)
    threads: int | None = Field(None, ge=1, le=256)
    batch_size: int | None = Field(None, ge=32, le=8192)
    gpu_layers: int | None = Field(None, ge=0, le=999)
    flash_attn: bool | None = None


_HARDWARE = ("vram_budget_gb", "ram_budget_gb")
_RUNTIME = ("threads", "batch_size", "gpu_layers", "flash_attn")


class SettingsStore:
    """Applies saved overrides to the hardware and runtime configs the engine already shares."""

    def __init__(self, path: Path, hardware: HardwareConfig, runtime: RuntimeConfig,
                 extra_hardware: list[HardwareConfig] | None = None) -> None:
        self.path = path
        self.hardware = hardware
        self.runtime = runtime
        # The resource monitor may hold its own HardwareConfig (tests build it separately); keep it in sync.
        self._hardware_views = [hardware, *(h for h in (extra_hardware or []) if h is not hardware)]
        self.vram_ceiling_gb: float | None = None
        self.flash_attn_at_start = runtime.flash_attn
        self.saved: dict[str, Any] = {}
        try:
            raw = json.loads(path.read_text(encoding="utf-8")) if path.exists() else {}
            self.saved = SettingsPatch(**raw).model_dump(exclude_none=True)
        except (ValueError, OSError) as e:
            log.warning("Ignoring unreadable %s: %s", path, e)
        self._apply(self.saved)
        self.flash_attn_at_start = runtime.flash_attn

    def set_ceiling(self, ceiling_gb: float) -> None:
        """The most VRAM models can really get on this card; budgets above it are capped."""
        self.vram_ceiling_gb = ceiling_gb
        if self.hardware.vram_budget_gb > ceiling_gb:
            self._set_hardware("vram_budget_gb", ceiling_gb)

    def update(self, patch: SettingsPatch) -> dict[str, Any]:
        changes = patch.model_dump(exclude_none=True)
        if "vram_budget_gb" in changes and self.vram_ceiling_gb is not None:
            changes["vram_budget_gb"] = min(changes["vram_budget_gb"], self.vram_ceiling_gb)
        self._apply(changes)
        self.saved.update(changes)
        self.path.parent.mkdir(parents=True, exist_ok=True)
        self.path.write_text(json.dumps(self.saved, indent=2), encoding="utf-8")
        return self.view()

    def _apply(self, values: dict[str, Any]) -> None:
        for key, value in values.items():
            if key in _HARDWARE:
                self._set_hardware(key, round(float(value), 1))
            elif key in _RUNTIME:
                setattr(self.runtime, key, value)

    def _set_hardware(self, key: str, value: float) -> None:
        for h in self._hardware_views:
            setattr(h, key, value)

    def view(self) -> dict[str, Any]:
        rt = self.runtime
        restart = rt.provider == "ollama" and rt.flash_attn != self.flash_attn_at_start
        return {
            "vram_budget_gb": self.hardware.vram_budget_gb,
            "vram_ceiling_gb": self.vram_ceiling_gb,
            "ram_budget_gb": self.hardware.ram_budget_gb,
            "threads": rt.threads,
            "batch_size": rt.batch_size,
            "gpu_layers": rt.gpu_layers,
            "flash_attn": rt.flash_attn,
            "provider": rt.provider,
            "restart_required": restart,
            "customised": sorted(self.saved),
        }
