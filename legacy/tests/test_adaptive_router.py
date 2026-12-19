import itertools
import random

import pytest
from orqis_core.orchestration.scheduler import run_order
from orqis_core.orchestration.workflow import Workflow, WorkflowStep
from orqis_core.resources.residency_policy import LRUPolicy, ResidencyState, StaticPolicy, WorkflowAwarePolicy
from orqis_core.routing.adaptive_router import (
    PREFER_OWN_S,
    AdaptivePlanner,
    ModelCost,
    StepDemand,
    capability_of,
    simulate,
)
from orqis_core.routing.stats import RoutingStats

# Measured on the RTX 5070 Laptop (Ollama 0.40.19): VRAM includes the 0.35 GB compute margin,
# prefill rates are from real workflow prompts.
COSTS = {
    "small": ModelCost("small", "Qwen3 1.7B", 2.64, 2.6, 150.0, 6000.0, 1.7, 8192),
    "coding": ModelCost("coding", "Qwen3 4B", 4.05, 2.6, 91.0, 4500.0, 4.0, 16384),
    "reasoning": ModelCost("reasoning", "Qwen3 8B", 6.02, 2.9, 61.0, 2600.0, 8.0, 16384),
}
BUDGET = 6.4  # one model at a time


def step(i: int, agent: str, model: str, prompt: float = 2000, completion: float = 400) -> StepDemand:
    return StepDemand(f"s{i}", f"Step {i}", agent, model, prompt, completion)


SALES = [step(1, "Data Agent", "coding"), step(2, "Analysis Agent", "reasoning"),
         step(3, "Coding Agent", "coding"), step(4, "Writing Agent", "coding")]


def test_capability_from_size_label() -> None:
    assert capability_of("8B") == 8.0
    assert capability_of("1.7B") == 1.7
    assert capability_of("600M") == 0.6
    assert capability_of(None, int(2.4e9)) == pytest.approx(4.0)


def test_never_downgrades_by_default() -> None:
    p = AdaptivePlanner(COSTS, BUDGET)
    assert p.eligible(step(1, "A", "reasoning")) == ["reasoning"]
    assert p.eligible(step(1, "A", "coding")) == ["coding", "reasoning"]
    assert p.eligible(step(1, "A", "small")) == ["coding", "reasoning", "small"]
    assert AdaptivePlanner(COSTS, BUDGET, allow_downgrade=True).eligible(step(1, "A", "reasoning")) == ["coding", "reasoning", "small"]


def test_avoids_ping_pong_switches() -> None:
    """Static routing goes 8B → 4B → 8B → 4B; adaptive runs the data step on the loaded 8B and switches once."""
    planner = AdaptivePlanner(COSTS, BUDGET)
    plan = planner.plan(SALES, ["reasoning"])
    assert plan.models() == ["reasoning", "reasoning", "coding", "coding"]
    assert plan.switches == 1
    static = simulate(COSTS, SALES, [d.preferred for d in SALES], ["reasoning"], LRUPolicy(), BUDGET)
    assert static.switches == 3
    assert plan.total_s < static.total_s - 2.0


def test_long_steps_are_worth_a_switch() -> None:
    """When a step generates a lot, the faster 4B pays for its load time."""
    steps = [step(1, "Data Agent", "coding", completion=3000)]
    assert AdaptivePlanner(COSTS, BUDGET).plan(steps, ["reasoning"]).models() == ["coding"]
    short = [step(1, "Data Agent", "coding", completion=100)]
    assert AdaptivePlanner(COSTS, BUDGET).plan(short, ["reasoning"]).models() == ["reasoning"]


def test_greedy_considers_load_cost_but_cannot_amortize_it_across_steps() -> None:
    planner = AdaptivePlanner(COSTS, BUDGET)
    steps = [step(1, "Coding", "coding"), step(2, "Writing", "coding")]
    resident = ["reasoning"]

    greedy = planner.plan_greedy(steps, resident)
    lookahead = planner.plan(steps, resident)

    assert greedy.models() == ["reasoning", "reasoning"]
    assert greedy.switches == 0
    assert lookahead.models() == ["coding", "coding"]
    assert lookahead.switches == 1 and lookahead.total_s < greedy.total_s
    assert planner.plan_greedy([step(1, "Coding", "coding", completion=3000)], resident).models() == ["coding"]


