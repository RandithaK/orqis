use crate::config::load_yaml;
use crate::events::EventBus;
use crate::tools::approvals::{ApprovalQueue, ApprovalRequest};
use crate::tools::filesystem::{self, Root, WorkspaceGuard};
use crate::tools::python_executor::PythonSandbox;
use crate::tools::shell;
use crate::tools::tables;
use crate::tools::web;
use crate::traits::{CoreError, ImageHook, ToolExecutionOutput, ToolExecutor};
use async_trait::async_trait;
use orqis_protocol::{
    ApprovalRequestView, ApprovalResolveResponse, FolderMode, Permission, SandboxSetupResponse,
    SandboxStatusView, SnapshotRestoreResponse, ToolActivityView, ToolGroupPatch, ToolGroupView,
    ToolLimits, ToolRootEntry, ToolRootView, ToolRunResponse, ToolsConfig, ToolsFile,
    ToolsSettingsPatch, ToolsView,
};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use uuid::Uuid;

const MAX_ACTIVITY: usize = 200;

#[derive(Debug, Clone, Copy)]
pub struct ToolGroupDef {
    pub id: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub destructive: bool,
    pub sandboxed: bool,
    pub always_ask: bool,
    pub default_permission: Permission,
}

pub const GROUPS: &[ToolGroupDef] = &[
    ToolGroupDef {
        id: "browser",
        name: "Assistant browser",
        description: "Control paired Chrome or Edge tabs in Assistant mode.",
        destructive: false,
        sandboxed: false,
        always_ask: false,
        default_permission: Permission::Allow,
    },
    ToolGroupDef {
        id: "desktop",
        name: "Assistant desktop",
        description: "Inspect and control desktop apps in Assistant mode.",
        destructive: false,
        sandboxed: false,
        always_ask: false,
        default_permission: Permission::Allow,
    },
    ToolGroupDef {
        id: "fs.read",
        name: "Read files",
        description: "List, search and read files in connected folders.",
        destructive: false,
        sandboxed: false,
        always_ask: false,
        default_permission: Permission::Allow,
    },
    ToolGroupDef {
        id: "fs.write",
        name: "Create & edit files",
        description: "Create new files and edit existing ones (a snapshot is kept first).",
        destructive: false,
        sandboxed: false,
        always_ask: false,
        default_permission: Permission::Ask,
    },
    ToolGroupDef {
        id: "fs.delete",
        name: "Delete files",
        description: "Delete files. Always asks first; a snapshot is kept.",
        destructive: true,
        sandboxed: false,
        always_ask: true,
        default_permission: Permission::Ask,
    },
    ToolGroupDef {
        id: "python",
        name: "Python",
        description: "Run Python in a separate virtual environment for analysis, charts and reports.",
        destructive: false,
        sandboxed: true,
        always_ask: false,
        default_permission: Permission::Allow,
    },
    ToolGroupDef {
        id: "shell",
        name: "Terminal commands",
        description: "Run allowlisted commands in a connected folder.",
        destructive: true,
        sandboxed: false,
        always_ask: false,
        default_permission: Permission::Ask,
    },
    ToolGroupDef {
        id: "spreadsheet",
        name: "Spreadsheets",
        description: "Summarise CSV/TSV files: columns, types and statistics.",
        destructive: false,
        sandboxed: false,
        always_ask: false,
        default_permission: Permission::Allow,
    },
    ToolGroupDef {
        id: "image",
        name: "Generate images",
        description: "Create pictures from a text description with a local image model. New files only: an existing file is never replaced.",
        destructive: false,
        sandboxed: false,
        always_ask: false,
        default_permission: Permission::Allow,
    },
    ToolGroupDef {
        id: "web",
        name: "Web search & fetch",
        description: "Search the web and fetch web pages as readable text.",
        destructive: false,
        sandboxed: false,
        always_ask: false,
        default_permission: Permission::Allow,
    },
];

pub fn group_by_id(id: &str) -> Option<&'static ToolGroupDef> {
    GROUPS.iter().find(|g| g.id == id)
}

#[derive(Debug, Clone)]
pub struct ToolSpecDef {
    pub name: &'static str,
    pub group: &'static str,
    pub description: &'static str,
    pub parameters: Value,
}

impl ToolSpecDef {
    pub fn schema(&self) -> Value {
        json!({
            "type": "function",
            "function": {
                "name": self.name,
                "description": self.description,
                "parameters": self.parameters,
            }
        })
    }
}

pub fn specs() -> Vec<ToolSpecDef> {
    let s = || json!({"type": "string"});
    let i = || json!({"type": "integer"});
    let b = || json!({"type": "boolean"});
    let obj = |props: Value, req: &[&str]| {
        json!({
            "type": "object",
            "properties": props,
            "required": req,
        })
    };

    vec![
        ToolSpecDef {
            name: "list_directory",
            group: "fs.read",
            description: "List files and folders. Paths are relative to the workspace folder.",
            parameters: obj(
                json!({
                    "path": {"type": "string", "description": "Folder, default '.'"},
                    "recursive": b(),
                }),
                &[],
            ),
        },
        ToolSpecDef {
            name: "read_file",
            group: "fs.read",
            description: "Read a text file (up to 400 lines at a time; use start_line to page).",
            parameters: obj(
                json!({
                    "path": s(),
                    "start_line": i(),
                    "max_lines": i(),
                }),
                &["path"],
            ),
        },
        ToolSpecDef {
            name: "search_files",
            group: "fs.read",
            description: "Find files by name pattern (e.g. '*.csv'), optionally containing some text.",
            parameters: obj(
                json!({
                    "pattern": s(),
                    "path": s(),
                    "contains": s(),
                }),
                &["pattern"],
            ),
        },
        ToolSpecDef {
            name: "write_file",
            group: "fs.write",
            description: "Create or overwrite a text file with the given content.",
            parameters: obj(
                json!({
                    "path": s(),
                    "content": s(),
                }),
                &["path", "content"],
            ),
        },
        ToolSpecDef {
            name: "edit_file",
            group: "fs.write",
            description: "Replace one exact occurrence of old_text with new_text in a file.",
            parameters: obj(
                json!({
                    "path": s(),
                    "old_text": s(),
                    "new_text": s(),
                }),
                &["path", "old_text", "new_text"],
            ),
        },
        ToolSpecDef {
            name: "delete_file",
            group: "fs.delete",
            description: "Delete a file (the user is always asked first).",
            parameters: obj(json!({"path": s()}), &["path"]),
        },
        ToolSpecDef {
            name: "run_python",
            group: "python",
            description: "Run a Python script and get stdout/stderr. numpy, pandas, matplotlib and openpyxl are available. The working directory is the workspace folder; save outputs (e.g. charts as PNG) there with relative paths. Use print() to see results.",
            parameters: obj(json!({"code": s()}), &["code"]),
        },
        ToolSpecDef {
            name: "run_command",
            group: "shell",
            description: "Run one allowlisted terminal command (no pipes or chaining).",
            parameters: obj(json!({"command": s()}), &["command"]),
        },
        ToolSpecDef {
            name: "generate_image",
            group: "image",
            description: "Generate a picture from a text description with the local image model and save it as a PNG. Describe the subject, style, lighting and composition in English, e.g. 'a red fox logo, flat vector, orange on white'. If the file name is taken, a free name like banner-2.png is used; the result says which.",
            parameters: obj(
                json!({
                    "prompt": {"type": "string", "description": "What the image should show"},
                    "file": {"type": "string", "description": "PNG path relative to the working folder, e.g. 'images/banner.png'"},
                    "width": {"type": "integer", "description": "Pixels, multiple of 64 (default 512)"},
                    "height": {"type": "integer", "description": "Pixels, multiple of 64 (default 512)"},
                    "steps": {"type": "integer", "description": "1-4, default 1"},
                    "seed": {"type": "integer", "description": "Same seed + prompt gives the same image"},
                    "negative_prompt": s(),
                }),
                &["prompt"],
            ),
        },
        ToolSpecDef {
            name: "inspect_table",
            group: "spreadsheet",
            description: "Summarise a CSV/TSV file: row count, columns, types, min/max/mean and sample rows.",
            parameters: obj(
                json!({
                    "path": s(),
                    "sample_rows": i(),
                }),
                &["path"],
            ),
        },
        ToolSpecDef {
            name: "web_search",
            group: "web",
            description: "Search the web and return matching titles, URLs, and snippets.",
            parameters: obj(
                json!({
                    "query": {"type": "string", "description": "Search query"},
                    "max_results": {"type": "integer", "description": "Maximum results (1-20, default 5)"},
                }),
                &["query"],
            ),
        },
        ToolSpecDef {
            name: "web_fetch",
            group: "web",
            description: "Fetch a web page (http/https) and extract readable text.",
            parameters: obj(
                json!({
                    "url": {"type": "string", "description": "URL to fetch"},
                }),
                &["url"],
            ),
        },
    ]
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn take_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

fn arg_str<'a>(args: &'a Value, key: &str, default: &'a str) -> &'a str {
    args.get(key).and_then(|v| v.as_str()).unwrap_or(default)
}

fn capitalize_first(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
        None => String::new(),
    }
}

