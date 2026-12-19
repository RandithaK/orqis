"""Black-box contract tests for EventBus over /ws, SQLite WAL/FK/migration/recovery, and .orqis/ roundtrips."""

from __future__ import annotations

import hashlib
import json
import shutil
import sqlite3
import time
from pathlib import Path
from typing import Any

import httpx
from websockets.sync.client import connect as ws_connect

from tests.contract.conftest import FIXTURES_DIR, OrqisServer, seed_configs_dir, seed_models_dir

PNG_BYTES = b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x02\x00\x00\x00\x90wS\xde"


def _poll(fn, *, timeout: float = 12.0, desc: str = "condition") -> Any:
    deadline = time.monotonic() + timeout
    while time.monotonic() < deadline:
        val = fn()
        if val:
            return val
        time.sleep(0.05)
    raise AssertionError(f"Timed out waiting for {desc}")


def _collect_ws_events(ws, want_types: set[str], *, timeout: float = 12.0) -> list[dict[str, Any]]:
    seen: set[str] = set()
    events: list[dict[str, Any]] = []
    deadline = time.monotonic() + timeout
    while not (want_types <= seen):
        remaining = deadline - time.monotonic()
        if remaining <= 0:
            raise AssertionError(f"Timed out waiting for WS events {want_types - seen}; saw {seen}")
        msg = json.loads(ws.recv(timeout=remaining))
        assert isinstance(msg.get("type"), str)
        if msg["type"] != "hello":
            assert isinstance(msg.get("ts"), (int, float))
            assert "data" in msg
        seen.add(msg["type"])
        events.append(msg)
    return events


# ---- 1. EventBus live delivery over /ws ---------------------------------------------------------


def test_eventbus_live_delivery_over_ws(server: OrqisServer, api_client: httpx.Client) -> None:
    with ws_connect(server.ws_url("/ws"), open_timeout=5) as ws:
        hello = json.loads(ws.recv(timeout=5))
        assert hello["type"] == "hello"

        # Settings, Projects, Tools, Agents, Models
        assert api_client.put("/api/settings", json={"threads": 4}).status_code == 200
        assert api_client.post("/api/projects", json={"name": "WS Project"}).status_code == 201
        assert api_client.put("/api/tools/groups/shell", json={"permission": "deny"}).status_code == 200
        r_tool = api_client.post("/api/tools/run", json={"name": "list_directory", "args": {"path": "."}})
        assert r_tool.status_code == 200
        assert api_client.post("/api/agents", json={"name": "WS Agent"}).status_code == 201
        assert api_client.put("/api/models/coding/config", json={"ctx": 4096}).status_code == 200
        assert api_client.post("/api/models/small/load").status_code == 200

        _collect_ws_events(
            ws,
            {
                "resources.sample",
                "settings.changed",
                "projects.changed",
                "tools.changed",
                "tool.activity",
                "agents.changed",
                "models.changed",
                "model.state",
            },
        )

        # Chat events
        assert api_client.post("/api/chat", json={"text": "Stream test", "model": "small"}).status_code == 202
        _collect_ws_events(ws, {"chat.started", "chat.delta", "chat.done"})

        # Run events (approvals=False so it completes automatically)
        assert api_client.post("/api/runs", json={"prompt": "Analyze", "approvals": False}).status_code == 202
        _collect_ws_events(
            ws,
            {"run.created", "run.planned", "route.decided", "step.status", "step.delta", "run.done"},
        )

        # Image events
        assert api_client.post("/api/images/setup").status_code == 202
        assert api_client.post("/api/images/models/sd-turbo/download").status_code == 202
        _collect_ws_events(ws, {"images.setup", "images.download", "images.changed"})
        assert api_client.post("/api/images/generate", json={"prompt": "sunset", "seed": 1}).status_code == 202
        _collect_ws_events(ws, {"image.started", "image.progress", "image.created", "image.done"})

        # Assistant events
        assert api_client.put("/api/assistant/settings", json={"speed": 1.05}).status_code == 200
        assert api_client.post("/api/assistant/setup").status_code == 202
        _collect_ws_events(ws, {"assistant.settings", "assistant.setup"})
        _poll(lambda: api_client.get("/api/assistant/status").json()["setup"]["state"] == "done", desc="assistant setup")
        assert api_client.post("/api/assistant/turn", json={"text": "Hello"}).status_code == 202
        _collect_ws_events(ws, {"assistant.state", "assistant.started", "assistant.delta", "assistant.done"})


