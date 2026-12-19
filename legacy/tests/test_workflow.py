import pytest
from orqis_core.orchestration.workflow import PlanError, Workflow, build_steps
from orqis_core.resources.residency_policy import LRUPolicy, ResidencyState, StaticPolicy

AGENTS = ["data", "analysis", "coding", "writing"]


def test_build_steps_normalises_and_validates() -> None:
    raw = [
        {"id": "inspect", "title": "Inspect the CSV file thoroughly", "short": "Inspect the data file now", "agent": "data",
         "instructions": "Read sales.csv", "depends_on": []},
        {"id": "x", "title": "Analyse", "agent": "wizard", "instructions": "Trends", "depends_on": ["inspect", "later", "x"]},
        {"id": "y", "title": "Write", "agent": "writing", "instructions": "Report", "depends_on": [], "checkpoint": True},
    ]
    steps = build_steps(raw, AGENTS, "analysis", max_steps=6)
    assert [s.id for s in steps] == ["s1", "s2", "s3"]
    assert steps[0].short == "Inspect the data file"  # at most 4 words
    assert steps[1].agent == "analysis" and steps[1].depends_on == ["s1"]  # unknown agent, forward + self refs dropped
    assert steps[2].depends_on == ["s2"] and steps[2].checkpoint  # orphan step chained to the previous one


def test_build_steps_limits_and_empty() -> None:
    many = [{"title": f"t{i}", "agent": "data", "instructions": "x"} for i in range(10)]
    assert len(build_steps(many, AGENTS, "data", max_steps=4)) == 4
    with pytest.raises(PlanError):
        build_steps([], AGENTS, "data", 4)


def test_ready_and_sinks() -> None:
    wf = Workflow.new("c", "m", "task")
    wf.steps = build_steps([{"title": "a", "agent": "data", "instructions": "x"},
                            {"title": "b", "agent": "data", "instructions": "x", "depends_on": ["s1"]}], AGENTS, "data", 6)
    assert [s.id for s in wf.ready()] == ["s1"]
    wf.steps[0].status = "done"
    assert [s.id for s in wf.ready()] == ["s2"] and [s.id for s in wf.sinks()] == ["s2"]
    assert Workflow.from_dict(wf.to_dict()).steps[1].depends_on == ["s1"]


def _state(loaded, budget=6.0, last_used=None):
    sizes = {"small": 2.5, "coding": 4.0, "reasoning": 6.0}
    return ResidencyState(loaded=loaded, vram_of=sizes.__getitem__, budget_gb=budget, last_used=last_used or {})


def test_lru_evicts_oldest_until_it_fits() -> None:
    # reasoning needs 6 of 7 GB: both must go (6 + 4 > 7 and 6 + 2.5 > 7), oldest first
    state = _state(["small", "coding"], budget=7.0, last_used={"small": 10, "coding": 20})
    assert [v for v, _ in LRUPolicy().victims("reasoning", state)] == ["small", "coding"]
    # coding needs 4 of 7 GB: unloading the older model is enough
    state = _state(["small", "reasoning"], budget=7.0, last_used={"small": 30, "reasoning": 20})
    assert LRUPolicy().victims("coding", state) == [("reasoning", "least recently used")]


def test_no_eviction_when_it_fits() -> None:
    assert LRUPolicy().victims("small", _state(["coding"], budget=7.0)) == []


def test_static_keeps_one_model() -> None:
    assert [v for v, _ in StaticPolicy().victims("small", _state(["coding"], budget=20))] == ["coding"]


def test_checkpoints_only_for_agents_that_write() -> None:
    raw = [{"title": "Inspect", "agent": "data", "instructions": "x", "checkpoint": True},
           {"title": "Write", "agent": "writing", "instructions": "x", "checkpoint": True}]
    steps = build_steps(raw, AGENTS, "data", 6, writers={"writing", "coding"})
    assert [s.checkpoint for s in steps] == [False, True]


def test_step_number_prefixes_are_dropped() -> None:
    steps = build_steps([{"title": "Step 1: Inspect data", "short": "Step 1 - Inspect", "agent": "data"},
                         {"title": "step 2) Write report", "agent": "writing"}], {"data", "writing"}, "data", 6)
    assert [s.title for s in steps] == ["Inspect data", "Write report"]
    assert steps[0].short == "Inspect" and steps[1].short == "Write report"
