import asyncio
import json

import pytest
from orqis_core.agents.base_agent import AgentStore
from orqis_core.chat import ChatBusy, ChatRequest, ChatService
from orqis_core.config import HardwareConfig
from orqis_core.events import EventBus
from orqis_core.history.store import ConversationStore
from orqis_core.inference.base_provider import ChatChunk
from orqis_core.models.registry import ModelRegistry, ModelsConfig, ModelSpec, RuntimeConfig
from orqis_core.orchestration.orchestrator import OrchestrationConfig, Orchestrator, OrchestratorBusy
from orqis_core.resources.memory_manager import ModelManager
from orqis_core.resources.profiler import ProfileStore
from orqis_core.resources.residency_policy import make_policy
from orqis_core.tools.registry import ToolRunner

from tests.conftest import QWEN_META, FakeProvider, write_gguf

PLAN = {"title": "Sales review", "steps": [
    {"id": "a", "title": "Inspect sales.csv", "short": "Inspect data", "agent": "data", "instructions": "Profile sales.csv",
     "depends_on": [], "checkpoint": False},
    {"id": "b", "title": "Write the summary", "short": "Write summary", "agent": "writing", "instructions": "Summarise",
     "depends_on": ["a"], "checkpoint": True},
]}


def plan_chunks(plan=PLAN):
    return [ChatChunk(content=json.dumps(plan))]


@pytest.fixture
def env(tmp_path):
    d = tmp_path / "models"
    d.mkdir()
    for f, label in (("s.gguf", "1.7B"), ("c.gguf", "4B"), ("r.gguf", "8B")):
        write_gguf(d / f, {**QWEN_META, "general.size_label": label})
    cfg = ModelsConfig(models=[ModelSpec(id="small", name="Small", file="s.gguf"), ModelSpec(id="coding", name="Coding", file="c.gguf"),
                               ModelSpec(id="reasoning", name="Reasoning", file="r.gguf")])
    bus = EventBus()
    reg = ModelRegistry(cfg, d, bus, overrides_path=tmp_path / "o.json")
    profiles = ProfileStore(tmp_path / "p.json")
    for mid, gb in (("small", 2.5), ("coding", 4.0), ("reasoning", 6.0)):
        profiles.put(mid, {"vram_gb": gb, "ctx": reg.get(mid).ctx})
    provider = FakeProvider()
    mgr = ModelManager(reg, provider, RuntimeConfig(), HardwareConfig(vram_budget_gb=6.4), profiles)
    work = tmp_path / "work"
    work.mkdir()
    (work / "sales.csv").write_text("region,revenue\nNorth,100\nSouth,80\n", encoding="utf-8")
    tools = ToolRunner(tmp_path / "data" / "tools.json", tmp_path / "data", bus)
    tools.settings.roots = [{"path": str(work), "mode": "readwrite"}]
    store = ConversationStore(tmp_path / "db.sqlite")
    agents = AgentStore(tmp_path / "data" / "agents.json")
    orch = Orchestrator(mgr, tools, agents, store, bus, OrchestrationConfig(residency_policy="lru"))
    return orch, provider, store, bus, work


async def _until(pred, timeout=5.0):
    t0 = asyncio.get_running_loop().time()
    while not pred():
        if asyncio.get_running_loop().time() - t0 > timeout:
            raise AssertionError("timed out")
        await asyncio.sleep(0.01)


def _events(q):
    return [q.get_nowait() for _ in range(q.qsize())]


