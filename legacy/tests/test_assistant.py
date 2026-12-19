"""Assistant flows use fake inference and device workers; no microphone or user apps are touched."""

import asyncio
import base64
import json
import time
from array import array

import pytest
from fastapi.testclient import TestClient
from orqis_core.assistant.runtime import ASR_FILES, ASR_FOLDER, ASSETS, LocalRuntime
from orqis_core.assistant.settings import AssistantSettings
from orqis_core.assistant.speech_worker import ASR_MODEL, TTS_RULES, clean_transcript, spoken_text, strip_wake_phrase
from orqis_core.assistant.tools import needs_approval
from orqis_core.chat import ChatBusy
from orqis_core.engine import Engine
from orqis_core.inference.base_provider import ChatChunk
from orqis_core.inference.ollama_provider import OllamaProvider
from orqis_core.models.registry import ModelRegistry, ModelsConfig, ModelSpec
from orqis_core.resources.monitor import ResourceMonitor
from starlette.websockets import WebSocketDisconnect

from apps.api.main import create_app
from tests.conftest import FakeProvider

H = {"X-Orqis-Client": "test"}
ORIGIN = {"origin": "chrome-extension://" + "a" * 32}


def test_speech_upgrade_requires_the_new_model_and_a_validated_runtime(tmp_path):
    runtime = LocalRuntime(tmp_path / "data", tmp_path / "models", lambda *_: None)
    runtime.python.parent.mkdir(parents=True)
    runtime.python.write_bytes(b"python")
    marker = runtime.root / "ready.json"
    marker.write_text(json.dumps({"python": "3.12.10"}))
    assert not runtime.ready()  # An older installation must offer setup again.
    folder = runtime.assets / ASR_FOLDER
    folder.mkdir(parents=True)
    for name in ASR_FILES:
        (folder / name).write_bytes(b"model")
    assert not runtime.ready()  # Downloads alone do not mean the worker was validated.
    marker.write_text(json.dumps({"asr_model": ASR_MODEL, "tts_rules": TTS_RULES}))
    assert not runtime.ready()
    rules = runtime.assets / TTS_RULES
    rules.parent.mkdir()
    rules.write_bytes(b"rules")
    assert runtime.ready()
    rules.write_bytes(b"")
    assert not runtime.ready()
    rules.write_bytes(b"rules")
    (folder / ASR_FILES[0]).write_bytes(b"")
    assert not runtime.ready()
    (folder / ASR_FILES[0]).unlink()
    assert not runtime.ready()
    marker.write_text("invalid json")
    assert not runtime.ready()


async def test_speech_upgrade_resumes_missing_files_and_reuses_other_models(tmp_path, monkeypatch):
    runtime = LocalRuntime(tmp_path / "data", tmp_path / "models", lambda *_: None)
    runtime.python.parent.mkdir(parents=True)
    runtime.python.write_bytes(b"python")
    for _, name in ASSETS.values():
        destination = runtime.assets / name
        destination.parent.mkdir(parents=True, exist_ok=True)
        if name.endswith(".onnx"):
            destination.write_bytes(b"existing")
        else:
            destination.mkdir()
    (runtime.assets / TTS_RULES).write_bytes(b"")
    folder = runtime.assets / ASR_FOLDER
    folder.mkdir()
    (folder / ASR_FILES[0]).write_bytes(b"existing encoder")
    (folder / ASR_FILES[1]).write_bytes(b"")
    downloads, commands = [], []

    async def download(url, destination):
        downloads.append(destination.name)
        destination.write_bytes(b"downloaded")

    async def command(*args, **kwargs):
        commands.append(args)

    def unpack(archive, target):
        assert archive.name == "english-tn.tar.bz2"
        (target / TTS_RULES).write_bytes(b"rules")

    monkeypatch.setattr("orqis_core.assistant.runtime.sys.platform", "win32")
    monkeypatch.setattr(runtime, "download", download)
    monkeypatch.setattr(runtime, "command", command)
    monkeypatch.setattr("orqis_core.assistant.runtime.safe_unpack", unpack)
    await runtime.setup()
    assert downloads == ["english-tn.tar.bz2", *ASR_FILES[1:]]
    assert (folder / ASR_FILES[0]).read_bytes() == b"existing encoder"
    assert any("--check" in args and str(runtime.assets) in args for args in commands)
    assert runtime.ready()


