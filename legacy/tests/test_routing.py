import pytest
from orqis_core import plugins
from orqis_core.orchestration.scheduler import run_order
from orqis_core.orchestration.workflow import Workflow, WorkflowStep
from orqis_core.resources import residency_policy
from orqis_core.resources.residency_policy import LRUPolicy, ResidencyState, StaticPolicy, make_policy
from orqis_core.routing import registry
from orqis_core.routing.cost_model import CostRouter, GreedyRouter, ModelCost, StepDemand, capability_of, simulate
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
    r = GreedyRouter(COSTS, BUDGET)
    assert r.eligible(step(1, "A", "reasoning")) == ["reasoning"]
    assert r.eligible(step(1, "A", "coding")) == ["coding", "reasoning"]
    assert r.eligible(step(1, "A", "small")) == ["coding", "reasoning", "small"]
    assert GreedyRouter(COSTS, BUDGET, allow_downgrade=True).eligible(step(1, "A", "reasoning")) == ["coding", "reasoning", "small"]


def test_static_routing_pays_for_every_switch() -> None:
    static = simulate(COSTS, SALES, [d.preferred for d in SALES], ["reasoning"], LRUPolicy(), BUDGET)
    assert static.models() == ["coding", "reasoning", "coding", "coding"]
    assert static.switches == 3


def test_greedy_weighs_load_time_against_generation_time() -> None:
    r = GreedyRouter(COSTS, BUDGET)
    assert r.plan([step(1, "Data Agent", "coding", completion=3000)], ["reasoning"]).models() == ["coding"]
    assert r.plan([step(1, "Data Agent", "coding", completion=100)], ["reasoning"]).models() == ["reasoning"]


def test_greedy_decides_one_step_at_a_time() -> None:
    r = GreedyRouter(COSTS, BUDGET)
    plan = r.plan([step(1, "Coding", "coding"), step(2, "Writing", "coding")], ["reasoning"])
    assert plan.models() == ["reasoning", "reasoning"] and plan.switches == 0


def test_greedy_respects_fixed_choices() -> None:
    plan = GreedyRouter(COSTS, 12.0).plan(SALES, ["reasoning"], fixed={0: "coding", 2: "coding", 3: "coding"})
    # 4B and 8B fit together, so after one load nothing is ever unloaded.
    assert plan.switches == 1 and all(not c.evicted for c in plan.choices)


def test_downgrade_only_when_allowed_and_worth_it() -> None:
    steps = [step(1, "Analysis Agent", "reasoning", completion=50)]
    assert GreedyRouter(COSTS, BUDGET, allow_downgrade=True).plan(steps, ["coding"]).models() == ["reasoning"]  # 30 s penalty
    cheap = GreedyRouter(COSTS, BUDGET, allow_downgrade=True, downgrade_penalty_s=0.0)
    assert cheap.plan(steps, ["coding"]).models() == ["coding"]


def test_decision_explains_and_ranks_candidates() -> None:
    d = GreedyRouter(COSTS, BUDGET).decide([step(1, "Data Agent", "coding")], ["reasoning"])
    assert d.model_id == "reasoning" and d.preferred == "coding"
    assert "Qwen3 8B instead of Data Agent's Qwen3 4B" in d.reason and "already loaded" in d.reason
    assert [c["model_id"] for c in d.candidates] == ["reasoning", "coding"]
    assert d.candidates[0]["score"] == 1.0 > d.candidates[1]["score"]
    assert d.candidates[1]["own"] is True


def test_decision_for_own_model_says_why_the_switch_pays() -> None:
    d = GreedyRouter(COSTS, BUDGET).decide([step(1, "Data Agent", "coding", completion=3000)], ["reasoning"])
    assert d.model_id == "coding"
    assert d.reason.startswith("Data Agent's own model; switching takes ~2.6s") and "Qwen3 8B" in d.reason


