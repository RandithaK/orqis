"""Shared routing types."""

from __future__ import annotations

from dataclasses import dataclass, field


@dataclass
class RouteDecision:
    model_id: str
    reason: str
    preferred: str | None = None  # what the router would pick ignoring switch cost
    avoided_switch: bool = False
    candidates: list[str] = field(default_factory=list)
