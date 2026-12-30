//! Shared controller for desktop control across Assistant, Chat, and workflow agents.
//!
//! Enforces a single active desktop owner, a single active observation snapshot,
//! protected PIDs (so automation cannot touch Orqis's own approval UI), and
//! pre-/post-approval control validation.

use crate::computer::policy::{
    check_launch_file, check_launch_url, normalize_keys, BROWSERS, ELEMENT_ACTIONS,
    READ_ONLY_ACTIONS,
};
use crate::traits::CoreError;
use orqis_platform::{DesktopAction, DesktopBackend, DesktopLaunchOptions};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

const VALIDATED_ACTIONS: &[&str] = &[
    "click",
    "type",
    "invoke",
    "select",
    "read_text",
    "double_click",
    "right_click",
    "type_text",
    "drag",
];

fn has_all(map: &serde_json::Map<String, Value>, keys: &[&str]) -> bool {
    keys.iter().all(|k| map.contains_key(*k))
}

/// Reject an action whose target or input arguments are missing before asking for approval.
pub fn check_args(action: &str, args: &Value) -> Result<(), CoreError> {
    let map = args
        .as_object()
        .ok_or_else(|| CoreError::BadRequest("Invalid arguments".to_string()))?;

    let ok = match action {
        "drag" => {
            (has_all(map, &["element_id"]) || has_all(map, &["x", "y"]))
                && (has_all(map, &["to_element_id"]) || has_all(map, &["to_x", "to_y"]))
        }
        "type" => has_all(map, &["element_id", "text"]),
        "type_text" => has_all(map, &["text"]),
        "hotkey" => has_all(map, &["keys"]),
        "scroll" => has_all(map, &["amount"]),
        "click_coordinate" => has_all(map, &["x", "y"]),
        "double_click" | "right_click" => {
            has_all(map, &["element_id"]) || has_all(map, &["x", "y"])
        }
        other if ELEMENT_ACTIONS.contains(&other) => has_all(map, &["element_id"]),
        _ => true,
    };

    if !ok {
        let msg = match action {
            "drag" => "drag needs element_id or x+y and to_element_id or to_x+to_y".to_string(),
            "type" => "type needs element_id+text".to_string(),
            "type_text" => "type_text needs text".to_string(),
            "hotkey" => "hotkey needs keys".to_string(),
            "scroll" => "scroll needs amount".to_string(),
            "click_coordinate" => "click_coordinate needs x+y".to_string(),
            "double_click" | "right_click" => format!("{action} needs element_id or x+y"),
            other => format!("{other} needs element_id"),
        };
        return Err(CoreError::BadRequest(msg));
    }
    Ok(())
}

/// Orqis's own PIDs: the desktop backend refuses to touch their windows (including approval UI).
pub fn protected_pids() -> Vec<u32> {
    let mut pids = vec![std::process::id()];
    if let Ok(raw) = std::env::var("ORQIS_PARENT_PID") {
        if let Ok(ppid) = raw.parse::<u32>() {
            if ppid > 0 && !pids.contains(&ppid) {
                pids.push(ppid);
            }
        }
    }
    pids
}

/// Whether a successful call mutates the screen and invalidates the current observation.
pub fn invalidates(name: &str, args: &Value) -> bool {
    if name == "desktop_action" {
        let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("");
        return !READ_ONLY_ACTIONS.contains(&action);
    }
    name == "desktop_focus"
}

#[derive(Debug, Clone)]
struct SnapshotEntry {
    window_id: String,
    owner: String,
}

struct ComputerControllerInner {
    backend: Mutex<Arc<dyn DesktopBackend>>,
    owner: Mutex<Option<String>>,
    snapshots: Mutex<HashMap<String, SnapshotEntry>>,
}

#[derive(Clone)]
pub struct ComputerController {
    inner: Arc<ComputerControllerInner>,
}

impl std::fmt::Debug for ComputerController {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ComputerController")
            .field("owner", &self.owner())
            .finish()
    }
}