# ---- 2. SQLite WAL, schema, foreign_keys=ON cascade ---------------------------------------------


def test_sqlite_wal_schema_and_foreign_keys_cascade(server: OrqisServer, api_client: httpx.Client) -> None:
    db_path = server.data_dir / "orqis.db"
    assert db_path.is_file()

    with sqlite3.connect(db_path) as conn:
        mode = conn.execute("PRAGMA journal_mode").fetchone()[0]
        assert str(mode).lower() == "wal"

        tables = {
            r[0]
            for r in conn.execute("SELECT name FROM sqlite_master WHERE type='table'").fetchall()
        }
        assert {"conversations", "messages", "runs", "projects", "assistant_memories"} <= tables

        indexes = {
            r[0]
            for r in conn.execute("SELECT name FROM sqlite_master WHERE type='index'").fetchall()
        }
        assert {"idx_messages_conversation", "idx_runs_conversation", "idx_conversations_project"} <= indexes

    # Create a conversation + message via API, then attach a memory referencing that message.
    chat = api_client.post("/api/chat", json={"text": "Cascade check", "model": "small"}).json()
    cid = chat["conversation_id"]
    uid = chat["user_message_id"]
    _poll(
        lambda: api_client.get(f"/api/conversations/{cid}").json()["messages"][-1]["status"] != "streaming",
        desc="chat done",
    )

    with sqlite3.connect(db_path) as conn:
        conn.execute(
            "INSERT INTO assistant_memories (key, text, source_message, updated_at) VALUES (?, ?, ?, ?)",
            ("cascade_pref", "Prefers concise replies", uid, time.time()),
        )
        conn.commit()

    assert len(api_client.get("/api/assistant/memories").json()["memories"]) == 1
    assert api_client.delete(f"/api/conversations/{cid}").status_code == 200

    # Because foreign_keys=ON, deleting the conversation cascades to messages and assistant_memories.
    with sqlite3.connect(db_path) as conn:
        assert conn.execute("SELECT COUNT(*) FROM messages WHERE conversation_id = ?", (cid,)).fetchone()[0] == 0
        assert conn.execute("SELECT COUNT(*) FROM assistant_memories WHERE key = 'cascade_pref'").fetchone()[0] == 0


# ---- 3. Pre-M4 migration & startup crash recovery -----------------------------------------------


