"""Projects (folder + instructions + memory) and engine settings."""

import json
import sys
import time

import pytest
from fastapi.testclient import TestClient
from orqis_core.engine import Engine
from orqis_core.inference.base_provider import ChatChunk
from orqis_core.resources.monitor import ResourceMonitor

from apps.api.main import create_app
from tests.conftest import FakeProvider
from tests.test_orchestrator import PLAN, _until, env, plan_chunks  # noqa: F401 - env is a fixture

H = {"X-Orqis-Client": "test"}


@pytest.fixture
def make_client(hw_config, fake_gpu, models_config, model_dir, tmp_path):
    providers: list[FakeProvider] = []

    def build():
        def factory() -> Engine:
            providers.append(FakeProvider())
            return Engine.create(monitor=ResourceMonitor(hw_config, gpu=fake_gpu), provider=providers[-1],
                                 directory=model_dir, models_config=models_config, data=tmp_path / "data")
        return TestClient(create_app(engine_factory=factory))

    build.providers = providers
    return build


@pytest.fixture
def client(make_client):
    with make_client() as c:
        c.provider = make_client.providers[-1]
        yield c


def _wait_reply(client, conv_id: str) -> dict:
    deadline = time.time() + 10
    while time.time() < deadline:
        msgs = client.get(f"/api/conversations/{conv_id}").json()["messages"]
        if msgs[-1]["status"] != "streaming":
            return msgs[-1]
        time.sleep(0.05)
    raise AssertionError("reply never finished")


# ---- projects ---------------------------------------------------------------------------
def test_project_crud_connects_folder(client, tmp_path) -> None:
    folder = tmp_path / "study"
    folder.mkdir()
    r = client.post("/api/projects", json={"name": "Churn study", "folder": str(folder), "mode": "read",
                                           "instructions": "Use British spelling."}, headers=H)
    assert r.status_code == 201
    p = r.json()
    assert p["name"] == "Churn study" and p["folder_exists"] and p["folder_mode"] == "read" and p["memory"] == []
    roots = [x["path"] for x in client.get("/api/tools").json()["roots"]]
    assert str(folder.resolve()) in roots

    r = client.put(f"/api/projects/{p['id']}", json={"memory": ["Revenue is in EUR", "  "], "description": "Q3 churn"}, headers=H)
    assert r.json()["memory"] == ["Revenue is in EUR"] and r.json()["description"] == "Q3 churn"
    assert [x["id"] for x in client.get("/api/projects").json()["projects"]] == [p["id"]]

    assert client.delete(f"/api/projects/{p['id']}", headers=H).json() == {"deleted": p["id"]}
    assert client.get(f"/api/projects/{p['id']}").status_code == 404
    # the folder stays connected
    assert str(folder.resolve()) in [x["path"] for x in client.get("/api/tools").json()["roots"]]


def test_project_validation(client, tmp_path) -> None:
    assert client.post("/api/projects", json={"name": ""}, headers=H).status_code == 422
    assert client.post("/api/projects", json={"name": "x", "folder": str(tmp_path / "missing")}, headers=H).status_code == 400
    assert client.post("/api/projects", json={"name": "x", "folder": "relative/path"}, headers=H).status_code == 400
    assert client.post("/api/projects", json={"name": "No folder"}, headers=H).json()["folder"] is None
    assert client.put("/api/projects/proj_nope", json={"name": "y"}, headers=H).status_code == 404
    assert client.post("/api/chat", json={"text": "hi", "model": "small", "project_id": "proj_nope"}, headers=H).status_code == 404


def test_chat_in_project_sees_instructions_and_memory(client, tmp_path) -> None:
    p = client.post("/api/projects", json={"name": "Churn", "instructions": "Answer in French."}, headers=H).json()
    client.put(f"/api/projects/{p['id']}", json={"memory": ["The client is ACME"]}, headers=H)
    info = client.post("/api/chat", json={"text": "hello", "model": "small", "project_id": p["id"], "tools": False}, headers=H).json()
    assert info["project_id"] == p["id"]
    _wait_reply(client, info["conversation_id"])
    system = client.provider.last_messages[0]["content"]
    assert "Answer in French." in system and "The client is ACME" in system and "'Churn'" in system

    convs = client.get("/api/conversations", params={"project": p["id"]}).json()["conversations"]
    assert [c["id"] for c in convs] == [info["conversation_id"]]
    assert client.get("/api/projects").json()["projects"][0]["conversation_count"] == 1
    # deleting the project keeps its conversations
    client.delete(f"/api/projects/{p['id']}", headers=H)
    assert client.get(f"/api/conversations/{info['conversation_id']}").json()["project"] is None


