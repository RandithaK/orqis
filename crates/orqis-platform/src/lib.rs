pub mod os;
pub mod traits;

pub use traits::*;

/// No-op child guard used as fallback when OS job/process-group hooks are unavailable.
#[derive(Debug, Default)]
pub struct StubChildGuard;

impl ChildGuard for StubChildGuard {
    fn assign(&self, _pid: u32) -> Result<(), PlatformError> {
        Ok(())
    }

    fn close(&self) {}
}

/// Used when no supported GPU is available.
#[derive(Debug, Default)]
pub struct NullGpu;

impl GpuBackend for NullGpu {
    fn info(&self) -> Option<GpuInfo> {
        None
    }

    fn read(&self) -> GpuReading {
        GpuReading::default()
    }

    fn close(&self) {}
}

/// Stub desktop backend returning `PlatformError::Unsupported` for interactive desktop actions.
#[derive(Debug, Default)]
pub struct StubDesktopBackend;

impl DesktopBackend for StubDesktopBackend {
    fn set_protected_pids(&self, _pids: Vec<u32>) {}

    fn list_apps(&self) -> Result<Vec<InstalledApp>, PlatformError> {
        Err(PlatformError::Unsupported(
            "Desktop automation is unavailable in this environment".to_string(),
        ))
    }

    fn launch_app(&self, _app: &str) -> Result<u32, PlatformError> {
        Err(PlatformError::Unsupported(
            "Desktop automation is unavailable in this environment".to_string(),
        ))
    }

    fn list_windows(&self) -> Result<Vec<WindowSummary>, PlatformError> {
        Err(PlatformError::Unsupported(
            "Desktop automation is unavailable in this environment".to_string(),
        ))
    }

    fn focus_window(&self, _window_id: &str) -> Result<String, PlatformError> {
        Err(PlatformError::Unsupported(
            "Desktop automation is unavailable in this environment".to_string(),
        ))
    }

    fn inspect_window(&self, _window_id: &str) -> Result<DesktopInspectResult, PlatformError> {
        Err(PlatformError::Unsupported(
            "Desktop automation is unavailable in this environment".to_string(),
        ))
    }

    fn validate_control(
        &self,
        _window_id: &str,
        _snapshot_id: &str,
        _element_id: &str,
    ) -> Result<ValidatedControl, PlatformError> {
        Err(PlatformError::Unsupported(
            "Desktop automation is unavailable in this environment".to_string(),
        ))
    }

    fn perform_action(
        &self,
        _window_id: &str,
        _action: DesktopAction,
    ) -> Result<String, PlatformError> {
        Err(PlatformError::Unsupported(
            "Desktop automation is unavailable in this environment".to_string(),
        ))
    }

    fn clear_snapshots(&self) {}
}

pub fn create_child_guard(allow_breakaway: bool) -> Box<dyn ChildGuard> {
    os::current::create_child_guard(allow_breakaway)
}

pub fn create_gpu_backend(gpu_index: u32) -> Box<dyn GpuBackend> {
    os::current::create_gpu_backend(gpu_index)
}

pub fn create_desktop_backend() -> Box<dyn DesktopBackend> {
    os::current::create_desktop_backend()
}

pub fn cpu_name() -> String {
    os::current::cpu_name()
}

pub fn cpu_temperature() -> Option<f64> {
    os::current::cpu_temperature()
}

pub fn pid_exists(pid: u32) -> bool {
    os::current::pid_exists(pid)
}

pub fn vram_margin_gb() -> f64 {
    if cfg!(windows) {
        1.6
    } else {
        0.6
    }
}
