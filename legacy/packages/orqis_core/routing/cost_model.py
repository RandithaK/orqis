"""Cost model shared by every workflow router.

Steps run one at a time, so a workflow's wall-clock time is roughly

    Σ steps  exec_s(step, model)  +  Σ model loads  load_s(model)  +  Σ unloads  UNLOAD_S

where ``exec_s = prompt_tokens / prefill_tps + completion_tokens / gen_tps``. A router may run
a step on a model that is *at least as capable* as the agent's own (never a weaker one unless
downgrades are allowed) when that is cheaper than switching models.

``CostRouter`` holds the constraints (eligible models, VRAM budget, downgrade penalty) and the
one-step move generator. Subclasses decide how far ahead they look by implementing ``plan``.
Further routers can be added as plugins; see ``orqis_core.routing.registry``.
"""

from __future__ import annotations

import itertools
import re
from abc import ABC, abstractmethod
from dataclasses import dataclass, field
from typing import Any

from orqis_core.resources.residency_policy import ResidencyPolicy, ResidencyState

UNLOAD_S = 0.15        # unloading through the runtime takes ~0.1-0.2 s
PREFER_OWN_S = 1e-3    # tie-break: on equal cost keep the agent's own model
EPS = 1e-9


@dataclass(frozen=True)
class StepDemand:
    """What one step needs: its agent's model and the expected token counts."""

    step_id: str
    label: str
    agent: str        # display name, for explanations
    preferred: str    # the agent's own model
    prompt_tokens: float = 2000.0
    completion_tokens: float = 400.0


@dataclass(frozen=True)
class ModelCost:
    id: str
    name: str
    vram_gb: float
    load_s: float       # switch time: load + warm-up
    gen_tps: float
    prefill_tps: float
    capability: float   # larger = more capable (billions of parameters within one family)
    ctx: int = 0

    def exec_s(self, d: StepDemand) -> float:
        return d.prompt_tokens / max(self.prefill_tps, 1.0) + d.completion_tokens / max(self.gen_tps, 0.1)


@dataclass
class PlanChoice:
    step_id: str
    label: str
    model_id: str
    load_s: float                  # 0 when the model was already resident
    exec_s: float
    evicted: tuple[str, ...] = ()
    resident: tuple[str, ...] = ()  # models resident while this step runs

    @property
    def total_s(self) -> float:
        return self.load_s + self.exec_s + UNLOAD_S * len(self.evicted)


@dataclass
class RoutePlan:
    choices: list[PlanChoice] = field(default_factory=list)

    @property
    def total_s(self) -> float:
        return sum(c.total_s for c in self.choices)

    @property
    def load_s(self) -> float:
        return sum(c.load_s for c in self.choices)

    @property
    def exec_s(self) -> float:
        return sum(c.exec_s for c in self.choices)

    @property
    def switches(self) -> int:
        return sum(1 for c in self.choices if c.load_s > 0)

    def models(self) -> list[str]:
        return [c.model_id for c in self.choices]

    def to_dict(self) -> dict[str, Any]:
        return {"total_s": round(self.total_s, 1), "load_s": round(self.load_s, 1), "exec_s": round(self.exec_s, 1),
                "switches": self.switches,
                "steps": [{"step_id": c.step_id, "label": c.label, "model_id": c.model_id, "load_s": round(c.load_s, 2),
                           "exec_s": round(c.exec_s, 2), "evicted": list(c.evicted)} for c in self.choices]}


@dataclass
class Decision:
    model_id: str
    reason: str
    plan: RoutePlan
    candidates: list[dict[str, Any]]
    preferred: str


def capability_of(size_label: str | None, size_bytes: int | None = None) -> float:
    """Billions of parameters from a GGUF size label ("8B", "1.7B", "600M"); falls back to file size."""
    if size_label:
        m = re.search(r"(\d+(?:\.\d+)?)\s*([BbMm])", size_label)
        if m:
            n = float(m.group(1))
            return n / 1000 if m.group(2) in "Mm" else n
    return (size_bytes or 0) / 0.6e9  # ~0.6 GB per billion parameters at 4-bit


