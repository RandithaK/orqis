#!/usr/bin/env python3
"""Deterministic generator for golden `.orqis/` fixtures (SQLite + JSON/JSONL).

Generates:
  - orqis.db                  (golden 5-table WAL SQLite database)
  - orqis_pre_m4.db           (pre-M4 schema missing messages.tool_calls + active crash-recovery rows)
  - settings.json
  - agents.json
  - orchestration.json
  - routing_stats.json
  - model_overrides.json
  - profiles.json
  - tools.json
  - assistant.json
  - assistant-browser.json
  - images/gallery.jsonl
  - ollama/digests.json
  - assistant-runtime/ready.json
  - assistant-runtime/vision-profile.json
"""

from __future__ import annotations

import argparse
import hashlib
import json
import sqlite3
from pathlib import Path
from typing import Any

BASE_TS = 1765800000.0

GOLDEN_SCHEMA = """
CREATE TABLE IF NOT EXISTS conversations (
    id          TEXT PRIMARY KEY,
    title       TEXT NOT NULL,
    kind        TEXT NOT NULL DEFAULT 'chat',
    project     TEXT,
    created_at  REAL NOT NULL,
    updated_at  REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS messages (
    id              TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    role            TEXT NOT NULL,
    content         TEXT NOT NULL DEFAULT '',
    reasoning       TEXT NOT NULL DEFAULT '',
    model_id        TEXT,
    route_reason    TEXT,
    status          TEXT NOT NULL DEFAULT 'complete',
    error           TEXT,
    stats           TEXT,
    attachments     TEXT,
    created_at      REAL NOT NULL,
    tool_calls      TEXT
);
CREATE INDEX IF NOT EXISTS idx_messages_conversation ON messages(conversation_id, created_at);
CREATE TABLE IF NOT EXISTS runs (
    id              TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    message_id      TEXT NOT NULL,
    status          TEXT NOT NULL,
    data            TEXT NOT NULL,
    created_at      REAL NOT NULL,
    updated_at      REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_runs_conversation ON runs(conversation_id);
CREATE TABLE IF NOT EXISTS projects (
    id           TEXT PRIMARY KEY,
    name         TEXT NOT NULL,
    folder       TEXT,
    description  TEXT NOT NULL DEFAULT '',
    instructions TEXT NOT NULL DEFAULT '',
    memory       TEXT NOT NULL DEFAULT '[]',
    created_at   REAL NOT NULL,
    updated_at   REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_conversations_project ON conversations(project);
CREATE TABLE IF NOT EXISTS assistant_memories (
    key            TEXT PRIMARY KEY,
    text           TEXT NOT NULL,
    source_message TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    updated_at     REAL NOT NULL
);
"""

# Pre-M4 schema: `messages` table lacks the `tool_calls` column.
PRE_M4_SCHEMA = """
CREATE TABLE IF NOT EXISTS conversations (
    id          TEXT PRIMARY KEY,
    title       TEXT NOT NULL,
    kind        TEXT NOT NULL DEFAULT 'chat',
    project     TEXT,
    created_at  REAL NOT NULL,
    updated_at  REAL NOT NULL
);
CREATE TABLE IF NOT EXISTS messages (
    id              TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    role            TEXT NOT NULL,
    content         TEXT NOT NULL DEFAULT '',
    reasoning       TEXT NOT NULL DEFAULT '',
    model_id        TEXT,
    route_reason    TEXT,
    status          TEXT NOT NULL DEFAULT 'complete',
    error           TEXT,
    stats           TEXT,
    attachments     TEXT,
    created_at      REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_messages_conversation ON messages(conversation_id, created_at);
CREATE TABLE IF NOT EXISTS runs (
    id              TEXT PRIMARY KEY,
    conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
    message_id      TEXT NOT NULL,
    status          TEXT NOT NULL,
    data            TEXT NOT NULL,
    created_at      REAL NOT NULL,
    updated_at      REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_runs_conversation ON runs(conversation_id);
CREATE TABLE IF NOT EXISTS projects (
    id           TEXT PRIMARY KEY,
    name         TEXT NOT NULL,
    folder       TEXT,
    description  TEXT NOT NULL DEFAULT '',
    instructions TEXT NOT NULL DEFAULT '',
    memory       TEXT NOT NULL DEFAULT '[]',
    created_at   REAL NOT NULL,
    updated_at   REAL NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_conversations_project ON conversations(project);
CREATE TABLE IF NOT EXISTS assistant_memories (
    key            TEXT PRIMARY KEY,
    text           TEXT NOT NULL,
    source_message TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    updated_at     REAL NOT NULL
);
"""