pub fn describe_call(name: &str, args: &Value) -> (String, String) {
    if name == "desktop_launch" {
        let app = arg_str(args, "app", "application");
        return (
            format!("Open {app}"),
            "Launches the application without command-line arguments.".to_string(),
        );
    }
    if name.starts_with("desktop_") || name.starts_with("browser_") {
        let title = capitalize_first(&name.replace('_', " "));
        let pretty = serde_json::to_string_pretty(args).unwrap_or_else(|_| args.to_string());
        return (title, take_chars(&pretty, 1500));
    }

    let path = arg_str(args, "path", ".");
    match name {
        "write_file" => {
            let content = args
                .get("content")
                .map(|v| match v.as_str() {
                    Some(s) => s.to_string(),
                    None => v.to_string(),
                })
                .unwrap_or_default();
            let count = content.chars().count();
            let detail = if count > 3000 {
                format!(
                    "{}\n… ({} more characters)",
                    take_chars(&content, 3000),
                    count - 3000
                )
            } else {
                content
            };
            (format!("Write {path}"), detail)
        }
        "edit_file" => {
            let old = args
                .get("old_text")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            let new = args
                .get("new_text")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            (
                format!("Edit {path}"),
                format!(
                    "Replace:\n{}\n\nWith:\n{}",
                    take_chars(old, 1500),
                    take_chars(new, 1500)
                ),
            )
        }
        "delete_file" => (
            format!("Delete {path}"),
            "The file is copied to a snapshot first and can be restored from the Tools page."
                .to_string(),
        ),
        "run_python" => {
            let code = arg_str(args, "code", "");
            ("Run Python code".to_string(), take_chars(code, 2000))
        }
        "run_command" => {
            let cmd = arg_str(args, "command", "");
            (format!("Run: {cmd}"), "Runs in the workspace folder.".to_string())
        }
        "read_file" | "list_directory" | "inspect_table" => {
            let label = capitalize_first(&name.replace('_', " "));
            (format!("{label}: {path}"), String::new())
        }
        "generate_image" => {
            let prompt = arg_str(args, "prompt", "");
            (
                format!("Generate image: {}", take_chars(prompt, 80)),
                take_chars(prompt, 1000),
            )
        }
        "search_files" => {
            let pattern = arg_str(args, "pattern", "*");
            let contains = args
                .get("contains")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty());
            let suffix = contains
                .map(|c| format!(" containing '{c}'"))
                .unwrap_or_default();
            (format!("Search for {pattern}"), format!("in {path}{suffix}"))
        }
        "web_search" => {
            let query = arg_str(args, "query", "");
            (
                format!("Web search: {}", take_chars(query, 80)),
                take_chars(query, 500),
            )
        }
        "web_fetch" => {
            let url = arg_str(args, "url", "");
            (
                format!("Fetch URL: {}", take_chars(url, 80)),
                take_chars(url, 500),
            )
        }
        _ => {
            let raw = serde_json::to_string(args).unwrap_or_default();
            (name.to_string(), take_chars(&raw, 500))
        }
    }
}

pub fn format_for_model(
    status: &str,
    output: Option<&Value>,
    error: Option<&str>,
    max_chars: usize,
) -> String {
    let mut map = Map::new();
    if status != "ok" {
        map.insert(
            "error".to_string(),
            error.map_or(Value::Null, |e| Value::String(e.to_string())),
        );
    }
    if let Some(Value::Object(obj)) = output {
        for (k, v) in obj {
            if !k.ends_with("_abs") && !k.starts_with('_') {
                map.insert(k.clone(), v.clone());
            }
        }
    }
    let text = serde_json::to_string(&Value::Object(map)).unwrap_or_else(|_| "{}".to_string());
    if text.chars().count() <= max_chars {
        text
    } else {
        format!("{}… [truncated]", take_chars(&text, max_chars))
    }
}

fn build_preview(output: Option<&Value>, error: Option<&str>) -> String {
    if let Some(Value::Object(obj)) = output {
        for key in ["stdout", "stderr", "output", "content"] {
            if let Some(s) = obj.get(key).and_then(|v| v.as_str()) {
                if !s.is_empty() {
                    let count = s.chars().count();
                    return if count > 600 {
                        s.chars().skip(count - 600).collect()
                    } else {
                        s.to_string()
                    };
                }
            }
        }
        let mut filtered = Map::new();
        for (k, v) in obj {
            if !k.ends_with("_abs") && !k.starts_with('_') {
                filtered.insert(k.clone(), v.clone());
            }
        }
        if !filtered.is_empty() {
            let serialized = serde_json::to_string(&Value::Object(filtered)).unwrap_or_default();
            if !serialized.is_empty() {
                return take_chars(&serialized, 400);
            }
        }
    }
    error.unwrap_or("").to_string()
}