class CostRouter(ABC):
    """A router that assigns models to steps by minimizing the cost model above.

    Class attributes tell the orchestrator how to use it:

    - ``lookahead``: ``decide`` is given every remaining step and its plan's later models drive
      eviction and preloading. When False, only the next step is routed and later steps are
      assumed to run on their agents' own models.
    - ``reorder_steps``: among ready steps, prefer one whose model is already loaded.
    """

    name: str = ""
    label: str = ""
    description: str = ""
    lookahead: bool = False
    reorder_steps: bool = False

    def __init__(self, models: dict[str, ModelCost], budget_gb: float, allow_downgrade: bool = False,
                 downgrade_penalty_s: float = 30.0) -> None:
        self.models = models
        self.budget_gb = budget_gb
        self.allow_downgrade = allow_downgrade
        self.downgrade_penalty_s = downgrade_penalty_s

    # ---- constraints --------------------------------------------------------------------
    def eligible(self, d: StepDemand) -> list[str]:
        """Models allowed for a step: the agent's own, plus any at least as capable with as much context."""
        own = self.models.get(d.preferred)
        if own is None:  # the agent's model isn't installed: anything that fits will do
            return sorted(m for m in self.models if self.fits({m}))
        out = [m.id for m in self.models.values()
               if self.fits({m.id}) and (self.allow_downgrade or (m.capability >= own.capability - EPS and m.ctx >= own.ctx))]
        return sorted(out) or [own.id]

    def fits(self, ids: set[str] | frozenset[str]) -> bool:
        return sum(self.models[m].vram_gb for m in ids) <= self.budget_gb + EPS

    def penalty(self, d: StepDemand, m: str) -> float:
        own = self.models.get(d.preferred)
        if own is None or m == own.id:
            return 0.0
        weaker = self.models[m].capability < own.capability - EPS
        return (self.downgrade_penalty_s if weaker else 0.0) + PREFER_OWN_S

    def keep_sets(self, held: frozenset[str], need: str) -> list[frozenset[str]]:
        """Resident sets after loading ``need``: it plus any subset of what's held that fits."""
        others = sorted(held - {need})
        out = []
        for r in range(len(others), -1, -1):
            for combo in itertools.combinations(others, r):
                s = frozenset(combo) | {need}
                if self.fits(s):
                    out.append(s)
        return out

    def moves(self, d: StepDemand, held: frozenset[str], options: list[str] | None = None):
        """Every way to run ``d`` from resident set ``held``: (cost, resident set afterwards, choice)."""
        for m in options if options is not None else self.eligible(d):
            if m not in self.models:
                continue
            mc = self.models[m]
            load = 0.0 if m in held else mc.load_s
            run = mc.exec_s(d)
            for keep in self.keep_sets(held, m):
                evicted = tuple(sorted(held - keep))
                cost = load + run + UNLOAD_S * len(evicted) + self.penalty(d, m)
                yield cost, keep, PlanChoice(d.step_id, d.label, m, load, run, evicted, tuple(sorted(keep)))

    def start(self, resident: list[str] | set[str]) -> frozenset[str]:
        return frozenset(m for m in resident if m in self.models)

    # ---- planning -----------------------------------------------------------------------
    @abstractmethod
    def plan(self, steps: list[StepDemand], resident: list[str] | set[str], fixed: dict[int, str] | None = None) -> RoutePlan:
        """Assignment of models to ``steps`` (run in this order), starting from ``resident``.

        ``fixed`` pins the model of some steps by index. Raises ``LookupError`` when a step has
        no model that fits the VRAM budget."""

    def decide(self, steps: list[StepDemand], resident: list[str]) -> Decision:
        """Model for ``steps[0]``, with the plan behind it, alternatives and a plain-language reason."""
        best = self.plan(steps, resident)
        first = best.choices[0]
        d = steps[0]
        alts: dict[str, RoutePlan] = {}
        for m in self.eligible(d):
            try:
                alts[m] = best if m == first.model_id else self.plan(steps, resident, {0: m})
            except LookupError:
                continue
        candidates = []
        for m, p in alts.items():
            score = best.total_s / p.total_s if p.total_s > 0 else 1.0
            candidates.append({"model_id": m, "score": round(min(1.0, score), 3), "est_s": round(p.total_s, 1),
                               "switches": p.switches, "own": m == d.preferred})
        candidates.sort(key=lambda c: -c["score"])
        return Decision(first.model_id, self.explain(d, best, alts, set(resident)), best, candidates, d.preferred)

    def explain(self, d: StepDemand, best: RoutePlan, alts: dict[str, RoutePlan], resident: set[str]) -> str:
        first = best.choices[0]
        chosen = first.model_id
        name = self.models[chosen].name
        loaded = chosen in resident
        later = sum(1 for c in best.choices[1:] if c.model_id == chosen)
        if chosen == d.preferred:
            text = f"{d.agent}'s own model" + (", already loaded" if loaded else f"; switching takes ~{first.load_s:.1f}s")
            others = [p for m, p in alts.items() if m != chosen]
            if others and not loaded:
                runner = min(others, key=lambda p: p.total_s)
                gap = runner.total_s - best.total_s
                text += f", which still beats running it on {self.models[runner.choices[0].model_id].name} (~{gap:.1f}s slower overall)"
            return text
        own = self.models.get(d.preferred)
        if own is None:
            return f"{d.agent}'s model isn't installed; {name} is the quickest model that fits"
        slower = first.exec_s - own.exec_s(d)
        own_plan = alts.get(d.preferred)
        if loaded:
            why = "already loaded"
        elif later:
            why = f"loading it now also covers {later} later step{'s' if later != 1 else ''}"
        else:
            why = "lowest estimated time"
        text = f"{name} instead of {d.agent}'s {own.name}: {why}"
        if own_plan is not None:
            fewer = own_plan.switches - best.switches
            saved = own_plan.total_s - best.total_s
            text += (f". About {slower:.1f}s slower to generate, but {fewer} fewer model switch{'es' if fewer != 1 else ''}"
                     f" saves ~{saved:.1f}s overall")
        if self.models[chosen].capability < own.capability:
            text += " (a smaller model: downgrades are allowed in settings)"
        return text


