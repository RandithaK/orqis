"""Which resident models to unload when a step needs a model that doesn't fit.

Policies are pure functions of the current state so they can be unit-tested and replayed
for model residency:

- ``static``    keep only the model in use (unload everything else before each load)
- ``lru``       unload the least recently used model first
- ``workflow``  look ahead in the plan: unload models the workflow won't use again, then the
                one whose next use is furthest away (Belady's rule); ties go to the model
                that is cheapest to reload
"""

from __future__ import annotations

import math
from abc import ABC, abstractmethod
from collections.abc import Callable
from dataclasses import dataclass, field


@dataclass
class ResidencyState:
    loaded: list[str]                 # resident model ids
    vram_of: Callable[[str], float]   # GB a model needs
    budget_gb: float
    last_used: dict[str, float] = field(default_factory=dict)
    upcoming: list[str] = field(default_factory=list)  # models of the steps after this one, in run order
    reload_s: dict[str, float] = field(default_factory=dict)  # expected load time per model
    plan_known: bool = True  # False while planning: there are no upcoming steps to look at yet

    def committed(self, ids: list[str]) -> float:
        return sum(self.vram_of(m) for m in ids)


class ResidencyPolicy(ABC):
    name: str

    def victims(self, need: str, state: ResidencyState) -> list[tuple[str, str]]:
        """Models to unload (with a reason each) so ``need`` fits within the budget."""
        others = [m for m in state.loaded if m != need]
        if state.committed(others) + state.vram_of(need) <= state.budget_gb:
            return []
        out: list[tuple[str, str]] = []
        for victim, why in self.order(need, others, state):
            out.append((victim, why))
            remaining = [m for m in others if m not in {v for v, _ in out}]
            if state.committed(remaining) + state.vram_of(need) <= state.budget_gb:
                break
        return out

    @abstractmethod
    def order(self, need: str, candidates: list[str], state: ResidencyState) -> list[tuple[str, str]]:
        """Candidates in eviction order, with reasons."""


class LRUPolicy(ResidencyPolicy):
    """Baseline: evict the least recently used model first."""

    name = "lru"

    def order(self, need: str, candidates: list[str], state: ResidencyState) -> list[tuple[str, str]]:
        ranked = sorted(candidates, key=lambda m: state.last_used.get(m, 0.0))
        return [(m, "least recently used") for m in ranked]


class StaticPolicy(ResidencyPolicy):
    """Baseline: keep only the model being used (unload everything else)."""

    name = "static"

    def victims(self, need: str, state: ResidencyState) -> list[tuple[str, str]]:
        return [(m, "static policy keeps one model at a time") for m in state.loaded if m != need]

    def order(self, need: str, candidates: list[str], state: ResidencyState) -> list[tuple[str, str]]:
        return [(m, "static policy keeps one model at a time") for m in candidates]


class WorkflowAwarePolicy(ResidencyPolicy):
    """Evict by next use in the remaining plan (furthest first), then by reload cost."""

    name = "workflow"

    def order(self, need: str, candidates: list[str], state: ResidencyState) -> list[tuple[str, str]]:
        if not state.plan_known:
            ranked = sorted(candidates, key=lambda m: state.last_used.get(m, 0.0))
            return [(m, "least recently used (no plan to look ahead in yet)") for m in ranked]

        def next_use(m: str) -> float:
            return float(state.upcoming.index(m) + 1) if m in state.upcoming else math.inf

        ranked = sorted(candidates, key=lambda m: (-next_use(m), state.reload_s.get(m, 0.0), state.last_used.get(m, 0.0)))
        out = []
        for m in ranked:
            k = next_use(m)
            if math.isinf(k):
                why = "not needed again in this workflow"
            else:
                why = f"next needed {int(k)} step{'s' if k != 1 else ''} from now, later than the other loaded models"
            out.append((m, why))
        return out


POLICIES: dict[str, type[ResidencyPolicy]] = {"lru": LRUPolicy, "static": StaticPolicy, "workflow": WorkflowAwarePolicy}


def make_policy(name: str) -> ResidencyPolicy:
    return POLICIES.get(name, LRUPolicy)()
