import asyncio

import pytest
from orqis_core.chat import Attachment, ChatBusy, ChatRequest, ChatService
from orqis_core.config import HardwareConfig
from orqis_core.events import EventBus
from orqis_core.history.store import ConversationStore
from orqis_core.models.registry import ModelRegistry, ModelsConfig, ModelSpec, RuntimeConfig
from orqis_core.resources.memory_manager import ModelManager
from orqis_core.resources.profiler import ProfileStore

from tests.conftest import QWEN_META, FakeProvider, write_gguf


@pytest.fixture
def setup(tmp_path):
    d = tmp_path / "models"
    d.mkdir()
    for f in ("s.gguf", "c.gguf", "r.gguf"):
        write_gguf(d / f, QWEN_META)
    cfg = ModelsConfig(models=[ModelSpec(id="small", name="S", file="s.gguf"), ModelSpec(id="coding", name="C", file="c.gguf"),
                               ModelSpec(id="reasoning", name="R", file="r.gguf")])
    bus = EventBus()
    reg = ModelRegistry(cfg, d, bus, overrides_path=tmp_path / "o.json")
    profiles = ProfileStore(tmp_path / "p.json")
    for mid, gb in (("small", 2.0), ("coding", 3.0), ("reasoning", 5.0)):
        profiles.put(mid, {"vram_gb": gb, "ctx": reg.get(mid).ctx})
    provider = FakeProvider()
    mgr = ModelManager(reg, provider, RuntimeConfig(), HardwareConfig(vram_budget_gb=6.0), profiles)
    store = ConversationStore(tmp_path / "db.sqlite")
    return ChatService(mgr, store, bus), bus, provider, store


async def _finish(svc: ChatService) -> None:
    while svc.active:
        await asyncio.sleep(0.01)


async def test_chat_streams_and_persists(setup) -> None:
    svc, bus, provider, store = setup
    q = bus.subscribe()
    info = await svc.start(ChatRequest(text="hi there"))
    await _finish(svc)
    assert info["model_id"] == "small"
    msgs = store.messages(info["conversation_id"])
    assert msgs[1]["content"] == "Hello world" and msgs[1]["status"] == "complete"
    assert msgs[1]["stats"]["tok_s"] == 50.0
    types = [q.get_nowait().type for _ in range(q.qsize())]
    assert types[0] == "chat.started" and "chat.delta" in types and types[-1] == "chat.done"
    assert provider.last_messages[0]["role"] == "system" and provider.last_messages[-1]["content"] == "hi there"


async def test_follow_up_includes_history_and_attachments(setup) -> None:
    svc, _, provider, _ = setup
    first = await svc.start(ChatRequest(text="hi", attachments=[Attachment("notes.txt", "secret plan")]))
    await _finish(svc)
    await svc.start(ChatRequest(text="and again", conversation_id=first["conversation_id"]))
    await _finish(svc)
    roles = [m["role"] for m in provider.last_messages]
    assert roles == ["system", "user", "assistant", "user"]
    assert "secret plan" in provider.last_messages[1]["content"]


async def test_thinking_is_stored_separately(setup) -> None:
    svc, _, provider, store = setup
    info = await svc.start(ChatRequest(text="hi", thinking=True))
    await _finish(svc)
    reply = store.messages(info["conversation_id"])[1]
    assert reply["reasoning"] == "Let me think." and reply["content"] == "Hello world"
    assert provider.last_params.thinking is True


async def test_switch_unloads_to_fit_budget(setup) -> None:
    svc, bus, provider, _ = setup
    await svc.manager.load("coding")  # 3 GB of a 6 GB budget
    q = bus.subscribe()
    await svc.start(ChatRequest(text="Explain the trade-offs of caching", model="auto"))
    await _finish(svc)
    status = next(e for e in [q.get_nowait() for _ in range(q.qsize())] if e.type == "chat.status")
    assert status.data["evicted"] == ["coding"] and set(provider.loaded) == {"reasoning"}


async def test_cancel_keeps_partial_reply(setup) -> None:
    svc, _, provider, store = setup
    provider.delay, provider.words = 0.05, tuple(f"w{i} " for i in range(40))
    info = await svc.start(ChatRequest(text="hi"))
    await asyncio.sleep(0.3)
    assert await svc.cancel(info["message_id"])
    reply = store.messages(info["conversation_id"])[1]
    assert reply["status"] == "cancelled" and reply["content"].startswith("w0") and svc.active is None


async def test_one_reply_at_a_time(setup) -> None:
    svc, _, provider, _ = setup
    provider.delay = 0.05
    await svc.start(ChatRequest(text="hi"))
    with pytest.raises(ChatBusy):
        await svc.start(ChatRequest(text="again"))
    await svc.cancel()


async def test_load_failure_marks_message_as_error(setup) -> None:
    svc, _, provider, store = setup
    provider.fail_load = True
    info = await svc.start(ChatRequest(text="hi"))
    await _finish(svc)
    reply = store.messages(info["conversation_id"])[1]
    assert reply["status"] == "error" and reply["error"] == "boom"
