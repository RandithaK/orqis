"""Conversation history and projects in SQLite (``.orqis/orqis.db``).

Chats have ``kind = 'chat'`` and agent tasks ``kind = 'task'``; both may belong to a project.
Writes are small and infrequent (one per message), so a single connection guarded by a lock
is plenty.
"""

from __future__ import annotations

import json
import sqlite3
import threading
import time
import uuid
from pathlib import Path
from typing import Any

SCHEMA = """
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
    key TEXT PRIMARY KEY,
    text TEXT NOT NULL,
    source_message TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
    updated_at REAL NOT NULL
);
"""

_PROJECT_FIELDS = {"name", "folder", "description", "instructions", "memory"}
_MESSAGE_FIELDS = {"content", "reasoning", "model_id", "route_reason", "status", "error", "stats", "attachments", "tool_calls"}
_JSON_FIELDS = ("stats", "attachments", "tool_calls")


def new_id(prefix: str) -> str:
    return f"{prefix}_{uuid.uuid4().hex[:16]}"


class ConversationStore:
    def __init__(self, path: Path) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        self._db = sqlite3.connect(path, check_same_thread=False)
        self._db.row_factory = sqlite3.Row
        self._lock = threading.Lock()
        with self._lock:
            self._db.execute("PRAGMA journal_mode=WAL")
            self._db.execute("PRAGMA foreign_keys=ON")
            self._db.executescript(SCHEMA)
            columns = {row[1] for row in self._db.execute("PRAGMA table_info(messages)")}
            if "tool_calls" not in columns:  # databases created before milestone 4
                self._db.execute("ALTER TABLE messages ADD COLUMN tool_calls TEXT")
            # Messages left "streaming" by a crash are incomplete, not in progress.
            self._db.execute("UPDATE messages SET status='cancelled' WHERE status='streaming'")
            for row in self._db.execute("SELECT id, data FROM runs WHERE status IN ('planning', 'running', 'awaiting')").fetchall():
                data = json.loads(row[1])
                data["status"] = "stopped"
                for st in data.get("steps", []):
                    if st.get("status") in ("loading", "running", "awaiting"):
                        st["status"] = "cancelled"
                self._db.execute("UPDATE runs SET status='stopped', data=? WHERE id=?", (json.dumps(data), row[0]))
            self._db.commit()

    def close(self) -> None:
        with self._lock:
            self._db.close()

    def assistant_memories(self) -> list[dict[str, Any]]:
        with self._lock:
            return [dict(r) for r in self._db.execute(
                "SELECT * FROM assistant_memories ORDER BY updated_at DESC LIMIT 100")]

    def remember(self, key: str, text: str, source_message: str) -> None:
        with self._lock:
            self._db.execute("INSERT INTO assistant_memories VALUES (?, ?, ?, ?) ON CONFLICT(key) DO UPDATE SET "
                             "text=excluded.text, source_message=excluded.source_message, updated_at=excluded.updated_at",
                             (key, text, source_message, time.time()))
            self._db.commit()

    def forget(self, key: str | None = None) -> None:
        with self._lock:
            if key is None:
                self._db.execute("DELETE FROM assistant_memories")
            else:
                self._db.execute("DELETE FROM assistant_memories WHERE key=?", (key,))
            self._db.commit()

    # ---- conversations -----------------------------------------------------------------
    def create_conversation(self, title: str, kind: str = "chat", project: str | None = None) -> dict[str, Any]:
        now = time.time()
        conv = {"id": new_id("conv"), "title": title.strip()[:120] or "New chat", "kind": kind, "project": project,
                "created_at": now, "updated_at": now}
        with self._lock:
            self._db.execute("INSERT INTO conversations VALUES (:id, :title, :kind, :project, :created_at, :updated_at)", conv)
            self._db.commit()
        return conv

    def conversation(self, conv_id: str) -> dict[str, Any] | None:
        with self._lock:
            row = self._db.execute("SELECT * FROM conversations WHERE id = ?", (conv_id,)).fetchone()
        return dict(row) if row else None

    def rename(self, conv_id: str, title: str) -> None:
        with self._lock:
            self._db.execute("UPDATE conversations SET title = ?, updated_at = ? WHERE id = ?", (title.strip()[:120], time.time(), conv_id))
            self._db.commit()

    def delete(self, conv_id: str) -> bool:
        with self._lock:
            cur = self._db.execute("DELETE FROM conversations WHERE id = ?", (conv_id,))
            self._db.commit()
            return cur.rowcount > 0

    def delete_all(self) -> int:
        """Delete every conversation (with its messages and runs). Projects are kept."""
        with self._lock:
            cur = self._db.execute("DELETE FROM conversations")
            self._db.commit()
            return cur.rowcount

    def list(self, kind: str | None = None, q: str | None = None, limit: int = 200,
             project: str | None = None) -> list[dict[str, Any]]:
        sql = """
            SELECT c.*,
                   (SELECT COUNT(*) FROM messages m WHERE m.conversation_id = c.id) AS message_count,
                   (SELECT m.model_id FROM messages m WHERE m.conversation_id = c.id AND m.role = 'assistant'
                     ORDER BY m.created_at DESC LIMIT 1) AS last_model,
                   (SELECT m.content FROM messages m WHERE m.conversation_id = c.id
                     ORDER BY m.created_at DESC LIMIT 1) AS preview
            FROM conversations c
            WHERE (:kind IS NULL OR c.kind = :kind)
              AND (:project IS NULL OR c.project = :project)
              AND (:q IS NULL OR c.title LIKE :like OR EXISTS (
                    SELECT 1 FROM messages m WHERE m.conversation_id = c.id AND m.content LIKE :like))
            ORDER BY c.updated_at DESC LIMIT :limit
        """
        params = {"kind": kind, "project": project, "q": q or None, "like": f"%{q}%" if q else None, "limit": limit}
        with self._lock:
            rows = self._db.execute(sql, params).fetchall()
        out = []
        for r in rows:
            d = dict(r)
            d["preview"] = (d["preview"] or "")[:160]
            out.append(d)
        return out

    # ---- messages ----------------------------------------------------------------------
    def add_message(self, conv_id: str, role: str, content: str, **fields: Any) -> dict[str, Any]:
        msg = {
            "id": fields.pop("id", None) or new_id("msg"),
            "conversation_id": conv_id,
            "role": role,
            "content": content,
            "reasoning": fields.pop("reasoning", ""),
            "model_id": fields.pop("model_id", None),
            "route_reason": fields.pop("route_reason", None),
            "status": fields.pop("status", "complete"),
            "error": fields.pop("error", None),
            "stats": json.dumps(fields.pop("stats")) if fields.get("stats") is not None else None,
            "attachments": json.dumps(fields.pop("attachments")) if fields.get("attachments") else None,
            "created_at": time.time(),
            "tool_calls": None,
        }
        with self._lock:
            self._db.execute(
                "INSERT INTO messages (id, conversation_id, role, content, reasoning, model_id, route_reason, status, error,"
                " stats, attachments, created_at, tool_calls) VALUES (:id, :conversation_id, :role, :content, :reasoning,"
                " :model_id, :route_reason, :status, :error, :stats, :attachments, :created_at, :tool_calls)", msg)
            self._db.execute("UPDATE conversations SET updated_at = ? WHERE id = ?", (msg["created_at"], conv_id))
            self._db.commit()
        return self._decode(msg)

    def update_message(self, msg_id: str, **fields: Any) -> None:
        bad = set(fields) - _MESSAGE_FIELDS
        if bad:
            raise ValueError(f"Unknown message fields: {bad}")
        for key in _JSON_FIELDS:
            if key in fields and fields[key] is not None:
                fields[key] = json.dumps(fields[key])
        sets = ", ".join(f"{k} = :{k}" for k in fields)
        with self._lock:
            self._db.execute(f"UPDATE messages SET {sets} WHERE id = :id", {**fields, "id": msg_id})
            self._db.commit()

    def messages(self, conv_id: str) -> list[dict[str, Any]]:
        with self._lock:
            rows = self._db.execute("SELECT * FROM messages WHERE conversation_id = ? ORDER BY created_at", (conv_id,)).fetchall()
        return [self._decode(dict(r)) for r in rows]

    # ---- projects --------------------------------------------------------------------------
    def create_project(self, name: str, folder: str | None = None, description: str = "", instructions: str = "") -> dict[str, Any]:
        now = time.time()
        row = {"id": new_id("proj"), "name": name.strip()[:80], "folder": folder, "description": description.strip()[:500],
               "instructions": instructions, "memory": "[]", "created_at": now, "updated_at": now}
        with self._lock:
            self._db.execute("INSERT INTO projects VALUES (:id, :name, :folder, :description, :instructions, :memory,"
                             " :created_at, :updated_at)", row)
            self._db.commit()
        return self.project(row["id"]) or {}

    def project(self, project_id: str) -> dict[str, Any] | None:
        rows = self._projects("WHERE p.id = ?", (project_id,))
        return rows[0] if rows else None

    def projects(self) -> list[dict[str, Any]]:
        return self._projects("", ())

    def _projects(self, where: str, params: tuple[Any, ...]) -> list[dict[str, Any]]:
        sql = f"""
            SELECT p.*,
                   (SELECT COUNT(*) FROM conversations c WHERE c.project = p.id) AS conversation_count,
                   (SELECT MAX(c.updated_at) FROM conversations c WHERE c.project = p.id) AS last_activity
            FROM projects p {where} ORDER BY COALESCE(last_activity, p.updated_at) DESC
        """
        with self._lock:
            rows = self._db.execute(sql, params).fetchall()
        out = []
        for r in rows:
            d = dict(r)
            d["memory"] = json.loads(d["memory"] or "[]")
            d["updated_at"] = max(d["updated_at"], d.pop("last_activity") or 0)
            out.append(d)
        return out

    def update_project(self, project_id: str, **fields: Any) -> dict[str, Any] | None:
        bad = set(fields) - _PROJECT_FIELDS
        if bad:
            raise ValueError(f"Unknown project fields: {bad}")
        if "memory" in fields:
            fields["memory"] = json.dumps(list(fields["memory"]))
        if fields:
            sets = ", ".join(f"{k} = :{k}" for k in fields)
            with self._lock:
                self._db.execute(f"UPDATE projects SET {sets}, updated_at = :now WHERE id = :id",
                                 {**fields, "now": time.time(), "id": project_id})
                self._db.commit()
        return self.project(project_id)

    def delete_project(self, project_id: str) -> bool:
        """Delete a project. Its conversations are kept but no longer belong to a project."""
        with self._lock:
            self._db.execute("UPDATE conversations SET project = NULL WHERE project = ?", (project_id,))
            cur = self._db.execute("DELETE FROM projects WHERE id = ?", (project_id,))
            self._db.commit()
            return cur.rowcount > 0

    def project_runs(self, project_id: str) -> list[dict[str, Any]]:
        with self._lock:
            rows = self._db.execute(
                "SELECT r.data FROM runs r JOIN conversations c ON c.id = r.conversation_id WHERE c.project = ?"
                " ORDER BY r.created_at DESC", (project_id,)).fetchall()
        return [json.loads(r[0]) for r in rows]

    # ---- workflow runs ---------------------------------------------------------------------
    def save_run(self, run: dict[str, Any]) -> None:
        with self._lock:
            self._db.execute(
                "INSERT INTO runs (id, conversation_id, message_id, status, data, created_at, updated_at)"
                " VALUES (:id, :conversation_id, :message_id, :status, :data, :created_at, :updated_at)"
                " ON CONFLICT(id) DO UPDATE SET status=excluded.status, data=excluded.data, updated_at=excluded.updated_at",
                {"id": run["id"], "conversation_id": run["conversation_id"], "message_id": run["message_id"],
                 "status": run["status"], "data": json.dumps(run), "created_at": run.get("created_at", time.time()),
                 "updated_at": time.time()})
            self._db.execute("UPDATE conversations SET updated_at = ? WHERE id = ?", (time.time(), run["conversation_id"]))
            self._db.commit()

    def run(self, run_id: str) -> dict[str, Any] | None:
        with self._lock:
            row = self._db.execute("SELECT data FROM runs WHERE id = ?", (run_id,)).fetchone()
        return json.loads(row[0]) if row else None

    def runs_for(self, conv_id: str) -> list[dict[str, Any]]:
        with self._lock:
            rows = self._db.execute("SELECT data FROM runs WHERE conversation_id = ? ORDER BY created_at", (conv_id,)).fetchall()
        return [json.loads(r[0]) for r in rows]

    @staticmethod
    def _decode(msg: dict[str, Any]) -> dict[str, Any]:
        for key in _JSON_FIELDS:
            if isinstance(msg.get(key), str):
                msg[key] = json.loads(msg[key])
        return msg
