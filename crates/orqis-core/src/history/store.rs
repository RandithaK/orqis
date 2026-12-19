use crate::history::db::open_and_initialize;
use crate::traits::CoreError;
use orqis_protocol::{
    ArtifactEntry, AssistantMemory, Attachment, Conversation, ConversationSummary, FileNode,
    FolderMode, Message, Project, ProjectArtifactsResponse, ProjectFilesResponse, ProjectView,
    ToolCallEntry, ToolRootEntry, Workflow,
};
use rusqlite::{params, types::Value as SqlValue, Connection, OptionalExtension, Row};
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "__pycache__",
    ".venv",
    "venv",
    ".mypy_cache",
    ".pytest_cache",
    ".ruff_cache",
    ".idea",
    ".vscode",
];
const MAX_TREE_ENTRIES: usize = 600;
const MAX_TREE_DEPTH: usize = 5;

pub fn new_id(prefix: &str) -> String {
    let hex = Uuid::new_v4().simple().to_string();
    format!("{prefix}_{}", &hex[..16])
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

#[derive(Debug, Clone, Default)]
pub struct NewMessageFields {
    pub id: Option<String>,
    pub reasoning: String,
    pub model_id: Option<String>,
    pub route_reason: Option<String>,
    pub status: Option<String>,
    pub error: Option<String>,
    pub stats: Option<Value>,
    pub attachments: Option<Vec<Attachment>>,
    pub tool_calls: Option<Vec<ToolCallEntry>>,
}

#[derive(Debug, Clone, Default)]
pub struct MessagePatch {
    pub content: Option<String>,
    pub reasoning: Option<String>,
    pub model_id: Option<Option<String>>,
    pub route_reason: Option<Option<String>>,
    pub status: Option<String>,
    pub error: Option<Option<String>>,
    pub stats: Option<Option<Value>>,
    pub attachments: Option<Option<Vec<Attachment>>>,
    pub tool_calls: Option<Option<Vec<ToolCallEntry>>>,
}

impl MessagePatch {
    pub fn content(mut self, content: impl Into<String>) -> Self {
        self.content = Some(content.into());
        self
    }

    pub fn reasoning(mut self, reasoning: impl Into<String>) -> Self {
        self.reasoning = Some(reasoning.into());
        self
    }

    pub fn status(mut self, status: impl Into<String>) -> Self {
        self.status = Some(status.into());
        self
    }

    pub fn error(mut self, error: Option<String>) -> Self {
        self.error = Some(error);
        self
    }

    pub fn stats(mut self, stats: Option<Value>) -> Self {
        self.stats = Some(stats);
        self
    }

    pub fn tool_calls(mut self, tool_calls: Option<Vec<ToolCallEntry>>) -> Self {
        self.tool_calls = Some(tool_calls);
        self
    }
}

#[derive(Debug, Clone, Default)]
pub struct ProjectDbPatch {
    pub name: Option<String>,
    pub folder: Option<Option<String>>,
    pub description: Option<String>,
    pub instructions: Option<String>,
    pub memory: Option<Vec<String>>,
}

#[derive(Debug, Clone)]
pub struct ConversationStore {
    conn: Arc<Mutex<Option<Connection>>>,
}

impl ConversationStore {
    pub fn open(path: impl AsRef<Path>) -> Result<Self, CoreError> {
        let conn = open_and_initialize(path.as_ref())?;
        Ok(Self {
            conn: Arc::new(Mutex::new(Some(conn))),
        })
    }

    pub fn close(&self) {
        if let Ok(mut guard) = self.conn.lock() {
            let _ = guard.take();
        }
    }

    fn with_conn<T>(
        &self,
        f: impl FnOnce(&Connection) -> Result<T, CoreError>,
    ) -> Result<T, CoreError> {
        let guard = self.conn.lock().unwrap_or_else(|e| e.into_inner());
        let conn = guard
            .as_ref()
            .ok_or_else(|| CoreError::Other("ConversationStore is closed".to_string()))?;
        f(conn)
    }

    // ---- assistant memories ---------------------------------------------------------------------

    pub fn assistant_memories(&self) -> Result<Vec<AssistantMemory>, CoreError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT key, text, source_message, updated_at FROM assistant_memories ORDER BY updated_at DESC LIMIT 100",
            )?;
            let rows = stmt.query_map([], |row| {
                Ok(AssistantMemory {
                    key: row.get(0)?,
                    text: row.get(1)?,
                    source_message: row.get(2)?,
                    updated_at: row.get(3)?,
                })
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
    }

    pub fn remember(&self, key: &str, text: &str, source_message: &str) -> Result<(), CoreError> {
        let now = now_secs();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO assistant_memories (key, text, source_message, updated_at) VALUES (?1, ?2, ?3, ?4) \
                 ON CONFLICT(key) DO UPDATE SET text=excluded.text, source_message=excluded.source_message, updated_at=excluded.updated_at",
                params![key, text, source_message, now],
            )?;
            Ok(())
        })
    }

    pub fn forget(&self, key: Option<&str>) -> Result<(), CoreError> {
        self.with_conn(|conn| {
            match key {
                None => {
                    conn.execute("DELETE FROM assistant_memories", [])?;
                }
                Some(k) => {
                    conn.execute("DELETE FROM assistant_memories WHERE key = ?1", params![k])?;
                }
            }
            Ok(())
        })
    }

    pub fn correct_memory(
        &self,
        key: &str,
        text: &str,
    ) -> Result<Option<Vec<AssistantMemory>>, CoreError> {
        let now = now_secs();
        let updated = self.with_conn(|conn| {
            let affected = conn.execute(
                "UPDATE assistant_memories SET text = ?1, updated_at = ?2 WHERE key = ?3",
                params![text, now, key],
            )?;
            Ok(affected > 0)
        })?;
        if !updated {
            return Ok(None);
        }
        Ok(Some(self.assistant_memories()?))
    }

    // ---- conversations --------------------------------------------------------------------------

    pub fn create_conversation(
        &self,
        title: &str,
        kind: &str,
        project: Option<&str>,
    ) -> Result<Conversation, CoreError> {
        let now = now_secs();
        let trimmed: String = title.trim().chars().take(120).collect();
        let clean_title = if trimmed.is_empty() {
            "New chat".to_string()
        } else {
            trimmed
        };
        let conv = Conversation {
            id: new_id("conv"),
            title: clean_title,
            kind: kind.to_string(),
            project: project.map(|s| s.to_string()),
            created_at: now,
            updated_at: now,
        };
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO conversations (id, title, kind, project, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                params![
                    conv.id,
                    conv.title,
                    conv.kind,
                    conv.project,
                    conv.created_at,
                    conv.updated_at
                ],
            )?;
            Ok(())
        })?;
        Ok(conv)
    }

    pub fn conversation(&self, conv_id: &str) -> Result<Option<Conversation>, CoreError> {
        self.with_conn(|conn| {
            let row = conn
                .query_row(
                    "SELECT id, title, kind, project, created_at, updated_at FROM conversations WHERE id = ?1",
                    params![conv_id],
                    |row| {
                        Ok(Conversation {
                            id: row.get(0)?,
                            title: row.get(1)?,
                            kind: row.get(2)?,
                            project: row.get(3)?,
                            created_at: row.get(4)?,
                            updated_at: row.get(5)?,
                        })
                    },
                )
                .optional()?;
            Ok(row)
        })
    }

    pub fn rename(&self, conv_id: &str, title: &str) -> Result<(), CoreError> {
        let clean: String = title.trim().chars().take(120).collect();
        let now = now_secs();
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE conversations SET title = ?1, updated_at = ?2 WHERE id = ?3",
                params![clean, now, conv_id],
            )?;
            Ok(())
        })
    }

    pub fn delete(&self, conv_id: &str) -> Result<bool, CoreError> {
        self.with_conn(|conn| {
            let count =
                conn.execute("DELETE FROM conversations WHERE id = ?1", params![conv_id])?;
            Ok(count > 0)
        })
    }

    pub fn delete_all(&self) -> Result<usize, CoreError> {
        self.with_conn(|conn| {
            let count = conn.execute("DELETE FROM conversations", [])?;
            Ok(count)
        })
    }

    pub fn list_conversations(
        &self,
        kind: Option<&str>,
        q: Option<&str>,
        limit: usize,
        project: Option<&str>,
    ) -> Result<Vec<ConversationSummary>, CoreError> {
        let q_opt = q.filter(|s| !s.is_empty());
        let like_opt = q_opt.map(|s| format!("%{s}%"));
        let limit_i64 = limit as i64;
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT c.id, c.title, c.kind, c.project, c.created_at, c.updated_at,
                        (SELECT COUNT(*) FROM messages m WHERE m.conversation_id = c.id) AS message_count,
                        (SELECT m.model_id FROM messages m WHERE m.conversation_id = c.id AND m.role = 'assistant'
                         ORDER BY m.created_at DESC LIMIT 1) AS last_model,
                        (SELECT m.content FROM messages m WHERE m.conversation_id = c.id
                         ORDER BY m.created_at DESC LIMIT 1) AS preview
                 FROM conversations c
                 WHERE (?1 IS NULL OR c.kind = ?1)
                   AND (?2 IS NULL OR c.project = ?2)
                   AND (?3 IS NULL OR c.title LIKE ?4 OR EXISTS (
                         SELECT 1 FROM messages m WHERE m.conversation_id = c.id AND m.content LIKE ?4))
                 ORDER BY c.updated_at DESC LIMIT ?5",
            )?;
            let rows = stmt.query_map(
                params![kind, project, q_opt, like_opt, limit_i64],
                |row| {
                    let preview_raw: Option<String> = row.get(8)?;
                    let preview: String = preview_raw
                        .unwrap_or_default()
                        .chars()
                        .take(160)
                        .collect();
                    Ok(ConversationSummary {
                        id: row.get(0)?,
                        title: row.get(1)?,
                        kind: row.get(2)?,
                        project: row.get(3)?,
                        created_at: row.get(4)?,
                        updated_at: row.get(5)?,
                        message_count: row.get(6)?,
                        last_model: row.get(7)?,
                        preview,
                    })
                },
            )?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
    }

    // ---- messages -------------------------------------------------------------------------------

    pub fn add_message(
        &self,
        conv_id: &str,
        role: &str,
        content: &str,
        fields: NewMessageFields,
    ) -> Result<Message, CoreError> {
        let now = now_secs();
        let id = fields.id.unwrap_or_else(|| new_id("msg"));
        let status = fields.status.unwrap_or_else(|| "complete".to_string());
        let attachments = fields.attachments.filter(|a| !a.is_empty());

        let stats_json = fields
            .stats
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let attachments_json = attachments
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;
        let tool_calls_json = fields
            .tool_calls
            .as_ref()
            .map(serde_json::to_string)
            .transpose()?;

        let msg = Message {
            id,
            conversation_id: conv_id.to_string(),
            role: role.to_string(),
            content: content.to_string(),
            reasoning: fields.reasoning,
            model_id: fields.model_id,
            route_reason: fields.route_reason,
            status,
            error: fields.error,
            stats: fields.stats,
            attachments,
            created_at: now,
            tool_calls: fields.tool_calls,
        };

        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO messages (id, conversation_id, role, content, reasoning, model_id, \
                 route_reason, status, error, stats, attachments, created_at, tool_calls) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
                params![
                    msg.id,
                    msg.conversation_id,
                    msg.role,
                    msg.content,
                    msg.reasoning,
                    msg.model_id,
                    msg.route_reason,
                    msg.status,
                    msg.error,
                    stats_json,
                    attachments_json,
                    msg.created_at,
                    tool_calls_json,
                ],
            )?;
            conn.execute(
                "UPDATE conversations SET updated_at = ?1 WHERE id = ?2",
                params![msg.created_at, conv_id],
            )?;
            Ok(())
        })?;

        Ok(msg)
    }

    pub fn update_message(&self, msg_id: &str, patch: MessagePatch) -> Result<(), CoreError> {
        let mut clauses: Vec<String> = Vec::new();
        let mut values: Vec<SqlValue> = Vec::new();

        fn push_str(clauses: &mut Vec<String>, values: &mut Vec<SqlValue>, col: &str, val: String) {
            let idx = values.len() + 1;
            clauses.push(format!("{col} = ?{idx}"));
            values.push(SqlValue::Text(val));
        }
        fn push_opt_str(
            clauses: &mut Vec<String>,
            values: &mut Vec<SqlValue>,
            col: &str,
            val: Option<String>,
        ) {
            let idx = values.len() + 1;
            clauses.push(format!("{col} = ?{idx}"));
            values.push(match val {
                Some(s) => SqlValue::Text(s),
                None => SqlValue::Null,
            });
        }

        if let Some(c) = patch.content {
            push_str(&mut clauses, &mut values, "content", c);
        }
        if let Some(r) = patch.reasoning {
            push_str(&mut clauses, &mut values, "reasoning", r);
        }
        if let Some(m) = patch.model_id {
            push_opt_str(&mut clauses, &mut values, "model_id", m);
        }
        if let Some(rr) = patch.route_reason {
            push_opt_str(&mut clauses, &mut values, "route_reason", rr);
        }
        if let Some(s) = patch.status {
            push_str(&mut clauses, &mut values, "status", s);
        }
        if let Some(e) = patch.error {
            push_opt_str(&mut clauses, &mut values, "error", e);
        }
        if let Some(st) = patch.stats {
            let serialized = st.as_ref().map(serde_json::to_string).transpose()?;
            push_opt_str(&mut clauses, &mut values, "stats", serialized);
        }
        if let Some(att) = patch.attachments {
            let serialized = att.as_ref().map(serde_json::to_string).transpose()?;
            push_opt_str(&mut clauses, &mut values, "attachments", serialized);
        }
        if let Some(tc) = patch.tool_calls {
            let serialized = tc.as_ref().map(serde_json::to_string).transpose()?;
            push_opt_str(&mut clauses, &mut values, "tool_calls", serialized);
        }

        if clauses.is_empty() {
            return Ok(());
        }

        let id_idx = values.len() + 1;
        values.push(SqlValue::Text(msg_id.to_string()));
        let sql = format!(
            "UPDATE messages SET {} WHERE id = ?{id_idx}",
            clauses.join(", ")
        );

        self.with_conn(|conn| {
            conn.execute(&sql, rusqlite::params_from_iter(values.iter()))?;
            Ok(())
        })
    }

    pub fn messages(&self, conv_id: &str) -> Result<Vec<Message>, CoreError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT id, conversation_id, role, content, reasoning, model_id, route_reason, \
                 status, error, stats, attachments, created_at, tool_calls \
                 FROM messages WHERE conversation_id = ?1 ORDER BY created_at",
            )?;
            let rows = stmt.query_map(params![conv_id], row_to_message)?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
    }

    // ---- projects -------------------------------------------------------------------------------

    pub fn create_project(
        &self,
        name: &str,
        folder: Option<&str>,
        description: &str,
        instructions: &str,
    ) -> Result<Project, CoreError> {
        let now = now_secs();
        let id = new_id("proj");
        let clean_name: String = name.trim().chars().take(80).collect();
        let clean_desc: String = description.trim().chars().take(500).collect();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO projects (id, name, folder, description, instructions, memory, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, '[]', ?6, ?7)",
                params![id, clean_name, folder, clean_desc, instructions, now, now],
            )?;
            Ok(())
        })?;
        self.project(&id)?
            .ok_or_else(|| CoreError::Other("Failed to reload newly created project".to_string()))
    }

    pub fn project(&self, project_id: &str) -> Result<Option<Project>, CoreError> {
        let mut rows = self.query_projects(Some(project_id))?;
        Ok(rows.pop())
    }

    pub fn projects(&self) -> Result<Vec<Project>, CoreError> {
        self.query_projects(None)
    }

    fn query_projects(&self, project_id: Option<&str>) -> Result<Vec<Project>, CoreError> {
        self.with_conn(|conn| {
            let sql = "
                SELECT p.id, p.name, p.folder, p.description, p.instructions, p.memory,
                       p.created_at, p.updated_at,
                       (SELECT COUNT(*) FROM conversations c WHERE c.project = p.id) AS conversation_count,
                       (SELECT MAX(c.updated_at) FROM conversations c WHERE c.project = p.id) AS last_activity
                FROM projects p
                WHERE (?1 IS NULL OR p.id = ?1)
                ORDER BY COALESCE(last_activity, p.updated_at) DESC
            ";
            let mut stmt = conn.prepare(sql)?;
            let rows = stmt.query_map(params![project_id], |row| {
                let mem_str: Option<String> = row.get(5)?;
                let memory: Vec<String> = mem_str
                    .as_deref()
                    .filter(|s| !s.is_empty())
                    .and_then(|s| serde_json::from_str(s).ok())
                    .unwrap_or_default();
                let updated_at: f64 = row.get(7)?;
                let last_activity: Option<f64> = row.get(9)?;
                Ok(Project {
                    id: row.get(0)?,
                    name: row.get(1)?,
                    folder: row.get(2)?,
                    description: row.get(3)?,
                    instructions: row.get(4)?,
                    memory,
                    created_at: row.get(6)?,
                    updated_at: updated_at.max(last_activity.unwrap_or(0.0)),
                    conversation_count: row.get(8)?,
                })
            })?;
            let mut out = Vec::new();
            for r in rows {
                out.push(r?);
            }
            Ok(out)
        })
    }

    pub fn update_project(
        &self,
        project_id: &str,
        patch: ProjectDbPatch,
    ) -> Result<Option<Project>, CoreError> {
        let mut clauses: Vec<String> = Vec::new();
        let mut values: Vec<SqlValue> = Vec::new();

        if let Some(name) = patch.name {
            let idx = values.len() + 1;
            clauses.push(format!("name = ?{idx}"));
            values.push(SqlValue::Text(name));
        }
        if let Some(folder) = patch.folder {
            let idx = values.len() + 1;
            clauses.push(format!("folder = ?{idx}"));
            values.push(match folder {
                Some(f) => SqlValue::Text(f),
                None => SqlValue::Null,
            });
        }
        if let Some(description) = patch.description {
            let idx = values.len() + 1;
            clauses.push(format!("description = ?{idx}"));
            values.push(SqlValue::Text(description));
        }
        if let Some(instructions) = patch.instructions {
            let idx = values.len() + 1;
            clauses.push(format!("instructions = ?{idx}"));
            values.push(SqlValue::Text(instructions));
        }
        if let Some(memory) = patch.memory {
            let idx = values.len() + 1;
            clauses.push(format!("memory = ?{idx}"));
            values.push(SqlValue::Text(serde_json::to_string(&memory)?));
        }

        if !clauses.is_empty() {
            let now_idx = values.len() + 1;
            values.push(SqlValue::Real(now_secs()));
            let id_idx = values.len() + 1;
            values.push(SqlValue::Text(project_id.to_string()));
            let sql = format!(
                "UPDATE projects SET {}, updated_at = ?{now_idx} WHERE id = ?{id_idx}",
                clauses.join(", ")
            );
            self.with_conn(|conn| {
                conn.execute(&sql, rusqlite::params_from_iter(values.iter()))?;
                Ok(())
            })?;
        }

        self.project(project_id)
    }

    pub fn delete_project(&self, project_id: &str) -> Result<bool, CoreError> {
        self.with_conn(|conn| {
            conn.execute(
                "UPDATE conversations SET project = NULL WHERE project = ?1",
                params![project_id],
            )?;
            let count = conn.execute("DELETE FROM projects WHERE id = ?1", params![project_id])?;
            Ok(count > 0)
        })
    }

    pub fn project_runs(&self, project_id: &str) -> Result<Vec<Workflow>, CoreError> {
        self.with_conn(|conn| {
            let mut stmt = conn.prepare(
                "SELECT r.data FROM runs r JOIN conversations c ON c.id = r.conversation_id \
                 WHERE c.project = ?1 ORDER BY r.created_at DESC",
            )?;
            let rows = stmt.query_map(params![project_id], |row| row.get::<_, String>(0))?;
            let mut out = Vec::new();
            for r in rows {
                let wf: Workflow = serde_json::from_str(&r?)?;
                out.push(wf);
            }
            Ok(out)
        })
    }

    pub fn project_view(&self, project: Project, connected_roots: &[ToolRootEntry]) -> ProjectView {
        let folder_exists = project
            .folder
            .as_deref()
            .is_some_and(|f| Path::new(f).is_dir());
        let folder_mode = project
            .folder
            .as_deref()
            .and_then(|f| connected_mode_for(f, connected_roots));
        ProjectView {
            id: project.id,
            name: project.name,
            folder: project.folder,
            description: project.description,
            instructions: project.instructions,
            memory: project.memory,
            created_at: project.created_at,
            updated_at: project.updated_at,
            conversation_count: project.conversation_count,
            folder_exists,
            folder_mode,
        }
    }

    pub fn project_files(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectFilesResponse>, CoreError> {
        let Some(proj) = self.project(project_id)? else {
            return Ok(None);
        };
        let Some(folder) = proj.folder else {
            return Ok(Some(ProjectFilesResponse {
                folder: None,
                tree: Vec::new(),
                truncated: false,
            }));
        };
        let folder_path = PathBuf::from(&folder);
        if !folder_path.is_dir() {
            return Ok(Some(ProjectFilesResponse {
                folder: Some(folder),
                tree: Vec::new(),
                truncated: false,
            }));
        }

        let root = std::fs::canonicalize(&folder_path).unwrap_or(folder_path);
        let generated_map = self.collect_generated_artifacts(project_id)?;
        let generated_paths: HashSet<PathBuf> = generated_map.into_keys().collect();

        let mut count = 0usize;
        let mut truncated = false;
        let tree = walk_tree(&root, 1, &generated_paths, &mut count, &mut truncated);

        Ok(Some(ProjectFilesResponse {
            folder: Some(root.to_string_lossy().to_string()),
            tree,
            truncated,
        }))
    }

    pub fn project_artifacts(
        &self,
        project_id: &str,
    ) -> Result<Option<ProjectArtifactsResponse>, CoreError> {
        if self.project(project_id)?.is_none() {
            return Ok(None);
        }
        let generated = self.collect_generated_artifacts(project_id)?;
        let mut items: Vec<ArtifactEntry> = generated
            .into_iter()
            .map(|(path, mut entry)| {
                let exists = path.is_file();
                let size = if exists {
                    std::fs::metadata(&path).ok().map(|m| m.len())
                } else {
                    None
                };
                entry.name = path
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("")
                    .to_string();
                entry.exists = exists;
                entry.size = size;
                entry
            })
            .collect();
        items.sort_by(|a, b| {
            b.created_at
                .partial_cmp(&a.created_at)
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        Ok(Some(ProjectArtifactsResponse { artifacts: items }))
    }

    fn collect_generated_artifacts(
        &self,
        project_id: &str,
    ) -> Result<HashMap<PathBuf, ArtifactEntry>, CoreError> {
        let mut out: HashMap<PathBuf, ArtifactEntry> = HashMap::new();
        for run in self.project_runs(project_id)? {
            let task: String = if !run.title.is_empty() {
                run.title.clone()
            } else {
                run.prompt.chars().take(80).collect()
            };
            for step in &run.steps {
                let agent = if step.agent.is_empty() {
                    None
                } else {
                    Some(step.agent.clone())
                };
                let created_at = step.finished_at.unwrap_or(run.updated_at);
                for raw_path in &step.files_abs {
                    let resolved =
                        std::fs::canonicalize(raw_path).unwrap_or_else(|_| PathBuf::from(raw_path));
                    out.entry(resolved.clone())
                        .or_insert_with(|| ArtifactEntry {
                            path: resolved.to_string_lossy().to_string(),
                            run_id: run.id.clone(),
                            conversation_id: run.conversation_id.clone(),
                            task: task.clone(),
                            agent: agent.clone(),
                            created_at,
                            name: String::new(),
                            exists: false,
                            size: None,
                        });
                }
            }
        }
        Ok(out)
    }

    // ---- workflow runs --------------------------------------------------------------------------

    pub fn save_run(&self, run: &Workflow) -> Result<(), CoreError> {
        let now = now_secs();
        let data_json = serde_json::to_string(run)?;
        let created_at = if run.created_at > 0.0 {
            run.created_at
        } else {
            now
        };
        let status = run.status.as_str();
        self.with_conn(|conn| {
            conn.execute(
                "INSERT INTO runs (id, conversation_id, message_id, status, data, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7) \
                 ON CONFLICT(id) DO UPDATE SET status=excluded.status, data=excluded.data, updated_at=excluded.updated_at",
                params![
                    run.id,
                    run.conversation_id,
                    run.message_id,
                    status,
                    data_json,
                    created_at,
                    now
                ],
            )?;
            conn.execute(
                "UPDATE conversations SET updated_at = ?1 WHERE id = ?2",
                params![now, run.conversation_id],
            )?;
            Ok(())
        })
    }

    pub fn run(&self, run_id: &str) -> Result<Option<Workflow>, CoreError> {
        self.with_conn(|conn| {
            let data: Option<String> = conn
                .query_row(
                    "SELECT data FROM runs WHERE id = ?1",
                    params![run_id],
                    |row| row.get(0),
                )
                .optional()?;
            match data {
                Some(raw) => Ok(Some(serde_json::from_str(&raw)?)),
                None => Ok(None),
            }
        })
    }

    pub fn runs_for(&self, conv_id: &str) -> Result<Vec<Workflow>, CoreError> {
        self.with_conn(|conn| {
            let mut stmt = conn
                .prepare("SELECT data FROM runs WHERE conversation_id = ?1 ORDER BY created_at")?;
            let rows = stmt.query_map(params![conv_id], |row| row.get::<_, String>(0))?;
            let mut out = Vec::new();
            for r in rows {
                let wf: Workflow = serde_json::from_str(&r?)?;
                out.push(wf);
            }
            Ok(out)
        })
    }
}

fn row_to_message(row: &Row<'_>) -> rusqlite::Result<Message> {
    let stats_str: Option<String> = row.get(9)?;
    let attachments_str: Option<String> = row.get(10)?;
    let tool_calls_str: Option<String> = row.get(12)?;

    let stats: Option<Value> = stats_str
        .as_deref()
        .filter(|s| !s.is_empty())
        .and_then(|s| serde_json::from_str(s).ok());
    let attachments: Option<Vec<Attachment>> = attachments_str
        .as_deref()
        .filter(|s| !s.is_empty())
        .and_then(|s| serde_json::from_str(s).ok());
    let tool_calls: Option<Vec<ToolCallEntry>> = tool_calls_str
        .as_deref()
        .filter(|s| !s.is_empty())
        .and_then(|s| serde_json::from_str(s).ok());

    Ok(Message {
        id: row.get(0)?,
        conversation_id: row.get(1)?,
        role: row.get(2)?,
        content: row.get(3)?,
        reasoning: row.get(4)?,
        model_id: row.get(5)?,
        route_reason: row.get(6)?,
        status: row.get(7)?,
        error: row.get(8)?,
        stats,
        attachments,
        created_at: row.get(11)?,
        tool_calls,
    })
}

fn connected_mode_for(folder: &str, roots: &[ToolRootEntry]) -> Option<FolderMode> {
    let want = std::fs::canonicalize(folder).unwrap_or_else(|_| PathBuf::from(folder));
    for r in roots {
        let rpath = std::fs::canonicalize(&r.path).unwrap_or_else(|_| PathBuf::from(&r.path));
        if rpath == want {
            return Some(r.mode);
        }
    }
    None
}

fn walk_tree(
    dir: &Path,
    depth: usize,
    generated: &HashSet<PathBuf>,
    count: &mut usize,
    truncated: &mut bool,
) -> Vec<FileNode> {
    let Ok(read_dir) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut entries: Vec<(bool, String, PathBuf, bool)> = Vec::new();
    for entry in read_dir.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        let is_symlink = ft.is_symlink();
        let is_dir = ft.is_dir();
        entries.push((is_dir, name, entry.path(), is_symlink));
    }
    entries.sort_by(|a, b| (!a.0, a.1.to_lowercase()).cmp(&(!b.0, b.1.to_lowercase())));

    let mut nodes = Vec::new();
    for (is_dir, name, path, is_symlink) in entries {
        if *count >= MAX_TREE_ENTRIES {
            *truncated = true;
            break;
        }
        if name.starts_with('.') || SKIP_DIRS.contains(&name.as_str()) || is_symlink {
            continue;
        }
        *count += 1;
        if is_dir {
            let children = if depth < MAX_TREE_DEPTH {
                walk_tree(&path, depth + 1, generated, count, truncated)
            } else {
                Vec::new()
            };
            nodes.push(FileNode::Dir { name, children });
        } else {
            let size = std::fs::metadata(&path).ok().map(|m| m.len());
            let resolved = std::fs::canonicalize(&path).unwrap_or_else(|_| path.clone());
            nodes.push(FileNode::File {
                name,
                size,
                path: path.to_string_lossy().to_string(),
                generated: generated.contains(&resolved),
            });
        }
    }
    nodes
}