@pytest.mark.parametrize("text,expected", [
    ("220 × 3 = 660", "220 times 3 = 660"),
    ("660 ÷ 4.10 ≈ **160.9756**", "660 divided by 4.10 is approximately 160.9756"),
    ("The result is approximately **160.98**.", "The result is approximately 160.98."),
    ("2 * 3 * 4 = 24", "2 * 3 * 4 = 24"),
    ("**2** * **3** = **6**", "2 * 3 = 6"),
    ("### Total\n- **$1,234.50**, up 15%.", "Total $1,234.50, up 15%."),
    ("The temperature is −4.5 degrees.", "The temperature is minus 4.5 degrees."),
    ("*See* [the answer](https://example.com).", "See the answer."),
    ("```python\nanswer = 220 * 3\n```", "Code is shown in the transcript."),
])
def test_spoken_math_preserves_values_and_names_operators(text, expected):
    assert spoken_text(text) == expected


@pytest.mark.parametrize(
    "text,expected",
    [
        ("or or or or or", ""),
        ("pay pay pay pay or or", ""),
        ("approve", "approve"),
        ("Open the calculator", "Open the calculator"),
    ],
)
def test_repetitive_audio_hallucinations_are_discarded(text, expected):
    assert clean_transcript(text) == expected


@pytest.mark.parametrize("spoken", ["Hey Orquis", "Hey or keys", "Hey orqueis", "Hey or kiss", "Hey Orqis"])
def test_wake_pronunciations_preserve_the_request(spoken):
    assert strip_wake_phrase(f"{spoken}, open Calculator.", "Hey Orquis") == "open Calculator."
    assert strip_wake_phrase(spoken, "Hey Orquis") == ""


@pytest.mark.parametrize("spoken", ["Open Calculator", "Hey Chris", "I said hey Orquis yesterday", "Hey how are you"])
def test_background_speech_cannot_wake_the_assistant(spoken):
    assert strip_wake_phrase(spoken, "Hey Orquis") is None


def test_custom_wake_phrase_and_keyword_confirmed_partial_prefix():
    assert strip_wake_phrase("Hello computer, what time is it?", "Hello computer") == "what time is it?"
    assert strip_wake_phrase("Or kiss, open Calculator", "Hey Orquis", partial=True) == "open Calculator"
    assert strip_wake_phrase("Or kiss, open Calculator", "Hey Orquis") is None


def test_microphone_frames_and_talk_now_cross_the_audio_boundary(engine):
    s = engine.assistant
    commands = []

    async def call(op, args=None, **kwargs):
        commands.append(op)
        return {}

    async def send(item):
        commands.append(item)

    s.speech.call, s.speech.send = call, send
    with TestClient(create_app(engine_factory=lambda: engine)) as client:
        result = client.post("/api/assistant/start", headers=H, json={"voice": True, "test_only": True}).json()
        with client.websocket_connect("/ws/assistant/audio") as ws:
            ws.send_json({"token": result["audio_token"], "input_label": "Test microphone"})
            assert ws.receive_json()["type"] == "ready"
            ws.send_bytes(array("h", [8192, -8192] * 800).tobytes())
            for _ in range(30):
                mic = client.get("/api/assistant/status").json()["microphone"]
                if mic["last_frame_at"]:
                    break
            assert mic["connected"] and mic["label"] == "Test microphone"
            assert mic["level"] == pytest.approx(0.25) and mic["last_sound_at"]
            assert client.post("/api/assistant/listen", headers=H).status_code == 200
            assert ws.receive_json()["type"] == "interrupt"
            assert commands[-2:] == ["reset", {"op": "listen", "seconds": 30}]
            s.pending_approval = {"id": "approval"}
            assert client.post("/api/assistant/listen", headers=H).status_code == 409
            s.pending_approval = None
        assert not s.microphone["connected"] and not engine.history.list()


async def test_talk_now_requires_a_live_unmuted_microphone(engine):
    with pytest.raises(ValueError, match="unmute"):
        await engine.assistant.listen_now()


def test_setup_is_started_on_the_server_event_loop(engine):
    async def fake_setup():
        await asyncio.sleep(0)
        engine.assistant.setup_status = {"state": "done", "stage": "Validated"}

    engine.assistant._setup = fake_setup
    with TestClient(create_app(engine_factory=lambda: engine)) as client:
        response = client.post("/api/assistant/setup", headers=H)
        assert response.status_code == 202
        for _ in range(20):
            status = client.get("/api/assistant/status").json()
            if status["setup"]["state"] == "done":
                break
        assert status["setup"]["state"] == "done"