def _brute_force(steps: list[StepDemand], resident: list[str], planner: AdaptivePlanner) -> float:
    best = float("inf")
    for combo in itertools.product(*[planner.eligible(d) for d in steps]):
        plan = simulate(COSTS, steps, list(combo), resident, StaticPolicy(), BUDGET)
        penalty = sum(PREFER_OWN_S for d, m in zip(steps, combo, strict=True) if m != d.preferred)
        best = min(best, plan.total_s + penalty)
    return best


def test_dp_matches_brute_force_on_random_plans() -> None:
    rng = random.Random(7)
    planner = AdaptivePlanner(COSTS, BUDGET)
    for _ in range(200):
        n = rng.randint(1, 6)
        steps = [step(i, f"A{i}", rng.choice(list(COSTS)), rng.uniform(200, 6000), rng.uniform(20, 2500)) for i in range(n)]
        resident = rng.choice([[], ["small"], ["coding"], ["reasoning"]])
        plan = planner.plan(steps, resident)
        penalty = sum(PREFER_OWN_S for d, c in zip(steps, plan.choices, strict=True) if c.model_id != d.preferred)
        assert plan.total_s + penalty == pytest.approx(_brute_force(steps, resident, planner), abs=1e-6)


def test_bigger_budget_keeps_models_resident() -> None:
    planner = AdaptivePlanner(COSTS, 12.0)
    plan = planner.plan(SALES, ["reasoning"], fixed={0: "coding", 2: "coding", 3: "coding"})
    # 4B and 8B fit together, so after one load nothing is ever unloaded.
    assert plan.switches == 1 and all(not c.evicted for c in plan.choices)


def test_downgrade_only_when_allowed_and_worth_it() -> None:
    steps = [step(1, "Analysis Agent", "reasoning", completion=50)]
    assert AdaptivePlanner(COSTS, BUDGET, allow_downgrade=True).plan(steps, ["coding"]).models() == ["reasoning"]  # 30 s penalty
    cheap = AdaptivePlanner(COSTS, BUDGET, allow_downgrade=True, downgrade_penalty_s=0.0)
    assert cheap.plan(steps, ["coding"]).models() == ["coding"]


def test_decision_explains_and_ranks_candidates() -> None:
    d = AdaptivePlanner(COSTS, BUDGET).decide(SALES, ["reasoning"])
    assert d.model_id == "reasoning" and d.preferred == "coding"
    assert "Qwen3 8B instead of Data Agent's Qwen3 4B" in d.reason and "already loaded" in d.reason
    assert "fewer model switches" in d.reason
    assert [c["model_id"] for c in d.candidates] == ["reasoning", "coding"]
    assert d.candidates[0]["score"] == 1.0 > d.candidates[1]["score"]
    assert d.candidates[1]["own"] is True and d.candidates[1]["switches"] == 3


def test_decision_for_own_model_says_why_the_switch_pays() -> None:
    d = AdaptivePlanner(COSTS, BUDGET).decide([step(1, "Data Agent", "coding", completion=3000)], ["reasoning"])
    assert d.model_id == "coding"
    assert d.reason.startswith("Data Agent's own model; switching takes ~2.6s") and "Qwen3 8B" in d.reason


def test_agent_model_not_installed() -> None:
    costs = {k: v for k, v in COSTS.items() if k != "coding"}
    d = AdaptivePlanner(costs, BUDGET).decide([step(1, "Data Agent", "coding")], ["reasoning"])
    assert d.model_id == "small" and "isn't installed" in d.reason and "quickest" in d.reason


def test_model_too_big_for_budget_is_never_chosen() -> None:
    planner = AdaptivePlanner(COSTS, 5.0)
    assert planner.eligible(step(1, "A", "coding")) == ["coding"]
    with pytest.raises(LookupError):
        planner.plan([step(1, "A", "reasoning")], [])


# ---- residency policies --------------------------------------------------------------------------
def _state(loaded, upcoming, budget=8.0, reload=None, last=None):
    vram = {"a": 3.0, "b": 3.0, "c": 3.0, "d": 3.0}
    return ResidencyState(loaded=loaded, vram_of=vram.__getitem__, budget_gb=budget, last_used=last or {},
                          upcoming=upcoming, reload_s=reload or {})


