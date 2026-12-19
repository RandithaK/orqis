import time

import pytest
from fastapi.testclient import TestClient
from orqis_core.engine import Engine
from orqis_core.resources.monitor import ResourceMonitor
from starlette.websockets import WebSocketDisconnect

from apps.api.main import create_app
from tests.conftest import FakeProvider

H = {"X-Orqis-Client": "test"}


@pytest.fixture
def client(hw_config, fake_gpu, models_config, model_dir, tmp_path):
    def factory() -> Engine:
        return Engine.create(
            monitor=ResourceMonitor(hw_config, gpu=fake_gpu),
            provider=FakeProvider(),
            directory=model_dir,
            models_config=models_config,
            data=tmp_path / "data",
        )

    with TestClient(create_app(engine_factory=factory)) as c:
        yield c


# ---- system & events --------------------------------------------------------------------
def test_health(client) -> None:
    assert client.get("/api/health").json()["status"] == "ok"


def test_product_does_not_expose_research(client) -> None:
    assert client.get("/api/experiments/status").status_code == 404
    assert not any(path.startswith("/api/experiments") for path in client.get("/openapi.json").json()["paths"])
    assert not hasattr(client.app.state.engine, "experiments")


def test_system(client) -> None:
    body = client.get("/api/system").json()
    assert body["gpu"]["name"] == "Fake RTX"
    assert body["budgets"]["vram_gb"] > 0


def test_resources(client) -> None:
    body = client.get("/api/resources").json()
    assert body["latest"]["gpu_util_percent"] == 42.0
    assert isinstance(body["history"], list)


def test_websocket_hello_then_events(client) -> None:
    with client.websocket_connect("/ws") as ws:
        hello = ws.receive_json()
        assert hello["type"] == "hello" and hello["data"]["system"]["gpu"]["name"] == "Fake RTX"
        assert "budgets" in hello["data"]["system"]
        assert ws.receive_json()["type"] == "resources.sample"


def test_websocket_rejects_foreign_origin(client) -> None:
    foreign = {"origin": "https://evil.example"}
    with pytest.raises(WebSocketDisconnect), client.websocket_connect("/ws", headers=foreign) as ws:
        ws.receive_json()


def test_websocket_allows_app_origin(client) -> None:
    with client.websocket_connect("/ws", headers={"origin": "http://localhost:5173"}) as ws:
        assert ws.receive_json()["type"] == "hello"


def test_mutations_need_client_header(client) -> None:
    assert client.post("/api/models/small/load").status_code == 403


# ---- models -------------------------------------------------------------------------------
def test_list_models(client) -> None:
    body = client.get("/api/models").json()
    models = {m["id"]: m for m in body["models"]}
    assert models["small"]["installed"] and models["small"]["quant"] == "Q4_K_M"
    assert models["small"]["vram_source"] == "estimated" and models["small"]["vram_gb"] > 0
    assert not models["missing"]["installed"]
    assert body["runtime"]["version"] == "fake-1"


def test_load_and_unload(client) -> None:
    r = client.post("/api/models/small/load", headers=H)
    assert r.status_code == 200
    states = {m["id"]: m["state"] for m in client.get("/api/models").json()["models"]}
    assert states["small"] == "loaded"
    assert client.post("/api/models/small/unload", headers=H).status_code == 200
    states = {m["id"]: m["state"] for m in client.get("/api/models").json()["models"]}
    assert states["small"] == "on-demand"


def test_load_unknown_and_missing(client) -> None:
    assert client.post("/api/models/nope/load", headers=H).status_code == 404
    r = client.post("/api/models/missing/load", headers=H)
    assert r.status_code == 500 and "downloaded" in r.json()["detail"]


def test_configure_model(client) -> None:
    body = client.put("/api/models/big/config", json={"ctx": 4096, "gpu_layers": 10}, headers=H).json()
    assert body["ctx"] == 4096 and body["overrides"]["gpu_layers"] == 10
    assert client.put("/api/models/big/config", json={"ctx": 1}, headers=H).status_code == 422


def test_profile_runs_in_background(client) -> None:
    assert client.post("/api/models/small/profile", headers=H).status_code == 202
    deadline = time.time() + 10
    while time.time() < deadline:
        model = next(m for m in client.get("/api/models").json()["models"] if m["id"] == "small")
        if model["profile"]:
            break
        time.sleep(0.1)
    assert model["profile"]["tok_s"] == 50.0 and model["profile"]["ttft_ms"] == 12
    assert model["state"] == "on-demand"  # profiling leaves the model as it found it


def test_catalog_and_storage(client) -> None:
    catalog = client.get("/api/catalog").json()["models"]
    assert catalog and {"installed", "download"} <= set(catalog[0])
    storage = client.get("/api/storage").json()
    assert {f["file"] for f in storage["files"]} == {"small.gguf", "big.gguf"}
    assert storage["disk_free_gb"] > 0


def test_import_rejects_non_gguf(client, tmp_path) -> None:
    (tmp_path / "notes.txt").write_text("hi")
    assert client.post("/api/models/import", json={"path": str(tmp_path / "notes.txt")}, headers=H).status_code == 400


