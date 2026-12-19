"""Black-box parity tests covering all 84 HTTP routes and 422/400/404/409/403 contracts."""

from __future__ import annotations

import time
from pathlib import Path
from typing import Any

import httpx

from tests.contract.conftest import write_synthetic_gguf

PNG_BYTES = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x02\x00\x00\x00\x90wS\xde"


def _poll(fn, *, timeout: float = 10.0, desc: str = "condition") -> Any:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        val = fn()
        if val:
            return val
        time.sleep(0.05)
    raise AssertionError(f"Timed out waiting for {desc}")


# ---- 1. System (3) & Settings (2) ---------------------------------------------------------------


def test_system_and_settings_routes(api_client: httpx.Client) -> None:
    # GET /api/health
    health = api_client.get("/api/health")
    assert health.status_code == 200
    assert health.json()["status"] == "ok"
    assert isinstance(health.json()["version"], str)

    # GET /api/system
    sys_r = api_client.get("/api/system")
    assert sys_r.status_code == 200
    sys_body = sys_r.json()
    expected_sys = {"os", "cpu_name", "cpu_cores", "cpu_threads", "ram_total_gb", "gpu", "budgets", "sample_interval_s"}
    assert expected_sys <= set(sys_body)
    assert sys_body["gpu"]["name"] == "Fake RTX"

    # GET /api/resources
    res_r = api_client.get("/api/resources")
    assert res_r.status_code == 200
    assert {"latest", "history"} <= set(res_r.json())
    assert res_r.json()["latest"]["gpu_util_percent"] == 42.0

    # GET /api/settings
    st_r = api_client.get("/api/settings")
    assert st_r.status_code == 200
    expected_st = {
        "vram_budget_gb", "vram_ceiling_gb", "ram_budget_gb",
        "threads", "batch_size", "gpu_layers", "flash_attn", "provider",
    }
    assert expected_st <= set(st_r.json())

    # PUT /api/settings (200 vs 422)
    assert api_client.put("/api/settings", json={"threads": 0}).status_code == 422
    assert api_client.put("/api/settings", json={"batch_size": 16}).status_code == 422
    assert api_client.put("/api/settings", json={"vram_budget_gb": 0}).status_code == 422
    assert api_client.put("/api/settings", json={"gpu_layers": -1}).status_code == 422
    upd = api_client.put("/api/settings", json={"threads": 4, "batch_size": 256, "gpu_layers": 12, "flash_attn": False})
    assert upd.status_code == 200
    assert upd.json()["threads"] == 4
    assert upd.json()["batch_size"] == 256
    assert upd.json()["gpu_layers"] == 12
    assert upd.json()["flash_attn"] is False


# ---- 2. Models, Catalog, Downloads & Storage (12) -----------------------------------------------