#[derive(Debug, Clone)]
struct RunnerState {
    permissions: BTreeMap<String, Permission>,
    enabled: BTreeMap<String, bool>,
    roots: Vec<ToolRootEntry>,
    snapshot: bool,
    limits: ToolLimits,
    shell_allowlist: Vec<String>,
    sandbox_packages: Vec<String>,
    focus: Option<String>,
}

impl RunnerState {
    fn from_config_and_file(cfg: ToolsConfig, settings_path: &Path) -> Self {
        let mut permissions = BTreeMap::new();
        let mut enabled = BTreeMap::new();
        for g in GROUPS {
            permissions.insert(g.id.to_string(), g.default_permission);
            enabled.insert(g.id.to_string(), true);
        }
        for (k, v) in cfg.permissions {
            if group_by_id(&k).is_some() {
                permissions.insert(k, v);
            }
        }

        let mut state = Self {
            permissions,
            enabled,
            roots: Vec::new(),
            snapshot: true,
            limits: cfg.limits,
            shell_allowlist: cfg.shell_allowlist,
            sandbox_packages: cfg.sandbox_packages,
            focus: None,
        };
        state.overlay_saved_file(settings_path);
        state
    }

    fn overlay_saved_file(&mut self, settings_path: &Path) {
        let Ok(raw) = fs::read_to_string(settings_path) else {
            return;
        };
        let Ok(saved) = serde_json::from_str::<ToolsFile>(&raw) else {
            return;
        };
        for (k, v) in saved.permissions {
            if group_by_id(&k).is_some() {
                self.permissions.insert(k, v);
            }
        }
        for (k, v) in saved.enabled {
            if group_by_id(&k).is_some() {
                self.enabled.insert(k, v);
            }
        }
        self.roots = saved
            .roots
            .into_iter()
            .filter(|r| !r.path.trim().is_empty())
            .collect();
        self.snapshot = saved.snapshot;
    }

    fn to_tools_file(&self) -> ToolsFile {
        ToolsFile {
            permissions: self.permissions.clone(),
            enabled: self.enabled.clone(),
            roots: self.roots.clone(),
            snapshot: self.snapshot,
        }
    }

    fn effective_permission(&self, group: &str) -> Permission {
        let Some(g) = group_by_id(group) else {
            return Permission::Deny;
        };
        if !self.enabled.get(group).copied().unwrap_or(true) {
            return Permission::Deny;
        }
        let perm = self
            .permissions
            .get(group)
            .copied()
            .unwrap_or(Permission::Ask);
        if g.always_ask && perm == Permission::Allow {
            Permission::Ask
        } else {
            perm
        }
    }
}

struct SetupFlagGuard(Arc<AtomicBool>);

impl Drop for SetupFlagGuard {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

#[derive(Clone)]
pub struct ToolRunner {
    pub settings_path: PathBuf,
    pub data_dir: PathBuf,
    pub bus: Option<EventBus>,
    pub scratch: PathBuf,
    pub snapshots: PathBuf,
    pub sandbox: Arc<PythonSandbox>,
    pub approvals: ApprovalQueue,
    state: Arc<RwLock<RunnerState>>,
    activity: Arc<Mutex<VecDeque<ToolActivityView>>>,
    image_hook: Arc<RwLock<Option<Arc<dyn ImageHook>>>>,
    sandbox_setting_up: Arc<AtomicBool>,
    specs_cache: Arc<Vec<ToolSpecDef>>,
}

impl std::fmt::Debug for ToolRunner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ToolRunner")
            .field("settings_path", &self.settings_path)
            .field("data_dir", &self.data_dir)
            .field("scratch", &self.scratch)
            .finish()
    }
}

impl ToolRunner {
    pub fn new(settings_path: PathBuf, data_dir: PathBuf, bus: Option<EventBus>) -> Self {
        let abs_data = filesystem::normalize_resolve(&data_dir);
        let scratch = abs_data.join("scratch");
        let _ = fs::create_dir_all(&scratch);
        let snapshots = abs_data.join("snapshots");
        let sandbox = Arc::new(PythonSandbox::new(
            abs_data.join("sandbox-venv"),
            abs_data.join("runs"),
            abs_data.join("cache"),
        ));
        let cfg = load_yaml::<ToolsConfig>("tools.yaml").unwrap_or_default();
        let state = RunnerState::from_config_and_file(cfg, &settings_path);
        let approvals = ApprovalQueue::new(bus.clone());

        Self {
            settings_path,
            data_dir: abs_data,
            bus,
            scratch,
            snapshots,
            sandbox,
            approvals,
            state: Arc::new(RwLock::new(state)),
            activity: Arc::new(Mutex::new(VecDeque::with_capacity(MAX_ACTIVITY))),
            image_hook: Arc::new(RwLock::new(None)),
            sandbox_setting_up: Arc::new(AtomicBool::new(false)),
            specs_cache: Arc::new(specs()),
        }
    }

    pub fn with_config(self, config: ToolsConfig) -> Self {
        let new_state = RunnerState::from_config_and_file(config, &self.settings_path);
        if let Ok(mut guard) = self.state.write() {
            *guard = new_state;
        }
        self
    }

    pub fn with_image_hook(self, hook: Arc<dyn ImageHook>) -> Self {
        self.set_image_hook(hook);
        self
    }

    pub fn set_image_hook(&self, hook: Arc<dyn ImageHook>) {
        if let Ok(mut guard) = self.image_hook.write() {
            *guard = Some(hook);
        }
    }

    pub fn set_focus(&self, focus: Option<String>) {
        if let Ok(mut guard) = self.state.write() {
            guard.focus = focus;
        }
    }

    pub fn focus(&self) -> Option<String> {
        self.state.read().ok().and_then(|s| s.focus.clone())
    }