def test_pre_m4_migration_and_startup_crash_recovery(server_factory, tmp_path: Path) -> None:
    data = tmp_path / "migrated_data"
    data.mkdir(parents=True, exist_ok=True)
    db_path = data / "orqis.db"

    # Build a pre-M4 database (messages table WITHOUT tool_calls) + crashed streaming/running/awaiting state.
    now = time.time()
    with sqlite3.connect(db_path) as conn:
        conn.executescript(
            """
            CREATE TABLE conversations (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                kind TEXT NOT NULL DEFAULT 'chat',
                project TEXT,
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL
            );
            CREATE TABLE messages (
                id TEXT PRIMARY KEY,
                conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
                role TEXT NOT NULL,
                content TEXT NOT NULL DEFAULT '',
                reasoning TEXT NOT NULL DEFAULT '',
                model_id TEXT,
                route_reason TEXT,
                status TEXT NOT NULL DEFAULT 'complete',
                error TEXT,
                stats TEXT,
                attachments TEXT,
                created_at REAL NOT NULL
            );
            CREATE TABLE runs (
                id TEXT PRIMARY KEY,
                conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
                message_id TEXT NOT NULL,
                status TEXT NOT NULL,
                data TEXT NOT NULL,
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL
            );
            CREATE TABLE projects (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                folder TEXT,
                description TEXT NOT NULL DEFAULT '',
                instructions TEXT NOT NULL DEFAULT '',
                memory TEXT NOT NULL DEFAULT '[]',
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL
            );
            CREATE TABLE assistant_memories (
                key TEXT PRIMARY KEY,
                text TEXT NOT NULL,
                source_message TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
                updated_at REAL NOT NULL
            );
            """
        )
        conn.execute(
            "INSERT INTO conversations VALUES ('conv_crash', 'Crashed Task', 'task', NULL, ?, ?)",
            (now, now),
        )
        conn.execute(
            "INSERT INTO messages (id, conversation_id, role, content, status, created_at) "
            "VALUES ('msg_stream', 'conv_crash', 'assistant', 'partial...', 'streaming', ?)",
            (now,),
        )
        run_running_data = {
            "id": "run_running",
            "conversation_id": "conv_crash",
            "message_id": "msg_stream",
            "prompt": "crashed run",
            "title": "Crashed Run",
            "status": "running",
            "approvals": False,
            "steps": [
                {
                    "id": "s1", "title": "Step 1", "short": "Step 1",
                    "agent": "data", "instructions": "x", "status": "done",
                },
                {
                    "id": "s2", "title": "Step 2", "short": "Step 2",
                    "agent": "writing", "instructions": "y", "status": "running",
                },
            ],
            "created_at": now,
            "updated_at": now,
        }
        run_awaiting_data = {
            "id": "run_awaiting",
            "conversation_id": "conv_crash",
            "message_id": "msg_stream",
            "prompt": "awaiting run",
            "title": "Awaiting Run",
            "status": "awaiting",
            "approvals": True,
            "steps": [
                {
                    "id": "s1", "title": "Step 1", "short": "Step 1",
                    "agent": "writing", "instructions": "z", "status": "awaiting",
                },
            ],
            "created_at": now,
            "updated_at": now,
        }
        conn.execute(
            "INSERT INTO runs VALUES ('run_running', 'conv_crash', 'msg_stream', 'running', ?, ?, ?)",
            (json.dumps(run_running_data), now, now),
        )
        conn.execute(
            "INSERT INTO runs VALUES ('run_awaiting', 'conv_crash', 'msg_stream', 'awaiting', ?, ?, ?)",
            (json.dumps(run_awaiting_data), now, now),
        )
        conn.commit()

    srv = server_factory(data_dir=data)
    with srv.client() as client:
        conv = client.get("/api/conversations/conv_crash").json()
        assert conv["messages"][0]["status"] == "cancelled"

        r1 = client.get("/api/runs/run_running").json()
        assert r1["status"] == "stopped"
        assert [s["status"] for s in r1["steps"]] == ["done", "cancelled"]

        r2 = client.get("/api/runs/run_awaiting").json()
        assert r2["status"] == "stopped"
        assert [s["status"] for s in r2["steps"]] == ["cancelled"]

    with sqlite3.connect(db_path) as conn:
        cols = {row[1] for row in conn.execute("PRAGMA table_info(messages)").fetchall()}
        assert "tool_calls" in cols

    # If golden pre-M4 fixture exists from p1-fixtures, verify migration against it too.
    pre_m4_fixture = FIXTURES_DIR / "orqis_data" / "orqis_pre_m4.db"
    if pre_m4_fixture.is_file():
        data2 = tmp_path / "fixture_migrated_data"
        data2.mkdir(parents=True, exist_ok=True)
        shutil.copy2(pre_m4_fixture, data2 / "orqis.db")
        srv2 = server_factory(data_dir=data2)
        with srv2.client() as client2:
            assert client2.get("/api/conversations").status_code == 200
        with sqlite3.connect(data2 / "orqis.db") as conn2:
            cols2 = {row[1] for row in conn2.execute("PRAGMA table_info(messages)").fetchall()}
            assert "tool_calls" in cols2


# ---- 4. Bidirectional .orqis/ JSON/JSONL/SQLite roundtrip ----------------------------------------


