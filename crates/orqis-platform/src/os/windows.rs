use crate::{
    browser_profile_from_local_state, is_allowed_document_ext, is_valid_http_url, ChildGuard,
    ControlInfo, DesktopAction, DesktopBackend, DesktopInspectResult, DesktopLaunchOptions,
    GpuBackend, GpuInfo, GpuProcess, GpuReading, InstalledApp, NullGpu, PlatformError,
    ValidatedControl, WindowSummary,
};
use base64::Engine as _;
use nvml_wrapper::enum_wrappers::device::TemperatureSensor;
use nvml_wrapper::enums::device::UsedGpuMemory;
use nvml_wrapper::Nvml;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::c_void;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{mpsc, Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use windows::core::{Interface as _, BOOL, BSTR, PCWSTR, PWSTR};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_NO_MORE_ITEMS, ERROR_SUCCESS, HANDLE, HWND, LPARAM,
    POINT, RECT, STILL_ACTIVE,
};
use windows::Win32::Graphics::Gdi::{
    BitBlt, CreateCompatibleBitmap, CreateCompatibleDC, DeleteDC, DeleteObject, GetDC, GetDIBits,
    ReleaseDC, SelectObject, BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CAPTUREBLT, DIB_RGB_COLORS,
    HBITMAP, HDC, HGDIOBJ, SRCCOPY,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoUninitialize, CLSCTX_ALL, COINIT_MULTITHREADED,
};
use windows::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, JOBOBJECT_BASIC_LIMIT_INFORMATION,
    JOBOBJECT_EXTENDED_LIMIT_INFORMATION, JOB_OBJECT_LIMIT_BREAKAWAY_OK,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows::Win32::System::Registry::{
    RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryValueExW, HKEY, HKEY_CURRENT_USER,
    HKEY_LOCAL_MACHINE, KEY_READ, KEY_WOW64_32KEY, KEY_WOW64_64KEY, REG_EXPAND_SZ, REG_SZ,
    REG_VALUE_TYPE,
};
use windows::Win32::System::Threading::{
    CreateProcessW, GetExitCodeProcess, OpenProcess, QueryFullProcessImageNameW,
    CREATE_BREAKAWAY_FROM_JOB, PROCESS_CREATION_FLAGS, PROCESS_INFORMATION, PROCESS_NAME_WIN32,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SET_QUOTA, PROCESS_TERMINATE, STARTUPINFOW,
};
use windows::Win32::UI::Accessibility::{
    CUIAutomation, IUIAutomation, IUIAutomationElement, IUIAutomationExpandCollapsePattern,
    IUIAutomationInvokePattern, IUIAutomationSelectionItemPattern, IUIAutomationTextPattern,
    IUIAutomationTreeWalker, IUIAutomationValuePattern, UIA_ExpandCollapsePatternId,
    UIA_InvokePatternId, UIA_SelectionItemPatternId, UIA_TextPatternId, UIA_ValuePatternId,
};
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, SetThreadDpiAwarenessContext,
    DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::Input::KeyboardAndMouse::{
    SendInput, INPUT, INPUT_0, INPUT_KEYBOARD, INPUT_MOUSE, KEYBDINPUT, KEYBD_EVENT_FLAGS,
    KEYEVENTF_KEYUP, KEYEVENTF_UNICODE, MOUSEEVENTF_ABSOLUTE, MOUSEEVENTF_LEFTDOWN,
    MOUSEEVENTF_LEFTUP, MOUSEEVENTF_MOVE, MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP,
    MOUSEEVENTF_VIRTUALDESK, MOUSEEVENTF_WHEEL, MOUSEINPUT, VIRTUAL_KEY, VK_RETURN, VK_TAB,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetAncestor, GetForegroundWindow, GetSystemMetrics, GetWindowRect, GetWindowTextW,
    GetWindowThreadProcessId, IsIconic, IsWindowVisible, SetForegroundWindow, ShowWindow,
    WindowFromPoint, GA_ROOT, SM_CXVIRTUALSCREEN, SM_CYVIRTUALSCREEN, SM_XVIRTUALSCREEN,
    SM_YVIRTUALSCREEN, SW_RESTORE, WHEEL_DELTA,
};

const GB: f64 = 1024.0 * 1024.0 * 1024.0;
const MB: f64 = 1024.0 * 1024.0;
const MAX_WINDOWS: usize = 60;
const MAX_CONTROLS: usize = 240;
const MAX_UIA_VISITED: usize = 2500;
const MAX_UIA_DEPTH: usize = 24;
const MAX_SCREENSHOT_DIM: u32 = 1280;
const SNAPSHOT_TTL: Duration = Duration::from_secs(300);
const PW_RENDERFULLCONTENT: u32 = 2;
const DWMWA_CLOAKED: u32 = 14;

#[link(name = "user32")]
extern "system" {
    fn PrintWindow(hwnd: *mut c_void, hdcblt: *mut c_void, nflags: u32) -> i32;
}

#[link(name = "dwmapi")]
extern "system" {
    fn DwmGetWindowAttribute(
        hwnd: *mut c_void,
        dwattribute: u32,
        pvattribute: *mut c_void,
        cbattribute: u32,
    ) -> i32;
}

fn to_wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    s.chars().take(max_chars).collect()
}

fn query_process_image_path(pid: u32) -> Option<String> {
    if pid == 0 {
        return None;
    }
    unsafe {
        let proc_handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let _guard = HandleGuard(proc_handle);
        let mut buf = vec![0u16; 1024];
        let mut len = buf.len() as u32;
        if QueryFullProcessImageNameW(
            proc_handle,
            PROCESS_NAME_WIN32,
            PWSTR(buf.as_mut_ptr()),
            &mut len,
        )
        .is_ok()
        {
            let path = String::from_utf16_lossy(&buf[..len as usize]);
            if !path.is_empty() {
                return Some(path);
            }
        }
        None
    }
}

fn query_process_filename(pid: u32) -> Option<String> {
    query_process_image_path(pid).and_then(|p| {
        Path::new(&p)
            .file_name()
            .and_then(|n| n.to_str())
            .map(ToOwned::to_owned)
    })
}

struct HandleGuard(HANDLE);

impl Drop for HandleGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}

struct RegKeyGuard(HKEY);

impl Drop for RegKeyGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = RegCloseKey(self.0);
            }
        }
    }
}

// ============================================================================
// ChildGuard (Win32 Job Object)
// ============================================================================

struct WindowsChildGuard {
    handle: Mutex<Option<isize>>,
}

impl WindowsChildGuard {
    fn new(allow_breakaway: bool) -> Self {
        let handle = unsafe {
            match CreateJobObjectW(None, PCWSTR::null()) {
                Ok(job) if !job.is_invalid() => {
                    let mut flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                    if allow_breakaway {
                        flags |= JOB_OBJECT_LIMIT_BREAKAWAY_OK;
                    }
                    let info = JOBOBJECT_EXTENDED_LIMIT_INFORMATION {
                        BasicLimitInformation: JOBOBJECT_BASIC_LIMIT_INFORMATION {
                            LimitFlags: flags,
                            ..Default::default()
                        },
                        ..Default::default()
                    };
                    let res = SetInformationJobObject(
                        job,
                        JobObjectExtendedLimitInformation,
                        (&raw const info).cast(),
                        std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
                    );
                    if let Err(err) = res {
                        tracing::warn!("SetInformationJobObject failed: {err}");
                        let _ = CloseHandle(job);
                        None
                    } else {
                        Some(job.0 as isize)
                    }
                }
                Ok(_) => None,
                Err(err) => {
                    tracing::warn!("CreateJobObjectW failed: {err}");
                    None
                }
            }
        };
        Self {
            handle: Mutex::new(handle),
        }
    }
}

impl ChildGuard for WindowsChildGuard {
    fn assign(&self, pid: u32) -> Result<(), PlatformError> {
        let guard = self
            .handle
            .lock()
            .map_err(|_| PlatformError::Other("ChildGuard mutex poisoned".to_string()))?;
        let Some(raw) = *guard else {
            return Err(PlatformError::Other(
                "Windows Job Object is unavailable or closed".to_string(),
            ));
        };
        let job = HANDLE(raw as *mut c_void);
        unsafe {
            let proc_handle = OpenProcess(PROCESS_SET_QUOTA | PROCESS_TERMINATE, false, pid)
                .map_err(|err| PlatformError::Other(format!("OpenProcess({pid}) failed: {err}")))?;
            let _proc_guard = HandleGuard(proc_handle);
            AssignProcessToJobObject(job, proc_handle).map_err(|err| {
                PlatformError::Other(format!("AssignProcessToJobObject({pid}) failed: {err}"))
            })?;
        }
        Ok(())
    }

    fn close(&self) {
        if let Ok(mut guard) = self.handle.lock() {
            if let Some(raw) = guard.take() {
                unsafe {
                    let _ = CloseHandle(HANDLE(raw as *mut c_void));
                }
            }
        }
    }
}

impl Drop for WindowsChildGuard {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn create_child_guard(allow_breakaway: bool) -> Box<dyn ChildGuard> {
    Box::new(WindowsChildGuard::new(allow_breakaway))
}

// ============================================================================
// GPU Backend (NVML)
// ============================================================================

struct WindowsNvmlGpu {
    nvml: Mutex<Option<Nvml>>,
    gpu_index: u32,
}

impl WindowsNvmlGpu {
    fn try_new(gpu_index: u32) -> Result<Self, String> {
        let nvml = Nvml::init().map_err(|e| e.to_string())?;
        let _ = nvml.device_by_index(gpu_index).map_err(|e| e.to_string())?;
        Ok(Self {
            nvml: Mutex::new(Some(nvml)),
            gpu_index,
        })
    }
}

impl GpuBackend for WindowsNvmlGpu {
    fn info(&self) -> Option<GpuInfo> {
        let guard = self.nvml.lock().ok()?;
        let nvml = guard.as_ref()?;
        let device = nvml.device_by_index(self.gpu_index).ok()?;
        let name = device.name().ok()?;
        let mem = device.memory_info().ok()?;
        let driver = nvml.sys_driver_version().ok();
        Some(GpuInfo {
            name,
            vram_total_gb: mem.total as f64 / GB,
            driver,
        })
    }

