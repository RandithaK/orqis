use serde::{Deserialize, Serialize};
use thiserror::Error;

#[derive(Debug, Error)]
pub enum PlatformError {
    #[error("unsupported on this platform: {0}")]
    Unsupported(String),
    #[error("permission denied: {0}")]
    PermissionDenied(String),
    #[error("not found: {0}")]
    NotFound(String),
    #[error("platform I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("platform error: {0}")]
    Other(String),
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GpuInfo {
    pub name: String,
    pub vram_total_gb: f64,
    pub driver: Option<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct GpuProcess {
    pub pid: u32,
    pub name: Option<String>,
    pub vram_mb: Option<f64>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct GpuReading {
    pub util_percent: Option<f64>,
    pub vram_used_gb: Option<f64>,
    pub vram_total_gb: Option<f64>,
    pub temp_c: Option<f64>,
    pub power_w: Option<f64>,
    pub processes: Vec<GpuProcess>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WindowSummary {
    pub window_id: String,
    pub title: String,
    pub pid: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ControlInfo {
    pub element_id: String,
    pub name: String,
    pub role: String,
    pub bounds: [i32; 4], // [left, top, right, bottom] physical pixels
    pub enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DesktopInspectResult {
    pub snapshot_id: String,
    pub title: String,
    pub controls: Vec<ControlInfo>,
    pub width: u32,
    pub height: u32,
    pub image_png_base64: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ValidatedControl {
    pub name: String,
    pub role: String,
    pub password: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InstalledApp {
    pub app: String,
    pub path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct DesktopLaunchOptions {
    pub file: Option<String>,
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DesktopWaitResult {
    pub found: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DesktopAction {
    Click {
        snapshot_id: String,
        element_id: String,
    },
    Invoke {
        snapshot_id: String,
        element_id: String,
    },
    DoubleClick {
        snapshot_id: String,
        element_id: Option<String>,
        x: Option<i32>,
        y: Option<i32>,
    },
    RightClick {
        snapshot_id: String,
        element_id: Option<String>,
        x: Option<i32>,
        y: Option<i32>,
    },
    Select {
        snapshot_id: String,
        element_id: String,
        text: Option<String>,
    },
    ReadText {
        snapshot_id: String,
        element_id: String,
    },
    Type {
        snapshot_id: String,
        element_id: String,
        text: String,
    },
    TypeText {
        snapshot_id: String,
        element_id: Option<String>,
        text: String,
    },
    Drag {
        snapshot_id: String,
        element_id: Option<String>,
        x: Option<i32>,
        y: Option<i32>,
        to_element_id: Option<String>,
        to_x: Option<i32>,
        to_y: Option<i32>,
    },
    ClickCoordinate {
        snapshot_id: String,
        x: i32,
        y: i32,
    },
    Hotkey {
        snapshot_id: String,
        keys: String,
    },
    Scroll {
        snapshot_id: String,
        amount: i32,
    },
}

impl DesktopAction {
    pub fn snapshot_id(&self) -> &str {
        match self {
            DesktopAction::Click { snapshot_id, .. }
            | DesktopAction::Invoke { snapshot_id, .. }
            | DesktopAction::DoubleClick { snapshot_id, .. }
            | DesktopAction::RightClick { snapshot_id, .. }
            | DesktopAction::Select { snapshot_id, .. }
            | DesktopAction::ReadText { snapshot_id, .. }
            | DesktopAction::Type { snapshot_id, .. }
            | DesktopAction::TypeText { snapshot_id, .. }
            | DesktopAction::Drag { snapshot_id, .. }
            | DesktopAction::ClickCoordinate { snapshot_id, .. }
            | DesktopAction::Hotkey { snapshot_id, .. }
            | DesktopAction::Scroll { snapshot_id, .. } => snapshot_id.as_str(),
        }
    }
}

/// Allowed document/image extensions for `desktop_launch` `file`.
pub const ALLOWED_LAUNCH_DOCUMENT_EXTS: &[&str] = &[
    "txt", "md", "csv", "tsv", "json", "log", "docx", "doc", "xlsx", "xls", "pptx", "ppt", "pdf",
    "png", "jpg", "jpeg", "gif", "bmp",
];

pub fn is_allowed_document_ext(path: &std::path::Path) -> bool {
    path.extension()
        .and_then(|e| e.to_str())
        .map(|ext| {
            let lower = ext.to_ascii_lowercase();
            ALLOWED_LAUNCH_DOCUMENT_EXTS.contains(&lower.as_str())
        })
        .unwrap_or(false)
}

pub fn is_valid_http_url(url: &str) -> bool {
    let lower = url.to_ascii_lowercase();
    (lower.starts_with("http://") || lower.starts_with("https://"))
        && url.len() <= 2000
        && !url
            .chars()
            .any(|c| c.is_whitespace() || matches!(c, '"' | '<' | '>'))
}

/// Read the last-used profile directory name from a Chromium-family browser's `Local State` file,
/// so launching Chrome/Edge opens straight into the user's profile instead of the profile picker.
pub fn browser_profile_from_local_state(local_state_path: &std::path::Path) -> Option<String> {
    let raw = std::fs::read_to_string(local_state_path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let profile = val.get("profile")?.as_object()?;
    let name = profile.get("last_used")?.as_str()?;
    let known = profile.get("info_cache")?.as_object()?;
    if !known.contains_key(name) {
        return None;
    }
    if name.is_empty()
        || name.len() > 64
        || !name
            .chars()
            .all(|c| c.is_alphanumeric() || c == '_' || c == ' ')
    {
        return None;
    }
    Some(name.to_string())
}

/// Ensures spawned child processes (llama-server, ollama, image-worker, python sandbox)
/// are killed automatically if the parent engine exits or crashes.
pub trait ChildGuard: Send + Sync {
    fn assign(&self, pid: u32) -> Result<(), PlatformError>;
    fn close(&self);
}

/// Hardware GPU sensor & info backend (NVML on Win/Linux, DXGI/Metal fallback, NullGpu if none).
pub trait GpuBackend: Send + Sync {
    fn info(&self) -> Option<GpuInfo>;
    fn read(&self) -> GpuReading;
    fn close(&self);
}

/// OS desktop accessibility & window control backend.
/// Must enforce `protected_pids`, never leak password field values,
/// and validate stale snapshots (300s / title / bounds).
pub trait DesktopBackend: Send + Sync {
    fn set_protected_pids(&self, pids: Vec<u32>);
    fn list_apps(&self) -> Result<Vec<InstalledApp>, PlatformError>;
    fn launch_app(&self, app: &str) -> Result<u32, PlatformError>;
    fn launch_app_with_options(
        &self,
        app: &str,
        options: DesktopLaunchOptions,
    ) -> Result<u32, PlatformError> {
        if options.file.is_none() && options.url.is_none() {
            return self.launch_app(app);
        }
        Err(PlatformError::Unsupported(
            "Launching with file or url options is not supported by this backend".to_string(),
        ))
    }
    fn list_windows(&self) -> Result<Vec<WindowSummary>, PlatformError>;
    fn focus_window(&self, window_id: &str) -> Result<String, PlatformError>;
    fn inspect_window(&self, window_id: &str) -> Result<DesktopInspectResult, PlatformError>;
    fn wait_for_text(
        &self,
        window_id: &str,
        text: &str,
        seconds: u64,
    ) -> Result<DesktopWaitResult, PlatformError> {
        let needle = text.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return Err(PlatformError::Other(
                "Say what text to wait for".to_string(),
            ));
        }
        let timeout = std::time::Duration::from_secs(seconds.clamp(1, 15));
        let deadline = std::time::Instant::now() + timeout;
        let target_pid = self.list_windows().ok().and_then(|wins| {
            wins.into_iter()
                .find(|w| w.window_id == window_id)
                .map(|w| w.pid)
        });
        loop {
            if let Ok(wins) = self.list_windows() {
                for w in wins {
                    let same_app = target_pid
                        .map(|p| w.pid == p)
                        .unwrap_or(w.window_id == window_id);
                    if same_app && w.title.to_ascii_lowercase().contains(&needle) {
                        return Ok(DesktopWaitResult {
                            found: true,
                            window_id: Some(w.window_id),
                            title: Some(w.title.chars().take(180).collect()),
                            message: None,
                        });
                    }
                }
            }
            if let Ok(inspected) = self.inspect_window(window_id) {
                if inspected.title.to_ascii_lowercase().contains(&needle)
                    || inspected
                        .controls
                        .iter()
                        .any(|c| c.name.to_ascii_lowercase().contains(&needle))
                {
                    return Ok(DesktopWaitResult {
                        found: true,
                        window_id: Some(window_id.to_string()),
                        title: Some(inspected.title.chars().take(180).collect()),
                        message: None,
                    });
                }
            }
            if std::time::Instant::now() >= deadline {
                return Ok(DesktopWaitResult {
                    found: false,
                    window_id: None,
                    title: None,
                    message: Some(
                        "Not found yet; inspect the window to see its current state".to_string(),
                    ),
                });
            }
            std::thread::sleep(std::time::Duration::from_millis(400));
        }
    }
    fn validate_control(
        &self,
        window_id: &str,
        snapshot_id: &str,
        element_id: &str,
    ) -> Result<ValidatedControl, PlatformError>;
    fn perform_action(
        &self,
        window_id: &str,
        action: DesktopAction,
    ) -> Result<String, PlatformError>;
    fn clear_snapshots(&self);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;

    #[test]
    fn document_ext_and_http_url_helpers_match_policy() {
        assert!(is_allowed_document_ext(Path::new("notes.txt")));
        assert!(is_allowed_document_ext(Path::new("report.PDF")));
        assert!(!is_allowed_document_ext(Path::new("run.exe")));
        assert!(!is_allowed_document_ext(Path::new("script.ps1")));

        assert!(is_valid_http_url("https://example.com/path?a=1"));
        assert!(is_valid_http_url("http://localhost:8080"));
        assert!(!is_valid_http_url("file:///etc/passwd"));
        assert!(!is_valid_http_url("https://bad url.com"));
    }

    #[test]
    fn browser_profile_reads_last_used_from_local_state() {
        let dir = std::env::temp_dir().join(format!("orqis_browser_prof_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let state = dir.join("Local State");
        std::fs::write(
            &state,
            r#"{"profile":{"last_used":"Profile 1","info_cache":{"Default":{},"Profile 1":{}}}}"#,
        )
        .unwrap();
        assert_eq!(
            browser_profile_from_local_state(&state).as_deref(),
            Some("Profile 1")
        );

        std::fs::write(
            &state,
            r#"{"profile":{"last_used":"../evil","info_cache":{"../evil":{}}}}"#,
        )
        .unwrap();
        assert_eq!(browser_profile_from_local_state(&state), None);

        std::fs::write(
            &state,
            r#"{"profile":{"last_used":"Ghost","info_cache":{"Default":{}}}}"#,
        )
        .unwrap();
        assert_eq!(browser_profile_from_local_state(&state), None);

        let _ = std::fs::remove_dir_all(&dir);
    }
}