async def test_full_run_with_checkpoint_and_tools(env) -> None:
    orch, provider, store, bus, _work = env
    provider.script = [
        plan_chunks(),
        [ChatChunk(tool_calls=[{"id": "t1", "name": "inspect_table", "arguments": {"path": "sales.csv"}}])],
        [ChatChunk(content="2 rows; revenue total 180.")],
        [ChatChunk(content="Revenue is 180, led by North.")],
    ]
    q = bus.subscribe()
    info = await orch.start("Review my sales data and summarise it")
    run_id = info["run_id"]
    await _until(lambda: orch.get(run_id).status == "awaiting")
    wf = orch.get(run_id)
    assert wf.title == "Sales review" and [s.status for s in wf.steps] == ["done", "awaiting"]
    assert wf.steps[0].tool_calls[0]["status"] == "ok" and wf.steps[0].output == "2 rows; revenue total 180."
    assert orch.resolve_checkpoint(run_id, "s2", approve=True)
    await _until(lambda: orch.active is None)
    wf = orch.get(run_id)
    assert wf.status == "done" and wf.final == "Revenue is 180, led by North."
    # the writing step saw the data step's result
    writer_prompt = provider.calls_seen[-1][-1]["content"]
    assert "2 rows; revenue total 180." in writer_prompt
    reply = store.messages(info["conversation_id"])[1]
    assert reply["content"] == wf.final and reply["status"] == "complete"
    assert store.run(run_id)["status"] == "done"
    events = _events(q)
    types = [e.type for e in events]
    for t in ("run.created", "run.planned", "route.decided", "step.status", "step.tool", "step.delta", "run.done"):
        assert t in types, t
    assert types[-1] == "run.done"


async def test_lru_evictions_are_reported(env) -> None:
    orch, provider, _, bus, _ = env
    orch.agents.update("data", model="small")
    orch.agents.update("writing", model="coding")
    provider.script = [plan_chunks({**PLAN, "steps": [{**PLAN["steps"][0]}, {**PLAN["steps"][1], "checkpoint": False}]}),
                       [ChatChunk(content="profiled")], [ChatChunk(content="summary")]]
    q = bus.subscribe()
    info = await orch.start("task")
    await _until(lambda: orch.active is None)
    routes = [e.data for e in _events(q) if e.type == "route.decided"]
    assert [r["model_id"] for r in routes] == ["reasoning", "small", "coding"]
    assert routes[1]["evicted"] == [{"model_id": "reasoning", "why": "least recently used"}]
    assert orch.get(info["run_id"]).status == "done"


async def test_reject_checkpoint_stops_run(env) -> None:
    orch, provider, store, _, _ = env
    provider.script = [plan_chunks(), [ChatChunk(content="profiled")]]
    info = await orch.start("task")
    await _until(lambda: orch.get(info["run_id"]).status == "awaiting")
    orch.resolve_checkpoint(info["run_id"], "s2", approve=False)
    await _until(lambda: orch.active is None)
    wf = orch.get(info["run_id"])
    assert wf.status == "stopped" and wf.steps[1].status == "skipped"
    assert store.messages(info["conversation_id"])[1]["status"] == "cancelled"


async def test_stop_and_retry(env) -> None:
    orch, provider, _, _, _ = env
    provider.script = [plan_chunks({**PLAN, "steps": [PLAN["steps"][0], {**PLAN["steps"][1], "checkpoint": False}]})]
    provider.delay, provider.words = 0.05, tuple(f"w{i} " for i in range(60))
    info = await orch.start("task")
    rid = info["run_id"]
    await _until(lambda: orch.get(rid).steps and orch.get(rid).steps[0].status == "running")
    await asyncio.sleep(0.2)
    assert await orch.stop(rid)
    wf = orch.get(rid)
    assert wf.status == "stopped" and wf.steps[0].status == "cancelled"
    provider.delay, provider.words = 0, ("ok",)
    await orch.retry(rid)
    await _until(lambda: orch.active is None)
    assert orch.get(rid).status == "done" and all(s.status == "done" for s in orch.get(rid).steps)


async def test_bad_plan_fails_cleanly(env) -> None:
    orch, provider, store, _, _ = env
    provider.script = [[ChatChunk(content="Sorry, I can't plan that.")]]
    info = await orch.start("task")
    await _until(lambda: orch.active is None)
    wf = orch.get(info["run_id"])
    assert wf.status == "failed" and "valid plan" in wf.error
    assert store.messages(info["conversation_id"])[1]["status"] == "error"


