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

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum DesktopAction {
    Click {
        snapshot_id: String,
        element_id: String,
    },
    Type {
        snapshot_id: String,
        element_id: String,
        text: String,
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

/// OS desktop accessibility & window control backend for Assistant mode.
/// Must enforce `protected_pids`, reject Chrome/Edge windows (directing to browser extension),
/// never leak password field values, and validate stale snapshots (300s / title / bounds).
pub trait DesktopBackend: Send + Sync {
    fn set_protected_pids(&self, pids: Vec<u32>);
    fn list_apps(&self) -> Result<Vec<InstalledApp>, PlatformError>;
    fn launch_app(&self, app: &str) -> Result<u32, PlatformError>;
    fn list_windows(&self) -> Result<Vec<WindowSummary>, PlatformError>;
    fn focus_window(&self, window_id: &str) -> Result<String, PlatformError>;
    fn inspect_window(&self, window_id: &str) -> Result<DesktopInspectResult, PlatformError>;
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