def _write_json(path: Path, payload: Any) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    path.write_text(json.dumps(payload, indent=2) + "\n", encoding="utf-8")


def _open_fresh_db(path: Path, schema: str) -> sqlite3.Connection:
    for suffix in ("", "-wal", "-shm"):
        p = Path(f"{path}{suffix}")
        if p.exists():
            p.unlink()
    conn = sqlite3.connect(path)
    conn.execute("PRAGMA journal_mode=WAL")
    conn.execute("PRAGMA foreign_keys=ON")
    conn.executescript(schema)
    return conn


def build_golden_db(path: Path) -> None:
    conn = _open_fresh_db(path, GOLDEN_SCHEMA)
    try:
        conn.execute(
            "INSERT INTO projects VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            (
                "proj_sales00000001",
                "Sales Analysis",
                "/workspace/sales",
                "Quarterly regional sales analysis and reporting.",
                "Currency is GBP. Round growth percentages to 1 decimal place.",
                json.dumps([
                    "Regions are North, South, East, West, and Online.",
                    "Q2 included a one-off 48k GBP bulk order.",
                ]),
                BASE_TS,
                BASE_TS + 120.0,
            ),
        )
        conn.execute(
            "INSERT INTO projects VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            (
                "proj_docs00000002",
                "Documentation Audit",
                None,
                "Internal specification review notes.",
                "Highlight missing schema fields.",
                json.dumps([]),
                BASE_TS + 10.0,
                BASE_TS + 10.0,
            ),
        )

        conn.execute(
            "INSERT INTO conversations VALUES (?, ?, ?, ?, ?, ?)",
            ("conv_chat00000001", "Q3 Sales Summary", "chat", "proj_sales00000001", BASE_TS + 20.0, BASE_TS + 35.0),
        )
        conn.execute(
            "INSERT INTO conversations VALUES (?, ?, ?, ?, ?, ?)",
            ("conv_task00000002", "Monthly Revenue Report", "task", "proj_sales00000001", BASE_TS + 40.0, BASE_TS + 120.0),
        )
        conn.execute(
            "INSERT INTO conversations VALUES (?, ?, ?, ?, ?, ?)",
            ("conv_asst00000003", "Assistant session", "assistant", None, BASE_TS + 130.0, BASE_TS + 145.0),
        )

        user_attachments = [{"name": "sales.csv", "content": "region,revenue\nOnline,452000\nNorth,418000\n"}]
        asst_stats = {
            "ttft_ms": 48.0,
            "tok_s": 108.4,
            "prompt_tok_s": 1420.0,
            "completion_tokens": 112,
            "prompt_tokens": 540,
            "switch_s": 0.0,
            "total_s": 1.15,
            "finish_reason": "stop",
            "thinking": True,
        }
        tool_calls = [
            {
                "id": "call_inspect_01",
                "name": "inspect_table",
                "title": "Inspecting sales.csv",
                "args": {"path": "sales.csv", "sample_rows": 5},
                "status": "ok",
                "error": None,
                "preview": "2 rows x 2 columns (region, revenue)",
                "duration_ms": 18,
                "files": [],
                "files_abs": [],
                "snapshot": None,
                "approval": None,
            }
        ]

        messages = [
            (
                "msg_user00000001",
                "conv_chat00000001",
                "user",
                "Summarise top regions in sales.csv.",
                "",
                None,
                None,
                "complete",
                None,
                None,
                json.dumps(user_attachments),
                BASE_TS + 20.0,
                None,
            ),
            (
                "msg_asst00000002",
                "conv_chat00000001",
                "assistant",
                "Online leads at **452,000 GBP**, followed by North at **418,000 GBP**.",
                "Inspecting the attached CSV reveals two regions: Online and North.",
                "coding",
                "Tools enabled — routed to coding",
                "complete",
                None,
                json.dumps(asst_stats),
                None,
                BASE_TS + 35.0,
                json.dumps(tool_calls),
            ),
            (
                "msg_task_user001",
                "conv_task00000002",
                "user",
                "Analyse sales.csv and write a short Markdown brief.",
                "",
                None,
                None,
                "complete",
                None,
                None,
                None,
                BASE_TS + 40.0,
                None,
            ),
            (
                "msg_task_asst002",
                "conv_task00000002",
                "assistant",
                "I did this in 2 steps.",
                "",
                None,
                "multi-agent run",
                "complete",
                None,
                None,
                None,
                BASE_TS + 120.0,
                None,
            ),
            (
                "msg_asst_user003",
                "conv_asst00000003",
                "user",
                "Please keep spoken answers concise and under two sentences.",
                "",
                None,
                None,
                "complete",
                None,
                None,
                None,
                BASE_TS + 130.0,
                None,
            ),
            (
                "msg_asst_reply04",
                "conv_asst00000003",
                "assistant",
                "Understood. I will keep answers brief and direct.",
                "",
                "assistant",
                "assistant",
                "complete",
                None,
                json.dumps({"ttft_ms": 34.0, "tok_s": 88.0, "completion_tokens": 11, "finish_reason": "stop"}),
                None,
                BASE_TS + 145.0,
                None,
            ),
        ]
        conn.executemany(
            "INSERT INTO messages VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)",
            messages,
        )

        run_data = {
            "id": "run_000000000001",
            "conversation_id": "conv_task00000002",
            "message_id": "msg_task_asst002",
            "prompt": "Analyse sales.csv and write a short Markdown brief.",
            "title": "Analyse sales.csv and write a short Markdown brief.",
            "status": "done",
            "approvals": True,
            "error": None,
            "final": "Online grew fastest (+31.0%), reaching 452,000 GBP. See report.md.",
            "plan_s": 1.4,
            "attachments": [],
            "created_at": BASE_TS + 40.0,
            "updated_at": BASE_TS + 120.0,
            "finished_at": BASE_TS + 120.0,
            "project_id": "proj_sales00000001",
            "estimate": {
                "router": "adaptive",
                "policy": "workflow",
                "baseline_label": "static + lru",
                "plan": {
                    "total_s": 12.4,
                    "load_s": 2.3,
                    "exec_s": 10.1,
                    "switches": 1,
                    "steps": [
                        {"step_id": "s1", "label": "Inspect dataset", "model_id": "coding", "load_s": 2.3, "exec_s": 4.2, "evicted": []},
                        {"step_id": "s2", "label": "Write brief", "model_id": "coding", "load_s": 0.0, "exec_s": 5.9, "evicted": []},
                    ],
                },
                "baseline": {
                    "total_s": 15.8,
                    "load_s": 4.5,
                    "exec_s": 11.3,
                    "switches": 2,
                    "steps": [
                        {"step_id": "s1", "label": "Inspect dataset", "model_id": "coding", "load_s": 2.3, "exec_s": 4.2, "evicted": []},
                        {"step_id": "s2", "label": "Write brief", "model_id": "reasoning", "load_s": 2.2, "exec_s": 7.1, "evicted": ["coding"]},
                    ],
                },
                "actual": {"switches": 1, "load_s": 2.31, "hidden_load_s": 0.0},
            },
            "routes": [
                {
                    "id": "route_01",
                    "run_id": "run_000000000001",
                    "time": "12:00:42",
                    "step": "s1",
                    "agent": "data",
                    "model_id": "coding",
                    "reason": "Adaptive plan keeps coding resident across both steps",
                    "candidates": [
                        {"model_id": "coding", "score": 0.91, "est_s": 6.5, "switches": 1, "own": True},
                        {"model_id": "reasoning", "score": 0.74, "est_s": 9.3, "switches": 2, "own": False},
                    ],
                    "preferred": "coding",
                    "preloaded": False,
                    "router": "adaptive",
                    "switch_s": 2.31,
                    "evicted": [],
                }
            ],
            "steps": [
                {
                    "id": "s1",
                    "title": "Inspect sales dataset",
                    "short": "Inspect dataset",
                    "agent": "data",
                    "instructions": "Inspect sales.csv columns and totals.",
                    "depends_on": [],
                    "checkpoint": False,
                    "status": "done",
                    "model_id": "coding",
                    "output": "2 regions found: Online (452k), North (418k).",
                    "reasoning": "",
                    "tool_calls": tool_calls,
                    "files": [],
                    "files_abs": [],
                    "error": None,
                    "warning": None,
                    "tokens": 410,
                    "started_at": BASE_TS + 42.0,
                    "finished_at": BASE_TS + 78.0,
                },
                {
                    "id": "s2",
                    "title": "Write Markdown brief",
                    "short": "Write brief",
                    "agent": "writing",
                    "instructions": "Save a brief summary to report.md.",
                    "depends_on": ["s1"],
                    "checkpoint": True,
                    "status": "done",
                    "model_id": "coding",
                    "output": "Saved report.md.",
                    "reasoning": "",
                    "tool_calls": [
                        {
                            "id": "call_write_02",
                            "name": "write_file",
                            "title": "Writing report.md",
                            "args": {"path": "report.md", "content": "# Sales Brief\nOnline leads.\n"},
                            "status": "ok",
                            "error": None,
                            "preview": "Wrote 27 bytes",
                            "duration_ms": 6,
                            "files": ["report.md"],
                            "files_abs": ["/workspace/sales/report.md"],
                            "snapshot": "snap_0001",
                            "approval": "appr_0001",
                        }
                    ],
                    "files": ["report.md"],
                    "files_abs": ["/workspace/sales/report.md"],
                    "error": None,
                    "warning": None,
                    "tokens": 320,
                    "started_at": BASE_TS + 80.0,
                    "finished_at": BASE_TS + 118.0,
                },
            ],
        }
        conn.execute(
            "INSERT INTO runs VALUES (?, ?, ?, ?, ?, ?, ?)",
            (
                "run_000000000001",
                "conv_task00000002",
                "msg_task_asst002",
                "done",
                json.dumps(run_data),
                BASE_TS + 40.0,
                BASE_TS + 120.0,
            ),
        )

        conn.execute(
            "INSERT INTO assistant_memories VALUES (?, ?, ?, ?)",
            (
                "concise_replies",
                "User prefers brief answers under two sentences.",
                "msg_asst_user003",
                BASE_TS + 132.0,
            ),
        )
        conn.commit()
        conn.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    finally:
        conn.close()