    fn read(&self) -> GpuReading {
        let Ok(guard) = self.nvml.lock() else {
            return GpuReading::default();
        };
        let Some(nvml) = guard.as_ref() else {
            return GpuReading::default();
        };
        let Ok(device) = nvml.device_by_index(self.gpu_index) else {
            return GpuReading::default();
        };

        let util_percent = device.utilization_rates().ok().map(|u| f64::from(u.gpu));
        let mem = device.memory_info().ok();
        let vram_used_gb = mem.as_ref().map(|m| m.used as f64 / GB);
        let vram_total_gb = mem.as_ref().map(|m| m.total as f64 / GB);
        let temp_c = device
            .temperature(TemperatureSensor::Gpu)
            .ok()
            .map(f64::from);
        let power_w = device.power_usage().ok().map(|mw| f64::from(mw) / 1000.0);

        let mut seen: BTreeMap<u32, Option<f64>> = BTreeMap::new();
        for list in [
            device.running_compute_processes().unwrap_or_default(),
            device.running_graphics_processes().unwrap_or_default(),
        ] {
            for proc_info in list {
                let vram_mb = match proc_info.used_gpu_memory {
                    UsedGpuMemory::Used(bytes) if bytes > 0 && bytes < (1u64 << 62) => {
                        Some(bytes as f64 / MB)
                    }
                    UsedGpuMemory::Used(_) | UsedGpuMemory::Unavailable => None,
                };
                seen.entry(proc_info.pid)
                    .and_modify(|existing| {
                        if existing.is_none() && vram_mb.is_some() {
                            *existing = vram_mb;
                        }
                    })
                    .or_insert(vram_mb);
            }
        }

        let processes = seen
            .into_iter()
            .map(|(pid, vram_mb)| GpuProcess {
                pid,
                name: query_process_filename(pid),
                vram_mb,
            })
            .collect();

        GpuReading {
            util_percent,
            vram_used_gb,
            vram_total_gb,
            temp_c,
            power_w,
            processes,
        }
    }

    fn close(&self) {
        if let Ok(mut guard) = self.nvml.lock() {
            let _ = guard.take();
        }
    }
}

pub fn create_gpu_backend(gpu_index: u32) -> Box<dyn GpuBackend> {
    match WindowsNvmlGpu::try_new(gpu_index) {
        Ok(gpu) => Box::new(gpu),
        Err(err) => {
            tracing::info!("NVIDIA GPU monitoring unavailable: {err}");
            Box::new(NullGpu)
        }
    }
}

// ============================================================================
// System Info & Process Utilities
// ============================================================================

fn read_registry_string(hive: HKEY, subkey: &str, value_name: &str, flags: u32) -> Option<String> {
    let subkey_w = to_wide(subkey);
    let value_w = to_wide(value_name);
    let value_pcwstr = if value_name.is_empty() {
        PCWSTR::null()
    } else {
        PCWSTR(value_w.as_ptr())
    };
    unsafe {
        let mut hkey = HKEY::default();
        let status = RegOpenKeyExW(
            hive,
            PCWSTR(subkey_w.as_ptr()),
            Some(0),
            KEY_READ | windows::Win32::System::Registry::REG_SAM_FLAGS(flags),
            &mut hkey,
        );
        if status != ERROR_SUCCESS {
            return None;
        }
        let _guard = RegKeyGuard(hkey);

        let mut val_type = REG_VALUE_TYPE::default();
        let mut byte_len: u32 = 0;
        let query_len_status = RegQueryValueExW(
            hkey,
            value_pcwstr,
            None,
            Some(&mut val_type),
            None,
            Some(&mut byte_len),
        );
        if query_len_status != ERROR_SUCCESS || byte_len == 0 {
            return None;
        }

        let mut buf = vec![0u16; (byte_len as usize).div_ceil(2) + 1];
        let mut actual_bytes = (buf.len() * 2) as u32;
        let query_status = RegQueryValueExW(
            hkey,
            value_pcwstr,
            None,
            Some(&mut val_type),
            Some(buf.as_mut_ptr().cast::<u8>()),
            Some(&mut actual_bytes),
        );
        if query_status != ERROR_SUCCESS {
            return None;
        }

        let code_units = (actual_bytes as usize / 2).min(buf.len());
        let end = buf[..code_units]
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(code_units);
        let raw = String::from_utf16_lossy(&buf[..end]);
        if val_type == REG_EXPAND_SZ {
            Some(expand_env_vars(&raw))
        } else if val_type == REG_SZ || val_type.0 == 0 {
            Some(raw)
        } else {
            None
        }
    }
}

fn expand_env_vars(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.char_indices().peekable();
    while let Some((start_idx, ch)) = chars.next() {
        if ch == '%' {
            let rest = &input[start_idx + 1..];
            if let Some(end_rel) = rest.find('%') {
                let var_name = &rest[..end_rel];
                if !var_name.is_empty() {
                    if let Ok(val) = std::env::var(var_name) {
                        out.push_str(&val);
                    } else if let Some((_, val)) =
                        std::env::vars().find(|(k, _)| k.eq_ignore_ascii_case(var_name))
                    {
                        out.push_str(&val);
                    } else {
                        out.push('%');
                        out.push_str(var_name);
                        out.push('%');
                    }
                    // Advance past closing '%'
                    let target_end = start_idx + 1 + end_rel;
                    while let Some(&(idx, _)) = chars.peek() {
                        chars.next();
                        if idx == target_end {
                            break;
                        }
                    }
                    continue;
                }
            }
        }
        out.push(ch);
    }
    out
}

pub fn cpu_name() -> String {
    if let Some(name) = read_registry_string(
        HKEY_LOCAL_MACHINE,
        r"HARDWARE\DESCRIPTION\System\CentralProcessor\0",
        "ProcessorNameString",
        0,
    ) {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }

    let mut sys = sysinfo::System::new();
    sys.refresh_cpu_list(sysinfo::CpuRefreshKind::nothing());
    if let Some(brand) = sys
        .cpus()
        .first()
        .map(|c| c.brand().trim().to_string())
        .filter(|s| !s.is_empty())
    {
        return brand;
    }

    std::env::var("PROCESSOR_IDENTIFIER")
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "Unknown CPU".to_string())
}

pub fn cpu_temperature() -> Option<f64> {
    None
}

pub fn pid_exists(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    unsafe {
        let Ok(handle) = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid) else {
            return false;
        };
        let _guard = HandleGuard(handle);
        let mut exit_code: u32 = 0;
        if GetExitCodeProcess(handle, &mut exit_code).is_ok() {
            i64::from(exit_code) == i64::from(STILL_ACTIVE.0)
        } else {
            false
        }
    }
}

// ============================================================================
// Desktop Backend (Win32 UI Automation + GDI + SendInput)
// ============================================================================

enum DesktopCmd {
    ListApps {
        reply: mpsc::Sender<Result<Vec<InstalledApp>, PlatformError>>,
    },
    LaunchApp {
        app: String,
        options: DesktopLaunchOptions,
        reply: mpsc::Sender<Result<u32, PlatformError>>,
    },
    ListWindows {
        reply: mpsc::Sender<Result<Vec<WindowSummary>, PlatformError>>,
    },
    FocusWindow {
        window_id: String,
        reply: mpsc::Sender<Result<String, PlatformError>>,
    },
    InspectWindow {
        window_id: String,
        reply: mpsc::Sender<Result<DesktopInspectResult, PlatformError>>,
    },
    ValidateControl {
        window_id: String,
        snapshot_id: String,
        element_id: String,
        reply: mpsc::Sender<Result<ValidatedControl, PlatformError>>,
    },
    PerformAction {
        window_id: String,
        action: DesktopAction,
        reply: mpsc::Sender<Result<String, PlatformError>>,
    },
}

struct SnapshotState {
    hwnd_raw: usize,
    bounds: [i32; 4],
    title: String,
    width: u32,
    height: u32,
    controls: HashMap<String, IUIAutomationElement>,
    created: Instant,
    epoch: u64,
}

struct WindowsDesktopBackend {
    protected_pids: Arc<Mutex<HashSet<u32>>>,
    snapshot_epoch: Arc<AtomicU64>,
    worker_tx: Mutex<Option<mpsc::Sender<DesktopCmd>>>,
}

impl WindowsDesktopBackend {
    fn new() -> Self {
        Self {
            protected_pids: Arc::new(Mutex::new(HashSet::new())),
            snapshot_epoch: Arc::new(AtomicU64::new(0)),
            worker_tx: Mutex::new(None),
        }
    }

    fn send_cmd<T: Send + 'static>(
        &self,
        make_cmd: impl FnOnce(mpsc::Sender<Result<T, PlatformError>>) -> DesktopCmd,
    ) -> Result<T, PlatformError> {
        let tx = {
            let mut guard = self
                .worker_tx
                .lock()
                .map_err(|_| PlatformError::Other("Desktop worker mutex poisoned".to_string()))?;
            if let Some(existing) = guard.as_ref() {
                existing.clone()
            } else {
                let new_tx = spawn_desktop_worker(
                    Arc::clone(&self.protected_pids),
                    Arc::clone(&self.snapshot_epoch),
                );
                *guard = Some(new_tx.clone());
                new_tx
            }
        };

        let (reply_tx, reply_rx) = mpsc::channel();
        tx.send(make_cmd(reply_tx))
            .map_err(|_| PlatformError::Other("Desktop automation worker stopped".to_string()))?;
        reply_rx.recv().map_err(|_| {
            PlatformError::Other("Desktop automation worker dropped reply".to_string())
        })?
    }
}

impl DesktopBackend for WindowsDesktopBackend {
    fn set_protected_pids(&self, pids: Vec<u32>) {
        if let Ok(mut guard) = self.protected_pids.lock() {
            *guard = pids.into_iter().filter(|&p| p != 0).collect();
        }
    }