@pytest.fixture
def engine(hw_config, fake_gpu, models_config, model_dir, tmp_path):
    eng = Engine.create(
        monitor=ResourceMonitor(hw_config, gpu=fake_gpu),
        provider=FakeProvider(),
        directory=model_dir,
        models_config=models_config,
        data=tmp_path / "data",
    )
    eng.assistant.model_id = "small"
    eng.assistant.settings.auto_memory = False
    return eng


async def finish(service):
    await asyncio.wait_for(service._task, 5)


async def test_assistant_conversation_is_saved_and_reopened(engine):
    s = engine.assistant
    ids = await s.turn("Hello")
    await finish(s)
    conv = engine.history.conversation(ids["conversation_id"])
    assert conv["kind"] == "assistant"
    assert engine.history.messages(conv["id"])[-1]["content"] == "Hello world"
    await s.stop()
    await s.start(conversation_id=conv["id"])
    assert s.conversation_id == conv["id"]
    await s.shutdown()


async def test_assistant_reserves_gpu_and_cancels_cleanly(engine):
    s = engine.assistant
    engine.provider.delay = 0.1
    ids = await s.turn("Talk to me")
    assert s.active and engine.chat.gpu_busy_elsewhere() and engine.images.gpu_busy_elsewhere()
    with pytest.raises(ChatBusy):
        await s.turn("Second request")
    await s.interrupt()
    assert not s.active
    assert engine.history.messages(ids["conversation_id"])[-1]["status"] == "cancelled"
    await s.shutdown()


async def test_other_gpu_job_blocks_assistant_without_creating_history(engine):
    engine.assistant.external_busy = lambda: True
    with pytest.raises(ChatBusy):
        await engine.assistant.turn("Open an app")
    assert not engine.history.list()


async def test_memory_requires_user_evidence_and_deletes_with_its_source(engine):
    s = engine.assistant
    s.settings.auto_memory = True
    text = "I prefer Edge and short answers."
    entries = [
        {"key": "preferred_browser", "text": "Prefers Edge", "evidence": "prefer Edge", "confidence": 0.95},
        {"key": "invented", "text": "Prefers Firefox", "evidence": "Firefox", "confidence": 1},
        {"key": "unsafe", "text": "Password is abc123", "evidence": "short answers", "confidence": 1},
    ]
    engine.provider.script = [
        [ChatChunk(content="I'll keep that in mind.")],
        [ChatChunk(content=json.dumps({"preferences": entries}))],
    ]
    ids = await s.turn(text)
    await finish(s)
    memories = engine.history.assistant_memories()
    assert [m["key"] for m in memories] == ["preferred_browser"]
    engine.history.delete(ids["conversation_id"])
    assert not engine.history.assistant_memories()
    await s.shutdown()


async def test_forgetting_does_not_scan_old_conversation_again(engine):
    s = engine.assistant
    ids = await s.turn("I prefer Edge")
    await finish(s)
    source = engine.history.messages(ids["conversation_id"])[0]["id"]
    engine.history.remember("browser", "Edge", source)
    engine.history.forget("browser")
    await s.turn("Hello")
    await finish(s)
    assert not engine.history.assistant_memories()
    await s.shutdown()


@pytest.mark.parametrize(
    "name,args,element,expected",
    [
        ("desktop_launch", {"app": "calculator"}, None, False),
        ("desktop_launch", {"app": "powershell.exe"}, None, True),
        ("desktop_launch", {"app": "chrome", "url": "https://www.facebook.com"}, None, False),
        ("run_python", {}, None, True),
        ("run_command", {}, None, True),
        ("browser_action", {"action": "click"}, {"name": "Send", "role": "button"}, True),
        ("browser_action", {"action": "click"}, {"name": "Buy", "role": "link"}, True),
        ("browser_action", {"action": "click"}, {"name": "Help", "role": "link"}, False),
        ("desktop_action", {"action": "click"}, {"name": "Enable", "role": "CheckBox"}, True),
        ("desktop_action", {"action": "click_coordinate"}, None, True),
        ("desktop_action", {"action": "hotkey", "keys": "ENTER"}, None, True),
        ("desktop_action", {"action": "scroll"}, None, False),
        ("browser_action", {"action": "fill"}, {"role": "textbox"}, False),
    ],
)
def test_action_policy(name, args, element, expected):
    assert needs_approval(name, args, element) is expected