def build_pre_m4_db(path: Path) -> None:
    """Build a pre-M4 DB without messages.tool_calls plus streaming/active rows for migration & crash recovery tests."""
    conn = _open_fresh_db(path, PRE_M4_SCHEMA)
    try:
        conn.execute(
            "INSERT INTO projects VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
            ("proj_pre_00000001", "Legacy Project", "/workspace/legacy", "Pre-M4 test project", "", "[]", BASE_TS, BASE_TS),
        )
        convs = [
            ("conv_pre_chat001", "Interrupted Chat", "chat", "proj_pre_00000001", BASE_TS, BASE_TS + 5.0),
            ("conv_pre_task002", "Interrupted Planning Run", "task", "proj_pre_00000001", BASE_TS + 10.0, BASE_TS + 15.0),
            ("conv_pre_task003", "Interrupted Running Run", "task", "proj_pre_00000001", BASE_TS + 20.0, BASE_TS + 25.0),
            ("conv_pre_task004", "Interrupted Awaiting Run", "task", None, BASE_TS + 30.0, BASE_TS + 35.0),
        ]
        conn.executemany("INSERT INTO conversations VALUES (?, ?, ?, ?, ?, ?)", convs)

        # Notice: 12 columns (no tool_calls column in pre-M4 schema).
        msgs = [
            ("msg_pre_user0001", "conv_pre_chat001", "user", "Start streaming reply", "", None, None, "complete", None, None, None, BASE_TS),
            ("msg_pre_stream02", "conv_pre_chat001", "assistant", "Partial chunk before crash", "", "small", "fast", "streaming", None, None, None, BASE_TS + 5.0),
            ("msg_pre_task0003", "conv_pre_task002", "assistant", "", "", None, "multi-agent run", "streaming", None, None, None, BASE_TS + 15.0),
            ("msg_pre_task0004", "conv_pre_task003", "assistant", "", "", None, "multi-agent run", "streaming", None, None, None, BASE_TS + 25.0),
            ("msg_pre_task0005", "conv_pre_task004", "assistant", "", "", None, "multi-agent run", "streaming", None, None, None, BASE_TS + 35.0),
        ]
        conn.executemany("INSERT INTO messages VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)", msgs)

        planning_run = {
            "id": "run_pre_planning",
            "conversation_id": "conv_pre_task002",
            "message_id": "msg_pre_task0003",
            "prompt": "Plan a migration check",
            "title": "Plan a migration check",
            "status": "planning",
            "approvals": True,
            "error": None,
            "final": "",
            "plan_s": None,
            "steps": [],
            "created_at": BASE_TS + 10.0,
            "updated_at": BASE_TS + 15.0,
        }
        running_run = {
            "id": "run_pre_running",
            "conversation_id": "conv_pre_task003",
            "message_id": "msg_pre_task0004",
            "prompt": "Execute multi-step workflow",
            "title": "Execute multi-step workflow",
            "status": "running",
            "approvals": True,
            "error": None,
            "final": "",
            "plan_s": 1.1,
            "steps": [
                {"id": "s1", "title": "Read files", "short": "Read", "agent": "data", "instructions": "Read", "depends_on": [], "checkpoint": False, "status": "done"},
                {"id": "s2", "title": "Run analysis", "short": "Analyse", "agent": "analysis", "instructions": "Analyse", "depends_on": ["s1"], "checkpoint": False, "status": "running"},
                {"id": "s3", "title": "Load reviewer", "short": "Review", "agent": "reviewer", "instructions": "Review", "depends_on": ["s2"], "checkpoint": False, "status": "loading"},
                {"id": "s4", "title": "Write report", "short": "Write", "agent": "writing", "instructions": "Write", "depends_on": ["s3"], "checkpoint": True, "status": "pending"},
            ],
            "created_at": BASE_TS + 20.0,
            "updated_at": BASE_TS + 25.0,
        }
        awaiting_run = {
            "id": "run_pre_awaiting",
            "conversation_id": "conv_pre_task004",
            "message_id": "msg_pre_task0005",
            "prompt": "Await checkpoint approval",
            "title": "Await checkpoint approval",
            "status": "awaiting",
            "approvals": True,
            "error": None,
            "final": "",
            "plan_s": 0.9,
            "steps": [
                {"id": "s1", "title": "Prepare diff", "short": "Prepare", "agent": "coding", "instructions": "Prepare", "depends_on": [], "checkpoint": False, "status": "done"},
                {"id": "s2", "title": "Apply changes", "short": "Apply", "agent": "writing", "instructions": "Apply", "depends_on": ["s1"], "checkpoint": True, "status": "awaiting"},
            ],
            "created_at": BASE_TS + 30.0,
            "updated_at": BASE_TS + 35.0,
        }

        conn.executemany(
            "INSERT INTO runs VALUES (?, ?, ?, ?, ?, ?, ?)",
            [
                ("run_pre_planning", "conv_pre_task002", "msg_pre_task0003", "planning", json.dumps(planning_run), BASE_TS + 10.0, BASE_TS + 15.0),
                ("run_pre_running", "conv_pre_task003", "msg_pre_task0004", "running", json.dumps(running_run), BASE_TS + 20.0, BASE_TS + 25.0),
                ("run_pre_awaiting", "conv_pre_task004", "msg_pre_task0005", "awaiting", json.dumps(awaiting_run), BASE_TS + 30.0, BASE_TS + 35.0),
            ],
        )
        conn.execute(
            "INSERT INTO assistant_memories VALUES (?, ?, ?, ?)",
            ("pre_m4_pref", "Legacy user preference.", "msg_pre_user0001", BASE_TS + 1.0),
        )
        conn.commit()
        conn.execute("PRAGMA wal_checkpoint(TRUNCATE)")
    finally:
        conn.close()