    fn list_apps(&self) -> Result<Vec<InstalledApp>, PlatformError> {
        self.send_cmd(|reply| DesktopCmd::ListApps { reply })
    }

    fn launch_app(&self, app: &str) -> Result<u32, PlatformError> {
        self.launch_app_with_options(app, DesktopLaunchOptions::default())
    }

    fn launch_app_with_options(
        &self,
        app: &str,
        options: DesktopLaunchOptions,
    ) -> Result<u32, PlatformError> {
        let app = app.to_string();
        self.send_cmd(|reply| DesktopCmd::LaunchApp {
            app,
            options,
            reply,
        })
    }

    fn list_windows(&self) -> Result<Vec<WindowSummary>, PlatformError> {
        self.send_cmd(|reply| DesktopCmd::ListWindows { reply })
    }

    fn focus_window(&self, window_id: &str) -> Result<String, PlatformError> {
        let window_id = window_id.to_string();
        self.send_cmd(|reply| DesktopCmd::FocusWindow { window_id, reply })
    }

    fn inspect_window(&self, window_id: &str) -> Result<DesktopInspectResult, PlatformError> {
        let window_id = window_id.to_string();
        self.send_cmd(|reply| DesktopCmd::InspectWindow { window_id, reply })
    }

    fn validate_control(
        &self,
        window_id: &str,
        snapshot_id: &str,
        element_id: &str,
    ) -> Result<ValidatedControl, PlatformError> {
        let window_id = window_id.to_string();
        let snapshot_id = snapshot_id.to_string();
        let element_id = element_id.to_string();
        self.send_cmd(|reply| DesktopCmd::ValidateControl {
            window_id,
            snapshot_id,
            element_id,
            reply,
        })
    }

    fn perform_action(
        &self,
        window_id: &str,
        action: DesktopAction,
    ) -> Result<String, PlatformError> {
        let window_id = window_id.to_string();
        self.send_cmd(|reply| DesktopCmd::PerformAction {
            window_id,
            action,
            reply,
        })
    }

    fn clear_snapshots(&self) {
        self.snapshot_epoch.fetch_add(1, Ordering::SeqCst);
    }
}

pub fn create_desktop_backend() -> Box<dyn DesktopBackend> {
    Box::new(WindowsDesktopBackend::new())
}

struct DesktopWorkerState {
    protected_pids: Arc<Mutex<HashSet<u32>>>,
    snapshot_epoch: Arc<AtomicU64>,
    automation: Option<IUIAutomation>,
    snapshots: HashMap<String, SnapshotState>,
    snapshot_seq: u64,
}

fn spawn_desktop_worker(
    protected_pids: Arc<Mutex<HashSet<u32>>>,
    snapshot_epoch: Arc<AtomicU64>,
) -> mpsc::Sender<DesktopCmd> {
    let (tx, rx) = mpsc::channel::<DesktopCmd>();
    std::thread::Builder::new()
        .name("orqis-win-uia".to_string())
        .spawn(move || unsafe {
            let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let _ = SetThreadDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
            let com_hr = CoInitializeEx(None, COINIT_MULTITHREADED);
            let should_uninit = com_hr.is_ok();

            let mut state = DesktopWorkerState {
                protected_pids,
                snapshot_epoch,
                automation: None,
                snapshots: HashMap::new(),
                snapshot_seq: 0,
            };

            while let Ok(cmd) = rx.recv() {
                match cmd {
                    DesktopCmd::ListApps { reply } => {
                        let _ = reply.send(handle_list_apps());
                    }
                    DesktopCmd::LaunchApp {
                        app,
                        options,
                        reply,
                    } => {
                        let _ = reply.send(handle_launch_app(&app, &options));
                    }
                    DesktopCmd::ListWindows { reply } => {
                        let _ = reply.send(handle_list_windows(&state.protected_pids));
                    }
                    DesktopCmd::FocusWindow { window_id, reply } => {
                        let _ = reply.send(handle_focus_window(&window_id, &state.protected_pids));
                    }
                    DesktopCmd::InspectWindow { window_id, reply } => {
                        let _ = reply.send(handle_inspect_window(&mut state, &window_id));
                    }
                    DesktopCmd::ValidateControl {
                        window_id,
                        snapshot_id,
                        element_id,
                        reply,
                    } => {
                        let _ = reply.send(handle_validate_control(
                            &mut state,
                            &window_id,
                            &snapshot_id,
                            &element_id,
                        ));
                    }
                    DesktopCmd::PerformAction {
                        window_id,
                        action,
                        reply,
                    } => {
                        let _ = reply.send(handle_perform_action(&mut state, &window_id, action));
                    }
                }
            }

            state.snapshots.clear();
            state.automation = None;
            if should_uninit {
                CoUninitialize();
            }
        })
        .expect("spawn orqis-win-uia thread");
    tx
}

// ----------------------------------------------------------------------------
// App Discovery & Launch
// ----------------------------------------------------------------------------

fn discover_apps_map() -> BTreeMap<String, String> {
    let mut found: BTreeMap<String, String> = BTreeMap::new();
    let subkey_w = to_wide(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths");

    for hive in [HKEY_CURRENT_USER, HKEY_LOCAL_MACHINE] {
        for view_flag in [KEY_WOW64_64KEY, KEY_WOW64_32KEY] {
            unsafe {
                let mut root_key = HKEY::default();
                let status = RegOpenKeyExW(
                    hive,
                    PCWSTR(subkey_w.as_ptr()),
                    Some(0),
                    KEY_READ | view_flag,
                    &mut root_key,
                );
                if status != ERROR_SUCCESS {
                    continue;
                }
                let _root_guard = RegKeyGuard(root_key);

                let mut index = 0u32;
                loop {
                    let mut name_buf = vec![0u16; 260];
                    let mut name_len = name_buf.len() as u32;
                    let enum_err = RegEnumKeyExW(
                        root_key,
                        index,
                        Some(PWSTR(name_buf.as_mut_ptr())),
                        &mut name_len,
                        None,
                        None,
                        None,
                        None,
                    );
                    if enum_err == ERROR_NO_MORE_ITEMS {
                        break;
                    }
                    index += 1;
                    if enum_err != ERROR_SUCCESS || name_len == 0 {
                        continue;
                    }

                    let app_name = String::from_utf16_lossy(&name_buf[..name_len as usize]);
                    let full_subkey =
                        format!(r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths\{app_name}");
                    if let Some(raw_val) = read_registry_string(hive, &full_subkey, "", view_flag.0)
                    {
                        let cleaned = raw_val.trim().trim_matches('"').to_string();
                        if is_valid_exe_file(&cleaned) {
                            found.insert(app_name.to_lowercase(), cleaned);
                        }
                    }
                }
            }
        }
    }

    for start_dir in start_menu_dirs() {
        scan_start_menu_dir(&start_dir, 0, &mut found);
    }

    found
}

fn start_menu_dirs() -> Vec<PathBuf> {
    let mut dirs = Vec::new();
    if let Ok(pd) = std::env::var("ProgramData") {
        let p = PathBuf::from(pd).join(r"Microsoft\Windows\Start Menu\Programs");
        if p.is_dir() {
            dirs.push(p);
        }
    }
    if let Ok(ad) = std::env::var("APPDATA") {
        let p = PathBuf::from(ad).join(r"Microsoft\Windows\Start Menu\Programs");
        if p.is_dir() {
            dirs.push(p);
        }
    }
    dirs
}

fn scan_start_menu_dir(dir: &Path, depth: usize, found: &mut BTreeMap<String, String>) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.is_dir() {
            scan_start_menu_dir(&path, depth + 1, found);
            continue;
        }
        let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
            continue;
        };
        if ext.eq_ignore_ascii_case("exe") {
            if let Some(fname) = path.file_name().and_then(|n| n.to_str()) {
                found
                    .entry(fname.to_lowercase())
                    .or_insert_with(|| path.to_string_lossy().into_owned());
            }
        } else if ext.eq_ignore_ascii_case("lnk") {
            if let Some(target) = resolve_lnk_exe(&path) {
                if let Some(exe_name) = Path::new(&target).file_name().and_then(|n| n.to_str()) {
                    found
                        .entry(exe_name.to_lowercase())
                        .or_insert_with(|| target.clone());
                }
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    let lower = stem.trim().to_lowercase();
                    if !lower.is_empty() && !lower.contains("uninstall") {
                        found.entry(lower).or_insert(target);
                    }
                }
            }
        }
    }
}

fn resolve_lnk_exe(path: &Path) -> Option<String> {
    let meta = std::fs::metadata(path).ok()?;
    if meta.len() > 256 * 1024 {
        return None;
    }
    let data = std::fs::read(path).ok()?;
    if data.len() < 76 {
        return None;
    }
    let header_size = u32::from_le_bytes(data[0..4].try_into().ok()?);
    if header_size != 0x4C {
        return None;
    }
    let link_flags = u32::from_le_bytes(data[20..24].try_into().ok()?);
    let mut offset = 76usize;

    // HasLinkTargetIDList
    if link_flags & 0x01 != 0 {
        if offset + 2 > data.len() {
            return None;
        }
        let id_list_size = u16::from_le_bytes(data[offset..offset + 2].try_into().ok()?) as usize;
        offset = offset.checked_add(2 + id_list_size)?;
    }

    // HasLinkInfo
    if link_flags & 0x02 != 0 && offset + 28 <= data.len() {
        let info_size = u32::from_le_bytes(data[offset..offset + 4].try_into().ok()?) as usize;
        let info_header_size =
            u32::from_le_bytes(data[offset + 4..offset + 8].try_into().ok()?) as usize;
        let info_flags = u32::from_le_bytes(data[offset + 8..offset + 12].try_into().ok()?);
        if info_size >= 28
            && offset.saturating_add(info_size) <= data.len()
            && (info_flags & 0x01 != 0)
        {
            if info_header_size >= 0x24 && offset + 36 <= data.len() {
                let base_off =
                    u32::from_le_bytes(data[offset + 28..offset + 32].try_into().ok()?) as usize;
                let suffix_off =
                    u32::from_le_bytes(data[offset + 32..offset + 36].try_into().ok()?) as usize;
                if base_off > 0 && offset + base_off < offset + info_size {
                    let mut p = read_utf16le_z(&data[offset + base_off..offset + info_size]);
                    if suffix_off > 0 && offset + suffix_off < offset + info_size {
                        let s = read_utf16le_z(&data[offset + suffix_off..offset + info_size]);
                        p.push_str(&s);
                    }
                    if is_valid_exe_file(&p) {
                        return Some(p);
                    }
                }
            }
            let base_off =
                u32::from_le_bytes(data[offset + 16..offset + 20].try_into().ok()?) as usize;
            let suffix_off =
                u32::from_le_bytes(data[offset + 24..offset + 28].try_into().ok()?) as usize;
            if base_off > 0 && offset + base_off < offset + info_size {
                let mut p = read_ansi_z(&data[offset + base_off..offset + info_size]);
                if suffix_off > 0 && offset + suffix_off < offset + info_size {
                    let s = read_ansi_z(&data[offset + suffix_off..offset + info_size]);
                    p.push_str(&s);
                }
                if is_valid_exe_file(&p) {
                    return Some(p);
                }
            }
        }
    }

    None
}