def test_project_file_tree(client, tmp_path) -> None:
    folder = tmp_path / "proj"
    (folder / "data").mkdir(parents=True)
    (folder / "data" / "sales.csv").write_text("a,b\n", encoding="utf-8")
    (folder / "notes.md").write_text("# hi", encoding="utf-8")
    (folder / ".git").mkdir()
    (folder / "node_modules").mkdir()
    p = client.post("/api/projects", json={"name": "P", "folder": str(folder)}, headers=H).json()
    body = client.get(f"/api/projects/{p['id']}/files").json()
    names = [n["name"] for n in body["tree"]]
    assert names == ["data", "notes.md"]
    assert body["tree"][0]["children"][0]["name"] == "sales.csv" and body["tree"][1]["size"] == 4
    assert client.get(f"/api/projects/{p['id']}/artifacts").json() == {"artifacts": []}


def test_clear_all_history(client) -> None:
    info = client.post("/api/chat", json={"text": "hi", "model": "small"}, headers=H).json()
    _wait_reply(client, info["conversation_id"])
    p = client.post("/api/projects", json={"name": "Keep me"}, headers=H).json()
    assert client.delete("/api/conversations", headers=H).json()["deleted"] == 1
    assert client.get("/api/conversations").json()["conversations"] == []
    assert client.get(f"/api/projects/{p['id']}").status_code == 200


# ---- orchestrator ------------------------------------------------------------------------
async def test_agents_work_in_the_project_folder(env, tmp_path) -> None:  # noqa: F811
    orch, provider, store, _, work = env
    proj_dir = tmp_path / "proj"
    proj_dir.mkdir()
    orch.tools.settings.roots.append({"path": str(proj_dir), "mode": "readwrite"})
    project = store.create_project("Study", str(proj_dir), instructions="Cite the file you used.")
    store.update_project(project["id"], memory=["Fiscal year starts in April"])
    provider.script = [plan_chunks({**PLAN, "steps": [PLAN["steps"][0]]}), [ChatChunk(content="done")]]
    info = await orch.start("task", project_id=project["id"])
    await _until(lambda: orch.active is None)
    assert orch.get(info["run_id"]).project_id == project["id"]
    planner_system, step_system = provider.calls_seen[0][0]["content"], provider.calls_seen[1][0]["content"]
    for system in (planner_system, step_system):
        assert "Cite the file you used." in system and "Fiscal year starts in April" in system
        assert "working folder is 'proj'" in system  # the project folder, not the first connected one
    assert orch.tools.focus is None  # cleared afterwards
    assert orch.tools.guard().default_root.path == work.resolve()


# ---- settings ------------------------------------------------------------------------------
def test_settings_update_applies_and_persists(make_client, models_config) -> None:
    with make_client() as c:
        s = c.get("/api/settings").json()
        ceiling = 8.0 - (1.6 if sys.platform == "win32" else 0.6)
        assert s["vram_ceiling_gb"] == pytest.approx(ceiling) and s["customised"] == []
        r = c.put("/api/settings", json={"vram_budget_gb": 50, "ram_budget_gb": 16, "threads": 4, "gpu_layers": 20,
                                         "batch_size": 256, "flash_attn": False}, headers=H).json()
        assert r["vram_budget_gb"] == pytest.approx(ceiling)  # capped to what the card can hold
        assert (r["ram_budget_gb"], r["threads"], r["gpu_layers"], r["batch_size"], r["flash_attn"]) == (16, 4, 20, 256, False)
        assert c.get("/api/system").json()["budgets"]["ram_gb"] == 16
        assert c.put("/api/settings", json={"threads": 0}, headers=H).status_code == 422
        c.put("/api/settings", json={"vram_budget_gb": 4}, headers=H)
        data_dir = c.app.state.engine.data
    models_config.runtime.gpu_layers, models_config.runtime.threads = 99, 8  # as if freshly read from YAML
    saved = json.loads((data_dir / "settings.json").read_text(encoding="utf-8"))
    assert saved["threads"] == 4 and saved["vram_budget_gb"] == 4
    with make_client() as c:  # a restarted engine applies the saved values
        s = c.get("/api/settings").json()
        assert (s["vram_budget_gb"], s["threads"], s["gpu_layers"]) == (4, 4, 20)
        assert c.app.state.engine.manager.runtime.gpu_layers == 20