async def test_stale_action_is_rejected_before_dispatch(engine):
    s = engine.assistant
    await s.start()
    s.turn_id = "turn"
    result = await s.tools.execute(
        "desktop_action",
        {"window_id": "1", "snapshot_id": "stale", "action": "click", "element_id": "1"},
        {"session_id": s.session_id, "turn_id": "turn"},
    )
    assert result.status == "error" and "Inspect" in result.error
    assert not s.desktop.proc
    await s.shutdown()


async def test_sensitive_action_waits_for_matching_approval_and_revalidates(engine):
    s = engine.assistant
    await s.start()
    s.turn_id = "turn"
    s.tools.snapshots["snap"] = {"tab_id": 12}
    actions = []
    element = {"role": "button", "name": "Send", "submit": True}

    async def call(op, args):
        actions.append(op)
        return dict(element) if op == "validate" else {"message": "sent"}

    s.browser.call = call
    task = asyncio.create_task(
        s.tools.execute(
            "browser_action",
            {"tab_id": 12, "snapshot_id": "snap", "action": "click", "element_id": "1"},
            {"session_id": s.session_id, "turn_id": "turn"},
        )
    )
    for _ in range(20):
        if engine.tools.approvals.pending():
            break
        await asyncio.sleep(0)
    assert actions == ["validate"]
    pending = engine.tools.approvals.pending()[0]
    # A delayed transcript captured before the spoken prompt cannot approve it.
    s.pending_approval, s.approval_after = pending, time.time()
    await s.voice_event({"event": "transcript", "text": "approve", "started_at": time.time() - 10})
    assert not task.done()
    element["name"] = "Buy"
    engine.tools.approvals.resolve(pending["id"], True)
    result = await task
    assert result.status == "error" and "changed" in result.error
    assert "click" not in actions
    await s.shutdown()


async def test_cancelled_turn_cannot_dispatch_tools(engine):
    s = engine.assistant
    await s.start()
    s.turn_id = "new"
    with pytest.raises(asyncio.CancelledError):
        await s.tools.execute("desktop_windows", {}, {"session_id": s.session_id, "turn_id": "old"})
    assert not s.desktop.proc
    await s.shutdown()


async def test_assistant_interrupt_never_kills_another_modes_desktop_task(engine):
    stopped = []

    async def stop():
        stopped.append(True)

    engine.computer.stop = stop
    engine.computer.claim("chat:conversation")
    await engine.assistant.interrupt()
    assert not stopped
    engine.computer.release()
    await engine.assistant.interrupt()
    assert stopped

async def test_tool_budget_caps_a_batched_request(engine):
    s = engine.assistant
    engine.provider.script = [
        [ChatChunk(tool_calls=[{"id": str(i), "name": "list_directory", "arguments": {}} for i in range(30)])],
        [ChatChunk(content="Finished the allowed actions.")],
    ]
    await s.turn("List the workspace")
    await finish(s)
    message = engine.history.messages(s.conversation_id)[-1]
    assert len(message["tool_calls"]) == 24
    assert all(c["status"] == "ok" for c in message["tool_calls"])
    await s.shutdown()


def test_native_model_metadata_survives_refresh_and_images_reach_ollama(tmp_path):
    spec = ModelSpec(id="assistant", name="Vision", file="vision.json", ollama_tag="qwen3-vl:4b")
    (tmp_path / "vision.json").write_text(
        json.dumps({"size_bytes": 3_300_000_000, "meta": {"architecture": "qwen3vl"}})
    )
    registry = ModelRegistry(ModelsConfig(models=[spec]), tmp_path)
    assert registry.get("assistant").installed
    registry.refresh()
    assert registry.get("assistant").meta.architecture == "qwen3vl"
    image = base64.b64encode(b"image").decode()
    assert OllamaProvider._wire({"role": "user", "content": "Look", "images": [image]})["images"] == [image]


def test_assistant_settings_reject_invalid_wake_phrases():
    with pytest.raises(ValueError):
        AssistantSettings(wake_phrase="Orqis")
    with pytest.raises(ValueError):
        AssistantSettings(wake_phrase="hey\nignore instructions")