fn read_ansi_z(slice: &[u8]) -> String {
    let end = slice.iter().position(|&b| b == 0).unwrap_or(slice.len());
    String::from_utf8_lossy(&slice[..end]).into_owned()
}

fn read_utf16le_z(slice: &[u8]) -> String {
    let mut units = Vec::new();
    for chunk in slice.as_chunks::<2>().0 {
        let u = u16::from_le_bytes(*chunk);
        if u == 0 {
            break;
        }
        units.push(u);
    }
    String::from_utf16_lossy(&units)
}

fn is_valid_exe_file(path: &str) -> bool {
    let p = Path::new(path);
    p.is_file()
        && p.extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("exe"))
}

fn handle_list_apps() -> Result<Vec<InstalledApp>, PlatformError> {
    let apps = discover_apps_map();
    Ok(apps
        .into_iter()
        .map(|(app, path)| InstalledApp { app, path })
        .collect())
}

fn is_valid_app_spec(app: &str) -> bool {
    !app.is_empty()
        && app.chars().all(|c| {
            c.is_alphanumeric() || matches!(c, ' ' | '_' | '.' | ':' | '\\' | '/' | '-' | '(' | ')')
        })
}

fn search_path_for_exe(name: &str) -> Option<String> {
    let candidate_names = if name.to_ascii_lowercase().ends_with(".exe") {
        vec![name.to_string()]
    } else {
        vec![name.to_string(), format!("{name}.exe")]
    };

    let mut search_dirs: Vec<PathBuf> = Vec::new();
    if let Some(path_os) = std::env::var_os("PATH") {
        search_dirs.extend(std::env::split_paths(&path_os));
    }
    if let Ok(sys_root) = std::env::var("SystemRoot") {
        search_dirs.push(PathBuf::from(&sys_root).join("System32"));
        search_dirs.push(PathBuf::from(&sys_root));
    }

    for dir in search_dirs {
        for cand in &candidate_names {
            let full = dir.join(cand);
            let s = full.to_string_lossy().into_owned();
            if is_valid_exe_file(&s) {
                return Some(s);
            }
        }
    }
    None
}

fn windows_browser_profile(exe_name: &str) -> Option<String> {
    let vendor: (&str, &str) = match exe_name.to_ascii_lowercase().as_str() {
        "chrome.exe" => ("Google", "Chrome"),
        "msedge.exe" => ("Microsoft", "Edge"),
        _ => return None,
    };
    let root = std::env::var_os("LOCALAPPDATA")?;
    let path = PathBuf::from(root)
        .join(vendor.0)
        .join(vendor.1)
        .join("User Data")
        .join("Local State");
    browser_profile_from_local_state(&path)
}

fn quote_win_arg(arg: &str) -> String {
    if arg.is_empty() || arg.contains([' ', '\t', '"']) {
        format!("\"{}\"", arg.replace('"', "\\\""))
    } else {
        arg.to_string()
    }
}

fn handle_launch_app(app: &str, options: &DesktopLaunchOptions) -> Result<u32, PlatformError> {
    let trimmed = app.trim();
    if !is_valid_app_spec(trimmed) {
        return Err(PlatformError::Other(
            "Supply one application name or executable path, without arguments".to_string(),
        ));
    }
    if options.file.is_some() && options.url.is_some() {
        return Err(PlatformError::Other(
            "Open either a file or a url, not both".to_string(),
        ));
    }

    let mapped = match trimmed.to_lowercase().as_str() {
        "notepad" => "notepad.exe",
        "calculator" | "calc" => "calc.exe",
        "explorer" => "explorer.exe",
        "word" => "winword.exe",
        "excel" => "excel.exe",
        "powerpoint" => "powerpnt.exe",
        "chrome" => "chrome.exe",
        "edge" => "msedge.exe",
        "vscode" => "code.exe",
        _ => trimmed,
    };

    let apps = discover_apps_map();
    let lower = mapped.to_lowercase();
    let executable = apps
        .get(&lower)
        .cloned()
        .or_else(|| apps.get(&format!("{lower}.exe")).cloned())
        .or_else(|| {
            if is_valid_exe_file(mapped) {
                Some(mapped.to_string())
            } else {
                None
            }
        })
        .or_else(|| search_path_for_exe(mapped))
        .filter(|p| is_valid_exe_file(p))
        .ok_or_else(|| {
            PlatformError::NotFound("Application not found; use its full .exe path".to_string())
        })?;

    let exe_name = Path::new(&executable)
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    let is_browser = exe_name == "chrome.exe" || exe_name == "msedge.exe";

    let mut extra_args: Vec<String> = Vec::new();
    if is_browser {
        if let Some(profile) = windows_browser_profile(&exe_name) {
            extra_args.push(format!("--profile-directory={profile}"));
        }
    }
    if let Some(ref url) = options.url {
        if !is_browser || !is_valid_http_url(url) {
            return Err(PlatformError::Other(
                "Only chrome or edge can open a web address, and it must be http(s)".to_string(),
            ));
        }
        extra_args.push(url.clone());
    }
    if let Some(ref file) = options.file {
        let target = Path::new(file);
        if !target.is_absolute() || !target.exists() {
            return Err(PlatformError::NotFound(
                "File not found; give its full path".to_string(),
            ));
        }
        let target = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
        if target.is_dir() && exe_name != "explorer.exe" {
            return Err(PlatformError::PermissionDenied(
                "Only Explorer opens folders".to_string(),
            ));
        }
        if target.is_file() && !is_allowed_document_ext(&target) {
            return Err(PlatformError::PermissionDenied(
                "Only documents and images can be opened this way".to_string(),
            ));
        }
        let s = target.to_string_lossy().into_owned();
        let cleaned = s.strip_prefix(r"\\?\").unwrap_or(&s).to_string();
        extra_args.push(cleaned);
    }

    spawn_detached_exe(&executable, &extra_args)
}

fn spawn_detached_exe(executable: &str, args: &[String]) -> Result<u32, PlatformError> {
    let app_w = to_wide(executable);
    let mut cmdline = format!("\"{executable}\"");
    for arg in args {
        cmdline.push(' ');
        cmdline.push_str(&quote_win_arg(arg));
    }
    let mut cmd_w = to_wide(&cmdline);
    let si = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();

    unsafe {
        let attempt = CreateProcessW(
            PCWSTR(app_w.as_ptr()),
            Some(PWSTR(cmd_w.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_BREAKAWAY_FROM_JOB,
            None,
            PCWSTR::null(),
            &si,
            &mut pi,
        );

        if let Err(err) = attempt {
            if err.code() == ERROR_ACCESS_DENIED.to_hresult() {
                let mut cmd_retry_w = to_wide(&cmdline);
                CreateProcessW(
                    PCWSTR(app_w.as_ptr()),
                    Some(PWSTR(cmd_retry_w.as_mut_ptr())),
                    None,
                    None,
                    false,
                    PROCESS_CREATION_FLAGS(0),
                    None,
                    PCWSTR::null(),
                    &si,
                    &mut pi,
                )
                .map_err(|retry_err| {
                    PlatformError::Other(format!("CreateProcessW failed: {retry_err}"))
                })?;
            } else {
                return Err(PlatformError::Other(format!(
                    "CreateProcessW failed: {err}"
                )));
            }
        }

        let pid = pi.dwProcessId;
        if !pi.hProcess.is_invalid() {
            let _ = CloseHandle(pi.hProcess);
        }
        if !pi.hThread.is_invalid() {
            let _ = CloseHandle(pi.hThread);
        }
        Ok(pid)
    }
}

// ----------------------------------------------------------------------------
// Window Enumeration & Validation
// ----------------------------------------------------------------------------

fn is_window_cloaked(hwnd: HWND) -> bool {
    let mut cloaked: u32 = 0;
    let hr = unsafe {
        DwmGetWindowAttribute(
            hwnd.0,
            DWMWA_CLOAKED,
            (&raw mut cloaked).cast(),
            std::mem::size_of::<u32>() as u32,
        )
    };
    hr >= 0 && cloaked != 0
}

fn get_window_title(hwnd: HWND) -> String {
    let mut buf = vec![0u16; 512];
    let len = unsafe { GetWindowTextW(hwnd, &mut buf) };
    if len <= 0 {
        return String::new();
    }
    String::from_utf16_lossy(&buf[..len as usize])
}

fn get_window_rect_bounds(hwnd: HWND) -> Result<[i32; 4], PlatformError> {
    let mut rect = RECT::default();
    unsafe {
        GetWindowRect(hwnd, &mut rect)
            .map_err(|err| PlatformError::Other(format!("GetWindowRect failed: {err}")))?;
    }
    Ok([rect.left, rect.top, rect.right, rect.bottom])
}

fn is_protected_title(title: &str) -> bool {
    let lower = title.to_ascii_lowercase();
    lower.starts_with("orqis")
        || lower.contains("user account control")
        || lower.contains("windows security")
}

struct EnumWindowsCtx<'a> {
    protected: &'a HashSet<u32>,
    windows: Vec<WindowSummary>,
}

unsafe extern "system" fn enum_windows_proc(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let ctx = &mut *(lparam.0 as *mut EnumWindowsCtx<'_>);
    if ctx.windows.len() >= MAX_WINDOWS {
        return BOOL(0);
    }
    if !IsWindowVisible(hwnd).as_bool() || is_window_cloaked(hwnd) {
        return BOOL(1);
    }
    let title = get_window_title(hwnd);
    if title.is_empty() {
        return BOOL(1);
    }
    let mut pid: u32 = 0;
    if GetWindowThreadProcessId(hwnd, Some(&mut pid)) == 0 || pid == 0 {
        return BOOL(1);
    }
    if ctx.protected.contains(&pid) {
        return BOOL(1);
    }

    ctx.windows.push(WindowSummary {
        window_id: (hwnd.0 as usize).to_string(),
        title: truncate_chars(&title, 180),
        pid,
    });
    BOOL(1)
}

fn handle_list_windows(
    protected_pids: &Arc<Mutex<HashSet<u32>>>,
) -> Result<Vec<WindowSummary>, PlatformError> {
    let protected = protected_pids
        .lock()
        .map_err(|_| PlatformError::Other("protected_pids mutex poisoned".to_string()))?
        .clone();
    let mut ctx = EnumWindowsCtx {
        protected: &protected,
        windows: Vec::new(),
    };
    unsafe {
        // Stopping at MAX_WINDOWS via callback returning FALSE can yield an EnumWindows error.
        let _ = EnumWindows(Some(enum_windows_proc), LPARAM((&raw mut ctx) as isize));
    }
    Ok(ctx.windows)
}

fn resolve_target_window(
    window_id: &str,
    focus_restore: bool,
    protected_pids: &Arc<Mutex<HashSet<u32>>>,
) -> Result<(HWND, String), PlatformError> {
    let raw_hwnd = window_id
        .trim()
        .parse::<usize>()
        .map_err(|_| PlatformError::NotFound("Invalid window_id".to_string()))?;
    if raw_hwnd == 0 {
        return Err(PlatformError::NotFound("Invalid window_id".to_string()));
    }
    let hwnd = HWND(raw_hwnd as *mut c_void);

    let mut pid: u32 = 0;
    let tid = unsafe { GetWindowThreadProcessId(hwnd, Some(&mut pid)) };
    if tid == 0 || pid == 0 {
        return Err(PlatformError::NotFound(
            "Target window no longer exists".to_string(),
        ));
    }

    let title = get_window_title(hwnd);
    let is_protected_pid = protected_pids
        .lock()
        .map(|g| g.contains(&pid))
        .unwrap_or(false);
    if is_protected_pid || is_protected_title(&title) {
        return Err(PlatformError::PermissionDenied(
            "This protected window needs your direct interaction".to_string(),
        ));
    }

    if query_process_filename(pid).is_none() {
        return Err(PlatformError::PermissionDenied(
            "Cannot inspect this application's process; interact with it yourself".to_string(),
        ));
    }

    unsafe {
        if focus_restore && IsIconic(hwnd).as_bool() {
            let _ = ShowWindow(hwnd, SW_RESTORE);
        }
        if !IsWindowVisible(hwnd).as_bool() || IsIconic(hwnd).as_bool() || is_window_cloaked(hwnd) {
            return Err(PlatformError::Other(
                "The target window must be visible and restored".to_string(),
            ));
        }
    }

    Ok((hwnd, get_window_title(hwnd)))
}

fn handle_focus_window(
    window_id: &str,
    protected_pids: &Arc<Mutex<HashSet<u32>>>,
) -> Result<String, PlatformError> {
    let (hwnd, _) = resolve_target_window(window_id, true, protected_pids)?;
    unsafe {
        let _ = SetForegroundWindow(hwnd);
    }
    Ok(get_window_title(hwnd))
}

// ----------------------------------------------------------------------------
// Screenshot Capture (PrintWindow + BitBlt fallback + PNG Base64)
// ----------------------------------------------------------------------------

struct ScreenDcGuard(HDC);

impl Drop for ScreenDcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = ReleaseDC(None, self.0);
            }
        }
    }
}