def test_import_gguf(client, model_dir, tmp_path) -> None:
    src = tmp_path / "Extra-Model.gguf"
    src.write_bytes((model_dir / "small.gguf").read_bytes())
    body = client.post("/api/models/import", json={"path": str(src)}, headers=H).json()
    assert body["id"] == "extra-model" and body["installed"]
    assert client.post("/api/models/import", json={"path": str(src)}, headers=H).status_code == 409


# ---- chat & history -----------------------------------------------------------------------
def _wait_reply(client, conv_id: str) -> dict:
    deadline = time.time() + 10
    while time.time() < deadline:
        msgs = client.get(f"/api/conversations/{conv_id}").json()["messages"]
        if msgs[-1]["status"] != "streaming":
            return msgs[-1]
        time.sleep(0.05)
    raise AssertionError("reply never finished")


def test_chat_end_to_end(client) -> None:
    r = client.post("/api/chat", json={"text": "hi there", "model": "small"}, headers=H)
    assert r.status_code == 202
    info = r.json()
    reply = _wait_reply(client, info["conversation_id"])
    assert reply["content"] == "Hello world" and reply["model_id"] == "small"
    convs = client.get("/api/conversations").json()["conversations"]
    assert convs[0]["id"] == info["conversation_id"] and convs[0]["title"] == "hi there"


def test_chat_events_over_websocket(client) -> None:
    with client.websocket_connect("/ws") as ws:
        ws.receive_json()  # hello
        client.post("/api/chat", json={"text": "hello", "model": "small"}, headers=H)
        seen = set()
        for _ in range(200):
            e = ws.receive_json()
            seen.add(e["type"])
            if e["type"] == "chat.done":
                break
    assert {"chat.started", "chat.delta", "chat.done"} <= seen


def test_chat_validation(client) -> None:
    assert client.post("/api/chat", json={"text": ""}, headers=H).status_code == 422
    assert client.post("/api/chat", json={"text": "hi", "model": "nope"}, headers=H).status_code == 404
    assert client.post("/api/chat", json={"text": "hi", "model": "missing"}, headers=H).status_code == 400
    assert client.post("/api/chat", json={"text": "hi", "conversation_id": "conv_x"}, headers=H).status_code == 404


def test_rename_and_delete_conversation(client) -> None:
    info = client.post("/api/chat", json={"text": "hi", "model": "small"}, headers=H).json()
    _wait_reply(client, info["conversation_id"])
    cid = info["conversation_id"]
    assert client.patch(f"/api/conversations/{cid}", json={"title": "Greeting"}, headers=H).json()["title"] == "Greeting"
    assert client.delete(f"/api/conversations/{cid}", headers=H).status_code == 200
    assert client.get(f"/api/conversations/{cid}").status_code == 404


def test_route_preview(client) -> None:
    assert client.get("/api/chat/route", params={"text": "Write a Python script"}).json()["model_id"] in {"small", "big"}


def test_tools_api_roots_permissions_and_preview(client, tmp_path) -> None:
    work = tmp_path / "ws"
    work.mkdir()
    (work / "chart.png").write_bytes(b"\x89PNG\r\n\x1a\n fake")
    (tmp_path / "outside.png").write_bytes(b"x")
    body = client.post("/api/tools/roots", json={"path": str(work), "mode": "read"}, headers=H).json()
    assert any(r["label"] == "ws" and r["mode"] == "read" for r in body["roots"])
    assert client.post("/api/tools/roots", json={"path": str(tmp_path / "nope")}, headers=H).status_code == 400
    groups = client.put("/api/tools/groups/shell", json={"permission": "deny"}, headers=H).json()["groups"]
    assert next(g for g in groups if g["id"] == "shell")["effective"] == "deny"
    assert client.get("/api/tools/file", params={"path": str(work / "chart.png")}).headers["content-type"] == "image/png"
    assert client.get("/api/tools/file", params={"path": str(tmp_path / "outside.png")}).status_code == 403
    run = client.post("/api/tools/run", json={"name": "list_directory", "args": {"path": str(work)}}, headers=H).json()
    assert run["status"] == "ok" and run["approval"] == "user-initiated"
    assert client.get("/api/tools/activity").json()["activity"][0]["name"] == "list_directory"
    assert client.post("/api/approvals/nope", json={"approve": True}, headers=H).status_code == 404


def test_orchestration_settings_and_routing_stats(client) -> None:
    s = client.get("/api/orchestration").json()
    assert s["routers"][:2] == ["static", "greedy"] and {"lru", "static"} <= set(s["policies"])
    assert s["router_info"][1]["id"] == "greedy" and s["policy_info"][0]["label"]
    s = client.put("/api/orchestration", json={"router": "greedy", "residency_policy": "static", "preload": False},
                   headers=H).json()
    assert (s["router"], s["residency_policy"], s["preload"]) == ("greedy", "static", False)
    assert client.put("/api/orchestration", json={"router": "magic"}, headers=H).status_code == 400
    stats = client.get("/api/routing/stats").json()
    assert set(stats) == {"models", "agents", "costs"}
    for cost in stats["costs"].values():
        assert cost["gen_tps"] > 0 and cost["prefill_tps"] > cost["gen_tps"] and cost["load_s"] > 0
    assert client.delete("/api/routing/stats", headers=H).json()["agents"] == {}