async def test_chat_and_runs_share_the_gpu(env) -> None:
    orch, provider, store, bus, _ = env
    chat = ChatService(orch.manager, store, bus, orch.tools)
    chat.gpu_busy_elsewhere = lambda: orch.active is not None
    orch.gpu_busy_elsewhere = lambda: chat.active is not None
    provider.script = [plan_chunks()]
    provider.delay, provider.words = 0.05, tuple(f"w{i} " for i in range(40))
    info = await orch.start("task")
    with pytest.raises(ChatBusy):
        await chat.start(ChatRequest(text="hi"))
    with pytest.raises(OrchestratorBusy):
        await orch.start("another task")
    await orch.stop(info["run_id"])


async def test_missing_deliverable_gets_a_follow_up(env) -> None:
    orch, provider, _, _, work = env
    plan = {"title": "Report", "steps": [{"id": "a", "title": "Write report", "short": "Write report", "agent": "writing",
                                          "instructions": "Write a short report and save it to report.md", "depends_on": [],
                                          "checkpoint": False}]}
    provider.script = [
        plan_chunks(plan),
        [ChatChunk(content="# Report\nAll good.")],  # describes the report but doesn't save it
        [ChatChunk(tool_calls=[{"id": "w", "name": "write_file", "arguments": {"path": "report.md", "content": "# Report"}}])],
        [ChatChunk(content="Saved report.md")],
    ]
    orch.tools.settings.permissions["fs.write"] = "allow"
    info = await orch.start("Write a report to report.md")
    await _until(lambda: orch.active is None)
    wf = orch.get(info["run_id"])
    assert wf.status == "done" and (work / "report.md").exists()
    assert wf.steps[0].output == "# Report\nAll good." and wf.steps[0].files == ["report.md"]


async def test_last_step_owes_files_named_in_the_request(env) -> None:
    orch, provider, _, _, work = env
    plan = {"title": "Report", "steps": [{"id": "a", "title": "Summarise", "short": "Summarise", "agent": "writing",
                                          "instructions": "Summarise the findings for the user", "depends_on": [],
                                          "checkpoint": False}]}
    provider.script = [
        plan_chunks(plan),
        [ChatChunk(content="Summary text")],
        [ChatChunk(tool_calls=[{"id": "w", "name": "write_file", "arguments": {"path": "final.md", "content": "Summary"}}])],
        [ChatChunk(content="Saved")],
    ]
    orch.tools.settings.permissions["fs.write"] = "allow"
    info = await orch.start("Analyse the data and write the report to final.md")
    await _until(lambda: orch.active is None)
    assert (work / "final.md").exists() and orch.get(info["run_id"]).status == "done"


def test_inputs_are_not_deliverables(env) -> None:
    orch, *_ = env
    assert orch._missing_deliverables("Read sales.csv and save a chart as chart.png") == ["chart.png"]


@pytest.mark.parametrize(("text", "expected"), [
    ("Analyse sales.csv, create a line chart saved as monthly_trend.png and write a report to sales_report.md",
     ["monthly_trend.png", "sales_report.md"]),
    ("Using data.csv in my workspace, plot it", []),
    ("Load notes.txt and summarise it for the user", []),
])
def test_deliverable_detection(env, text, expected) -> None:
    orch, *_ = env
    assert orch._missing_deliverables(text) == expected


async def test_answer_is_saved_when_the_agent_never_writes_the_file(env) -> None:
    orch, provider, _, _, work = env
    plan = {"title": "Report", "steps": [{"id": "a", "title": "Write report", "short": "Write report", "agent": "writing",
                                          "instructions": "Write a short report saved as report.md", "depends_on": [],
                                          "checkpoint": False}]}
    report = "# Report\n\nOnline grew fastest, at 8.7% a month on average."
    provider.script = [plan_chunks(plan), [ChatChunk(content=report)], [ChatChunk(content="Done, report.md is saved.")]]
    orch.tools.settings.permissions["fs.write"] = "allow"
    info = await orch.start("Write a report to report.md")
    await _until(lambda: orch.active is None)
    step = orch.get(info["run_id"]).steps[0]
    assert (work / "report.md").read_text(encoding="utf-8") == report + "\n"
    assert step.files == ["report.md"] and step.warning is None
    assert step.tool_calls[-1]["name"] == "write_file" and step.tool_calls[-1]["status"] == "ok"