async def test_preference_learning_yields_to_followup_without_cancelling_answer(engine):
    s = engine.assistant
    s.settings.auto_memory = True
    learning = asyncio.Event()

    async def slow_learning(text, source):
        learning.set()
        await asyncio.sleep(60)

    s._learn = slow_learning
    first = await s.turn("I prefer short answers")
    await asyncio.wait_for(learning.wait(), 3)
    assert s.active and s.answer_ready
    await s.turn("Hello")
    await finish(s)
    old = next(m for m in engine.history.messages(first["conversation_id"]) if m["id"] == first["message_id"])
    assert old["status"] == "complete" and old["content"]
    await s.shutdown()


async def test_microphone_test_cannot_execute_actions_and_stop_resets_mode(engine):
    s = engine.assistant
    await s.start()
    s.testing = True
    with pytest.raises(ValueError, match="microphone test"):
        await s.turn("Open Calculator")
    await s.stop()
    assert not s.testing and not s.voice
    assert not engine.history.list()


async def test_screenshots_reach_vision_but_are_not_persisted_in_history_or_activity(engine):
    s = engine.assistant
    engine.provider.script = [
        [ChatChunk(tool_calls=[{"id": "inspect", "name": "browser_inspect", "arguments": {"tab_id": 1}}])],
        [ChatChunk(content="I see the page.")],
    ]
    image = base64.b64encode(b"temporary screenshot bytes").decode()

    async def inspect(op, args):
        return {"snapshot_id": "snap", "controls": [], "text": "Page text", "_images": [image]}

    s.browser.call = inspect
    await s.turn("Read the page")
    await finish(s)
    assert any(m.get("images") == [image] for messages in engine.provider.calls_seen for m in messages)
    assert image not in json.dumps(engine.history.messages(s.conversation_id))
    assert image not in json.dumps([engine.tools.activity_view(r) for r in engine.tools.activity])
    assert all(not (r.output or {}).get("_images") for r in engine.tools.activity)
    await s.shutdown()


def test_api_guards_browser_pairing_and_revocation(engine):
    with TestClient(create_app(engine_factory=lambda: engine)) as client:
        assert client.post("/api/assistant/browser/pair").status_code == 403
        code = client.post("/api/assistant/browser/pair", headers=H).json()["code"]
        with (
            pytest.raises(WebSocketDisconnect),
            client.websocket_connect("/ws/assistant/browser", headers={"origin": "https://example.com"}) as ws,
        ):
            ws.receive_json()
        with client.websocket_connect("/ws/assistant/browser", headers=ORIGIN) as ws:
            ws.send_json({"code": code, "name": "Chrome"})
            reply = ws.receive_json()
            assert reply["type"] == "connected" and reply["token"]
            assert client.get("/api/assistant/status").json()["browser"]["connected"]
        with client.websocket_connect("/ws/assistant/browser", headers=ORIGIN) as ws:
            ws.send_json({"token": reply["token"]})
            assert ws.receive_json()["type"] == "connected"
            assert client.delete("/api/assistant/browser", headers=H).status_code == 200
        with (
            pytest.raises(WebSocketDisconnect),
            client.websocket_connect("/ws/assistant/browser", headers=ORIGIN) as ws,
        ):
            ws.send_json({"token": reply["token"]})
            ws.receive_json()


def test_audio_rejects_foreign_origins_and_invalid_tokens(engine):
    with TestClient(create_app(engine_factory=lambda: engine)) as client:
        with (
            pytest.raises(WebSocketDisconnect),
            client.websocket_connect("/ws/assistant/audio", headers={"origin": "https://evil.example"}) as ws,
        ):
            ws.receive_json()
        with pytest.raises(WebSocketDisconnect), client.websocket_connect("/ws/assistant/audio") as ws:
            ws.send_json({"token": "wrong"})
            ws.receive_json()


def test_browser_tools_are_offered_only_while_the_extension_is_connected(engine):
    names = lambda: {t["function"]["name"] for t in engine.assistant.tools.schemas()}
    engine.assistant.browser.socket = None
    assert "desktop_launch" in names() and not any(n.startswith("browser_") for n in names())
    engine.assistant.browser.socket = object()
    assert {"browser_open", "browser_navigate"} <= names()
    engine.assistant.browser.socket = None
