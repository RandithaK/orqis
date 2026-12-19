"""Which resident models to unload when a step needs a model that doesn't fit.

Policies are pure functions of the current state so they can be unit-tested and replayed
for model residency:

- ``static``    keep only the model in use (unload everything else before each load)
- ``lru``       unload the least recently used model first

``ResidencyState.upcoming`` carries the models of the remaining steps in run order, so a
policy may look ahead in the plan. Further policies can be installed as plugins under the
``orqis.residency_policies`` entry-point group (see ``orqis_core.plugins``).
"""

from __future__ import annotations

import logging
from abc import ABC, abstractmethod
from collections.abc import Callable
from dataclasses import dataclass, field

from orqis_core.plugins import POLICIES_GROUP, discover

log = logging.getLogger(__name__)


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


BUILTIN: dict[str, type[ResidencyPolicy]] = {"lru": LRUPolicy, "static": StaticPolicy}
DEFAULT = "lru"


def available() -> dict[str, type[ResidencyPolicy]]:
    """Built-in policies plus installed plugins, by name."""
    out = dict(BUILTIN)
    for name, obj in discover(POLICIES_GROUP).items():
        if name in out:
            log.warning("Ignoring residency policy plugin %r: the name is built in", name)
        elif isinstance(obj, type) and issubclass(obj, ResidencyPolicy):
            out[name] = obj
        else:
            log.warning("Ignoring residency policy plugin %r: not a ResidencyPolicy subclass", name)
    return out


def make_policy(name: str) -> ResidencyPolicy:
    policies = available()
    if name not in policies:
        log.warning("Residency policy %r is not installed; using %r", name, DEFAULT)
        name = DEFAULT
    policy = policies[name]()
    policy.name = name
    return policy