struct MemDcGuard(HDC);

impl Drop for MemDcGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteDC(self.0);
            }
        }
    }
}

struct BitmapGuard(HBITMAP);

impl Drop for BitmapGuard {
    fn drop(&mut self) {
        if !self.0.is_invalid() {
            unsafe {
                let _ = DeleteObject(HGDIOBJ(self.0 .0));
            }
        }
    }
}

fn capture_window_png(hwnd: HWND, bounds: [i32; 4]) -> Result<(String, u32, u32), PlatformError> {
    let src_w = bounds[2] - bounds[0];
    let src_h = bounds[3] - bounds[1];
    if src_w <= 0 || src_h <= 0 || src_w > 16384 || src_h > 16384 {
        return Err(PlatformError::Other(
            "Target window has invalid capture dimensions".to_string(),
        ));
    }

    let mut bgra = unsafe {
        let hdc_screen = GetDC(None);
        if hdc_screen.is_invalid() {
            return Err(PlatformError::Other("GetDC(None) failed".to_string()));
        }
        let _screen_guard = ScreenDcGuard(hdc_screen);

        let hdc_mem = CreateCompatibleDC(Some(hdc_screen));
        if hdc_mem.is_invalid() {
            return Err(PlatformError::Other(
                "CreateCompatibleDC failed".to_string(),
            ));
        }
        let _mem_guard = MemDcGuard(hdc_mem);

        let hbitmap = CreateCompatibleBitmap(hdc_screen, src_w, src_h);
        if hbitmap.is_invalid() {
            return Err(PlatformError::Other(
                "CreateCompatibleBitmap failed".to_string(),
            ));
        }
        let _bmp_guard = BitmapGuard(hbitmap);

        let old_obj = SelectObject(hdc_mem, HGDIOBJ(hbitmap.0));
        let printed = PrintWindow(hwnd.0, hdc_mem.0, PW_RENDERFULLCONTENT) != 0;
        if !printed {
            let blt_res = BitBlt(
                hdc_mem,
                0,
                0,
                src_w,
                src_h,
                Some(hdc_screen),
                bounds[0],
                bounds[1],
                SRCCOPY | CAPTUREBLT,
            );
            if let Err(err) = blt_res {
                let _ = SelectObject(hdc_mem, old_obj);
                return Err(PlatformError::Other(format!("BitBlt failed: {err}")));
            }
        }
        let _ = SelectObject(hdc_mem, old_obj);

        let mut bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: src_w,
                biHeight: -src_h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let mut pixels = vec![0u8; (src_w as usize) * (src_h as usize) * 4];
        let lines = GetDIBits(
            hdc_screen,
            hbitmap,
            0,
            src_h as u32,
            Some(pixels.as_mut_ptr().cast()),
            &mut bmi,
            DIB_RGB_COLORS,
        );
        if lines == 0 {
            return Err(PlatformError::Other("GetDIBits failed".to_string()));
        }
        pixels
    };

    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
        px[3] = 255;
    }

    let src_wu = src_w as u32;
    let src_hu = src_h as u32;
    let (rgba, out_w, out_h) = if src_wu > MAX_SCREENSHOT_DIM || src_hu > MAX_SCREENSHOT_DIM {
        let scale = f64::from(MAX_SCREENSHOT_DIM) / f64::from(src_wu.max(src_hu));
        let dst_w = ((f64::from(src_wu) * scale).round() as u32).max(1);
        let dst_h = ((f64::from(src_hu) * scale).round() as u32).max(1);
        (
            resize_rgba_bilinear(&bgra, src_wu, src_hu, dst_w, dst_h),
            dst_w,
            dst_h,
        )
    } else {
        (bgra, src_wu, src_hu)
    };

    let mut png_bytes = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut png_bytes, out_w, out_h);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        encoder.set_compression(png::Compression::Fast);
        let mut writer = encoder
            .write_header()
            .map_err(|e| PlatformError::Other(format!("PNG header error: {e}")))?;
        writer
            .write_image_data(&rgba)
            .map_err(|e| PlatformError::Other(format!("PNG encode error: {e}")))?;
    }

    let b64 = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
    Ok((b64, out_w, out_h))
}