def test_workflow_policy_evicts_model_not_needed_again() -> None:
    victims = WorkflowAwarePolicy().victims("c", _state(["a", "b"], ["c", "a", "c"], last={"a": 1, "b": 2}))
    assert victims == [("b", "not needed again in this workflow")]
    # LRU would have thrown out "a", which the plan needs next.
    assert LRUPolicy().victims("c", _state(["a", "b"], ["c", "a", "c"], last={"a": 1, "b": 2}))[0][0] == "a"


def test_workflow_policy_evicts_furthest_next_use() -> None:
    victims = WorkflowAwarePolicy().victims("c", _state(["a", "b"], ["a", "c", "b"]))
    assert victims[0][0] == "b" and "3 steps from now" in victims[0][1]


def test_workflow_policy_ties_go_to_cheapest_reload() -> None:
    victims = WorkflowAwarePolicy().victims("c", _state(["a", "b"], [], reload={"a": 5.0, "b": 1.0}))
    assert victims[0][0] == "b"


def test_workflow_policy_beats_lru_in_simulation() -> None:
    costs = {k: ModelCost(k, k.upper(), 3.0, 3.0, 100.0, 4000.0, 4.0, 8192) for k in "abc"}
    steps = [step(i, "X", m) for i, m in enumerate("abcabc")]
    lru = simulate(costs, steps, [s.preferred for s in steps], [], LRUPolicy(), 6.5)
    belady = simulate(costs, steps, [s.preferred for s in steps], [], WorkflowAwarePolicy(), 6.5)
    assert belady.switches < lru.switches


# ---- learned statistics --------------------------------------------------------------------------
def test_stats_learn_with_moving_average(tmp_path) -> None:
    s = RoutingStats(tmp_path / "r.json")
    s.observe_generation("coding", 2000, 400, 0.5, 4.0)
    s.observe_generation("coding", 2000, 400, 0.5, 8.0)
    assert s.models["coding"]["gen_tps"] == pytest.approx(0.7 * 100 + 0.3 * 50)
    assert s.models["coding"]["prefill_tps"] == 4000
    s.observe_generation("coding", 10, 3, 0.1, 0.1)  # too small to say anything about speed
    assert s.models["coding"]["gen_n"] == 2
    s.observe_load("coding", 2.6)
    s.observe_step("data", 1500, 300)
    again = RoutingStats(tmp_path / "r.json")
    assert again.models["coding"]["load_s"] == 2.6 and again.demand("data") == (1500.0, 300.0)
    assert again.demand("unknown") == (2000.0, 400.0)
    again.reset()
    assert RoutingStats(tmp_path / "r.json").models == {}


# ---- scheduling ----------------------------------------------------------------------------------
def _wf(*steps: tuple[str, str, list[str]]) -> Workflow:
    wf = Workflow.new("c", "m", "task")
    wf.steps = [WorkflowStep(id=i, title=i, short=i, agent=a, instructions="", depends_on=deps) for i, a, deps in steps]
    return wf


def test_run_order_prefers_the_loaded_model_among_ready_steps() -> None:
    wf = _wf(("s1", "data", []), ("s2", "analysis", []), ("s3", "writing", ["s1", "s2"]))
    model = {"data": "coding", "analysis": "reasoning", "writing": "coding"}
    assert [s.id for s in run_order(wf)] == ["s1", "s2", "s3"]
    # With the 8B loaded, run the analysis first; then data and writing share the 4B: one switch instead of two.
    assert [s.id for s in run_order(wf, lambda s: model[s.agent], "reasoning")] == ["s2", "s1", "s3"]


def test_run_order_with_a_step_about_to_run() -> None:
    wf = _wf(("s1", "data", []), ("s2", "writing", ["s1"]), ("s3", "analysis", ["s2"]))
    wf.steps[0].status = "loading"
    assert [s.id for s in run_order(wf)] == []  # nothing is ready while s1 is still running
    assert [s.id for s in run_order(wf, first=wf.steps[0])] == ["s1", "s2", "s3"]


def test_workflow_policy_without_a_plan_falls_back_to_lru() -> None:
    state = _state(["a", "b"], [], last={"a": 2, "b": 1})
    state.plan_known = False
    assert WorkflowAwarePolicy().victims("c", state) == [("b", "least recently used (no plan to look ahead in yet)")]
