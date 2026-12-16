use crate::traits::CoreError;
use rusqlite::{params, Connection};
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;

pub const SCHEMA: &str = r#"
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
"#;

pub fn open_and_initialize(path: &Path) -> Result<Connection, CoreError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let mut conn = Connection::open(path)?;
    conn.execute_batch("PRAGMA journal_mode=WAL; PRAGMA foreign_keys=ON;")?;

    let tx = conn.transaction()?;
    tx.execute_batch(SCHEMA)?;

    // Pre-M4 migration: add `tool_calls` column if absent.
    let mut cols = HashSet::new();
    {
        let mut stmt = tx.prepare("PRAGMA table_info(messages)")?;
        let rows = stmt.query_map([], |row| row.get::<_, String>(1))?;
        for col in rows {
            cols.insert(col?);
        }
    }
    if !cols.contains("tool_calls") {
        tx.execute("ALTER TABLE messages ADD COLUMN tool_calls TEXT", [])?;
    }

    // Startup crash recovery: mark interrupted streams/runs as cancelled/stopped.
    tx.execute(
        "UPDATE messages SET status='cancelled' WHERE status='streaming'",
        [],
    )?;

    let mut pending_runs: Vec<(String, String)> = Vec::new();
    {
        let mut stmt = tx.prepare(
            "SELECT id, data FROM runs WHERE status IN ('planning', 'running', 'awaiting')",
        )?;
        let rows = stmt.query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })?;
        for row in rows {
            pending_runs.push(row?);
        }
    }

    for (run_id, data_json) in pending_runs {
        let mut val: Value = serde_json::from_str(&data_json)?;
        if let Some(obj) = val.as_object_mut() {
            obj.insert("status".to_string(), Value::String("stopped".to_string()));
            if let Some(Value::Array(steps)) = obj.get_mut("steps") {
                for step in steps {
                    if let Some(step_obj) = step.as_object_mut() {
                        let should_cancel = step_obj
                            .get("status")
                            .and_then(|s| s.as_str())
                            .is_some_and(|s| matches!(s, "loading" | "running" | "awaiting"));
                        if should_cancel {
                            step_obj.insert(
                                "status".to_string(),
                                Value::String("cancelled".to_string()),
                            );
                        }
                    }
                }
            }
        }
        let updated_json = serde_json::to_string(&val)?;
        tx.execute(
            "UPDATE runs SET status='stopped', data=?1 WHERE id=?2",
            params![updated_json, run_id],
        )?;
    }

    tx.commit()?;
    Ok(conn)
}