async def test_missing_chart_is_a_warning(env) -> None:
    orch, provider, _, _, work = env
    plan = {"title": "Chart", "steps": [{"id": "a", "title": "Chart", "short": "Chart", "agent": "coding",
                                         "instructions": "Create a chart saved as trend.png", "depends_on": [],
                                         "checkpoint": False}]}
    provider.script = [plan_chunks(plan), [ChatChunk(content="Here is how the chart would look, described in words.")],
                       [ChatChunk(content="Done.")]]
    info = await orch.start("Make a chart")
    await _until(lambda: orch.active is None)
    step = orch.get(info["run_id"]).steps[0]
    assert not (work / "trend.png").exists() and step.warning == "trend.png was not created."
    assert "trend.png was not created." in orch.get(info["run_id"]).final


# ---- milestone 6: adaptive routing, workflow-aware residency, preloading, learning ---------------
TWO_STEPS = {**PLAN, "steps": [{**PLAN["steps"][0]}, {**PLAN["steps"][1], "checkpoint": False}]}  # data → writing, both 4B


async def _run(orch, provider, bus, plan, prompt="Summarise sales.csv"):
    provider.script = [plan_chunks(plan), [ChatChunk(content="first")], [ChatChunk(content="second")]]
    q = bus.subscribe()
    info = await orch.start(prompt)
    await _until(lambda: orch.active is None)
    return orch.get(info["run_id"]), [e.data for e in _events(q) if e.type == "route.decided"]


async def test_adaptive_router_keeps_loaded_model_for_short_steps(env) -> None:
    orch, provider, store, bus, _ = env
    orch.config.router = "adaptive"
    for agent in ("data", "writing"):
        orch.stats.observe_step(agent, 400, 40)  # learned: these steps are short
    wf, routes = await _run(orch, provider, bus, TWO_STEPS)
    assert wf.status == "done" and [s.model_id for s in wf.steps] == ["reasoning", "reasoning"]
    assert "load:coding" not in provider.calls
    assert "Qwen" not in routes[1]["reason"] and "instead of Data Agent's Coding" in routes[1]["reason"]
    assert routes[1]["preferred"] == "coding" and routes[1]["candidates"][0]["model_id"] == "reasoning"
    assert routes[1]["plan"]["switches"] == 0
    assert wf.estimate["router"] == "adaptive"
    assert wf.estimate["plan"]["switches"] == 0 and wf.estimate["baseline"]["switches"] == 1
    assert wf.estimate["actual"]["switches"] == 0
    assert [r["step"] for r in orch.get(wf.id).routes] == ["Plan the work", "Inspect data", "Write summary"]
    assert [r["step"] for r in store.run(wf.id)["routes"]] == ["Plan the work", "Inspect data", "Write summary"]  # persisted


async def test_adaptive_router_switches_for_long_steps(env) -> None:
    orch, provider, _, bus, _ = env
    orch.config.router = "adaptive"
    for agent in ("data", "writing"):
        orch.stats.observe_step(agent, 2000, 3000)  # long generations: the faster 4B pays for its load
    wf, routes = await _run(orch, provider, bus, TWO_STEPS)
    assert [s.model_id for s in wf.steps] == ["coding", "coding"]
    assert routes[1]["reason"].startswith("Data Agent's own model; switching takes")
    assert wf.estimate["actual"]["switches"] == 1


