import asyncio

import pytest
from orqis_core.chat import ChatRequest, ChatService
from orqis_core.config import HardwareConfig
from orqis_core.events import EventBus
from orqis_core.history.store import ConversationStore
from orqis_core.inference.base_provider import ChatChunk
from orqis_core.models.registry import ModelRegistry, ModelsConfig, ModelSpec, RuntimeConfig
from orqis_core.resources.memory_manager import ModelManager
from orqis_core.resources.profiler import ProfileStore
from orqis_core.tools.registry import ToolRunner

from tests.conftest import QWEN_META, FakeProvider, write_gguf


@pytest.fixture
def svc(tmp_path):
    d = tmp_path / "models"
    d.mkdir()
    write_gguf(d / "c.gguf", QWEN_META)
    cfg = ModelsConfig(models=[ModelSpec(id="coding", name="C", file="c.gguf")])
    bus = EventBus()
    reg = ModelRegistry(cfg, d, bus, overrides_path=tmp_path / "o.json")
    provider = FakeProvider()
    mgr = ModelManager(reg, provider, RuntimeConfig(), HardwareConfig(), ProfileStore(tmp_path / "p.json"))
    work = tmp_path / "work"
    work.mkdir()
    (work / "sales.csv").write_text("region,revenue\nNorth,100\nSouth,80\n", encoding="utf-8")
    tools = ToolRunner(tmp_path / "data" / "tools.json", tmp_path / "data", bus)
    tools.settings.roots = [{"path": str(work), "mode": "readwrite"}]
    tools.settings.permissions.update({"fs.read": "allow", "spreadsheet": "allow", "fs.write": "allow"})
    store = ConversationStore(tmp_path / "db.sqlite")
    return ChatService(mgr, store, bus, tools), provider, store, bus, work


async def _finish(s: ChatService) -> None:
    while s.active:
        await asyncio.sleep(0.01)


async def test_tool_loop(svc) -> None:
    service, provider, store, bus, work = svc
    provider.script = [
        [ChatChunk(tool_calls=[{"id": "c1", "name": "inspect_table", "arguments": {"path": "sales.csv"}}])],
        [ChatChunk(tool_calls=[{"id": "c2", "name": "write_file", "arguments": {"path": "summary.md", "content": "Total 180"}}])],
        [ChatChunk(content="Total revenue is 180; I saved summary.md.")],
    ]
    q = bus.subscribe()
    info = await service.start(ChatRequest(text="Summarise sales.csv and save it to a file"))
    await _finish(service)
    assert info["model_id"] == "coding" and info["tools"]
    assert provider.last_params.tools  # schemas were offered
    # the tool result was sent back to the model before its final answer
    tool_msgs = [m for m in provider.calls_seen[1] if m["role"] == "tool"]
    assert tool_msgs[0]["name"] == "inspect_table" and '"rows": 2' in tool_msgs[0]["content"]
    assert (work / "summary.md").read_text(encoding="utf-8") == "Total 180"
    reply = store.messages(info["conversation_id"])[1]
    assert reply["content"] == "Total revenue is 180; I saved summary.md."
    assert [c["name"] for c in reply["tool_calls"]] == ["inspect_table", "write_file"]
    assert all(c["status"] == "ok" for c in reply["tool_calls"])
    assert reply["tool_calls"][1]["files_abs"][0].endswith("summary.md")
    types = [q.get_nowait().type for _ in range(q.qsize())]
    assert types.count("chat.tool") == 4  # start + finish for each call


async def test_tool_steps_are_capped(svc) -> None:
    service, provider, store, _, _ = svc
    service.tools.settings.limits.max_tool_steps = 2
    loop_call = [ChatChunk(tool_calls=[{"id": "x", "name": "list_directory", "arguments": {}}])]
    # two rounds of tools, a third request that is refused, then a forced final answer without tools
    provider.script = [loop_call, loop_call, loop_call, [ChatChunk(content="Here is what I found.")]]
    info = await service.start(ChatRequest(text="list the files"))
    await _finish(service)
    reply = store.messages(info["conversation_id"])[1]
    assert len(reply["tool_calls"]) == 2 and reply["content"].endswith("Here is what I found.")
    assert provider.last_params.tools is None  # the last turn had no tools


async def test_tools_off(svc) -> None:
    service, provider, _, _, _ = svc
    info = await service.start(ChatRequest(text="hello", tools=False))
    await _finish(service)
    assert not info["tools"] and provider.last_params.tools is None


async def test_failed_tool_gets_one_retry_nudge(svc) -> None:
    service, provider, store, _, _ = svc
    bad = [ChatChunk(tool_calls=[{"id": "a", "name": "read_file", "arguments": {"path": "missing.txt"}}])]
    good = [ChatChunk(tool_calls=[{"id": "b", "name": "read_file", "arguments": {"path": "sales.csv"}}])]
    provider.script = [bad, [ChatChunk(content="It failed, sorry.")], good, [ChatChunk(content="North leads.")]]
    info = await service.start(ChatRequest(text="read the sales file"))
    await _finish(service)
    reply = store.messages(info["conversation_id"])[1]
    assert [c["status"] for c in reply["tool_calls"]] == ["error", "ok"]
    assert reply["content"].endswith("North leads.")
    assert any("Your last tool call failed" in m.get("content", "") for m in provider.calls_seen[-1] if m["role"] == "user")