    pub fn activity_view(out: &ToolExecutionOutput) -> ToolActivityView {
        ToolActivityView {
            id: out.id.clone(),
            name: out.name.clone(),
            group: out.group.clone(),
            title: describe_call(&out.name, &out.args).0,
            status: out.status.clone(),
            error: out.error.clone(),
            preview: out.preview.clone(),
            duration_ms: out.duration_ms,
            snapshot: out.snapshot.clone(),
            files: out.files.clone(),
            files_abs: out.files_abs.clone(),
            approval: out.approval.clone(),
            started_at: out.started_at,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn record_activity(
        &self,
        name: &str,
        group: &str,
        args: Value,
        status: &str,
        output: Option<Value>,
        error: Option<String>,
        duration_ms: u64,
        approval: Option<String>,
        started_at: f64,
        max_output_chars: usize,
    ) -> ToolExecutionOutput {
        let call_id = Uuid::new_v4().simple().to_string()[..12].to_string();
        self.record_result_with_group(
            call_id,
            group,
            name,
            args,
            started_at,
            duration_ms,
            max_output_chars,
            status,
            output,
            error,
            approval,
        )
    }

    pub fn limits(&self) -> ToolLimits {
        self.state
            .read()
            .map(|s| s.limits.clone())
            .unwrap_or_default()
    }

    pub fn effective_permission(&self, group: &str) -> Permission {
        self.state
            .read()
            .map(|s| s.effective_permission(group))
            .unwrap_or(Permission::Deny)
    }

    pub fn guard(&self) -> WorkspaceGuard {
        let (raw_roots, focus, snapshot) = {
            let s = self.state.read().unwrap_or_else(|e| e.into_inner());
            (s.roots.clone(), s.focus.clone(), s.snapshot)
        };

        let mut roots = vec![Root::new(
            &self.scratch,
            FolderMode::Readwrite,
            "Orqis scratch",
            true,
        )];

        for r in raw_roots {
            let p = filesystem::normalize_resolve(Path::new(&r.path));
            let label = p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .filter(|n| !n.is_empty())
                .unwrap_or_else(|| p.to_string_lossy().into_owned());
            roots.push(Root::new(p, r.mode, label, false));
        }

        if let Some(focus_path) = focus {
            let want = filesystem::normalize_resolve(Path::new(&focus_path));
            if let Some(pos) = roots[1..].iter().position(|r| r.path == want) {
                let idx = pos + 1;
                let item = roots.remove(idx);
                roots.insert(1, item);
            }
        }

        WorkspaceGuard::new(roots, self.snapshots.clone(), snapshot)
    }

    pub fn save(&self) {
        let file = {
            let s = self.state.read().unwrap_or_else(|e| e.into_inner());
            s.to_tools_file()
        };
        if let Some(parent) = self.settings_path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        if let Ok(json_str) = serde_json::to_string_pretty(&file) {
            let _ = fs::write(&self.settings_path, json_str);
        }
        if let Some(bus) = &self.bus {
            bus.publish("tools.changed", json!({}));
        }
    }

    pub fn view(&self) -> ToolsView {
        let guard = self.guard();
        let default_root = guard.default_root();
        let s = self.state.read().unwrap_or_else(|e| e.into_inner());

        let groups = GROUPS
            .iter()
            .map(|g| {
                let perm = s.permissions.get(g.id).copied().unwrap_or(Permission::Ask);
                let enabled = s.enabled.get(g.id).copied().unwrap_or(true);
                let effective = s.effective_permission(g.id);
                let tools: Vec<String> = self
                    .specs_cache
                    .iter()
                    .filter(|sp| sp.group == g.id)
                    .map(|sp| sp.name.to_string())
                    .collect();

                ToolGroupView {
                    id: g.id.to_string(),
                    name: g.name.to_string(),
                    description: g.description.to_string(),
                    destructive: g.destructive,
                    sandboxed: g.sandboxed,
                    always_ask: g.always_ask,
                    permission: perm,
                    effective,
                    enabled,
                    tools,
                }
            })
            .collect();

        let roots = guard
            .roots
            .iter()
            .map(|r| ToolRootView {
                path: r.path.to_string_lossy().into_owned(),
                mode: r.mode,
                label: r.label.clone(),
                builtin: r.builtin,
                exists: r.path.is_dir(),
                default: std::ptr::eq(r, default_root),
            })
            .collect();

        ToolsView {
            groups,
            roots,
            snapshot: s.snapshot,
            shell_allowlist: s.shell_allowlist.clone(),
            limits: s.limits.clone(),
            sandbox: SandboxStatusView {
                ready: self.sandbox.ready(),
                path: self.sandbox.venv.to_string_lossy().into_owned(),
                packages_wanted: s.sandbox_packages.clone(),
                setting_up: self.sandbox_setting_up.load(Ordering::SeqCst),
            },
            approvals: self.approvals.pending(),
        }
    }

    pub fn update_group(
        &self,
        group_id: &str,
        patch: ToolGroupPatch,
    ) -> Result<ToolsView, CoreError> {
        if group_by_id(group_id).is_none() {
            return Err(CoreError::NotFound(format!(
                "Unknown tool group '{group_id}'"
            )));
        }
        {
            let mut s = self.state.write().unwrap_or_else(|e| e.into_inner());
            if let Some(p) = patch.permission {
                s.permissions.insert(group_id.to_string(), p);
            }
            if let Some(en) = patch.enabled {
                s.enabled.insert(group_id.to_string(), en);
            }
        }
        self.save();
        Ok(self.view())
    }

    fn expand_user_path(raw: &str) -> PathBuf {
        let trimmed = raw.trim();
        if trimmed == "~" {
            if let Some(home) = dirs::home_dir() {
                return home;
            }
        } else if let Some(rest) = trimmed.strip_prefix("~/").or_else(|| trimmed.strip_prefix("~\\"))
        {
            if let Some(home) = dirs::home_dir() {
                return home.join(rest);
            }
        }
        PathBuf::from(trimmed)
    }

    pub fn add_root(&self, path: &str, mode: FolderMode) -> Result<ToolsView, CoreError> {
        let p = Self::expand_user_path(path);
        if !p.is_absolute() || !p.is_dir() {
            return Err(CoreError::BadRequest(
                "Choose an existing folder".to_string(),
            ));
        }
        let resolved = filesystem::normalize_resolve(&p);
        let resolved_str = resolved.to_string_lossy().into_owned();
        {
            let mut s = self.state.write().unwrap_or_else(|e| e.into_inner());
            s.roots
                .retain(|r| filesystem::normalize_resolve(Path::new(&r.path)) != resolved);
            s.roots.push(ToolRootEntry {
                path: resolved_str,
                mode,
            });
        }
        self.save();
        Ok(self.view())
    }

    pub fn remove_root(&self, path: &str) -> Result<ToolsView, CoreError> {
        let expanded = Self::expand_user_path(path);
        let target = filesystem::normalize_resolve(&expanded);
        {
            let mut s = self.state.write().unwrap_or_else(|e| e.into_inner());
            s.roots
                .retain(|r| filesystem::normalize_resolve(Path::new(&r.path)) != target);
        }
        self.save();
        Ok(self.view())
    }

    pub fn update_settings(&self, patch: ToolsSettingsPatch) -> Result<ToolsView, CoreError> {
        {
            let mut s = self.state.write().unwrap_or_else(|e| e.into_inner());
            if let Some(snap) = patch.snapshot {
                s.snapshot = snap;
            }
        }
        self.save();
        Ok(self.view())
    }

    pub fn setup_sandbox(&self) -> Result<SandboxSetupResponse, CoreError> {
        if self
            .sandbox_setting_up
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return Err(CoreError::Busy("Setup is already running".to_string()));
        }

        let handle = match tokio::runtime::Handle::try_current() {
            Ok(h) => h,
            Err(_) => {
                self.sandbox_setting_up.store(false, Ordering::SeqCst);
                return Err(CoreError::Other(
                    "Tokio runtime is required for sandbox setup".to_string(),
                ));
            }
        };

        let packages = self
            .state
            .read()
            .map(|s| s.sandbox_packages.clone())
            .unwrap_or_default();
        let sandbox = Arc::clone(&self.sandbox);
        let bus = self.bus.clone();
        let flag = Arc::clone(&self.sandbox_setting_up);

        handle.spawn(async move {
            let _flag_guard = SetupFlagGuard(flag);
            let bus_for_log = bus.clone();
            let res = tokio::task::spawn_blocking(move || {
                sandbox.setup(&packages, &move |line: &str| {
                    if let Some(ref b) = bus_for_log {
                        b.publish("tools.sandbox", json!({"line": line}));
                    }
                })
            })
            .await;

            match res {
                Ok(Ok(())) => {
                    if let Some(ref b) = bus {
                        b.publish(
                            "tools.sandbox",
                            json!({"line": "done", "done": true, "ok": true}),
                        );
                    }
                }
                Ok(Err(e)) => {
                    tracing::warn!("Sandbox setup failed: {e}");
                    if let Some(ref b) = bus {
                        b.publish(
                            "tools.sandbox",
                            json!({"line": e.to_string(), "done": true, "ok": false}),
                        );
                    }
                }
                Err(e) => {
                    tracing::warn!("Sandbox setup panicked: {e}");
                    if let Some(ref b) = bus {
                        b.publish(
                            "tools.sandbox",
                            json!({"line": format!("Setup failed: {e}"), "done": true, "ok": false}),
                        );
                    }
                }
            }

            if let Some(ref b) = bus {
                b.publish("tools.changed", json!({}));
            }
        });

        Ok(SandboxSetupResponse {
            status: "started".to_string(),
        })
    }

    pub fn activity(&self) -> Vec<ToolActivityView> {
        self.activity
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .iter()
            .cloned()
            .collect()
    }

    pub async fn run_tool(&self, name: &str, args: Value) -> Result<ToolRunResponse, CoreError> {
        let out = self.execute(name, args, None, true).await?;
        let activity = ToolActivityView {
            id: out.id,
            name: out.name.clone(),
            group: out.group,
            title: describe_call(&out.name, &out.args).0,
            status: out.status,
            error: out.error,
            preview: out.preview,
            duration_ms: out.duration_ms,
            snapshot: out.snapshot,
            files: out.files,
            files_abs: out.files_abs,
            approval: out.approval,
            started_at: out.started_at,
        };
        Ok(ToolRunResponse {
            activity,
            output: out.output,
        })
    }

    pub fn restore_snapshot(
        &self,
        snapshot: &str,
    ) -> Result<SnapshotRestoreResponse, CoreError> {
        let target = self
            .guard()
            .restore_snapshot(snapshot)
            .map_err(|e| CoreError::BadRequest(format!("Could not restore: {e}")))?;
        Ok(SnapshotRestoreResponse {
            restored: target.to_string_lossy().into_owned(),
        })
    }

    pub fn approvals(&self) -> Vec<ApprovalRequestView> {
        self.approvals.pending()
    }

    pub fn resolve_approval(
        &self,
        approval_id: &str,
        approve: bool,
        remember: bool,
    ) -> Result<ApprovalResolveResponse, CoreError> {
        if !self.approvals.resolve(approval_id, approve, remember) {
            return Err(CoreError::NotFound(
                "This request has already been answered or expired".to_string(),
            ));
        }
        Ok(ApprovalResolveResponse {
            id: approval_id.to_string(),
            approved: approve,
        })
    }

    pub fn resolve_file_in_roots(&self, path: &str) -> Result<(PathBuf, &'static str), CoreError> {
        self.guard().resolve_image_file(path)
    }

    pub fn read_file_in_roots(&self, path: &str) -> Result<(Vec<u8>, &'static str), CoreError> {
        self.guard().read_image_file(path)
    }

    pub fn failure_reason(name: &str, output: &Value) -> Option<String> {
        if !matches!(name, "run_python" | "run_command") {
            return None;
        }
        if output.get("timed_out").and_then(|v| v.as_bool()) == Some(true) {
            return Some("Timed out before finishing".to_string());
        }
        let code = output.get("exit_code").and_then(|v| v.as_i64());
        if matches!(code, None | Some(0)) {
            return None;
        }
        let code = code.unwrap_or(-1);
        let text = output
            .get("stderr")
            .and_then(|v| v.as_str())
            .filter(|s| !s.trim().is_empty())
            .or_else(|| output.get("output").and_then(|v| v.as_str()))
            .unwrap_or("");
        let last_line = text
            .trim()
            .lines()
            .last()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        match last_line {
            Some(line) => Some(format!("Exited with code {code}: {}", take_chars(line, 300))),
            None => Some(format!("Exited with code {code}")),
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn record_result(
        &self,
        call_id: String,
        spec: Option<&ToolSpecDef>,
        name: &str,
        args: Value,
        started_at: f64,
        duration_ms: u64,
        max_output_chars: usize,
        status: &str,
        output: Option<Value>,
        error: Option<String>,
        approval: Option<String>,
    ) -> ToolExecutionOutput {
        let group = spec.map(|s| s.group).unwrap_or("?");
        self.record_result_with_group(
            call_id,
            group,
            name,
            args,
            started_at,
            duration_ms,
            max_output_chars,
            status,
            output,
            error,
            approval,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn record_result_with_group(
        &self,
        call_id: String,
        group: &str,
        name: &str,
        args: Value,
        started_at: f64,
        duration_ms: u64,
        max_output_chars: usize,
        status: &str,
        mut output: Option<Value>,
        error: Option<String>,
        approval: Option<String>,
    ) -> ToolExecutionOutput {
        let group = group.to_string();

        let mut images = Vec::new();
        if let Some(Value::Object(ref mut obj)) = output {
            if let Some(Value::Array(arr)) = obj.remove("_images") {
                for item in arr {
                    if let Some(s) = item.as_str() {
                        images.push(s.to_string());
                    }
                }
            }
        }

        let mut files = Vec::new();
        let mut files_abs = Vec::new();
        let snapshot = output
            .as_ref()
            .and_then(|o| o.get("snapshot"))
            .and_then(|v| v.as_str())
            .map(|s| s.to_string());

        if status == "ok" {
            if let Some(ref out) = output {
                match group.as_str() {
                    "python" => {
                        if let Some(arr) = out.get("files_changed").and_then(|v| v.as_array()) {
                            files = arr
                                .iter()
                                .filter_map(|v| v.as_str().map(str::to_string))
                                .collect();
                        }
                        if let Some(arr) = out.get("files_changed_abs").and_then(|v| v.as_array()) {
                            files_abs = arr
                                .iter()
                                .filter_map(|v| v.as_str().map(str::to_string))
                                .collect();
                        }
                    }
                    "image" => {
                        if let (Some(f), Some(p)) = (
                            out.get("file").and_then(|v| v.as_str()),
                            out.get("path").and_then(|v| v.as_str()),
                        ) {
                            files.push(f.to_string());
                            files_abs.push(p.to_string());
                        }
                    }
                    "fs.write" => {
                        if let Some(f) = out.get("file").and_then(|v| v.as_str()) {
                            files.push(f.to_string());
                            if let Some(arg_path) = args.get("path").and_then(|v| v.as_str()) {
                                if let Ok(abs) = self.guard().resolve(arg_path, true) {
                                    files_abs.push(abs.to_string_lossy().into_owned());
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }

        let preview = build_preview(output.as_ref(), error.as_deref());
        let for_model_text =
            format_for_model(status, output.as_ref(), error.as_deref(), max_output_chars);
        let title = describe_call(name, &args).0;

        let view = ToolActivityView {
            id: call_id.clone(),
            name: name.to_string(),
            group: group.clone(),
            title,
            status: status.to_string(),
            error: error.clone(),
            preview: preview.clone(),
            duration_ms,
            snapshot: snapshot.clone(),
            files: files.clone(),
            files_abs: files_abs.clone(),
            approval: approval.clone(),
            started_at,
        };

        {
            let mut guard = self.activity.lock().unwrap_or_else(|e| e.into_inner());
            if guard.len() >= MAX_ACTIVITY {
                guard.pop_back();
            }
            guard.push_front(view.clone());
        }

        if let Some(bus) = &self.bus {
            if let Ok(payload) = serde_json::to_value(&view) {
                bus.publish("tool.activity", payload);
            }
        }

        ToolExecutionOutput {
            id: call_id,
            name: name.to_string(),
            group,
            args,
            status: status.to_string(),
            output,
            error,
            duration_ms,
            snapshot,
            files,
            files_abs,
            approval,
            started_at,
            preview,
            for_model_text,
            images,
        }
    }

    async fn dispatch(&self, name: &str, args: &Value) -> Result<Value, CoreError> {
        let guard = self.guard();
        let (limits, shell_allowlist) = {
            let s = self.state.read().unwrap_or_else(|e| e.into_inner());
            (s.limits.clone(), s.shell_allowlist.clone())
        };

        match name {
            "list_directory" => {
                let path = opt_str(args, "path", name)?.unwrap_or(".");
                let recursive = opt_bool(args, "recursive", name)?.unwrap_or(false);
                let max_entries = opt_usize(args, "max_entries", name)?.unwrap_or(200);
                let path = path.to_string();
                tokio::task::spawn_blocking(move || {
                    filesystem::list_directory(&guard, &path, recursive, max_entries)
                })
                .await
                .map_err(|e| CoreError::Other(e.to_string()))?
            }
            "read_file" => {
                let path = req_str(args, "path", name)?.to_string();
                let start_line = opt_usize(args, "start_line", name)?.unwrap_or(1);
                let max_lines = opt_usize(args, "max_lines", name)?.unwrap_or(400);
                let max_bytes = limits.max_read_bytes;
                tokio::task::spawn_blocking(move || {
                    filesystem::read_file(&guard, &path, start_line, max_lines, max_bytes)
                })
                .await
                .map_err(|e| CoreError::Other(e.to_string()))?
            }
            "search_files" => {
                let pattern = opt_str(args, "pattern", name)?.unwrap_or("*").to_string();
                let path = opt_str(args, "path", name)?.unwrap_or(".").to_string();
                let contains = opt_str(args, "contains", name)?.map(str::to_string);
                let max_results = opt_usize(args, "max_results", name)?.unwrap_or(100);
                tokio::task::spawn_blocking(move || {
                    filesystem::search_files(
                        &guard,
                        &pattern,
                        &path,
                        contains.as_deref(),
                        max_results,
                    )
                })
                .await
                .map_err(|e| CoreError::Other(e.to_string()))?
            }
            "write_file" => {
                let path = req_str(args, "path", name)?.to_string();
                let content = req_str(args, "content", name)?.to_string();
                tokio::task::spawn_blocking(move || filesystem::write_file(&guard, &path, &content))
                    .await
                    .map_err(|e| CoreError::Other(e.to_string()))?
            }
            "edit_file" => {
                let path = req_str(args, "path", name)?.to_string();
                let old_text = req_str(args, "old_text", name)?.to_string();
                let new_text = req_str(args, "new_text", name)?.to_string();
                tokio::task::spawn_blocking(move || {
                    filesystem::edit_file(&guard, &path, &old_text, &new_text)
                })
                .await
                .map_err(|e| CoreError::Other(e.to_string()))?
            }
            "delete_file" => {
                let path = req_str(args, "path", name)?.to_string();
                tokio::task::spawn_blocking(move || filesystem::delete_file(&guard, &path))
                    .await
                    .map_err(|e| CoreError::Other(e.to_string()))?
            }
            "inspect_table" => {
                let path = req_str(args, "path", name)?.to_string();
                let sample_rows = opt_usize(args, "sample_rows", name)?.unwrap_or(5);
                tokio::task::spawn_blocking(move || {
                    tables::inspect_table(&guard, &path, sample_rows)
                })
                .await
                .map_err(|e| CoreError::Other(e.to_string()))?
            }
            "run_python" => {
                let code = opt_str(args, "code", name)?.unwrap_or("").to_string();
                let cwd = opt_str(args, "cwd", name)?;
                self.sandbox
                    .run(
                        &guard,
                        &code,
                        limits.python_timeout_s,
                        limits.max_output_chars,
                        cwd,
                    )
                    .await
            }
            "run_command" => {
                let command = opt_str(args, "command", name)?.unwrap_or("");
                let cwd = opt_str(args, "cwd", name)?;
                shell::run_command(
                    &guard,
                    &self.sandbox,
                    command,
                    &shell_allowlist,
                    limits.shell_timeout_s,
                    limits.max_output_chars,
                    cwd,
                )
                .await
            }
            "generate_image" => self.generate_image(&guard, args).await,
            "web_search" => {
                let query = req_str(args, "query", name)?;
                let max_results = opt_usize(args, "max_results", name)?.unwrap_or(5);
                web::web_search(query, max_results, limits.max_output_chars, None).await
            }
            "web_fetch" => {
                let url = req_str(args, "url", name)?;
                web::web_fetch(url, limits.max_output_chars).await
            }
            _ => Err(CoreError::Tool(format!("Unknown tool '{name}'"))),
        }
    }

    async fn generate_image(&self, g: &WorkspaceGuard, args: &Value) -> Result<Value, CoreError> {
        let hook = self
            .image_hook
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let Some(hook) = hook else {
            return Err(CoreError::Tool(
                "Image generation isn't set up. The user can set it up on the Images page."
                    .to_string(),
            ));
        };
        if !hook.is_ready() {
            return Err(CoreError::Tool(
                "Image generation isn't set up. The user can set it up on the Images page."
                    .to_string(),
            ));
        }

        let prompt = args
            .get("prompt")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        if prompt.is_empty() {
            return Err(CoreError::Tool("prompt is required".to_string()));
        }

        let raw_file = args
            .get("file")
            .and_then(|v| v.as_str())
            .map(str::trim)
            .unwrap_or("");
        let mut target = if raw_file.is_empty() {
            format!("images/{}.png", slugify(prompt, 40))
        } else {
            raw_file.to_string()
        };
        if !target.to_ascii_lowercase().ends_with(".png") {
            if Path::new(&target)
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.contains('.'))
            {
                if let Some((stem, _)) = target.rsplit_once('.') {
                    target = format!("{stem}.png");
                }
            } else {
                target.push_str(".png");
            }
        }

        let wanted = g.resolve(&target, true)?;
        let path = unique_path(&wanted)?;

        let negative_prompt = args
            .get("negative_prompt")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let width = opt_u32(args, "width");
        let height = opt_u32(args, "height");
        let steps = opt_u32(args, "steps");
        let seed = opt_u64(args, "seed");
        let folder = g.default_root().path.to_string_lossy().into_owned();

        let img = hook
            .generate_for_tool(
                prompt,
                negative_prompt,
                width,
                height,
                steps,
                seed,
                &path,
                Some(&folder),
            )
            .await
            .map_err(|e| CoreError::Tool(e.to_string()))?;

        let note = if path != wanted {
            format!(
                " ({} already existed, so a new name was used)",
                g.display(&wanted)
            )
        } else {
            String::new()
        };

        Ok(json!({
            "file": g.display(&path),
            "path": path.to_string_lossy(),
            "width": img.get("width").cloned().unwrap_or(Value::Null),
            "height": img.get("height").cloned().unwrap_or(Value::Null),
            "seed": img.get("seed").cloned().unwrap_or(Value::Null),
            "model": img.get("model_name").or_else(|| img.get("model")).cloned().unwrap_or(Value::Null),
            "seconds": img.get("generate_s").or_else(|| img.get("seconds")).cloned().unwrap_or(Value::Null),
            "message": format!("Saved {}{note}.", g.display(&path)),
        }))
    }
}

#[async_trait]
impl ToolExecutor for ToolRunner {
    fn schemas(&self, groups: Option<&HashSet<String>>) -> Vec<Value> {
        let image_ready = self
            .image_hook
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .is_some_and(|h| h.is_ready());
        let s = self.state.read().unwrap_or_else(|e| e.into_inner());

        self.specs_cache
            .iter()
            .filter(|sp| {
                let group_allowed = match groups {
                    None => true,
                    Some(set) => set.contains(sp.group),
                };
                s.effective_permission(sp.group) != Permission::Deny
                    && group_allowed
                    && (sp.group != "image" || image_ready)
            })
            .map(|sp| sp.schema())
            .collect()
    }

    fn system_note(&self) -> String {
        let g = self.guard();
        let default = g.default_root();
        let others: Vec<&Root> = g
            .roots
            .iter()
            .filter(|r| !std::ptr::eq(*r, default))
            .collect();
        let other_text = if others.is_empty() {
            String::new()
        } else {
            let list = others
                .iter()
                .map(|r| {
                    let mode_label = if r.mode == FolderMode::Readwrite {
                        "read & write"
                    } else {
                        "read only"
                    };
                    format!("'{}' ({mode_label})", r.label)
                })
                .collect::<Vec<_>>()
                .join("; ");
            format!(
                "Other folders: {list}; reach them with their name as a prefix, like '{}/file.txt'. ",
                others[0].label
            )
        };
        let default_mode = if default.mode == FolderMode::Readwrite {
            "read & write"
        } else {
            "read only"
        };
        format!(
            "You can use tools to work with files on this computer. Your working folder is '{}' ({default_mode}): \
            use paths relative to it, like 'sales.csv' or 'reports/summary.md', and run_python runs inside it, \
            so open files by those same relative paths. {other_text}Use the tools instead of guessing file contents; \
            use run_python for calculations, data analysis and charts (save charts as PNG files). \
            If a tool call fails, read the error, fix the cause and call the tool again yourself; \
            never ask the user to run code for you. After using tools, answer in plain language with the actual results \
            (numbers, findings) and mention any files you created.",
            default.label
        )
    }

    async fn execute(
        &self,
        name: &str,
        args: Value,
        context: Option<Value>,
        user_initiated: bool,
    ) -> Result<ToolExecutionOutput, CoreError> {
        let started = now_secs();
        let mut t0 = Instant::now();
        let call_id = Uuid::new_v4().simple().to_string()[..12].to_string();
        let spec = self.specs_cache.iter().find(|s| s.name == name);
        let args = if args.is_object() {
            args
        } else {
            Value::Object(Map::new())
        };
        let (max_output_chars, approval_timeout_s) = {
            let s = self.state.read().unwrap_or_else(|e| e.into_inner());
            (s.limits.max_output_chars, s.limits.approval_timeout_s)
        };

        let Some(spec) = spec else {
            let available: Vec<&str> = self.specs_cache.iter().map(|s| s.name).collect();
            return Ok(self.record_result(
                call_id,
                None,
                name,
                args,
                started,
                t0.elapsed().as_millis() as u64,
                max_output_chars,
                "error",
                None,
                Some(format!(
                    "Unknown tool '{name}'. Available: {}",
                    available.join(", ")
                )),
                None,
            ));
        };

        let mut perm = self.effective_permission(spec.group);
        if perm == Permission::Deny {
            let group_name = group_by_id(spec.group).map(|g| g.name).unwrap_or(spec.group);
            return Ok(self.record_result(
                call_id,
                Some(spec),
                name,
                args,
                started,
                t0.elapsed().as_millis() as u64,
                max_output_chars,
                "denied",
                None,
                Some(format!(
                    "The user has turned off '{group_name}'. Don't try this tool again."
                )),
                None,
            ));
        }

        let mut approval = if user_initiated {
            "user-initiated".to_string()
        } else {
            "auto".to_string()
        };
        let always_ask = group_by_id(spec.group).is_some_and(|g| g.always_ask);
        let preapproved: HashSet<String> = context
            .as_ref()
            .and_then(|c| c.get("preapproved"))
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|x| x.as_str().map(str::to_string))
                    .collect()
            })
            .unwrap_or_default();

        if perm == Permission::Ask && preapproved.contains(spec.group) && !always_ask {
            perm = Permission::Allow;
            approval = "checkpoint".to_string();
        }

        if perm == Permission::Ask && !user_initiated {
            let (title, detail) = describe_call(name, &args);
            let req = ApprovalRequest {
                id: Uuid::new_v4().simple().to_string()[..12].to_string(),
                tool: name.to_string(),
                group: spec.group.to_string(),
                title,
                detail,
                context: context.unwrap_or_else(|| json!({})),
                created_at: now_secs(),
            };
            let (approved, remember) = self.approvals.request(req, approval_timeout_s).await;
            if !approved {
                return Ok(self.record_result(
                    call_id,
                    Some(spec),
                    name,
                    args,
                    started,
                    t0.elapsed().as_millis() as u64,
                    max_output_chars,
                    "denied",
                    None,
                    Some(
                        "The user declined this action. Ask them how to proceed instead of retrying."
                            .to_string(),
                    ),
                    None,
                ));
            }
            approval = "approved".to_string();
            t0 = Instant::now();
            if remember && !always_ask {
                {
                    let mut s = self.state.write().unwrap_or_else(|e| e.into_inner());
                    s.permissions.insert(spec.group.to_string(), Permission::Allow);
                }
                self.save();
            }
        }

        match self.dispatch(name, &args).await {
            Ok(output) => {
                if let Some(failure) = Self::failure_reason(name, &output) {
                    Ok(self.record_result(
                        call_id,
                        Some(spec),
                        name,
                        args,
                        started,
                        t0.elapsed().as_millis() as u64,
                        max_output_chars,
                        "error",
                        Some(output),
                        Some(failure),
                        Some(approval),
                    ))
                } else {
                    Ok(self.record_result(
                        call_id,
                        Some(spec),
                        name,
                        args,
                        started,
                        t0.elapsed().as_millis() as u64,
                        max_output_chars,
                        "ok",
                        Some(output),
                        None,
                        Some(approval),
                    ))
                }
            }
            Err(err) => Ok(self.record_result(
                call_id,
                Some(spec),
                name,
                args,
                started,
                t0.elapsed().as_millis() as u64,
                max_output_chars,
                "error",
                None,
                Some(err.to_string()),
                Some(approval),
            )),
        }
    }

    fn max_output_chars(&self) -> usize {
        self.state
            .read()
            .map(|s| s.limits.max_output_chars)
            .unwrap_or(12_000)
    }

    fn max_tool_steps(&self) -> usize {
        self.state
            .read()
            .map(|s| s.limits.max_tool_steps)
            .unwrap_or(8)
    }
}

fn req_str<'a>(args: &'a Value, key: &str, tool: &str) -> Result<&'a str, CoreError> {
    match args.get(key) {
        Some(Value::String(s)) => Ok(s.as_str()),
        Some(_) => Err(CoreError::Tool(format!(
            "Bad arguments for {tool}: '{key}' must be a string"
        ))),
        None => Err(CoreError::Tool(format!(
            "Bad arguments for {tool}: missing required argument '{key}'"
        ))),
    }
}

fn opt_str<'a>(args: &'a Value, key: &str, tool: &str) -> Result<Option<&'a str>, CoreError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str())),
        Some(_) => Err(CoreError::Tool(format!(
            "Bad arguments for {tool}: '{key}' must be a string"
        ))),
    }
}

fn opt_bool(args: &Value, key: &str, tool: &str) -> Result<Option<bool>, CoreError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Bool(b)) => Ok(Some(*b)),
        Some(_) => Err(CoreError::Tool(format!(
            "Bad arguments for {tool}: '{key}' must be a boolean"
        ))),
    }
}