fn resize_rgba_bilinear(src: &[u8], src_w: u32, src_h: u32, dst_w: u32, dst_h: u32) -> Vec<u8> {
    let mut dst = vec![0u8; (dst_w as usize) * (dst_h as usize) * 4];
    let x_ratio = f64::from(src_w) / f64::from(dst_w);
    let y_ratio = f64::from(src_h) / f64::from(dst_h);

    for dy in 0..dst_h {
        let sy = (f64::from(dy) + 0.5) * y_ratio - 0.5;
        let sy_clamped = sy.clamp(0.0, f64::from(src_h - 1));
        let y0 = sy_clamped.floor() as u32;
        let y1 = (y0 + 1).min(src_h - 1);
        let wy = sy_clamped - f64::from(y0);

        for dx in 0..dst_w {
            let sx = (f64::from(dx) + 0.5) * x_ratio - 0.5;
            let sx_clamped = sx.clamp(0.0, f64::from(src_w - 1));
            let x0 = sx_clamped.floor() as u32;
            let x1 = (x0 + 1).min(src_w - 1);
            let wx = sx_clamped - f64::from(x0);

            let i00 = ((y0 * src_w + x0) as usize) * 4;
            let i10 = ((y0 * src_w + x1) as usize) * 4;
            let i01 = ((y1 * src_w + x0) as usize) * 4;
            let i11 = ((y1 * src_w + x1) as usize) * 4;
            let out_idx = ((dy * dst_w + dx) as usize) * 4;

            for c in 0..4 {
                let top = f64::from(src[i00 + c]) * (1.0 - wx) + f64::from(src[i10 + c]) * wx;
                let bot = f64::from(src[i01 + c]) * (1.0 - wx) + f64::from(src[i11 + c]) * wx;
                let val = top * (1.0 - wy) + bot * wy;
                dst[out_idx + c] = val.round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    dst
}

// ----------------------------------------------------------------------------
// UI Automation Tree & Actions
// ----------------------------------------------------------------------------

fn ensure_automation(state: &mut DesktopWorkerState) -> Result<IUIAutomation, PlatformError> {
    if let Some(existing) = state.automation.as_ref() {
        return Ok(existing.clone());
    }
    let uia: IUIAutomation = unsafe {
        CoCreateInstance(&CUIAutomation, None::<&windows::core::IUnknown>, CLSCTX_ALL).map_err(
            |err| PlatformError::Other(format!("CoCreateInstance(CUIAutomation) failed: {err}")),
        )?
    };
    state.automation = Some(uia.clone());
    Ok(uia)
}

fn control_type_name(id: i32) -> &'static str {
    match id {
        50000 => "Button",
        50001 => "Calendar",
        50002 => "CheckBox",
        50003 => "ComboBox",
        50004 => "Edit",
        50005 => "Hyperlink",
        50006 => "Image",
        50007 => "ListItem",
        50008 => "List",
        50009 => "Menu",
        50010 => "MenuBar",
        50011 => "MenuItem",
        50012 => "ProgressBar",
        50013 => "RadioButton",
        50014 => "ScrollBar",
        50015 => "Slider",
        50016 => "Spinner",
        50017 => "StatusBar",
        50018 => "Tab",
        50019 => "TabItem",
        50020 => "Text",
        50021 => "ToolBar",
        50022 => "ToolTip",
        50023 => "Tree",
        50024 => "TreeItem",
        50025 => "Custom",
        50026 => "Group",
        50027 => "Thumb",
        50028 => "DataGrid",
        50029 => "DataItem",
        50030 => "Document",
        50031 => "SplitButton",
        50032 => "Window",
        50033 => "Pane",
        50034 => "Header",
        50035 => "HeaderItem",
        50036 => "Table",
        50037 => "TitleBar",
        50038 => "Separator",
        50039 => "SemanticZoom",
        50040 => "AppBar",
        _ => "Unknown",
    }
}

fn collect_controls(
    walker: &IUIAutomationTreeWalker,
    root: &IUIAutomationElement,
) -> (Vec<ControlInfo>, HashMap<String, IUIAutomationElement>) {
    let mut controls = Vec::new();
    let mut refs = HashMap::new();
    let mut stack: Vec<(IUIAutomationElement, usize)> = Vec::new();
    let mut visited = 0usize;

    unsafe {
        // Push root's children in reverse order onto DFS stack so traversal is pre-order.
        if let Ok(first_child) = walker.GetFirstChildElement(root) {
            let mut siblings = Vec::new();
            let mut cur = Some(first_child);
            while let Some(node) = cur {
                siblings.push(node.clone());
                if siblings.len() >= 512 {
                    break;
                }
                cur = walker.GetNextSiblingElement(&node).ok();
            }
            for node in siblings.into_iter().rev() {
                stack.push((node, 1));
            }
        }

        while let Some((elem, depth)) = stack.pop() {
            if controls.len() >= MAX_CONTROLS || visited >= MAX_UIA_VISITED {
                break;
            }
            visited += 1;

            let is_offscreen = elem
                .CurrentIsOffscreen()
                .map(|b| b.as_bool())
                .unwrap_or(false);
            let is_password = elem
                .CurrentIsPassword()
                .map(|b| b.as_bool())
                .unwrap_or(false);

            if !is_offscreen && !is_password {
                if let Ok(rect) = elem.CurrentBoundingRectangle() {
                    let name = elem
                        .CurrentName()
                        .map(|b| truncate_chars(&b.to_string(), 160))
                        .unwrap_or_default();
                    let role = elem
                        .CurrentControlType()
                        .map(|id| control_type_name(id.0).to_string())
                        .unwrap_or_else(|_| "Unknown".to_string());
                    let enabled = elem.CurrentIsEnabled().map(|b| b.as_bool()).unwrap_or(true);
                    let key = (refs.len() + 1).to_string();
                    refs.insert(key.clone(), elem.clone());
                    controls.push(ControlInfo {
                        element_id: key,
                        name,
                        role,
                        bounds: [rect.left, rect.top, rect.right, rect.bottom],
                        enabled,
                    });
                }
            }

            if depth < MAX_UIA_DEPTH && controls.len() < MAX_CONTROLS {
                if let Ok(first_child) = walker.GetFirstChildElement(&elem) {
                    let mut children = Vec::new();
                    let mut cur = Some(first_child);
                    while let Some(child) = cur {
                        children.push(child.clone());
                        if children.len() >= 512 {
                            break;
                        }
                        cur = walker.GetNextSiblingElement(&child).ok();
                    }
                    for child in children.into_iter().rev() {
                        stack.push((child, depth + 1));
                    }
                }
            }
        }
    }

    (controls, refs)
}

fn handle_inspect_window(
    state: &mut DesktopWorkerState,
    window_id: &str,
) -> Result<DesktopInspectResult, PlatformError> {
    let epoch = state.snapshot_epoch.load(Ordering::SeqCst);
    let (hwnd, title) = resolve_target_window(window_id, false, &state.protected_pids)?;
    let bounds = get_window_rect_bounds(hwnd)?;
    let automation = ensure_automation(state)?;

    let (controls, refs) = unsafe {
        let root = automation
            .ElementFromHandle(hwnd)
            .map_err(|err| PlatformError::Other(format!("ElementFromHandle failed: {err}")))?;
        let walker = automation
            .ControlViewWalker()
            .map_err(|err| PlatformError::Other(format!("ControlViewWalker failed: {err}")))?;
        collect_controls(&walker, &root)
    };

    let (image_png_base64, width, height) = capture_window_png(hwnd, bounds)?;

    state.snapshot_seq = state.snapshot_seq.wrapping_add(1);
    let ts_nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0);
    let snapshot_id = format!("{ts_nanos:016x}{:016x}", state.snapshot_seq);

    state.snapshots.clear();
    state.snapshots.insert(
        snapshot_id.clone(),
        SnapshotState {
            hwnd_raw: hwnd.0 as usize,
            bounds,
            title: title.clone(),
            width,
            height,
            controls: refs,
            created: Instant::now(),
            epoch,
        },
    );

    Ok(DesktopInspectResult {
        snapshot_id,
        title,
        controls,
        width,
        height,
        image_png_base64,
    })
}

fn verify_snapshot<'a>(
    state: &'a DesktopWorkerState,
    hwnd: HWND,
    title: &str,
    snapshot_id: &str,
) -> Result<&'a SnapshotState, PlatformError> {
    let current_epoch = state.snapshot_epoch.load(Ordering::SeqCst);
    let bounds = get_window_rect_bounds(hwnd)?;
    let Some(snap) = state.snapshots.get(snapshot_id) else {
        return Err(PlatformError::Other(
            "Window observation is stale; inspect the window again".to_string(),
        ));
    };
    if snap.epoch != current_epoch
        || snap.hwnd_raw != hwnd.0 as usize
        || snap.title != title
        || snap.bounds != bounds
        || snap.created.elapsed() > SNAPSHOT_TTL
    {
        return Err(PlatformError::Other(
            "Window observation is stale; inspect the window again".to_string(),
        ));
    }
    Ok(snap)
}

fn handle_validate_control(
    state: &mut DesktopWorkerState,
    window_id: &str,
    snapshot_id: &str,
    element_id: &str,
) -> Result<ValidatedControl, PlatformError> {
    let (hwnd, title) = resolve_target_window(window_id, false, &state.protected_pids)?;
    let snap = verify_snapshot(state, hwnd, &title, snapshot_id)?;
    let Some(elem) = snap.controls.get(element_id) else {
        return Err(PlatformError::NotFound(
            "Unknown control; inspect again".to_string(),
        ));
    };

    unsafe {
        let name = elem
            .CurrentName()
            .map(|b| truncate_chars(&b.to_string(), 160))
            .unwrap_or_default();
        let role = elem
            .CurrentControlType()
            .map(|id| control_type_name(id.0).to_string())
            .unwrap_or_else(|_| "Unknown".to_string());
        let password = elem
            .CurrentIsPassword()
            .map(|b| b.as_bool())
            .unwrap_or(false);
        Ok(ValidatedControl {
            name,
            role,
            password,
        })
    }
}

fn send_mouse_move_abs(x: i32, y: i32) -> INPUT {
    unsafe {
        let vx = GetSystemMetrics(SM_XVIRTUALSCREEN);
        let vy = GetSystemMetrics(SM_YVIRTUALSCREEN);
        let vw = GetSystemMetrics(SM_CXVIRTUALSCREEN).max(1);
        let vh = GetSystemMetrics(SM_CYVIRTUALSCREEN).max(1);
        let dx = (((f64::from(x - vx) + 0.5) * 65535.0) / f64::from(vw))
            .round()
            .clamp(0.0, 65535.0) as i32;
        let dy = (((f64::from(y - vy) + 0.5) * 65535.0) / f64::from(vh))
            .round()
            .clamp(0.0, 65535.0) as i32;
        INPUT {
            r#type: INPUT_MOUSE,
            Anonymous: INPUT_0 {
                mi: MOUSEINPUT {
                    dx,
                    dy,
                    mouseData: 0,
                    dwFlags: MOUSEEVENTF_MOVE | MOUSEEVENTF_ABSOLUTE | MOUSEEVENTF_VIRTUALDESK,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        }
    }
}

fn click_screen_point(hwnd: HWND, x: i32, y: i32) -> Result<(), PlatformError> {
    unsafe {
        let hit = WindowFromPoint(POINT { x, y });
        if GetAncestor(hit, GA_ROOT) != hwnd {
            return Err(PlatformError::Other(
                "Another window covers the target; move it away and inspect again".to_string(),
            ));
        }

        let inputs = [
            send_mouse_move_abs(x, y),
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_LEFTDOWN,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            },
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_LEFTUP,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            },
        ];
        let sent = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        if sent != inputs.len() as u32 {
            return Err(PlatformError::Other(
                "SendInput mouse click failed".to_string(),
            ));
        }
    }
    Ok(())
}

