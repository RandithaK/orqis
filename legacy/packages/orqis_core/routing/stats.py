"""What the cost-based routers have learned from real runs, persisted in .orqis/routing_stats.json.

Per model: generation speed, prefill speed and switch time (load + warm-up) as exponential
moving averages. Per agent: how many prompt and completion tokens one of its steps uses.
The profiler's numbers are only priors: they come from a short synthetic prompt, which
underestimates prefill speed several times over (343 vs ~2,600 tok/s on Qwen3 8B).
"""

from __future__ import annotations

import contextlib
import json
import threading
from pathlib import Path
from typing import Any

ALPHA = 0.3  # weight of the newest observation
DEFAULT_PROMPT_TOKENS = 2000.0
DEFAULT_COMPLETION_TOKENS = 400.0


def _ema(old: float | None, new: float) -> float:
    return new if old is None else (1 - ALPHA) * old + ALPHA * new


class RoutingStats:
    def __init__(self, path: Path | None = None) -> None:
        self.path = path
        self._lock = threading.Lock()
        self.models: dict[str, dict[str, Any]] = {}
        self.agents: dict[str, dict[str, Any]] = {}
        if path is not None:
            with contextlib.suppress(OSError, ValueError):
                raw = json.loads(path.read_text(encoding="utf-8"))
                self.models = dict(raw.get("models") or {})
                self.agents = dict(raw.get("agents") or {})

    # ---- observations -------------------------------------------------------------------
    def observe_generation(self, model_id: str, prompt_tokens: int, completion_tokens: int,
                           prefill_s: float, gen_s: float) -> None:
        """Speeds from one or more model calls (token counts and the runtime's own timings)."""
        with self._lock:
            m = self.models.setdefault(model_id, {})
            if completion_tokens >= 16 and gen_s > 0:  # tiny replies are dominated by fixed overhead
                m["gen_tps"] = round(_ema(m.get("gen_tps"), completion_tokens / gen_s), 2)
                m["gen_n"] = int(m.get("gen_n", 0)) + 1
            if prompt_tokens >= 128 and prefill_s > 0:
                m["prefill_tps"] = round(_ema(m.get("prefill_tps"), prompt_tokens / prefill_s), 1)
                m["prefill_n"] = int(m.get("prefill_n", 0)) + 1
        self.save()

    def observe_load(self, model_id: str, seconds: float) -> None:
        if seconds <= 0.05:
            return
        with self._lock:
            m = self.models.setdefault(model_id, {})
            m["load_s"] = round(_ema(m.get("load_s"), seconds), 3)
            m["load_n"] = int(m.get("load_n", 0)) + 1
        self.save()

    def observe_step(self, agent_id: str, prompt_tokens: int, completion_tokens: int) -> None:
        if prompt_tokens <= 0 and completion_tokens <= 0:
            return
        with self._lock:
            a = self.agents.setdefault(agent_id, {})
            a["prompt_tokens"] = round(_ema(a.get("prompt_tokens"), float(prompt_tokens)), 1)
            a["completion_tokens"] = round(_ema(a.get("completion_tokens"), float(completion_tokens)), 1)
            a["n"] = int(a.get("n", 0)) + 1
        self.save()

    # ---- estimates ----------------------------------------------------------------------
    def demand(self, agent_id: str) -> tuple[float, float]:
        """Expected (prompt, completion) tokens for one step of this agent."""
        a = self.agents.get(agent_id) or {}
        return float(a.get("prompt_tokens") or DEFAULT_PROMPT_TOKENS), float(a.get("completion_tokens") or DEFAULT_COMPLETION_TOKENS)

    def view(self) -> dict[str, Any]:
        with self._lock:
            return {"models": json.loads(json.dumps(self.models)), "agents": json.loads(json.dumps(self.agents))}

    def reset(self) -> None:
        with self._lock:
            self.models, self.agents = {}, {}
        self.save()

    def save(self) -> None:
        if self.path is None:
            return
        data = self.view()
        tmp = self.path.with_suffix(".tmp")
        with contextlib.suppress(OSError):
            self.path.parent.mkdir(parents=True, exist_ok=True)
            tmp.write_text(json.dumps(data, indent=2), encoding="utf-8")
            tmp.replace(self.path)