def generate_json_fixtures(out_dir: Path) -> None:
    _write_json(
        out_dir / "settings.json",
        {
            "vram_budget_gb": 7.5,
            "ram_budget_gb": 24.0,
            "threads": 6,
            "batch_size": 512,
            "gpu_layers": 99,
            "flash_attn": True,
        },
    )

    _write_json(
        out_dir / "agents.json",
        {
            "coding": {
                "model": "coding",
                "tools": ["fs.read", "fs.write", "python"],
                "active": True,
            },
            "custom-analyst": {
                "name": "Custom SQL Analyst",
                "role": "Custom",
                "model": "reasoning",
                "tools": ["fs.read", "spreadsheet"],
                "description": "Analyses tabular exports and SQL schemas.",
                "instructions": "Always report row counts before summarising.",
                "active": True,
            },
        },
    )

    _write_json(
        out_dir / "orchestration.json",
        {
            "router": "adaptive",
            "residency_policy": "workflow",
            "preload": True,
            "approvals": True,
        },
    )

    _write_json(
        out_dir / "routing_stats.json",
        {
            "models": {
                "small": {
                    "gen_tps": 152.4,
                    "gen_n": 14,
                    "prefill_tps": 2150.0,
                    "prefill_n": 10,
                    "load_s": 1.85,
                    "load_n": 4,
                },
                "coding": {
                    "gen_tps": 104.8,
                    "gen_n": 9,
                    "prefill_tps": 1680.5,
                    "prefill_n": 8,
                    "load_s": 2.31,
                    "load_n": 3,
                },
                "reasoning": {
                    "gen_tps": 66.2,
                    "gen_n": 6,
                    "prefill_tps": 1120.0,
                    "prefill_n": 5,
                    "load_s": 3.42,
                    "load_n": 2,
                },
            },
            "agents": {
                "data": {"prompt_tokens": 1840.0, "completion_tokens": 310.0, "n": 7},
                "coding": {"prompt_tokens": 2450.0, "completion_tokens": 520.0, "n": 5},
            },
        },
    )

    _write_json(
        out_dir / "model_overrides.json",
        {
            "small": {"ctx": 8192, "gpu_layers": 99},
            "coding": {"ctx": 16384, "gpu_layers": 99},
        },
    )

    _write_json(
        out_dir / "profiles.json",
        {
            "small": {
                "load_s": 1.85,
                "warmup_s": 0.42,
                "vram_gb": 2.45,
                "vram_source": "runtime",
                "ttft_ms": 62,
                "tok_s": 152.4,
                "prompt_tok_s": 2150.0,
                "completion_tokens": 192,
                "ctx": 8192,
                "gpu_layers": 99,
                "runtime_build": "llama.cpp-b12844",
                "measured_at": BASE_TS,
            },
            "coding": {
                "load_s": 2.31,
                "warmup_s": 0.55,
                "vram_gb": 3.92,
                "vram_source": "nvml-delta",
                "ttft_ms": 94,
                "tok_s": 104.8,
                "prompt_tok_s": 1680.5,
                "completion_tokens": 192,
                "ctx": 16384,
                "gpu_layers": 99,
                "runtime_build": "llama.cpp-b12844",
                "measured_at": BASE_TS + 100.0,
            },
        },
    )

    _write_json(
        out_dir / "tools.json",
        {
            "permissions": {
                "browser": "allow",
                "desktop": "allow",
                "fs.read": "allow",
                "fs.write": "ask",
                "fs.delete": "ask",
                "python": "allow",
                "shell": "ask",
                "spreadsheet": "allow",
                "image": "allow",
            },
            "enabled": {
                "browser": True,
                "desktop": True,
                "fs.read": True,
                "fs.write": True,
                "fs.delete": True,
                "python": True,
                "shell": False,
                "spreadsheet": True,
                "image": True,
            },
            "roots": [{"path": "/workspace/sales", "mode": "readwrite"}],
            "snapshot": True,
        },
    )

    _write_json(
        out_dir / "assistant.json",
        {
            "wake_phrase": "Hey Orquis",
            "voice": 3,
            "speed": 1.0,
            "auto_memory": True,
            "followup_seconds": 30,
            "wake_threshold": 0.35,
        },
    )

    browser_digest = hashlib.sha256(b"test-browser-token").hexdigest()
    _write_json(
        out_dir / "assistant-browser.json",
        {
            "origin": "chrome-extension://abcdefghijklmnopabcdefghijklmnop",
            "digest": browser_digest,
            "name": "Chrome Test Profile",
        },
    )

    gallery_entries = [
        {
            "id": "img_000000000001",
            "path": "/workspace/sales/images/fox-logo.png",
            "prompt": "a minimalist fox logo, flat vector, orange on white, centered",
            "negative_prompt": "",
            "width": 512,
            "height": 512,
            "steps": 1,
            "guidance": 0.0,
            "seed": 424242,
            "model": "sd-turbo",
            "model_name": "SD-Turbo",
            "load_s": 1.24,
            "generate_s": 0.85,
            "device": "CPUExecutionProvider",
            "source": "page",
            "created_at": BASE_TS + 200.0,
            "project_id": "proj_sales00000001",
            "folder": "/workspace/sales/images",
        },
        {
            "id": "img_000000000002",
            "path": "/workspace/sales/images/banner.png",
            "prompt": "clean isometric data warehouse diagram, teal and slate",
            "negative_prompt": "blurry, watermark",
            "width": 768,
            "height": 384,
            "steps": 4,
            "guidance": 0.0,
            "seed": 1337,
            "model": "dreamshaper-hyper",
            "model_name": "DreamShaper 8 Hyper",
            "load_s": 1.52,
            "generate_s": 2.41,
            "device": "DmlExecutionProvider",
            "source": "chat",
            "created_at": BASE_TS + 260.0,
            "project_id": "proj_sales00000001",
            "conversation_id": "conv_chat00000001",
        },
    ]
    gallery_path = out_dir / "images" / "gallery.jsonl"
    gallery_path.parent.mkdir(parents=True, exist_ok=True)
    gallery_path.write_text(
        "\n".join(json.dumps(e) for e in gallery_entries) + "\n",
        encoding="utf-8",
    )

    sample_digest = hashlib.sha256(b"deterministic-gguf-fixture").hexdigest()
    _write_json(
        out_dir / "ollama" / "digests.json",
        {
            "models/small.gguf|4096|1765800000000000000": sample_digest,
        },
    )

    _write_json(
        out_dir / "assistant-runtime" / "ready.json",
        {
            "python": "3.12.10",
            "packages": [
                "sherpa-onnx==2.0.3",
                "sentencepiece==0.2.1",
                "numpy==2.2.6",
                "pywinauto==0.6.9",
                "Pillow==12.0.0",
            ],
            "asr_model": "small.en",
            "tts_rules": "english-tn/english_tn.fst",
        },
    )

    _write_json(
        out_dir / "assistant-runtime" / "vision-profile.json",
        {
            "vram_gb": 3.4,
            "ctx": 8192,
            "width": 1280,
            "height": 720,
            "at": BASE_TS + 200.0,
        },
    )


def generate_all(out_dir: Path) -> None:
    out_dir.mkdir(parents=True, exist_ok=True)
    build_golden_db(out_dir / "orqis.db")
    build_pre_m4_db(out_dir / "orqis_pre_m4.db")
    generate_json_fixtures(out_dir)


def main() -> None:
    parser = argparse.ArgumentParser(description="Generate deterministic Orqis data fixtures.")
    parser.add_argument("--out", type=Path, default=Path(__file__).resolve().parent, help="Output directory")
    args = parser.parse_args()
    generate_all(args.out)


if __name__ == "__main__":
    main()