def test_bidirectional_orqis_write_restart_roundtrip(server_factory, tmp_path: Path) -> None:
    data = tmp_path / "rt_data"
    configs = seed_configs_dir(tmp_path / "rt_configs")
    models = seed_models_dir(tmp_path / "rt_models", configs)

    srv1 = server_factory(data_dir=data, models_dir=models, config_dir=configs)
    with srv1.client() as c1:
        assert c1.put(
            "/api/settings",
            json={"threads": 6, "batch_size": 512, "gpu_layers": 20},
        ).status_code == 200
        assert c1.post("/api/agents", json={"name": "Persisted Agent", "description": "Saved"}).status_code == 201
        assert c1.put(
            "/api/orchestration",
            json={"router": "adaptive", "residency_policy": "workflow", "preload": False},
        ).status_code == 200
        assert c1.put("/api/models/coding/config", json={"ctx": 4096}).status_code == 200
        assert c1.post("/api/models/small/profile").status_code == 202
        _poll(
            lambda: next(m for m in c1.get("/api/models").json()["models"] if m["id"] == "small").get("profile"),
            desc="profile saved",
        )
        assert c1.put("/api/tools/groups/shell", json={"permission": "deny"}).status_code == 200
        assert c1.put("/api/assistant/settings", json={"speed": 1.2}).status_code == 200
        proj = c1.post("/api/projects", json={"name": "Persisted Proj"}).json()
        chat = c1.post(
            "/api/chat",
            json={"text": "Persist me", "model": "small", "project_id": proj["id"]},
        ).json()
        _poll(
            lambda: (
                c1.get(f"/api/conversations/{chat['conversation_id']}").json()["messages"][-1]["status"]
                != "streaming"
            ),
            desc="chat saved",
        )

        assert c1.post("/api/images/setup").status_code == 202
        assert c1.post("/api/images/models/sd-turbo/download").status_code == 202
        _poll(lambda: c1.get("/api/images").json()["ready"] is True, desc="image model ready")
        assert c1.post("/api/images/generate", json={"prompt": "persisted fox", "seed": 42}).status_code == 202
        _poll(
            lambda: (
                c1.get("/api/images").json()["active"] is None
                and len(c1.get("/api/images/gallery").json()["images"]) >= 1
            ),
            desc="gallery written",
        )
    srv1.stop()

    # Verify JSON/JSONL files written on disk.
    assert json.loads((data / "settings.json").read_text(encoding="utf-8"))["threads"] == 6
    assert "persisted-agent" in json.loads((data / "agents.json").read_text(encoding="utf-8"))
    assert json.loads((data / "orchestration.json").read_text(encoding="utf-8"))["router"] == "adaptive"
    assert json.loads((data / "model_overrides.json").read_text(encoding="utf-8"))["coding"]["ctx"] == 4096
    assert "small" in json.loads((data / "profiles.json").read_text(encoding="utf-8"))
    assert json.loads((data / "tools.json").read_text(encoding="utf-8"))["permissions"]["shell"] == "deny"
    assert json.loads((data / "assistant.json").read_text(encoding="utf-8"))["speed"] == 1.2
    gallery_lines = (data / "images" / "gallery.jsonl").read_text(encoding="utf-8").splitlines()
    assert len(gallery_lines) >= 1 and json.loads(gallery_lines[0])["seed"] == 42

    # Start a second server pointing to the exact same directories and verify everything reloads.
    srv2 = server_factory(data_dir=data, models_dir=models, config_dir=configs)
    with srv2.client() as c2:
        assert c2.get("/api/settings").json()["threads"] == 6
        assert any(a["id"] == "persisted-agent" for a in c2.get("/api/agents").json()["agents"])
        assert c2.get("/api/orchestration").json()["router"] == "adaptive"
        by_id = {m["id"]: m for m in c2.get("/api/models").json()["models"]}
        assert by_id["coding"]["ctx"] == 4096
        assert by_id["small"]["profile"] is not None
        assert next(g for g in c2.get("/api/tools").json()["groups"] if g["id"] == "shell")["effective"] == "deny"
        assert c2.get("/api/assistant/settings").json()["speed"] == 1.2
        assert any(p["id"] == proj["id"] for p in c2.get("/api/projects").json()["projects"])
        assert c2.get(f"/api/conversations/{chat['conversation_id']}").status_code == 200
        assert len(c2.get("/api/images/gallery").json()["images"]) >= 1
    srv2.stop()