def test_models_catalog_downloads_and_storage_routes(
    api_client: httpx.Client, tmp_path: Path
) -> None:
    # GET /api/runtime
    rt = api_client.get("/api/runtime")
    assert rt.status_code == 200
    expected_rt = {
        "provider", "available", "detail", "version", "build",
        "kv_cache_type", "vram_overhead_gb", "default_gpu_layers",
    }
    assert expected_rt <= set(rt.json())

    # GET /api/models
    models_r = api_client.get("/api/models")
    assert models_r.status_code == 200
    models_body = models_r.json()
    assert {"models", "runtime", "budget_gb", "committed_gb"} <= set(models_body)
    by_id = {m["id"]: m for m in models_body["models"]}
    assert by_id["small"]["installed"] is True
    assert by_id["reasoning"]["installed"] is False

    # POST /api/models/{id}/load & unload
    assert api_client.post("/api/models/nope/load").status_code == 404
    assert api_client.post("/api/models/reasoning/load").status_code == 500
    assert api_client.post("/api/models/small/load").status_code == 200
    assert api_client.post("/api/models/nope/unload").status_code == 404
    assert api_client.post("/api/models/small/unload").status_code == 200

    # POST /api/models/{id}/profile
    assert api_client.post("/api/models/nope/profile").status_code == 404
    assert api_client.post("/api/models/reasoning/profile").status_code == 409
    prof = api_client.post("/api/models/small/profile")
    assert prof.status_code == 202 and prof.json() == {"id": "small", "status": "started"}
    _poll(
        lambda: next(m for m in api_client.get("/api/models").json()["models"] if m["id"] == "small").get("profile"),
        desc="model profile completion",
    )

    # PUT /api/models/{id}/config
    assert api_client.put("/api/models/nope/config", json={"ctx": 4096}).status_code == 404
    assert api_client.put("/api/models/coding/config", json={"ctx": 100}).status_code == 422
    assert api_client.put("/api/models/coding/config", json={"gpu_layers": -1}).status_code == 422
    cfg = api_client.put("/api/models/coding/config", json={"ctx": 4096, "gpu_layers": 10})
    assert cfg.status_code == 200 and cfg.json()["ctx"] == 4096

    # GET /api/catalog
    cat = api_client.get("/api/catalog")
    assert cat.status_code == 200 and len(cat.json()["models"]) >= 1

    # POST /api/models/{id}/download, POST /api/catalog/{id}/download, DELETE /api/downloads/{key}
    assert api_client.post("/api/models/nope/download").status_code == 404
    assert api_client.post("/api/models/small/download").status_code == 409
    assert api_client.post("/api/models/assistant/download").status_code == 400
    dl_m = api_client.post("/api/models/reasoning/download")
    assert dl_m.status_code == 202 and dl_m.json()["key"] == "reasoning"

    assert api_client.post("/api/catalog/nope/download").status_code == 404
    dl_c = api_client.post("/api/catalog/qwen3-0.6b/download")
    assert dl_c.status_code == 202 and dl_c.json()["key"] == "catalog:qwen3-0.6b"
    assert api_client.delete("/api/downloads/catalog:qwen3-0.6b").status_code == 200
    assert api_client.delete("/api/downloads/reasoning").status_code == 200

    # POST /api/models/import
    assert api_client.post("/api/models/import", json={}).status_code == 422
    txt_file = tmp_path / "not-a-model.txt"
    txt_file.write_text("hello", encoding="utf-8")
    assert api_client.post("/api/models/import", json={"path": str(txt_file)}).status_code == 400
    gguf_file = write_synthetic_gguf(tmp_path / "Extra-Import.gguf")
    imp = api_client.post("/api/models/import", json={"path": str(gguf_file)})
    assert imp.status_code == 200 and imp.json()["id"] == "extra-import"
    assert api_client.post("/api/models/import", json={"path": str(gguf_file)}).status_code == 409

    # GET /api/storage
    st = api_client.get("/api/storage")
    assert st.status_code == 200
    assert {"directory", "files", "used_gb", "disk_free_gb", "disk_total_gb"} <= set(st.json())


# ---- 3. Chat & Conversations (8) & 4. Projects (7) ----------------------------------------------