async def test_static_router_is_unchanged(env) -> None:
    orch, provider, _, bus, _ = env
    for agent in ("data", "writing"):
        orch.stats.observe_step(agent, 400, 40)
    wf, routes = await _run(orch, provider, bus, TWO_STEPS)
    assert [s.model_id for s in wf.steps] == ["coding", "coding"]
    assert routes[1]["reason"] == "Data Agent's assigned model" and routes[1]["plan"] is None


async def test_preload_hides_the_next_switch(env) -> None:
    orch, provider, _, bus, _ = env
    orch.manager.hardware.vram_budget_gb = 12.0  # 8B and 4B fit together
    plan = {"title": "T", "steps": [
        {"id": "a", "title": "Analyse", "short": "Analyse", "agent": "analysis", "instructions": "Analyse", "depends_on": []},
        {"id": "b", "title": "Write", "short": "Write", "agent": "writing", "instructions": "Summarise", "depends_on": ["a"]},
    ]}
    wf, routes = await _run(orch, provider, bus, plan)
    assert wf.status == "done" and [s.model_id for s in wf.steps] == ["reasoning", "coding"]
    assert routes[2]["preloaded"] is True and routes[2]["switch_s"] is None
    assert provider.calls.count("load:coding") == 1 and "unload:reasoning" not in provider.calls


async def test_preload_skipped_when_it_would_need_an_eviction(env) -> None:
    orch, provider, _, bus, _ = env
    plan = {"title": "T", "steps": [
        {"id": "a", "title": "Analyse", "short": "Analyse", "agent": "analysis", "instructions": "Analyse", "depends_on": []},
        {"id": "b", "title": "Write", "short": "Write", "agent": "writing", "instructions": "Summarise", "depends_on": ["a"]},
    ]}
    _wf, routes = await _run(orch, provider, bus, plan)
    assert routes[2]["preloaded"] is False and routes[2]["evicted"][0]["model_id"] == "reasoning"


THREE_MODELS = {"title": "T", "steps": [
    {"id": "a", "title": "Inspect", "short": "Inspect", "agent": "data", "instructions": "x", "depends_on": []},
    {"id": "b", "title": "Chart", "short": "Chart", "agent": "coding", "instructions": "x", "depends_on": ["a"]},
    {"id": "c", "title": "Analyse", "short": "Analyse", "agent": "analysis", "instructions": "x", "depends_on": ["b"]},
]}


@pytest.mark.parametrize(("policy", "victim", "reasoning_loads"), [("workflow", "small", 1), ("lru", "reasoning", 2)])
async def test_workflow_policy_keeps_the_model_needed_next(env, policy, victim, reasoning_loads) -> None:
    """8B (planner) + 1.7B fit; the 4B step must evict one. LRU drops the 8B, which the last step needs again."""
    orch, provider, _, bus, _ = env
    orch.config.residency_policy, orch.policy, orch.config.preload = policy, make_policy(policy), False
    orch.manager.hardware.vram_budget_gb = 10.5
    orch.agents.update("data", model="small")
    provider.script = [plan_chunks(THREE_MODELS), [ChatChunk(content="1")], [ChatChunk(content="2")], [ChatChunk(content="3")]]
    q = bus.subscribe()
    info = await orch.start("task")
    await _until(lambda: orch.active is None)
    routes = [e.data for e in _events(q) if e.type == "route.decided"]
    assert orch.get(info["run_id"]).status == "done"
    assert routes[2]["evicted"][0]["model_id"] == victim
    assert provider.calls.count("load:reasoning") == reasoning_loads
    if policy == "workflow":
        assert routes[2]["evicted"][0]["why"] == "not needed again in this workflow"


async def test_router_learns_from_runs(env) -> None:
    orch, provider, _, bus, _ = env
    await _run(orch, provider, bus, TWO_STEPS)
    assert orch.stats.agents["data"]["n"] == 1 and orch.stats.agents["writing"]["n"] == 1
    assert orch.stats.agents["data"]["completion_tokens"] == 3  # what the fake model reported