impl ComputerController {
    pub fn new(backend: Arc<dyn DesktopBackend>) -> Self {
        Self {
            inner: Arc::new(ComputerControllerInner {
                backend: Mutex::new(backend),
                owner: Mutex::new(None),
                snapshots: Mutex::new(HashMap::new()),
            }),
        }
    }

    pub fn set_backend(&self, backend: Arc<dyn DesktopBackend>) {
        *self.inner.backend.lock().unwrap_or_else(|e| e.into_inner()) = backend;
    }

    pub fn backend(&self) -> Arc<dyn DesktopBackend> {
        self.inner
            .backend
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn owner(&self) -> Option<String> {
        self.inner
            .owner
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn claim(&self, owner: &str) -> Result<(), CoreError> {
        let mut guard = self.inner.owner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(ref existing) = *guard {
            if existing != owner {
                return Err(CoreError::Busy(
                    "Another task is using the desktop; wait for it to finish".to_string(),
                ));
            }
        }
        *guard = Some(owner.to_string());
        Ok(())
    }

    pub fn release(&self, owner: Option<&str>) {
        let mut guard = self.inner.owner.lock().unwrap_or_else(|e| e.into_inner());
        match owner {
            None => *guard = None,
            Some(o) if guard.as_deref() == Some(o) => *guard = None,
            _ => {}
        }
    }

    /// Forget the current observation (only if it belongs to `owner`, when given).
    pub fn clear(&self, owner: Option<&str>) {
        let cleared = {
            let mut snaps = self
                .inner
                .snapshots
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let should_clear = match owner {
                None => true,
                Some(o) => snaps.values().all(|s| s.owner == o),
            };
            if should_clear {
                snaps.clear();
                true
            } else {
                false
            }
        };
        if cleared {
            self.backend().clear_snapshots();
        }
    }

    /// Validate a desktop call before approval. For an action targeting an inspected control,
    /// returns the freshly validated control metadata.
    pub async fn check(
        &self,
        name: &str,
        args: &Value,
        owner: &str,
    ) -> Result<Option<Value>, CoreError> {
        if name == "desktop_launch" {
            let file = args
                .get("file")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty());
            let url = args
                .get("url")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty());
            if file.is_some() && url.is_some() {
                return Err(CoreError::BadRequest(
                    "Open either a file or a url, not both".to_string(),
                ));
            }
            if let Some(f) = file {
                check_launch_file(f)?;
            }
            if let Some(u) = url {
                let app = args.get("app").and_then(|v| v.as_str()).unwrap_or("");
                check_launch_url(app, u)?;
            }
            return Ok(None);
        }

        if name != "desktop_action" {
            return Ok(None);
        }

        let sid = args
            .get("snapshot_id")
            .and_then(|v| v.as_str())
            .unwrap_or("");
        let wid = args.get("window_id").and_then(|v| v.as_str()).unwrap_or("");
        let snap_ok = self
            .inner
            .snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(sid)
            .map(|entry| entry.window_id == wid && entry.owner == owner)
            .unwrap_or(false);
        if !snap_ok {
            return Err(CoreError::BadRequest(
                "Inspect the target again before acting".to_string(),
            ));
        }

        let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("");
        check_args(action, args)?;
        if action == "hotkey" {
            let keys = args.get("keys").and_then(|v| v.as_str()).unwrap_or("");
            normalize_keys(keys)?;
        }

        let has_element_id = args
            .get("element_id")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty());
        if VALIDATED_ACTIONS.contains(&action) && has_element_id {
            let validated = self.validate(args).await?;
            return Ok(Some(validated));
        }
        Ok(None)
    }

    pub async fn validate(&self, args: &Value) -> Result<Value, CoreError> {
        let window_id = args
            .get("window_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let snapshot_id = args
            .get("snapshot_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let element_id = args
            .get("element_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let backend = self.backend();
        let validated = tokio::task::spawn_blocking(move || {
            backend.validate_control(&window_id, &snapshot_id, &element_id)
        })
        .await
        .map_err(|e| CoreError::Other(format!("Desktop validate failed: {e}")))??;
        Ok(serde_json::to_value(validated)?)
    }

    /// Execute one desktop tool call. Approval must already have been decided.
    pub async fn run(
        &self,
        name: &str,
        args: &Value,
        owner: &str,
    ) -> Result<(Value, Vec<String>), CoreError> {
        self.claim(owner)?;

        let (_, operation) = name.split_once('_').unwrap_or(("", name));
        let op = match operation {
            "windows" => "list",
            "action" => args.get("action").and_then(|v| v.as_str()).unwrap_or(""),
            other => other,
        }
        .to_string();

        let backend = self.backend();
        backend.set_protected_pids(protected_pids());

        let args_clone = args.clone();
        let op_clone = op.clone();
        let (output, images) =
            tokio::task::spawn_blocking(move || dispatch_backend(&backend, &op_clone, &args_clone))
                .await
                .map_err(|e| CoreError::Other(format!("Desktop task error: {e}")))??;

        if operation == "inspect" {
            if let Some(sid) = output.get("snapshot_id").and_then(|v| v.as_str()) {
                let wid = args
                    .get("window_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let mut snaps = self
                    .inner
                    .snapshots
                    .lock()
                    .unwrap_or_else(|e| e.into_inner());
                snaps.clear();
                snaps.insert(
                    sid.to_string(),
                    SnapshotEntry {
                        window_id: wid,
                        owner: owner.to_string(),
                    },
                );
            }
        } else if invalidates(name, args) {
            self.inner
                .snapshots
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        }

        Ok((output, images))
    }

    pub async fn stop(&self) {
        self.clear(None);
        self.release(None);
    }
}

fn dispatch_backend(
    backend: &Arc<dyn DesktopBackend>,
    op: &str,
    args: &Value,
) -> Result<(Value, Vec<String>), CoreError> {
    match op {
        "apps" => {
            let apps = backend.list_apps()?;
            Ok((json!({ "applications": apps }), Vec::new()))
        }
        "list" => {
            let windows = backend.list_windows()?;
            Ok((json!({ "windows": windows }), Vec::new()))
        }
        "launch" => {
            let app = args
                .get("app")
                .and_then(|v| v.as_str())
                .ok_or_else(|| CoreError::BadRequest("Missing app".to_string()))?;
            let file = args
                .get("file")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let url = args
                .get("url")
                .and_then(|v| v.as_str())
                .filter(|s| !s.is_empty())
                .map(ToOwned::to_owned);
            let opts = DesktopLaunchOptions {
                file: file.clone(),
                url: url.clone(),
            };
            let pid = backend.launch_app_with_options(app, opts)?;
            let is_browser = BROWSERS.contains(&app.to_ascii_lowercase().as_str());
            let message = if let (true, Some(u)) = (is_browser, url.as_deref()) {
                format!(
                    "Asked the browser to open {u}. Nothing is confirmed yet: list windows, \
desktop_wait for the page title, then inspect to check the page actually loaded"
                )
            } else if is_browser {
                "Browser opened on a new tab; no web page is loaded. Inspect its window before \
telling the user what is on screen. To visit a site, launch again with url or type the address \
into the address bar"
                    .to_string()
            } else {
                "Application launched; list windows to inspect it".to_string()
            };
            Ok((json!({ "pid": pid, "message": message }), Vec::new()))
        }
        "focus" => {
            let wid = args
                .get("window_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| CoreError::BadRequest("Missing window_id".to_string()))?;
            let title = backend.focus_window(wid)?;
            Ok((json!({ "title": title }), Vec::new()))
        }
        "wait" => {
            let wid = args
                .get("window_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| CoreError::BadRequest("Missing window_id".to_string()))?;
            let text = args
                .get("text")
                .and_then(|v| v.as_str())
                .ok_or_else(|| CoreError::BadRequest("Missing text".to_string()))?;
            let seconds = args
                .get("seconds")
                .and_then(|v| v.as_i64())
                .unwrap_or(10)
                .clamp(1, 15) as u64;
            let res = backend.wait_for_text(wid, text, seconds)?;
            Ok((serde_json::to_value(res)?, Vec::new()))
        }
        "inspect" => {
            let wid = args
                .get("window_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| CoreError::BadRequest("Missing window_id".to_string()))?;
            let res = backend.inspect_window(wid)?;
            let images = if res.image_png_base64.is_empty() {
                Vec::new()
            } else {
                vec![res.image_png_base64]
            };
            Ok((
                json!({
                    "snapshot_id": res.snapshot_id,
                    "title": res.title,
                    "controls": res.controls,
                    "width": res.width,
                    "height": res.height,
                }),
                images,
            ))
        }
        "click" | "invoke" | "double_click" | "right_click" | "select" | "read_text" | "type"
        | "type_text" | "drag" | "click_coordinate" | "hotkey" | "scroll" => {
            let wid = args
                .get("window_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| CoreError::BadRequest("Missing window_id".to_string()))?;
            let snapshot_id = args
                .get("snapshot_id")
                .and_then(|v| v.as_str())
                .ok_or_else(|| CoreError::BadRequest("Missing snapshot_id".to_string()))?
                .to_string();
            let opt_str = |k: &str| {
                args.get(k)
                    .and_then(|v| v.as_str())
                    .filter(|s| !s.is_empty())
                    .map(ToOwned::to_owned)
            };
            let opt_i32 = |k: &str| args.get(k).and_then(|v| v.as_i64()).map(|n| n as i32);

            let action = match op {
                "click" => DesktopAction::Click {
                    snapshot_id,
                    element_id: opt_str("element_id").unwrap_or_default(),
                },
                "invoke" => DesktopAction::Invoke {
                    snapshot_id,
                    element_id: opt_str("element_id").unwrap_or_default(),
                },
                "double_click" => DesktopAction::DoubleClick {
                    snapshot_id,
                    element_id: opt_str("element_id"),
                    x: opt_i32("x"),
                    y: opt_i32("y"),
                },
                "right_click" => DesktopAction::RightClick {
                    snapshot_id,
                    element_id: opt_str("element_id"),
                    x: opt_i32("x"),
                    y: opt_i32("y"),
                },
                "select" => DesktopAction::Select {
                    snapshot_id,
                    element_id: opt_str("element_id").unwrap_or_default(),
                    text: opt_str("text"),
                },
                "read_text" => DesktopAction::ReadText {
                    snapshot_id,
                    element_id: opt_str("element_id").unwrap_or_default(),
                },
                "type" => DesktopAction::Type {
                    snapshot_id,
                    element_id: opt_str("element_id").unwrap_or_default(),
                    text: args
                        .get("text")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                },
                "type_text" => DesktopAction::TypeText {
                    snapshot_id,
                    element_id: opt_str("element_id"),
                    text: args
                        .get("text")
                        .and_then(|v| v.as_str())
                        .unwrap_or("")
                        .to_string(),
                },
                "drag" => DesktopAction::Drag {
                    snapshot_id,
                    element_id: opt_str("element_id"),
                    x: opt_i32("x"),
                    y: opt_i32("y"),
                    to_element_id: opt_str("to_element_id"),
                    to_x: opt_i32("to_x"),
                    to_y: opt_i32("to_y"),
                },
                "click_coordinate" => DesktopAction::ClickCoordinate {
                    snapshot_id,
                    x: opt_i32("x").unwrap_or(0),
                    y: opt_i32("y").unwrap_or(0),
                },
                "hotkey" => {
                    let raw = args.get("keys").and_then(|v| v.as_str()).unwrap_or("");
                    let normalized = normalize_keys(raw)?;
                    DesktopAction::Hotkey {
                        snapshot_id,
                        keys: normalized,
                    }
                }
                "scroll" => DesktopAction::Scroll {
                    snapshot_id,
                    amount: opt_i32("amount").unwrap_or(0),
                },
                _ => unreachable!(),
            };

            let res = backend.perform_action(wid, action)?;
            if op == "read_text" {
                Ok((json!({ "text": res }), Vec::new()))
            } else {
                Ok((json!({ "message": res }), Vec::new()))
            }
        }
        other => Err(CoreError::BadRequest(format!(
            "Unknown desktop operation '{other}'"
        ))),
    }
}