def test_chat_conversations_and_projects_routes(api_client: httpx.Client, tmp_path: Path) -> None:
    proj_dir = tmp_path / "proj_alpha"
    proj_dir.mkdir()
    (proj_dir / "notes.md").write_text("# Alpha\n", encoding="utf-8")

    # Projects CRUD + files + artifacts
    assert api_client.get("/api/projects").status_code == 200
    assert api_client.post("/api/projects", json={"name": ""}).status_code == 422
    assert api_client.post("/api/projects", json={"name": "Bad", "folder": "relative/dir"}).status_code == 400
    assert api_client.post("/api/projects", json={"name": "Bad", "folder": str(tmp_path / "missing")}).status_code == 400

    created = api_client.post(
        "/api/projects",
        json={"name": "Alpha", "folder": str(proj_dir), "mode": "readwrite", "description": "Test"},
    )
    assert created.status_code == 201
    pid = created.json()["id"]

    assert api_client.get("/api/projects/proj_nope").status_code == 404
    assert api_client.get(f"/api/projects/{pid}").status_code == 200
    assert api_client.put("/api/projects/proj_nope", json={"name": "X"}).status_code == 404
    assert api_client.put(f"/api/projects/{pid}", json={"name": ""}).status_code == 422
    assert api_client.put(f"/api/projects/{pid}", json={"folder": "relative"}).status_code == 400
    assert api_client.put(f"/api/projects/{pid}", json={"memory": ["prefer concise"]}).status_code == 200

    assert api_client.get("/api/projects/proj_nope/files").status_code == 404
    files_r = api_client.get(f"/api/projects/{pid}/files")
    assert files_r.status_code == 200 and any(n["name"] == "notes.md" for n in files_r.json()["tree"])

    assert api_client.get("/api/projects/proj_nope/artifacts").status_code == 404
    assert api_client.get(f"/api/projects/{pid}/artifacts").status_code == 200

    # Chat & Conversations
    assert api_client.get("/api/chat/route").status_code == 422
    route_r = api_client.get("/api/chat/route", params={"text": "Write a Python script"})
    assert route_r.status_code == 200 and route_r.json()["model_id"] in {"small", "coding"}

    assert api_client.post("/api/chat", json={"text": ""}).status_code == 422
    assert api_client.post("/api/chat", json={"text": "hi", "model": "nope"}).status_code == 404
    assert api_client.post("/api/chat", json={"text": "hi", "conversation_id": "conv_nope"}).status_code == 404
    assert api_client.post("/api/chat", json={"text": "hi", "project_id": "proj_nope"}).status_code == 404
    # Ensure reasoning is uninstalled (or pick uninstalled) -> 400
    models_list = api_client.get("/api/models").json()["models"]
    uninstalled = next((m["id"] for m in models_list if not m["installed"]), None)
    if uninstalled:
        assert api_client.post("/api/chat", json={"text": "hi", "model": uninstalled}).status_code == 400

    chat_r = api_client.post("/api/chat", json={"text": "Hello parity", "model": "small", "project_id": pid})
    assert chat_r.status_code == 202
    cid = chat_r.json()["conversation_id"]
    _poll(
        lambda: api_client.get(f"/api/conversations/{cid}").json()["messages"][-1]["status"] != "streaming",
        desc="chat reply completion",
    )

    assert api_client.post("/api/chat/cancel").status_code == 200
    assert api_client.get("/api/conversations").status_code == 200
    assert api_client.get("/api/conversations", params={"kind": "invalid"}).status_code == 422
    assert api_client.get("/api/conversations/conv_nope").status_code == 404
    assert api_client.patch("/api/conversations/conv_nope", json={"title": "X"}).status_code == 404
    assert api_client.patch(f"/api/conversations/{cid}", json={"title": ""}).status_code == 422
    assert api_client.patch(f"/api/conversations/{cid}", json={"title": "Renamed"}).json()["title"] == "Renamed"

    assert api_client.delete("/api/conversations/conv_nope").status_code == 404
    assert api_client.delete(f"/api/conversations/{cid}").status_code == 200
    assert api_client.delete("/api/conversations").status_code == 200

    assert api_client.delete("/api/projects/proj_nope").status_code == 404
    assert api_client.delete(f"/api/projects/{pid}").status_code == 200


# ---- 5. Runs, Agents, Orchestration & Routing (14) ----------------------------------------------