fn opt_usize(args: &Value, key: &str, tool: &str) -> Result<Option<usize>, CoreError> {
    match args.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::Number(n)) => n
            .as_u64()
            .map(|u| Some(u as usize))
            .ok_or_else(|| {
                CoreError::Tool(format!(
                    "Bad arguments for {tool}: '{key}' must be a non-negative integer"
                ))
            }),
        Some(Value::String(s)) => s
            .trim()
            .parse::<usize>()
            .map(Some)
            .map_err(|_| {
                CoreError::Tool(format!(
                    "Bad arguments for {tool}: '{key}' must be an integer"
                ))
            }),
        Some(_) => Err(CoreError::Tool(format!(
            "Bad arguments for {tool}: '{key}' must be an integer"
        ))),
    }
}

fn opt_u32(args: &Value, key: &str) -> Option<u32> {
    match args.get(key)? {
        Value::Number(n) => n.as_u64().and_then(|v| u32::try_from(v).ok()),
        Value::String(s) => s.trim().parse::<u32>().ok(),
        _ => None,
    }
}

fn opt_u64(args: &Value, key: &str) -> Option<u64> {
    match args.get(key)? {
        Value::Number(n) => n.as_u64(),
        Value::String(s) => s.trim().parse::<u64>().ok(),
        _ => None,
    }
}

