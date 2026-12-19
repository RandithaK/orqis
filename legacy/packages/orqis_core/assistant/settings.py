from __future__ import annotations

import json
from pathlib import Path

from pydantic import BaseModel, Field, field_validator


class AssistantSettings(BaseModel):
    wake_phrase: str = Field(default="Hey Orquis", min_length=3, max_length=60)
    voice: int = Field(default=3, ge=0, le=27)
    speed: float = Field(default=1.0, ge=0.7, le=1.4)
    auto_memory: bool = True
    followup_seconds: int = Field(default=30, ge=5, le=120)
    wake_threshold: float = Field(default=0.35, ge=0.1, le=0.9)

    @field_validator("wake_phrase")
    @classmethod
    def phrase(cls, value: str) -> str:
        if not all(c.isascii() and (c.isalpha() or c == " ") for c in value) or len(value.split()) < 2:
            raise ValueError("Use at least two English words for the wake phrase")
        return " ".join(value.split())

    @classmethod
    def load(cls, path: Path) -> AssistantSettings:
        try:
            return cls.model_validate_json(path.read_text(encoding="utf-8"))
        except (OSError, ValueError):
            return cls()

    def save(self, path: Path) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        part = path.with_suffix(".tmp")
        part.write_text(json.dumps(self.model_dump(), indent=2), encoding="utf-8")
        part.replace(path)