def test_runs_agents_orchestration_and_routing_routes(api_client: httpx.Client) -> None:
    # POST /api/runs validation
    assert api_client.post("/api/runs", json={"prompt": ""}).status_code == 422
    assert api_client.post("/api/runs", json={"prompt": "go", "conversation_id": "conv_nope"}).status_code == 404
    assert api_client.post("/api/runs", json={"prompt": "go", "project_id": "proj_nope"}).status_code == 404

    started = api_client.post("/api/runs", json={"prompt": "Analyze workspace", "approvals": True})
    assert started.status_code == 202
    run_id = started.json()["run_id"]

    # Wait until planner produces checkpoint step s2 and pauses in 'awaiting'.
    _poll(
        lambda: api_client.get(f"/api/runs/{run_id}").json().get("status") == "awaiting",
        desc="run awaiting checkpoint",
    )
    assert api_client.get("/api/runs/active").json()["run"]["id"] == run_id
    assert api_client.get("/api/runs/run_nope").status_code == 404

    # Stop the awaiting run -> retry -> approve checkpoint -> done.
    stop_r = api_client.post(f"/api/runs/{run_id}/stop")
    assert stop_r.status_code == 200 and stop_r.json() == {"stopped": True}
    _poll(lambda: api_client.get("/api/runs/active").json()["run"] is None, desc="run stopped")

    assert api_client.post("/api/runs/run_nope/retry").status_code == 404
    assert api_client.post(f"/api/runs/{run_id}/retry").status_code == 202
    _poll(
        lambda: api_client.get(f"/api/runs/{run_id}").json().get("status") == "awaiting",
        desc="retried run awaiting",
    )

    assert api_client.post(f"/api/runs/{run_id}/steps/s2/checkpoint", json={}).status_code == 422
    assert api_client.post(f"/api/runs/{run_id}/steps/nope/checkpoint", json={"approve": True}).status_code == 404
    chk = api_client.post(f"/api/runs/{run_id}/steps/s2/checkpoint", json={"approve": True})
    assert chk.status_code == 200 and chk.json() == {"approved": True}
    _poll(lambda: api_client.get(f"/api/runs/{run_id}").json().get("status") == "done", desc="run done")

    # Done run cannot be retried -> 400.
    assert api_client.post(f"/api/runs/{run_id}/retry").status_code == 400

    # Agents CRUD
    assert api_client.get("/api/agents").status_code == 200
    assert api_client.post("/api/agents", json={}).status_code == 400
    assert api_client.post("/api/agents", json={"name": ""}).status_code == 422
    assert api_client.post("/api/agents", json={"name": "Bad", "role": "Wizard"}).status_code == 422
    agent = api_client.post("/api/agents", json={"name": "Custom Agent", "role": "Custom"})
    assert agent.status_code == 201
    aid = agent.json()["id"]

    assert api_client.put("/api/agents/agent_nope", json={"name": "X"}).status_code == 404
    assert api_client.put(f"/api/agents/{aid}", json={"name": ""}).status_code == 422
    assert api_client.put(f"/api/agents/{aid}", json={"description": "Updated"}).status_code == 200

    assert api_client.delete("/api/agents/agent_nope").status_code == 404
    assert api_client.delete("/api/agents/data").status_code == 400
    assert api_client.delete(f"/api/agents/{aid}").status_code == 200

    # Orchestration & Routing stats
    assert api_client.get("/api/orchestration").status_code == 200
    assert api_client.put("/api/orchestration", json={"router": "magic"}).status_code == 400
    assert api_client.put("/api/orchestration", json={"residency_policy": "magic"}).status_code == 400
    assert api_client.put("/api/orchestration", json={"preload": [1]}).status_code == 422
    orch_upd = api_client.put(
        "/api/orchestration",
        json={"router": "adaptive", "residency_policy": "workflow", "preload": False},
    )
    assert orch_upd.status_code == 200 and orch_upd.json()["router"] == "adaptive"

    assert api_client.get("/api/routing/stats").status_code == 200
    assert api_client.delete("/api/routing/stats").status_code == 200


# ---- 6. Tools & Approvals (12) ------------------------------------------------------------------