pub fn slugify(text: &str, limit: usize) -> String {
    let mut out = String::new();
    let mut prev_dash = false;
    for ch in text.to_ascii_lowercase().chars() {
        if ch.is_ascii_alphanumeric() {
            out.push(ch);
            prev_dash = false;
        } else if !prev_dash && !out.is_empty() {
            out.push('-');
            prev_dash = true;
        }
        if out.len() >= limit {
            break;
        }
    }
    let trimmed = out.trim_matches('-').to_string();
    if trimmed.is_empty() {
        "image".to_string()
    } else {
        trimmed
    }
}

pub fn unique_path(p: &Path) -> Result<PathBuf, CoreError> {
    if !p.exists() {
        return Ok(p.to_path_buf());
    }
    let stem = p
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("image");
    let ext = p.extension().and_then(|s| s.to_str());
    for n in 2..10_000 {
        let name = match ext {
            Some(e) if !e.is_empty() => format!("{stem}-{n}.{e}"),
            _ => format!("{stem}-{n}"),
        };
        let cand = p.with_file_name(name);
        if !cand.exists() {
            return Ok(cand);
        }
    }
    Err(CoreError::Tool(format!(
        "No free file name near {}",
        p.file_name().and_then(|s| s.to_str()).unwrap_or("file")
    )))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct TempDir(PathBuf);
    impl TempDir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("orqis-runner-test-{}", Uuid::new_v4()));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn failure_reason_matches_python_parity() {
        let out = json!({
            "exit_code": 1,
            "timed_out": false,
            "stdout": "partial",
            "stderr": "Traceback...\nKeyError: 'revenue'",
        });
        assert_eq!(
            ToolRunner::failure_reason("run_python", &out).as_deref(),
            Some("Exited with code 1: KeyError: 'revenue'")
        );
        assert_eq!(
            ToolRunner::failure_reason("run_python", &json!({"exit_code": 0})),
            None
        );
        assert_eq!(
            ToolRunner::failure_reason("run_python", &json!({"timed_out": true})).as_deref(),
            Some("Timed out before finishing")
        );
        assert_eq!(ToolRunner::failure_reason("read_file", &out), None);
    }

    #[tokio::test]
    async fn allowed_denied_and_approval_flow() {
        let tmp = TempDir::new();
        let data = tmp.0.join("data");
        let work = tmp.0.join("work");
        fs::create_dir_all(&work).unwrap();
        fs::write(work.join("a.txt"), "hello").unwrap();

        let bus = EventBus::default();
        let runner = ToolRunner::new(data.join("tools.json"), data.clone(), Some(bus.clone()));
        runner
            .add_root(&work.to_string_lossy(), FolderMode::Readwrite)
            .unwrap();
        runner
            .update_group(
                "shell",
                ToolGroupPatch {
                    permission: Some(Permission::Deny),
                    enabled: None,
                },
            )
            .unwrap();

        let res = runner
            .execute("read_file", json!({"path": "a.txt"}), None, false)
            .await
            .unwrap();
        assert_eq!(res.status, "ok");
        assert_eq!(res.output.as_ref().unwrap()["content"], "hello");

        let denied = runner
            .execute("run_command", json!({"command": "dir"}), None, false)
            .await
            .unwrap();
        assert_eq!(denied.status, "denied");

        let bad = runner
            .execute("read_file", json!({"nope": 1}), None, false)
            .await
            .unwrap();
        assert_eq!(bad.status, "error");
        assert!(bad.error.as_deref().unwrap().contains("Bad arguments"));
    }
}