class GreedyRouter(CostRouter):
    """Choose each step's model and resident set by the cheapest cost for that step alone.

    It weighs a step's load time against its generation time, so it avoids a switch when the
    step is short, but it cannot spread one load across later steps that would share it."""

    name = "greedy"
    label = "Greedy"
    description = ("Picks the quickest model for each step on its own, counting load time. "
                   "Agents never get a weaker model.")

    def plan(self, steps: list[StepDemand], resident: list[str] | set[str], fixed: dict[int, str] | None = None) -> RoutePlan:
        fixed = fixed or {}
        held = self.start(resident)
        choices = []
        for i, d in enumerate(steps):
            options = [fixed[i]] if i in fixed else None
            best: tuple[float, frozenset[str], PlanChoice] | None = None
            for cost, keep, choice in self.moves(d, held, options):
                if best is None or cost < best[0] - EPS:
                    best = (cost, keep, choice)
            if best is None:
                raise LookupError(f"No installed model fits the VRAM budget for “{d.label}”")
            held = best[1]
            choices.append(best[2])
        return RoutePlan(choices)


def simulate(models: dict[str, ModelCost], steps: list[StepDemand], assignment: list[str], resident: list[str],
             policy: ResidencyPolicy, budget_gb: float) -> RoutePlan:
    """Expected cost of a fixed assignment under a residency policy (used for the static baseline)."""
    held = [m for m in resident if m in models]
    last_used = {m: float(-len(held) + i) for i, m in enumerate(held)}
    choices = []
    for i, (d, m) in enumerate(zip(steps, assignment, strict=True)):
        mc = models[m]
        evicted: list[str] = []
        load = 0.0
        if m not in held:
            state = ResidencyState(loaded=list(held), vram_of=lambda x: models[x].vram_gb, budget_gb=budget_gb,
                                   last_used=dict(last_used), upcoming=assignment[i + 1:],
                                   reload_s={x: models[x].load_s for x in held})
            for victim, _ in policy.victims(m, state):
                held.remove(victim)
                evicted.append(victim)
            held.append(m)
            load = mc.load_s
        last_used[m] = float(i)
        choices.append(PlanChoice(d.step_id, d.label, m, load, mc.exec_s(d), tuple(evicted), tuple(sorted(held))))
    return RoutePlan(choices)


__all__ = [
    "EPS", "PREFER_OWN_S", "UNLOAD_S", "CostRouter", "Decision", "GreedyRouter", "ModelCost", "PlanChoice",
    "RoutePlan", "StepDemand", "capability_of", "simulate",
]