def test_tools_and_approvals_routes(api_client: httpx.Client, tmp_path: Path) -> None:
    root = tmp_path / "tool_root"
    root.mkdir()
    (root / "chart.png").write_bytes(PNG_BYTES)
    outside = tmp_path / "outside.png"
    outside.write_bytes(PNG_BYTES)

    assert api_client.get("/api/tools").status_code == 200
    assert api_client.put("/api/tools/groups/nope", json={"permission": "allow"}).status_code == 404
    assert api_client.put("/api/tools/groups/shell", json={"permission": "magic"}).status_code == 422
    assert api_client.put("/api/tools/groups/shell", json={"permission": "deny"}).status_code == 200

    assert api_client.post("/api/tools/roots", json={"path": ""}).status_code == 422
    assert api_client.post("/api/tools/roots", json={"path": "relative/dir"}).status_code == 400
    assert api_client.post("/api/tools/roots", json={"path": str(root), "mode": "readwrite"}).status_code == 200

    assert api_client.get("/api/tools/file").status_code == 422
    assert api_client.get("/api/tools/file", params={"path": str(outside)}).status_code == 403
    assert api_client.get("/api/tools/file", params={"path": str(root / "missing.png")}).status_code == 404
    img_r = api_client.get("/api/tools/file", params={"path": str(root / "chart.png")})
    assert img_r.status_code == 200
    assert img_r.headers["content-type"] == "image/png"
    assert img_r.headers["cache-control"] == "no-store"

    assert api_client.put("/api/tools/settings", json={"snapshot": [1]}).status_code == 422
    assert api_client.put("/api/tools/settings", json={"snapshot": True}).status_code == 200

    sb = api_client.post("/api/tools/sandbox/setup")
    assert sb.status_code == 202 and sb.json() == {"status": "started"}

    assert api_client.post("/api/tools/run", json={}).status_code == 422
    w1 = api_client.post(
        "/api/tools/run",
        json={"name": "write_file", "args": {"path": "note.txt", "content": "v1"}},
    )
    assert w1.status_code == 200 and w1.json()["status"] == "ok"
    w2 = api_client.post("/api/tools/run", json={"name": "write_file", "args": {"path": "note.txt", "content": "v2"}})
    assert w2.status_code == 200 and w2.json()["snapshot"]
    snap_id = w2.json()["snapshot"]

    act = api_client.get("/api/tools/activity")
    assert act.status_code == 200 and len(act.json()["activity"]) >= 2

    assert api_client.post("/api/tools/snapshots/restore", json={}).status_code == 422
    assert api_client.post("/api/tools/snapshots/restore", json={"snapshot": "bad-snap"}).status_code == 400
    assert api_client.post("/api/tools/snapshots/restore", json={"snapshot": snap_id}).status_code == 200
    assert (root / "note.txt").read_text(encoding="utf-8") == "v1"

    assert api_client.delete("/api/tools/roots").status_code == 422
    assert api_client.delete("/api/tools/roots", params={"path": str(root)}).status_code == 200

    assert api_client.get("/api/approvals").status_code == 200
    assert api_client.post("/api/approvals/nope", json={}).status_code == 422
    assert api_client.post("/api/approvals/nope", json={"approve": True}).status_code == 404


# ---- 7. Images (9) ------------------------------------------------------------------------------


def test_images_routes(api_client: httpx.Client) -> None:
    st0 = api_client.get("/api/images")
    assert st0.status_code == 200 and st0.json()["ready"] is False
    assert api_client.post("/api/images/generate", json={"prompt": "a fox"}).status_code == 400
    assert api_client.post("/api/images/chat", json={"text": "a fox"}).status_code == 409

    assert api_client.post("/api/images/setup").status_code == 202
    assert api_client.post("/api/images/models/nope/download").status_code == 404
    assert api_client.delete("/api/images/models/nope/download").status_code == 404
    assert api_client.post("/api/images/models/realistic-vision-hyper/download").status_code == 202
    assert api_client.delete("/api/images/models/realistic-vision-hyper/download").status_code == 200

    assert api_client.post("/api/images/models/sd-turbo/download").status_code == 202
    _poll(lambda: api_client.get("/api/images").json()["ready"] is True, desc="sd-turbo download")

    assert api_client.post("/api/images/generate", json={"prompt": ""}).status_code == 422
    assert api_client.post("/api/images/generate", json={"prompt": "x", "count": 9}).status_code == 422
    assert api_client.post("/api/images/generate", json={"prompt": "x", "model": "nope"}).status_code == 404
    gen = api_client.post("/api/images/generate", json={"prompt": "A Fox", "seed": 5})
    assert gen.status_code == 202
    _poll(
        lambda: (
            api_client.get("/api/images").json()["active"] is None
            and len(api_client.get("/api/images/gallery").json()["images"]) >= 1
        ),
        desc="image generate completion",
    )

    assert api_client.post("/api/images/chat", json={"text": ""}).status_code == 422
    assert api_client.post("/api/images/chat", json={"text": "fox", "model": "nope"}).status_code == 404
    assert api_client.post("/api/images/chat", json={"text": "fox", "conversation_id": "conv_nope"}).status_code == 404
    cimg = api_client.post("/api/images/chat", json={"text": "Snow fox", "seed": 9})
    assert cimg.status_code == 202
    cid = cimg.json()["conversation_id"]
    _poll(
        lambda: api_client.get(f"/api/conversations/{cid}").json()["messages"][-1]["status"] != "streaming",
        desc="image chat completion",
    )

    assert api_client.post("/api/images/cancel").status_code == 200
    assert api_client.get("/api/images/gallery", params={"project": "proj_nope"}).status_code == 404
    assert api_client.get("/api/images/gallery", params={"limit": "bad"}).status_code == 422
    assert len(api_client.get("/api/images/gallery").json()["images"]) >= 2

    assert api_client.delete("/api/images/models/nope").status_code == 404
    assert api_client.delete("/api/images/models/sd-turbo").status_code == 200