def test_seeded_orqis_data_read_roundtrip(server_factory, tmp_path: Path) -> None:
    """Seed all 11 .orqis/ JSON/JSONL files + orqis.db and verify API reads and mutates them cleanly."""
    data = tmp_path / "seeded_data"
    (data / "images").mkdir(parents=True, exist_ok=True)
    (data / "ollama").mkdir(parents=True, exist_ok=True)
    (data / "scratch").mkdir(parents=True, exist_ok=True)

    # Create a real PNG referenced by gallery.jsonl so /api/images/gallery includes it.
    img_path = data / "scratch" / "seeded-1.png"
    img_path.write_bytes(PNG_BYTES)

    (data / "settings.json").write_text(json.dumps({"threads": 5, "gpu_layers": 33}), encoding="utf-8")
    (data / "agents.json").write_text(
        json.dumps({"custom-seed": {"name": "Seeded Agent", "role": "Custom", "model": "small", "tools": []}}),
        encoding="utf-8",
    )
    (data / "orchestration.json").write_text(
        json.dumps({"router": "adaptive", "residency_policy": "lru", "preload": False, "approvals": False}),
        encoding="utf-8",
    )
    (data / "routing_stats.json").write_text(
        json.dumps({
            "models": {
                "small": {
                    "gen_tps": 80.0, "gen_n": 3, "prefill_tps": 1200.0,
                    "prefill_n": 3, "load_s": 0.4, "load_n": 2,
                },
            },
            "agents": {"data": {"prompt_tokens": 100, "completion_tokens": 40, "n": 2}},
        }),
        encoding="utf-8",
    )
    (data / "model_overrides.json").write_text(json.dumps({"small": {"ctx": 2048}}), encoding="utf-8")
    (data / "profiles.json").write_text(
        json.dumps({
            "small": {
                "load_s": 0.2, "warmup_s": 0.1, "vram_gb": 1.8, "vram_source": "measured",
                "ttft_ms": 12.0, "tok_s": 55.0, "prompt_tok_s": 900.0, "completion_tokens": 20,
                "ctx": 2048, "gpu_layers": 33, "runtime_build": "fake-1", "measured_at": 1700000000.0,
            }
        }),
        encoding="utf-8",
    )
    (data / "tools.json").write_text(
        json.dumps({"permissions": {"shell": "deny"}, "enabled": {"shell": True}, "roots": [], "snapshot": False}),
        encoding="utf-8",
    )
    (data / "assistant.json").write_text(
        json.dumps({
            "wake_phrase": "Hey Computer", "voice": 4, "speed": 1.15,
            "auto_memory": False, "followup_seconds": 25, "wake_threshold": 0.4,
        }),
        encoding="utf-8",
    )
    (data / "assistant-browser.json").write_text(
        json.dumps({
            "origin": "chrome-extension://" + "a" * 32,
            "digest": hashlib.sha256(b"seeded-token").hexdigest(),
            "name": "Seeded Browser",
        }),
        encoding="utf-8",
    )
    (data / "images" / "gallery.jsonl").write_text(
        json.dumps({
            "id": "img_seed1", "path": str(img_path), "prompt": "seeded art", "negative_prompt": "",
            "width": 512, "height": 512, "steps": 1, "guidance": 0.0, "seed": 1,
            "model": "sd-turbo", "model_name": "SD-Turbo", "load_s": 0.01, "generate_s": 0.01,
            "device": "Fake", "source": "page", "created_at": 1700000000.0,
        }) + "\n",
        encoding="utf-8",
    )
    (data / "ollama" / "digests.json").write_text(json.dumps({"/fake/blob|12|1": "deadbeef"}), encoding="utf-8")

    now = time.time()
    with sqlite3.connect(data / "orqis.db") as conn:
        conn.executescript(
            """
            CREATE TABLE conversations (
                id TEXT PRIMARY KEY,
                title TEXT NOT NULL,
                kind TEXT NOT NULL DEFAULT 'chat',
                project TEXT,
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL
            );
            CREATE TABLE messages (
                id TEXT PRIMARY KEY,
                conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
                role TEXT NOT NULL,
                content TEXT NOT NULL DEFAULT '',
                reasoning TEXT NOT NULL DEFAULT '',
                model_id TEXT,
                route_reason TEXT,
                status TEXT NOT NULL DEFAULT 'complete',
                error TEXT,
                stats TEXT,
                attachments TEXT,
                created_at REAL NOT NULL,
                tool_calls TEXT
            );
            CREATE TABLE runs (
                id TEXT PRIMARY KEY,
                conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
                message_id TEXT NOT NULL,
                status TEXT NOT NULL,
                data TEXT NOT NULL,
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL
            );
            CREATE TABLE projects (
                id TEXT PRIMARY KEY,
                name TEXT NOT NULL,
                folder TEXT,
                description TEXT NOT NULL DEFAULT '',
                instructions TEXT NOT NULL DEFAULT '',
                memory TEXT NOT NULL DEFAULT '[]',
                created_at REAL NOT NULL,
                updated_at REAL NOT NULL
            );
            CREATE TABLE assistant_memories (
                key TEXT PRIMARY KEY,
                text TEXT NOT NULL,
                source_message TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
                updated_at REAL NOT NULL
            );
            """
        )
        conn.execute(
            "INSERT INTO projects VALUES ('proj_seed', 'Seeded Project', NULL, 'desc', '', '[\"fact\"]', ?, ?)",
            (now, now),
        )
        conn.execute(
            "INSERT INTO conversations VALUES ('conv_seed', 'Seeded Chat', 'assistant', 'proj_seed', ?, ?)",
            (now, now),
        )
        conn.execute(
            "INSERT INTO messages (id, conversation_id, role, content, status, created_at) "
            "VALUES ('msg_seed', 'conv_seed', 'user', 'I prefer concise answers', 'complete', ?)",
            (now,),
        )
        conn.execute(
            "INSERT INTO assistant_memories VALUES ('style', 'Concise answers', 'msg_seed', ?)",
            (now,),
        )
        conn.commit()

    srv = server_factory(data_dir=data)
    with srv.client() as c:
        assert c.get("/api/settings").json()["threads"] == 5
        assert any(a["id"] == "custom-seed" for a in c.get("/api/agents").json()["agents"])
        assert c.get("/api/orchestration").json()["router"] == "adaptive"
        stats = c.get("/api/routing/stats").json()
        assert stats["models"]["small"]["gen_tps"] == 80.0
        assert stats["agents"]["data"]["n"] == 2
        small = next(m for m in c.get("/api/models").json()["models"] if m["id"] == "small")
        assert small["ctx"] == 2048 and small["profile"]["tok_s"] == 55.0
        assert c.get("/api/tools").json()["snapshot"] is False
        assert c.get("/api/assistant/settings").json()["wake_phrase"] == "Hey Computer"
        assert c.get("/api/assistant/status").json()["browser"]["paired"] is True
        assert c.get("/api/images/gallery").json()["images"][0]["id"] == "img_seed1"
        assert c.get("/api/projects/proj_seed").json()["name"] == "Seeded Project"
        assert c.get("/api/conversations/conv_seed").json()["messages"][0]["id"] == "msg_seed"
        mems = c.get("/api/assistant/memories").json()["memories"]
        assert len(mems) == 1 and mems[0]["key"] == "style"
        upd_mem = c.put("/api/assistant/memories/style", json={"text": "Very concise answers"})
        assert upd_mem.status_code == 200 and upd_mem.json()["memories"][0]["text"] == "Very concise answers"

    # Also test against golden p1-fixtures if present.
    golden_data = FIXTURES_DIR / "orqis_data"
    if (golden_data / "orqis.db").is_file():
        data_g = tmp_path / "golden_data"
        shutil.copytree(golden_data, data_g)
        srv_g = server_factory(data_dir=data_g)
        with srv_g.client() as cg:
            assert cg.get("/api/settings").status_code == 200
            assert cg.get("/api/orchestration").status_code == 200
            assert cg.get("/api/conversations").status_code == 200
            assert cg.get("/api/projects").status_code == 200
            assert cg.get("/api/assistant/memories").status_code == 200