def test_agent_model_not_installed() -> None:
    costs = {k: v for k, v in COSTS.items() if k != "coding"}
    d = GreedyRouter(costs, BUDGET).decide([step(1, "Data Agent", "coding")], ["reasoning"])
    assert d.model_id == "small" and "isn't installed" in d.reason and "quickest" in d.reason


def test_model_too_big_for_budget_is_never_chosen() -> None:
    r = GreedyRouter(COSTS, 5.0)
    assert r.eligible(step(1, "A", "coding")) == ["coding"]
    with pytest.raises(LookupError):
        r.plan([step(1, "A", "reasoning")], [])


# ---- residency policies --------------------------------------------------------------------------
def _state(loaded, upcoming, budget=8.0, reload=None, last=None):
    vram = {"a": 3.0, "b": 3.0, "c": 3.0, "d": 3.0}
    return ResidencyState(loaded=loaded, vram_of=vram.__getitem__, budget_gb=budget, last_used=last or {},
                          upcoming=upcoming, reload_s=reload or {})


def test_lru_evicts_least_recently_used() -> None:
    victims = LRUPolicy().victims("c", _state(["a", "b"], ["c", "a", "c"], last={"a": 1, "b": 2}))
    assert victims == [("a", "least recently used")]


def test_nothing_is_evicted_when_it_fits() -> None:
    assert LRUPolicy().victims("c", _state(["a"], [])) == []


def test_static_policy_keeps_one_model() -> None:
    assert [v for v, _ in StaticPolicy().victims("c", _state(["a", "b"], [], budget=100.0))] == ["a", "b"]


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


# ---- plugins -------------------------------------------------------------------------------------
class _LookaheadRouter(GreedyRouter):
    label = "Test lookahead"
    lookahead = True


class _NewestFirst(residency_policy.ResidencyPolicy):
    def order(self, need, candidates, state):
        return [(m, "newest first") for m in sorted(candidates, key=lambda m: -state.last_used.get(m, 0.0))]


@pytest.fixture
def fake_plugins(monkeypatch):
    found = {plugins.ROUTERS_GROUP: {"lookahead-test": _LookaheadRouter, "greedy": _LookaheadRouter, "broken": object},
             plugins.POLICIES_GROUP: {"newest": _NewestFirst, "lru": _NewestFirst}}
    monkeypatch.setattr(registry, "discover", lambda group: found[group])
    monkeypatch.setattr(residency_policy, "discover", lambda group: found[group])


def test_builtins_without_plugins(monkeypatch) -> None:
    monkeypatch.setattr(registry, "discover", lambda group: {})
    monkeypatch.setattr(residency_policy, "discover", lambda group: {})
    assert registry.names() == ["static", "greedy"]
    assert sorted(residency_policy.available()) == ["lru", "static"]


def test_plugins_add_routers_and_policies(fake_plugins) -> None:
    assert registry.names() == ["static", "greedy", "lookahead-test"]
    assert registry.get("greedy") is GreedyRouter  # built-ins cannot be replaced
    assert registry.get("lookahead-test") is _LookaheadRouter
    assert {"id": "lookahead-test", "label": "Test lookahead", "description": GreedyRouter.description} in registry.describe()
    assert make_policy("lru").__class__ is LRUPolicy
    p = make_policy("newest")
    assert isinstance(p, _NewestFirst) and p.name == "newest"
    assert p.victims("c", _state(["a", "b"], [], last={"a": 1, "b": 2}))[0][0] == "b"


def test_missing_plugins_fall_back(monkeypatch) -> None:
    monkeypatch.setattr(registry, "discover", lambda group: {})
    monkeypatch.setattr(residency_policy, "discover", lambda group: {})
    assert registry.resolve("adaptive") == "greedy" and registry.get("adaptive") is GreedyRouter
    assert registry.get("static") is None and registry.resolve("static") == "static"
    p = make_policy("workflow")
    assert isinstance(p, LRUPolicy) and p.name == "lru"


def test_cost_router_needs_a_plan() -> None:
    with pytest.raises(TypeError):
        CostRouter(COSTS, BUDGET)  # type: ignore[abstract]