# ---- 8. Assistant (17) --------------------------------------------------------------------------


def test_assistant_routes(api_client: httpx.Client) -> None:
    assert api_client.get("/api/assistant/status").status_code == 200
    assert api_client.get("/api/assistant/settings").status_code == 200
    assert api_client.put("/api/assistant/settings", json={"wake_phrase": "Orqis"}).status_code == 400
    assert api_client.put("/api/assistant/settings", json={"speed": 1.1}).status_code == 200

    # Turn before assistant model is installed -> 400
    assert api_client.post("/api/assistant/turn", json={"text": "Hi"}).status_code == 400

    # Setup + cancel
    assert api_client.post("/api/assistant/setup").status_code == 202
    _poll(
        lambda: api_client.get("/api/assistant/status").json()["setup"]["state"] == "done",
        desc="assistant setup done",
    )
    assert api_client.post("/api/assistant/setup/cancel").status_code == 200

    # Start, listen (409 without voice WS), turn, interrupt, stop, voice preview
    assert api_client.post("/api/assistant/start", json={"voice": [1]}).status_code == 422
    assert api_client.post("/api/assistant/start", json={"conversation_id": "conv_nope"}).status_code == 409
    assert api_client.post("/api/assistant/start", json={"voice": False}).status_code == 200
    assert api_client.post("/api/assistant/listen").status_code == 409

    assert api_client.post("/api/assistant/turn", json={"text": ""}).status_code == 422
    assert api_client.post("/api/assistant/turn", json={"text": "   "}).status_code == 400
    turn = api_client.post("/api/assistant/turn", json={"text": "Hello assistant"})
    assert turn.status_code == 202
    _poll(
        lambda: api_client.get("/api/assistant/status").json()["messages"][-1]["status"] != "streaming",
        desc="assistant turn completion",
    )

    assert api_client.post("/api/assistant/interrupt").status_code == 200
    assert api_client.post("/api/assistant/stop").status_code == 200

    prev = api_client.post("/api/assistant/voice/preview")
    assert prev.status_code == 200 and isinstance(prev.json()["wav"], str)

    pair = api_client.post("/api/assistant/browser/pair")
    assert pair.status_code == 200 and len(pair.json()["code"]) == 6
    assert api_client.delete("/api/assistant/browser").status_code == 200

    # Memories
    assert api_client.get("/api/assistant/memories").status_code == 200
    assert api_client.put("/api/assistant/memories/nope", json={"text": ""}).status_code == 422
    assert api_client.put("/api/assistant/memories/nope", json={"text": "Updated"}).status_code == 404
    assert api_client.delete("/api/assistant/memories/nope").status_code == 200
    assert api_client.delete("/api/assistant/memories").status_code == 200