fn send_hotkey_sequence(vks: &[VIRTUAL_KEY]) -> Result<(), PlatformError> {
    let mut inputs = Vec::with_capacity(vks.len() * 2);
    for &vk in vks {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: KEYBD_EVENT_FLAGS(0),
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    for &vk in vks.iter().rev() {
        inputs.push(INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: vk,
                    wScan: 0,
                    dwFlags: KEYEVENTF_KEYUP,
                    time: 0,
                    dwExtraInfo: 0,
                },
            },
        });
    }
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent != inputs.len() as u32 {
        return Err(PlatformError::Other("SendInput hotkey failed".to_string()));
    }
    Ok(())
}

fn parse_win_hotkey(keys: &str) -> Result<Vec<VIRTUAL_KEY>, PlatformError> {
    let parts: Vec<String> = keys
        .split('+')
        .map(|p| p.trim().to_ascii_uppercase())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return Err(PlatformError::Other("Unsupported shortcut".to_string()));
    }
    let (mods, key_slice) = parts.split_at(parts.len() - 1);
    let key = &key_slice[0];
    let mut seen = HashSet::new();
    let mut seq = Vec::new();
    for m in mods {
        if !seen.insert(m.as_str()) {
            return Err(PlatformError::Other("Unsupported shortcut".to_string()));
        }
        match m.as_str() {
            "CTRL" => seq.push(VIRTUAL_KEY(0x11)),
            "ALT" => seq.push(VIRTUAL_KEY(0x12)),
            "SHIFT" => seq.push(VIRTUAL_KEY(0x10)),
            _ => return Err(PlatformError::Other("Unsupported shortcut".to_string())),
        }
    }
    let combo = if mods.is_empty() {
        key.clone()
    } else {
        format!("{}+{}", mods.join("+"), key)
    };
    if matches!(
        combo.as_str(),
        "CTRL+ALT+DELETE" | "CTRL+SHIFT+ESC" | "ALT+TAB" | "ALT+SHIFT+TAB" | "CTRL+ESC" | "ALT+ESC"
    ) {
        return Err(PlatformError::Other("Unsupported shortcut".to_string()));
    }
    let main_vk = match key.as_str() {
        "ENTER" | "RETURN" => VIRTUAL_KEY(0x0D),
        "TAB" => VIRTUAL_KEY(0x09),
        "ESC" | "ESCAPE" => VIRTUAL_KEY(0x1B),
        "SPACE" => VIRTUAL_KEY(0x20),
        "BACKSPACE" => VIRTUAL_KEY(0x08),
        "DELETE" | "DEL" => VIRTUAL_KEY(0x2E),
        "HOME" => VIRTUAL_KEY(0x24),
        "END" => VIRTUAL_KEY(0x23),
        "PGUP" | "PAGEUP" => VIRTUAL_KEY(0x21),
        "PGDN" | "PAGEDOWN" => VIRTUAL_KEY(0x22),
        "INSERT" | "INS" => VIRTUAL_KEY(0x2D),
        "LEFT" => VIRTUAL_KEY(0x25),
        "UP" => VIRTUAL_KEY(0x26),
        "RIGHT" => VIRTUAL_KEY(0x27),
        "DOWN" => VIRTUAL_KEY(0x28),
        k if k.starts_with('F')
            && k.len() <= 3
            && k[1..].parse::<u16>().is_ok_and(|n| (1..=12).contains(&n)) =>
        {
            let n = k[1..].parse::<u16>().unwrap_or(1);
            VIRTUAL_KEY(0x6F + n)
        }
        k if k.len() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric()) => {
            VIRTUAL_KEY(k.as_bytes()[0] as u16)
        }
        _ => return Err(PlatformError::Other("Unsupported shortcut".to_string())),
    };
    seq.push(main_vk);
    Ok(seq)
}

fn send_unicode_text(text: &str) -> Result<(), PlatformError> {
    let mut inputs: Vec<INPUT> = Vec::new();
    for ch in text.chars() {
        if ch == '\r' {
            continue;
        }
        if ch == '\n' {
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_RETURN,
                        wScan: 0,
                        dwFlags: KEYBD_EVENT_FLAGS(0),
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_RETURN,
                        wScan: 0,
                        dwFlags: KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
        } else if ch == '\t' {
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_TAB,
                        wScan: 0,
                        dwFlags: KEYBD_EVENT_FLAGS(0),
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
            inputs.push(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wVk: VK_TAB,
                        wScan: 0,
                        dwFlags: KEYEVENTF_KEYUP,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            });
        } else {
            let mut buf = [0u16; 2];
            for &mut unit in ch.encode_utf16(&mut buf) {
                inputs.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(0),
                            wScan: unit,
                            dwFlags: KEYEVENTF_UNICODE,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                });
                inputs.push(INPUT {
                    r#type: INPUT_KEYBOARD,
                    Anonymous: INPUT_0 {
                        ki: KEYBDINPUT {
                            wVk: VIRTUAL_KEY(0),
                            wScan: unit,
                            dwFlags: KEYEVENTF_UNICODE | KEYEVENTF_KEYUP,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                });
            }
        }
    }
    if inputs.is_empty() {
        return Ok(());
    }
    let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
    if sent != inputs.len() as u32 {
        return Err(PlatformError::Other(
            "SendInput type_text failed".to_string(),
        ));
    }
    Ok(())
}

fn right_click_screen_point(hwnd: HWND, x: i32, y: i32) -> Result<(), PlatformError> {
    unsafe {
        let hit = WindowFromPoint(POINT { x, y });
        if GetAncestor(hit, GA_ROOT) != hwnd {
            return Err(PlatformError::Other(
                "Another window covers the target; move it away and inspect again".to_string(),
            ));
        }
        let inputs = [
            send_mouse_move_abs(x, y),
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_RIGHTDOWN,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            },
            INPUT {
                r#type: INPUT_MOUSE,
                Anonymous: INPUT_0 {
                    mi: MOUSEINPUT {
                        dx: 0,
                        dy: 0,
                        mouseData: 0,
                        dwFlags: MOUSEEVENTF_RIGHTUP,
                        time: 0,
                        dwExtraInfo: 0,
                    },
                },
            },
        ];
        let sent = SendInput(&inputs, std::mem::size_of::<INPUT>() as i32);
        if sent != inputs.len() as u32 {
            return Err(PlatformError::Other(
                "SendInput right click failed".to_string(),
            ));
        }
    }
    Ok(())
}

fn resolve_target_point_win(
    hwnd: HWND,
    snap: &SnapshotState,
    element_id: Option<&str>,
    x: Option<i32>,
    y: Option<i32>,
) -> Result<(i32, i32), PlatformError> {
    let point = if let Some(eid) = element_id {
        let elem = snap.controls.get(eid).ok_or_else(|| {
            PlatformError::NotFound("Unknown control; inspect the window again".to_string())
        })?;
        let r = unsafe { elem.CurrentBoundingRectangle() }.map_err(|_| {
            PlatformError::Other("Control has no clickable bounding rectangle".to_string())
        })?;
        ((r.left + r.right) / 2, (r.top + r.bottom) / 2)
    } else if let (Some(px), Some(py)) = (x, y) {
        if px < 0 || py < 0 || (px as u32) >= snap.width || (py as u32) >= snap.height {
            return Err(PlatformError::Other(
                "Coordinates are outside the screenshot".to_string(),
            ));
        }
        let [l, t, r, b] = snap.bounds;
        let sx = l + ((f64::from(px) * f64::from(r - l)) / f64::from(snap.width)).round() as i32;
        let sy = t + ((f64::from(py) * f64::from(b - t)) / f64::from(snap.height)).round() as i32;
        (sx, sy)
    } else {
        return Err(PlatformError::Other(
            "Give an element_id or screenshot coordinates".to_string(),
        ));
    };
    unsafe {
        let hit = WindowFromPoint(POINT {
            x: point.0,
            y: point.1,
        });
        if GetAncestor(hit, GA_ROOT) != hwnd {
            return Err(PlatformError::Other(
                "Another window covers the target; move it away and inspect again".to_string(),
            ));
        }
    }
    Ok(point)
}

fn handle_perform_action(
    state: &mut DesktopWorkerState,
    window_id: &str,
    action: DesktopAction,
) -> Result<String, PlatformError> {
    let (hwnd, title) = resolve_target_window(window_id, false, &state.protected_pids)?;
    let snapshot_id = action.snapshot_id();
    let snap = verify_snapshot(state, hwnd, &title, snapshot_id)?;

    if let DesktopAction::ReadText { element_id, .. } = &action {
        let elem = snap
            .controls
            .get(element_id)
            .ok_or_else(|| {
                PlatformError::NotFound("Unknown control; inspect the window again".to_string())
            })?
            .clone();
        unsafe {
            if elem
                .CurrentIsPassword()
                .map(|b| b.as_bool())
                .unwrap_or(false)
            {
                return Err(PlatformError::PermissionDenied(
                    "Password fields are never read".to_string(),
                ));
            }
            if let Ok(unk) = elem.GetCurrentPattern(UIA_ValuePatternId) {
                if let Ok(vp) = unk.cast::<IUIAutomationValuePattern>() {
                    if let Ok(v) = vp.CurrentValue() {
                        let s = v.to_string();
                        if !s.is_empty() {
                            return Ok(truncate_chars(&s, 4000));
                        }
                    }
                }
            }
            if let Ok(unk) = elem.GetCurrentPattern(UIA_TextPatternId) {
                if let Ok(tp) = unk.cast::<IUIAutomationTextPattern>() {
                    if let Ok(range) = tp.DocumentRange() {
                        if let Ok(v) = range.GetText(-1) {
                            let s = v.to_string();
                            if !s.is_empty() {
                                return Ok(truncate_chars(&s, 4000));
                            }
                        }
                    }
                }
            }
            let name = elem
                .CurrentName()
                .map(|b| b.to_string())
                .unwrap_or_default();
            // Read-only: keep snapshot valid and return extracted text.
            return Ok(truncate_chars(&name, 4000));
        }
    }

    unsafe {
        let _ = SetForegroundWindow(hwnd);
        if GetForegroundWindow() != hwnd {
            return Err(PlatformError::Other(
                "Could not focus the target window; no input was sent".to_string(),
            ));
        }
    }

    match &action {
        DesktopAction::Click { element_id, .. } => {
            let elem = snap
                .controls
                .get(element_id)
                .ok_or_else(|| {
                    PlatformError::NotFound("Unknown control; inspect the window again".to_string())
                })?
                .clone();

            let rect = unsafe { elem.CurrentBoundingRectangle() }.ok();
            let clicked = if let Some(r) = rect.filter(|r| r.right > r.left && r.bottom > r.top) {
                let cx = (r.left + r.right) / 2;
                let cy = (r.top + r.bottom) / 2;
                click_screen_point(hwnd, cx, cy)
            } else {
                Err(PlatformError::Other(
                    "Control has no clickable bounding rectangle".to_string(),
                ))
            };

            if let Err(err) = clicked {
                if err.to_string().contains("covers the target") {
                    return Err(err);
                }
                let invoked = unsafe {
                    elem.GetCurrentPattern(UIA_InvokePatternId)
                        .ok()
                        .and_then(|unk| unk.cast::<IUIAutomationInvokePattern>().ok())
                        .map(|invoke| invoke.Invoke())
                };
                match invoked {
                    Some(Ok(())) => {}
                    Some(Err(invoke_err)) => {
                        return Err(PlatformError::Other(format!(
                            "InvokePattern failed: {invoke_err}"
                        )));
                    }
                    None => return Err(err),
                }
            }
        }
        DesktopAction::Invoke { element_id, .. } => {
            let elem = snap
                .controls
                .get(element_id)
                .ok_or_else(|| {
                    PlatformError::NotFound("Unknown control; inspect the window again".to_string())
                })?
                .clone();
            let invoke_res = unsafe {
                elem.GetCurrentPattern(UIA_InvokePatternId)
                    .ok()
                    .and_then(|unk| unk.cast::<IUIAutomationInvokePattern>().ok())
                    .map(|invoke| invoke.Invoke())
            };
            match invoke_res {
                Some(Ok(())) => {}
                _ => {
                    return Err(PlatformError::Other(
                        "This control cannot be invoked; use click".to_string(),
                    ));
                }
            }
        }
        DesktopAction::DoubleClick {
            element_id, x, y, ..
        } => {
            let (cx, cy) = resolve_target_point_win(hwnd, snap, element_id.as_deref(), *x, *y)?;
            click_screen_point(hwnd, cx, cy)?;
            std::thread::sleep(Duration::from_millis(40));
            click_screen_point(hwnd, cx, cy)?;
        }
        DesktopAction::RightClick {
            element_id, x, y, ..
        } => {
            let (cx, cy) = resolve_target_point_win(hwnd, snap, element_id.as_deref(), *x, *y)?;
            right_click_screen_point(hwnd, cx, cy)?;
        }
        DesktopAction::Select { element_id, .. } => {
            let elem = snap
                .controls
                .get(element_id)
                .ok_or_else(|| {
                    PlatformError::NotFound("Unknown control; inspect the window again".to_string())
                })?
                .clone();
            let selected = unsafe {
                if let Ok(unk) = elem.GetCurrentPattern(UIA_SelectionItemPatternId) {
                    if let Ok(pat) = unk.cast::<IUIAutomationSelectionItemPattern>() {
                        pat.Select().is_ok()
                    } else {
                        false
                    }
                } else if let Ok(unk) = elem.GetCurrentPattern(UIA_ExpandCollapsePatternId) {
                    if let Ok(pat) = unk.cast::<IUIAutomationExpandCollapsePattern>() {
                        pat.Expand().is_ok()
                    } else {
                        false
                    }
                } else {
                    false
                }
            };
            if !selected {
                let (cx, cy) = resolve_target_point_win(hwnd, snap, Some(element_id), None, None)?;
                click_screen_point(hwnd, cx, cy)?;
            }
        }
        DesktopAction::ReadText { .. } => unreachable!(),
        DesktopAction::Type {
            element_id, text, ..
        } => {
            let elem = snap
                .controls
                .get(element_id)
                .ok_or_else(|| {
                    PlatformError::NotFound("Unknown control; inspect the window again".to_string())
                })?
                .clone();
            unsafe {
                let is_password = elem
                    .CurrentIsPassword()
                    .map(|b| b.as_bool())
                    .unwrap_or(false);
                if is_password {
                    return Err(PlatformError::PermissionDenied(
                        "Enter passwords yourself".to_string(),
                    ));
                }
                let unk = elem.GetCurrentPattern(UIA_ValuePatternId).map_err(|_| {
                    PlatformError::Other(
                        "This control is not an editable field; use type_text".to_string(),
                    )
                })?;
                let value_pat: IUIAutomationValuePattern = unk.cast().map_err(|_| {
                    PlatformError::Other(
                        "This control is not an editable field; use type_text".to_string(),
                    )
                })?;
                if value_pat
                    .CurrentIsReadOnly()
                    .map(|b| b.as_bool())
                    .unwrap_or(false)
                {
                    return Err(PlatformError::PermissionDenied(
                        "This control is read-only".to_string(),
                    ));
                }
                let bstr = BSTR::from(text.as_str());
                value_pat
                    .SetValue(&bstr)
                    .map_err(|e| PlatformError::Other(format!("SetValue failed: {e}")))?;
            }
        }
        DesktopAction::TypeText {
            element_id, text, ..
        } => {
            if let Some(eid) = element_id.as_deref() {
                let elem = snap
                    .controls
                    .get(eid)
                    .ok_or_else(|| {
                        PlatformError::NotFound(
                            "Unknown control; inspect the window again".to_string(),
                        )
                    })?
                    .clone();
                unsafe {
                    if elem
                        .CurrentIsPassword()
                        .map(|b| b.as_bool())
                        .unwrap_or(false)
                    {
                        return Err(PlatformError::PermissionDenied(
                            "Enter passwords yourself".to_string(),
                        ));
                    }
                    let _ = elem.SetFocus();
                }
            }
            if let Some(ref uia) = state.automation {
                let focused_pw = unsafe {
                    uia.GetFocusedElement()
                        .ok()
                        .and_then(|e| e.CurrentIsPassword().ok())
                        .map(|b| b.as_bool())
                        .unwrap_or(false)
                };
                if focused_pw {
                    return Err(PlatformError::PermissionDenied(
                        "Enter passwords yourself".to_string(),
                    ));
                }
            }
            if unsafe { GetForegroundWindow() != hwnd } {
                return Err(PlatformError::Other(
                    "The target window lost focus; no input was sent".to_string(),
                ));
            }
            send_unicode_text(text)?;
        }
        DesktopAction::Drag {
            element_id,
            x,
            y,
            to_element_id,
            to_x,
            to_y,
            ..
        } => {
            let (sx, sy) = resolve_target_point_win(hwnd, snap, element_id.as_deref(), *x, *y)?;
            let (ex, ey) =
                resolve_target_point_win(hwnd, snap, to_element_id.as_deref(), *to_x, *to_y)?;
            unsafe {
                let down = [
                    send_mouse_move_abs(sx, sy),
                    INPUT {
                        r#type: INPUT_MOUSE,
                        Anonymous: INPUT_0 {
                            mi: MOUSEINPUT {
                                dx: 0,
                                dy: 0,
                                mouseData: 0,
                                dwFlags: MOUSEEVENTF_LEFTDOWN,
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    },
                ];
                let _ = SendInput(&down, std::mem::size_of::<INPUT>() as i32);
                for step in 1..=10 {
                    std::thread::sleep(Duration::from_millis(30));
                    let ix = sx + (ex - sx) * step / 10;
                    let iy = sy + (ey - sy) * step / 10;
                    let mv = [send_mouse_move_abs(ix, iy)];
                    let _ = SendInput(&mv, std::mem::size_of::<INPUT>() as i32);
                }
                let up = [
                    send_mouse_move_abs(ex, ey),
                    INPUT {
                        r#type: INPUT_MOUSE,
                        Anonymous: INPUT_0 {
                            mi: MOUSEINPUT {
                                dx: 0,
                                dy: 0,
                                mouseData: 0,
                                dwFlags: MOUSEEVENTF_LEFTUP,
                                time: 0,
                                dwExtraInfo: 0,
                            },
                        },
                    },
                ];
                let _ = SendInput(&up, std::mem::size_of::<INPUT>() as i32);
            }
        }
        DesktopAction::ClickCoordinate { x, y, .. } => {
            let (sx, sy) = resolve_target_point_win(hwnd, snap, None, Some(*x), Some(*y))?;
            click_screen_point(hwnd, sx, sy)?;
        }
        DesktopAction::Hotkey { keys, .. } => {
            let seq = parse_win_hotkey(keys)?;
            send_hotkey_sequence(&seq)?;
        }
        DesktopAction::Scroll { amount, .. } => {
            let [l, t, r, b] = get_window_rect_bounds(hwnd)?;
            let cx = (l + r) / 2;
            let cy = (t + b) / 2;
            let clamped = (*amount).clamp(-10, 10);
            let wheel_delta = (clamped * WHEEL_DELTA as i32) as u32;
            let inputs = [
                send_mouse_move_abs(cx, cy),
                INPUT {
                    r#type: INPUT_MOUSE,
                    Anonymous: INPUT_0 {
                        mi: MOUSEINPUT {
                            dx: 0,
                            dy: 0,
                            mouseData: wheel_delta,
                            dwFlags: MOUSEEVENTF_WHEEL,
                            time: 0,
                            dwExtraInfo: 0,
                        },
                    },
                },
            ];
            let sent = unsafe { SendInput(&inputs, std::mem::size_of::<INPUT>() as i32) };
            if sent != inputs.len() as u32 {
                return Err(PlatformError::Other("SendInput scroll failed".to_string()));
            }
        }
    }

    state.snapshots.clear();
    Ok("Action completed; inspect again to verify the result".to_string())
}
