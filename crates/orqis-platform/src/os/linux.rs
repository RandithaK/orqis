use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::fs;
use std::io::{BufWriter, Cursor};
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use base64::Engine as _;
use nvml_wrapper::enum_wrappers::device::TemperatureSensor;
use nvml_wrapper::enums::device::UsedGpuMemory;
use nvml_wrapper::Nvml;
use png::{BitDepth, ColorType, Decoder, Encoder, Transformations};
use sysinfo::{Components, CpuRefreshKind, RefreshKind, System};
use tracing::{debug, info};

use crate::{
    browser_profile_from_local_state, is_allowed_document_ext, is_valid_http_url, ChildGuard,
    ControlInfo, DesktopAction, DesktopBackend, DesktopInspectResult, DesktopLaunchOptions,
    GpuBackend, GpuInfo, GpuProcess, GpuReading, InstalledApp, NullGpu, PlatformError,
    ValidatedControl, WindowSummary,
};

const GB: f64 = 1_073_741_824.0;
const MB: f64 = 1_048_576.0;
const SNAPSHOT_TTL: Duration = Duration::from_secs(300);
const MAX_WINDOWS: usize = 60;
const MAX_IMAGE_DIM: u32 = 1280;

static NEXT_SNAPSHOT_SEQ: AtomicU64 = AtomicU64::new(1);

// ---------------------------------------------------------------------------
// Child Process Guard & Parent-Death Signal
// ---------------------------------------------------------------------------

#[cfg(target_os = "linux")]
pub fn set_pdeathsig() {
    // SAFETY: prctl(PR_SET_PDEATHSIG, SIGKILL) configures the kernel to deliver
    // SIGKILL to this child process if its parent thread/process terminates.
    unsafe {
        libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL);
    }
}

pub struct LinuxChildGuard {
    _allow_breakaway: bool,
    pids: Mutex<Vec<u32>>,
}

impl LinuxChildGuard {
    pub fn new(allow_breakaway: bool) -> Self {
        Self {
            _allow_breakaway: allow_breakaway,
            pids: Mutex::new(Vec::new()),
        }
    }

    fn signal_pid_or_group(pid: u32, sig: libc::c_int, our_pgid: libc::pid_t) {
        let Ok(pid_t) = libc::pid_t::try_from(pid) else {
            return;
        };
        if pid_t <= 1 {
            return;
        }
        // SAFETY: getpgid and kill operate on validated pid_t values (> 1).
        // Only target the negative process-group ID when the child has its own
        // process group distinct from ours so we never signal the parent group.
        unsafe {
            let pgid = libc::getpgid(pid_t);
            if pgid > 1 && pgid != our_pgid {
                let _ = libc::kill(-pgid, sig);
            }
            let _ = libc::kill(pid_t, sig);
        }
    }
}

impl ChildGuard for LinuxChildGuard {
    fn assign(&self, pid: u32) -> Result<(), PlatformError> {
        if pid == 0 || libc::pid_t::try_from(pid).is_err() {
            return Err(PlatformError::Other(format!("Invalid child PID: {pid}")));
        }
        let mut guard = self.pids.lock().unwrap_or_else(|e| e.into_inner());
        if !guard.contains(&pid) {
            guard.push(pid);
        }
        Ok(())
    }

    fn close(&self) {
        let tracked = {
            let mut guard = self.pids.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *guard)
        };
        if tracked.is_empty() {
            return;
        }

        // SAFETY: getpgrp() has no preconditions and returns caller's pgid.
        let our_pgid = unsafe { libc::getpgrp() };

        for &pid in &tracked {
            Self::signal_pid_or_group(pid, libc::SIGTERM, our_pgid);
        }

        let deadline = Instant::now() + Duration::from_millis(200);
        loop {
            if !tracked.iter().any(|&pid| pid_exists(pid)) {
                return;
            }
            if Instant::now() >= deadline {
                break;
            }
            thread::sleep(Duration::from_millis(20));
        }

        for &pid in &tracked {
            if pid_exists(pid) {
                Self::signal_pid_or_group(pid, libc::SIGKILL, our_pgid);
            }
        }
    }
}

impl Drop for LinuxChildGuard {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn create_child_guard(allow_breakaway: bool) -> Box<dyn ChildGuard> {
    Box::new(LinuxChildGuard::new(allow_breakaway))
}

// ---------------------------------------------------------------------------
// GPU Backend (NVML with NullGpu fallback)
// ---------------------------------------------------------------------------

pub struct LinuxGpuBackend {
    nvml: Mutex<Option<Nvml>>,
    gpu_index: u32,
}

impl LinuxGpuBackend {
    fn try_init(gpu_index: u32) -> Option<Self> {
        let nvml = match Nvml::init() {
            Ok(n) => n,
            Err(first_err) => {
                match Nvml::builder()
                    .lib_path(OsStr::new("libnvidia-ml.so.1"))
                    .init()
                {
                    Ok(n) => n,
                    Err(second_err) => {
                        info!(
                            "NVIDIA GPU monitoring unavailable ({first_err}; fallback: {second_err})"
                        );
                        return None;
                    }
                }
            }
        };

        if let Err(err) = nvml.device_by_index(gpu_index) {
            info!("NVIDIA GPU index {gpu_index} unavailable: {err}");
            let _ = nvml.shutdown();
            return None;
        }

        Some(Self {
            nvml: Mutex::new(Some(nvml)),
            gpu_index,
        })
    }
}

impl GpuBackend for LinuxGpuBackend {
    fn info(&self) -> Option<GpuInfo> {
        let guard = self.nvml.lock().unwrap_or_else(|e| e.into_inner());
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
        let guard = self.nvml.lock().unwrap_or_else(|e| e.into_inner());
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

        let mut seen: BTreeMap<u32, GpuProcess> = BTreeMap::new();
        let compute = device.running_compute_processes().unwrap_or_default();
        let graphics = device.running_graphics_processes().unwrap_or_default();

        for proc_info in compute.into_iter().chain(graphics) {
            let vram_mb = match proc_info.used_gpu_memory {
                UsedGpuMemory::Used(bytes) if bytes > 0 && bytes < (1u64 << 62) => {
                    Some(bytes as f64 / MB)
                }
                UsedGpuMemory::Used(_) | UsedGpuMemory::Unavailable => None,
            };
            let name = proc_comm(proc_info.pid);
            seen.entry(proc_info.pid)
                .and_modify(|existing| {
                    if existing.vram_mb.is_none() {
                        existing.vram_mb = vram_mb;
                    }
                    if existing.name.is_none() {
                        existing.name = name.clone();
                    }
                })
                .or_insert(GpuProcess {
                    pid: proc_info.pid,
                    name,
                    vram_mb,
                });
        }

        GpuReading {
            util_percent,
            vram_used_gb,
            vram_total_gb,
            temp_c,
            power_w,
            processes: seen.into_values().collect(),
        }
    }

    fn close(&self) {
        let mut guard = self.nvml.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(nvml) = guard.take() {
            if let Err(err) = nvml.shutdown() {
                debug!("NVML shutdown reported error: {err}");
            }
        }
    }
}

impl Drop for LinuxGpuBackend {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn create_gpu_backend(gpu_index: u32) -> Box<dyn GpuBackend> {
    match LinuxGpuBackend::try_init(gpu_index) {
        Some(backend) => Box::new(backend),
        None => Box::new(NullGpu),
    }
}

// ---------------------------------------------------------------------------
// Desktop Backend (XDG .desktop apps + X11 CLI automation / clean Unsupported)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone)]
struct DesktopEntry {
    app: String,
    desktop_stem: String,
    exec_path: String,
    exec_args: Vec<String>,
}

#[derive(Debug, Clone)]
struct StoredSnapshot {
    window_id: String,
    title: String,
    bounds: [i32; 4],
    width: u32,
    height: u32,
    controls: HashMap<String, ControlInfo>,
    created: Instant,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
struct WindowRecord {
    window_id: String,
    numeric_id: u64,
    title: String,
    pid: u32,
    wm_class: String,
    minimized: bool,
    viewable: bool,
}

pub struct LinuxDesktopBackend {
    protected_pids: Mutex<HashSet<u32>>,
    snapshots: Mutex<HashMap<String, StoredSnapshot>>,
}

impl LinuxDesktopBackend {
    pub fn new() -> Self {
        Self {
            protected_pids: Mutex::new(HashSet::new()),
            snapshots: Mutex::new(HashMap::new()),
        }
    }

    fn ensure_x11_display() -> Result<(), PlatformError> {
        let display = std::env::var_os("DISPLAY");
        let wayland = std::env::var_os("WAYLAND_DISPLAY");
        let session = std::env::var_os("XDG_SESSION_TYPE");
        check_x11_display(display.as_deref(), wayland.as_deref(), session.as_deref())
    }

    fn scan_desktop_entries() -> Vec<DesktopEntry> {
        let mut dirs_to_scan: Vec<PathBuf> = vec![PathBuf::from("/usr/share/applications")];
        if let Some(home) = std::env::var_os("HOME") {
            dirs_to_scan.push(PathBuf::from(home).join(".local/share/applications"));
        }
        Self::scan_desktop_dirs(&dirs_to_scan)
    }

    fn scan_desktop_dirs(dirs: &[PathBuf]) -> Vec<DesktopEntry> {
        // Later directories (e.g. ~/.local/share/applications) override earlier ones
        // by desktop file stem, then deduplicate by lowercased Name=.
        let mut by_stem: BTreeMap<String, DesktopEntry> = BTreeMap::new();

        for dir in dirs {
            let Ok(read_dir) = fs::read_dir(dir) else {
                continue;
            };
            let mut paths: Vec<PathBuf> = read_dir
                .filter_map(Result::ok)
                .map(|e| e.path())
                .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("desktop"))
                .collect();
            paths.sort();

            for path in paths {
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or_default()
                    .to_string();
                if stem.is_empty() {
                    continue;
                }
                let Ok(content) = fs::read_to_string(&path) else {
                    continue;
                };
                if let Some(entry) = parse_desktop_file(&content, &stem) {
                    by_stem.insert(stem.to_lowercase(), entry);
                } else {
                    // If overridden with Hidden=true / NoDisplay=true, drop inherited entry.
                    by_stem.remove(&stem.to_lowercase());
                }
            }
        }

        let mut by_name: BTreeMap<String, DesktopEntry> = BTreeMap::new();
        for entry in by_stem.into_values() {
            by_name.insert(entry.app.to_lowercase(), entry);
        }
        by_name.into_values().collect()
    }

    fn resolve_window(
        &self,
        window_id: &str,
        focus_restore: bool,
    ) -> Result<WindowRecord, PlatformError> {
        Self::ensure_x11_display()?;
        let numeric_id = parse_window_id(window_id)?;
        let hex_id = format!("0x{numeric_id:08x}");

        let mut title = String::new();
        let mut pid = 0u32;

        if let Some(wmctrl_out) = run_cmd_capture("wmctrl", &["-lp"]) {
            for line in wmctrl_out.lines() {
                if let Some(parsed) = parse_wmctrl_line(line) {
                    if parsed.numeric_id == numeric_id {
                        title = parsed.title;
                        pid = parsed.pid;
                        break;
                    }
                }
            }
        }

        if pid == 0 {
            if let Some(out) = run_cmd_capture("xdotool", &["getwindowpid", &hex_id]) {
                pid = out.trim().parse::<u32>().unwrap_or(0);
            }
        }
        if pid == 0 {
            if let Some(out) = run_cmd_capture("xprop", &["-id", &hex_id, "_NET_WM_PID"]) {
                pid = parse_xprop_u32(&out).unwrap_or(0);
            }
        }

        if title.is_empty() {
            if let Some(out) = run_cmd_capture("xdotool", &["getwindowname", &hex_id]) {
                title = out.trim().to_string();
            } else if let Some(out) =
                run_cmd_capture("xprop", &["-id", &hex_id, "_NET_WM_NAME", "WM_NAME"])
            {
                title = parse_xprop_string(&out).unwrap_or_default();
            }
        }

        let wm_class = run_cmd_capture("xprop", &["-id", &hex_id, "WM_CLASS"]).unwrap_or_default();

        // If neither wmctrl, xdotool, nor xprop can inspect this window, fail cleanly.
        if title.is_empty() && pid == 0 && wm_class.is_empty() {
            if !has_any_x11_inspection_tool() {
                return Err(PlatformError::Unsupported(
                    "X11 window inspection requires 'wmctrl', 'xdotool', or 'xprop' on PATH"
                        .to_string(),
                ));
            }
            return Err(PlatformError::NotFound(format!(
                "Window {window_id} was not found"
            )));
        }

        let protected = self
            .protected_pids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        if (pid != 0 && protected.contains(&pid)) || is_protected_title(&title) {
            return Err(PlatformError::PermissionDenied(
                "This protected window needs your direct interaction".to_string(),
            ));
        }

        if pid == 0 {
            return Err(PlatformError::PermissionDenied(
                "Cannot inspect this application's process; interact with it yourself".to_string(),
            ));
        }

        // Browsers can be driven via desktop automation when the extension is not connected.
        let state_out =
            run_cmd_capture("xprop", &["-id", &hex_id, "_NET_WM_STATE"]).unwrap_or_default();
        let mut minimized = state_out.contains("_NET_WM_STATE_HIDDEN");
        let mut viewable = true;
        if let Some(info_out) = run_cmd_capture("xwininfo", &["-id", &hex_id]) {
            if info_out.contains("Map State: IsUnMapped")
                || info_out.contains("Map State: IsUnViewable")
            {
                viewable = false;
            }
        }

        if focus_restore && (minimized || !viewable) {
            let _ = activate_x11_window(&hex_id);
            thread::sleep(Duration::from_millis(80));
            let state_after =
                run_cmd_capture("xprop", &["-id", &hex_id, "_NET_WM_STATE"]).unwrap_or_default();
            minimized = state_after.contains("_NET_WM_STATE_HIDDEN");
            if let Some(info_after) = run_cmd_capture("xwininfo", &["-id", &hex_id]) {
                viewable = !(info_after.contains("Map State: IsUnMapped")
                    || info_after.contains("Map State: IsUnViewable"));
            }
        }

        if !focus_restore && (minimized || !viewable) {
            return Err(PlatformError::Other(
                "The target window must be visible and restored".to_string(),
            ));
        }

        Ok(WindowRecord {
            window_id: hex_id,
            numeric_id,
            title,
            pid,
            wm_class,
            minimized,
            viewable,
        })
    }

    fn window_bounds(window_id: &str) -> Result<[i32; 4], PlatformError> {
        if let Some(geom) = run_cmd_capture("xdotool", &["getwindowgeometry", "--shell", window_id])
        {
            if let Some(bounds) = parse_xdotool_geometry(&geom) {
                return Ok(bounds);
            }
        }
        if let Some(info) = run_cmd_capture("xwininfo", &["-id", window_id]) {
            if let Some(bounds) = parse_xwininfo_geometry(&info) {
                return Ok(bounds);
            }
        }
        Err(PlatformError::Unsupported(
            "Reading X11 window geometry requires 'xdotool' or 'xwininfo' on PATH".to_string(),
        ))
    }

    fn capture_window_png(window_id: &str) -> Result<(Vec<u8>, u32, u32), PlatformError> {
        if which_exe("import").is_some() {
            let output = Command::new("import")
                .args(["-window", window_id, "png:-"])
                .stdin(Stdio::null())
                .output()?;
            if output.status.success() && !output.stdout.is_empty() {
                return normalize_png_thumbnail(&output.stdout);
            }
        }

        if which_exe("xwd").is_some() {
            let output = Command::new("xwd")
                .args(["-id", window_id, "-silent"])
                .stdin(Stdio::null())
                .output()?;
            if output.status.success() && !output.stdout.is_empty() {
                let png_bytes = xwd_to_png(&output.stdout)?;
                return normalize_png_thumbnail(&png_bytes);
            }
        }

        if is_wayland_session() {
            return Err(PlatformError::Unsupported(
                "Window screenshot capture is unsupported under Wayland restrictions (requires an X11 session with 'import' or 'xwd')"
                    .to_string(),
            ));
        }

        Err(PlatformError::Unsupported(
            "X11 window screenshot capture requires ImageMagick 'import' or 'xwd' on PATH"
                .to_string(),
        ))
    }

    fn validate_snapshot(
        &self,
        window_id: &str,
        snapshot_id: &str,
        current_title: &str,
        current_bounds: [i32; 4],
    ) -> Result<StoredSnapshot, PlatformError> {
        let guard = self.snapshots.lock().unwrap_or_else(|e| e.into_inner());
        let Some(snapshot) = guard.get(snapshot_id) else {
            return Err(PlatformError::Other(
                "Window observation is stale; inspect the window again".to_string(),
            ));
        };
        if snapshot.window_id != window_id
            || snapshot.title != current_title
            || snapshot.bounds != current_bounds
            || snapshot.created.elapsed() > SNAPSHOT_TTL
        {
            return Err(PlatformError::Other(
                "Window observation is stale; inspect the window again".to_string(),
            ));
        }
        Ok(snapshot.clone())
    }
}

impl Default for LinuxDesktopBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl DesktopBackend for LinuxDesktopBackend {
    fn set_protected_pids(&self, pids: Vec<u32>) {
        let mut guard = self
            .protected_pids
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        guard.clear();
        for pid in pids {
            if pid != 0 {
                guard.insert(pid);
            }
        }
    }

    fn list_apps(&self) -> Result<Vec<InstalledApp>, PlatformError> {
        let entries = Self::scan_desktop_entries();
        Ok(entries
            .into_iter()
            .map(|e| InstalledApp {
                app: e.app,
                path: e.exec_path,
            })
            .collect())
    }

    fn launch_app(&self, app: &str) -> Result<u32, PlatformError> {
        self.launch_app_with_options(app, DesktopLaunchOptions::default())
    }

    fn launch_app_with_options(
        &self,
        app: &str,
        options: DesktopLaunchOptions,
    ) -> Result<u32, PlatformError> {
        let trimmed = app.trim();
        if !is_valid_app_query(trimmed) {
            return Err(PlatformError::Other(
                "Supply one application name or executable path, without arguments".to_string(),
            ));
        }
        if options.file.is_some() && options.url.is_some() {
            return Err(PlatformError::Other(
                "Open either a file or a url, not both".to_string(),
            ));
        }

        let entries = Self::scan_desktop_entries();
        let lower = trimmed.to_lowercase();

        let (exe, mut args): (String, Vec<String>) = if let Some(found) = entries.iter().find(|e| {
            e.app.eq_ignore_ascii_case(trimmed)
                || e.desktop_stem.eq_ignore_ascii_case(trimmed)
                || Path::new(&e.exec_path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .map(|n| n.eq_ignore_ascii_case(trimmed))
                    .unwrap_or(false)
        }) {
            (found.exec_path.clone(), found.exec_args.clone())
        } else if let Some(alias_resolved) = resolve_linux_alias(&lower) {
            (alias_resolved, Vec::new())
        } else if trimmed.contains('/') {
            let p = Path::new(trimmed);
            if is_executable_file(p) {
                (trimmed.to_string(), Vec::new())
            } else {
                return Err(PlatformError::NotFound(format!(
                    "Application not found: {trimmed}"
                )));
            }
        } else if let Some(on_path) = which_exe(trimmed) {
            (on_path.to_string_lossy().into_owned(), Vec::new())
        } else {
            return Err(PlatformError::NotFound(format!(
                "Application not found: {trimmed}"
            )));
        };

        let exe_name = Path::new(&exe)
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_browser = exe_name.contains("chrome")
            || exe_name.contains("chromium")
            || exe_name.contains("edge");
        if is_browser {
            if let Some(profile) = linux_browser_profile(&exe_name) {
                args.push(format!("--profile-directory={profile}"));
            }
        }
        if let Some(ref url) = options.url {
            if !is_browser || !is_valid_http_url(url) {
                return Err(PlatformError::Other(
                    "Only chrome or edge can open a web address, and it must be http(s)"
                        .to_string(),
                ));
            }
            args.push(url.clone());
        }
        if let Some(ref file) = options.file {
            let target = Path::new(file);
            if !target.is_absolute() || !target.exists() {
                return Err(PlatformError::NotFound(
                    "File not found; give its full path".to_string(),
                ));
            }
            let target = fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
            if target.is_file() && !is_allowed_document_ext(&target) {
                return Err(PlatformError::PermissionDenied(
                    "Only documents and images can be opened this way".to_string(),
                ));
            }
            args.push(target.to_string_lossy().into_owned());
        }

        let mut cmd = Command::new(&exe);
        if !args.is_empty() {
            cmd.args(&args);
        }
        cmd.stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());

        // SAFETY: setsid() detaches the launched desktop application into its own
        // session and process group so it outlives the engine cleanly.
        unsafe {
            cmd.pre_exec(|| {
                if libc::setsid() == -1 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }

        let child = cmd.spawn().map_err(PlatformError::Io)?;
        Ok(child.id())
    }

    fn list_windows(&self) -> Result<Vec<WindowSummary>, PlatformError> {
        Self::ensure_x11_display()?;
        let protected = self
            .protected_pids
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();

        if let Some(out) = run_cmd_capture("wmctrl", &["-lp"]) {
            let mut windows = Vec::new();
            for line in out.lines() {
                let Some(parsed) = parse_wmctrl_line(line) else {
                    continue;
                };
                if parsed.title.is_empty() {
                    continue;
                }
                if parsed.pid != 0 && protected.contains(&parsed.pid) {
                    continue;
                }
                if is_protected_title(&parsed.title) {
                    continue;
                }
                windows.push(WindowSummary {
                    window_id: format!("0x{:08x}", parsed.numeric_id),
                    title: truncate_chars(&parsed.title, 180),
                    pid: parsed.pid,
                });
                if windows.len() >= MAX_WINDOWS {
                    break;
                }
            }
            return Ok(windows);
        }

        if let Some(out) = run_cmd_capture("xdotool", &["search", "--onlyvisible", "--name", "."]) {
            let mut windows = Vec::new();
            for raw_id in out.lines() {
                let raw_id = raw_id.trim();
                let Ok(num_id) = raw_id.parse::<u64>() else {
                    continue;
                };
                let hex_id = format!("0x{num_id:08x}");
                let pid = run_cmd_capture("xdotool", &["getwindowpid", &hex_id])
                    .and_then(|s| s.trim().parse::<u32>().ok())
                    .unwrap_or(0);
                if pid != 0 && protected.contains(&pid) {
                    continue;
                }
                let title = run_cmd_capture("xdotool", &["getwindowname", &hex_id])
                    .map(|s| s.trim().to_string())
                    .unwrap_or_default();
                if title.is_empty() || is_protected_title(&title) {
                    continue;
                }
                windows.push(WindowSummary {
                    window_id: hex_id,
                    title: truncate_chars(&title, 180),
                    pid,
                });
                if windows.len() >= MAX_WINDOWS {
                    break;
                }
            }
            return Ok(windows);
        }

        if is_wayland_session() {
            return Err(PlatformError::Unsupported(
                "Window enumeration is unsupported under Wayland restrictions (requires an X11 session with 'wmctrl' or 'xdotool')"
                    .to_string(),
            ));
        }

        Err(PlatformError::Unsupported(
            "X11 window enumeration requires 'wmctrl' or 'xdotool' on PATH".to_string(),
        ))
    }

    fn focus_window(&self, window_id: &str) -> Result<String, PlatformError> {
        let win = self.resolve_window(window_id, true)?;
        if win.minimized || !win.viewable {
            return Err(PlatformError::Other(
                "The target window must be visible and restored".to_string(),
            ));
        }
        activate_x11_window(&win.window_id)?;
        self.clear_snapshots();
        Ok(win.title)
    }

    fn inspect_window(&self, window_id: &str) -> Result<DesktopInspectResult, PlatformError> {
        let win = self.resolve_window(window_id, false)?;
        let bounds = Self::window_bounds(&win.window_id)?;
        let (png_bytes, width, height) = Self::capture_window_png(&win.window_id)?;

        let root_control = ControlInfo {
            element_id: "1".to_string(),
            name: truncate_chars(&win.title, 160),
            role: "window".to_string(),
            bounds,
            enabled: true,
        };
        let controls = vec![root_control.clone()];
        let mut control_map = HashMap::new();
        control_map.insert(root_control.element_id.clone(), root_control);

        let sid = next_snapshot_id();
        {
            let mut guard = self.snapshots.lock().unwrap_or_else(|e| e.into_inner());
            guard.clear();
            guard.insert(
                sid.clone(),
                StoredSnapshot {
                    window_id: win.window_id,
                    title: win.title.clone(),
                    bounds,
                    width,
                    height,
                    controls: control_map,
                    created: Instant::now(),
                },
            );
        }

        Ok(DesktopInspectResult {
            snapshot_id: sid,
            title: win.title,
            controls,
            width,
            height,
            image_png_base64: BASE64_STANDARD.encode(&png_bytes),
        })
    }

    fn validate_control(
        &self,
        window_id: &str,
        snapshot_id: &str,
        element_id: &str,
    ) -> Result<ValidatedControl, PlatformError> {
        let win = self.resolve_window(window_id, false)?;
        let bounds = Self::window_bounds(&win.window_id)?;
        let snapshot = self.validate_snapshot(&win.window_id, snapshot_id, &win.title, bounds)?;
        let Some(control) = snapshot.controls.get(element_id) else {
            return Err(PlatformError::NotFound(
                "Unknown control; inspect again".to_string(),
            ));
        };
        Ok(ValidatedControl {
            name: truncate_chars(&control.name, 160),
            role: control.role.clone(),
            password: is_password_control(control),
        })
    }

    fn perform_action(
        &self,
        window_id: &str,
        action: DesktopAction,
    ) -> Result<String, PlatformError> {
        let win = self.resolve_window(window_id, false)?;
        let bounds = Self::window_bounds(&win.window_id)?;

        let snapshot_id = action.snapshot_id();
        let snapshot = self.validate_snapshot(&win.window_id, snapshot_id, &win.title, bounds)?;

        if let DesktopAction::ReadText { element_id, .. } = &action {
            let Some(control) = snapshot.controls.get(element_id) else {
                return Err(PlatformError::NotFound(
                    "Unknown control; inspect the window again".to_string(),
                ));
            };
            if is_password_control(control) {
                return Err(PlatformError::PermissionDenied(
                    "Password fields are never read".to_string(),
                ));
            }
            // Read-only: keep snapshot valid and return control text.
            return Ok(truncate_chars(&control.name, 4000));
        }

        if which_exe("xdotool").is_none() {
            return Err(PlatformError::Unsupported(
                "X11 desktop input simulation requires 'xdotool' on PATH".to_string(),
            ));
        }

        activate_x11_window(&win.window_id).map_err(|err| {
            if is_wayland_session() {
                PlatformError::Unsupported(format!(
                    "Window focusing is restricted under Wayland: {err}"
                ))
            } else {
                err
            }
        })?;
        if let Some(active_out) = run_cmd_capture("xdotool", &["getactivewindow"]) {
            if let Ok(active_num) = active_out.trim().parse::<u64>() {
                if active_num != win.numeric_id {
                    if is_wayland_session() {
                        return Err(PlatformError::Unsupported(
                            "Window focusing and synthetic input are restricted under Wayland"
                                .to_string(),
                        ));
                    }
                    return Err(PlatformError::Other(
                        "Could not focus the target window; no input was sent".to_string(),
                    ));
                }
            }
        }

        let exec_input = |args: &[&str]| -> Result<(), PlatformError> {
            run_xdotool(args).map_err(|err| {
                if is_wayland_session() {
                    PlatformError::Unsupported(format!(
                        "Synthetic desktop input is restricted under Wayland: {err}"
                    ))
                } else {
                    err
                }
            })
        };

        let resolve_target_point = |element_id: Option<&str>,
                                    x: Option<i32>,
                                    y: Option<i32>|
         -> Result<(i32, i32), PlatformError> {
            if let Some(eid) = element_id {
                let Some(control) = snapshot.controls.get(eid) else {
                    return Err(PlatformError::NotFound(
                        "Unknown control; inspect the window again".to_string(),
                    ));
                };
                let [l, t, r, b] = control.bounds;
                return Ok(((l + r) / 2, (t + b) / 2));
            }
            if let (Some(px), Some(py)) = (x, y) {
                if px < 0 || py < 0 || px >= snapshot.width as i32 || py >= snapshot.height as i32 {
                    return Err(PlatformError::Other(
                        "Coordinates are outside the screenshot".to_string(),
                    ));
                }
                let [l, t, r, b] = snapshot.bounds;
                let sx = l
                    + ((f64::from(px) * f64::from(r - l)) / f64::from(snapshot.width)).round()
                        as i32;
                let sy = t
                    + ((f64::from(py) * f64::from(b - t)) / f64::from(snapshot.height)).round()
                        as i32;
                return Ok((sx, sy));
            }
            Err(PlatformError::Other(
                "Give an element_id or screenshot coordinates".to_string(),
            ))
        };

        match action {
            DesktopAction::Click { element_id, .. }
            | DesktopAction::Invoke { element_id, .. }
            | DesktopAction::Select { element_id, .. } => {
                let (cx, cy) = resolve_target_point(Some(&element_id), None, None)?;
                exec_input(&[
                    "mousemove",
                    "--sync",
                    &cx.to_string(),
                    &cy.to_string(),
                    "click",
                    "1",
                ])?;
            }
            DesktopAction::DoubleClick {
                element_id, x, y, ..
            } => {
                let (cx, cy) = resolve_target_point(element_id.as_deref(), x, y)?;
                exec_input(&[
                    "mousemove",
                    "--sync",
                    &cx.to_string(),
                    &cy.to_string(),
                    "click",
                    "--repeat",
                    "2",
                    "--delay",
                    "50",
                    "1",
                ])?;
            }
            DesktopAction::RightClick {
                element_id, x, y, ..
            } => {
                let (cx, cy) = resolve_target_point(element_id.as_deref(), x, y)?;
                exec_input(&[
                    "mousemove",
                    "--sync",
                    &cx.to_string(),
                    &cy.to_string(),
                    "click",
                    "3",
                ])?;
            }
            DesktopAction::ReadText { .. } => unreachable!(),
            DesktopAction::Type {
                element_id, text, ..
            } => {
                let Some(control) = snapshot.controls.get(&element_id) else {
                    return Err(PlatformError::NotFound(
                        "Unknown control; inspect the window again".to_string(),
                    ));
                };
                if is_password_control(control) {
                    return Err(PlatformError::PermissionDenied(
                        "Enter passwords yourself".to_string(),
                    ));
                }
                if !is_editable_role(&control.role) {
                    return Err(PlatformError::Other(
                        "This control is not an editable field; use type_text".to_string(),
                    ));
                }
                let [l, t, r, b] = control.bounds;
                let cx = (l + r) / 2;
                let cy = (t + b) / 2;
                exec_input(&[
                    "mousemove",
                    "--sync",
                    &cx.to_string(),
                    &cy.to_string(),
                    "click",
                    "1",
                ])?;
                exec_input(&["key", "--clearmodifiers", "ctrl+a"])?;
                exec_input(&["type", "--clearmodifiers", "--delay", "12", "--", &text])?;
            }
            DesktopAction::TypeText {
                element_id, text, ..
            } => {
                if let Some(eid) = element_id.as_deref() {
                    let Some(control) = snapshot.controls.get(eid) else {
                        return Err(PlatformError::NotFound(
                            "Unknown control; inspect the window again".to_string(),
                        ));
                    };
                    if is_password_control(control) {
                        return Err(PlatformError::PermissionDenied(
                            "Enter passwords yourself".to_string(),
                        ));
                    }
                    let [l, t, r, b] = control.bounds;
                    let cx = (l + r) / 2;
                    let cy = (t + b) / 2;
                    exec_input(&[
                        "mousemove",
                        "--sync",
                        &cx.to_string(),
                        &cy.to_string(),
                        "click",
                        "1",
                    ])?;
                }
                exec_input(&["type", "--clearmodifiers", "--delay", "12", "--", &text])?;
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
                let (sx, sy) = resolve_target_point(element_id.as_deref(), x, y)?;
                let (ex, ey) = resolve_target_point(to_element_id.as_deref(), to_x, to_y)?;
                exec_input(&[
                    "mousemove",
                    "--sync",
                    &sx.to_string(),
                    &sy.to_string(),
                    "mousedown",
                    "1",
                ])?;
                let mut drag_err: Option<PlatformError> = None;
                for step in 1..=10 {
                    thread::sleep(Duration::from_millis(30));
                    let ix = sx + (ex - sx) * step / 10;
                    let iy = sy + (ey - sy) * step / 10;
                    if let Err(e) =
                        exec_input(&["mousemove", "--sync", &ix.to_string(), &iy.to_string()])
                    {
                        drag_err = Some(e);
                        break;
                    }
                }
                let _ = exec_input(&[
                    "mousemove",
                    "--sync",
                    &ex.to_string(),
                    &ey.to_string(),
                    "mouseup",
                    "1",
                ]);
                if let Some(err) = drag_err {
                    return Err(err);
                }
            }
            DesktopAction::ClickCoordinate { x, y, .. } => {
                let (sx, sy) = resolve_target_point(None, Some(x), Some(y))?;
                exec_input(&[
                    "mousemove",
                    "--sync",
                    &sx.to_string(),
                    &sy.to_string(),
                    "click",
                    "1",
                ])?;
            }
            DesktopAction::Hotkey { keys, .. } => {
                let x_key = format_x11_hotkey(&keys)?;
                exec_input(&["key", "--clearmodifiers", &x_key])?;
            }
            DesktopAction::Scroll { amount, .. } => {
                let clamped = amount.clamp(-10, 10);
                if clamped != 0 {
                    let [l, t, r, b] = bounds;
                    let cx = (l + r) / 2;
                    let cy = (t + b) / 2;
                    let button = if clamped > 0 { "4" } else { "5" };
                    let repeat = clamped.unsigned_abs().to_string();
                    exec_input(&[
                        "mousemove",
                        "--sync",
                        &cx.to_string(),
                        &cy.to_string(),
                        "click",
                        "--repeat",
                        &repeat,
                        button,
                    ])?;
                }
            }
        }

        self.clear_snapshots();
        Ok("Action completed; inspect again to verify the result".to_string())
    }

    fn clear_snapshots(&self) {
        self.snapshots
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clear();
    }
}

pub fn create_desktop_backend() -> Box<dyn DesktopBackend> {
    Box::new(LinuxDesktopBackend::new())
}

// ---------------------------------------------------------------------------
// System Utilities: CPU Name, CPU Temperature, PID Check, VRAM Margin
// ---------------------------------------------------------------------------

pub fn cpu_name() -> String {
    let sys =
        System::new_with_specifics(RefreshKind::nothing().with_cpu(CpuRefreshKind::everything()));
    if let Some(brand) = sys
        .cpus()
        .first()
        .map(|c| c.brand().trim())
        .filter(|b| !b.is_empty())
    {
        return brand.to_string();
    }

    if let Ok(cpuinfo) = fs::read_to_string("/proc/cpuinfo") {
        for prefix in ["model name", "Hardware", "Model", "Processor"] {
            for line in cpuinfo.lines() {
                if let Some((key, val)) = line.split_once(':') {
                    if key.trim().eq_ignore_ascii_case(prefix) {
                        let val = val.trim();
                        if !val.is_empty() {
                            return val.to_string();
                        }
                    }
                }
            }
        }
    }

    std::env::consts::ARCH.to_string()
}

pub fn cpu_temperature() -> Option<f64> {
    let components = Components::new_with_refreshed_list();
    let preferred_labels = [
        "k10temp",
        "coretemp",
        "zenpower",
        "tctl",
        "package id",
        "cpu_thermal",
        "cpu",
        "acpitz",
    ];

    for needle in preferred_labels {
        for component in components.list() {
            let label = component.label().to_lowercase();
            if label.contains(needle) {
                if let Some(temp) = component.temperature() {
                    let temp_f64 = f64::from(temp);
                    if temp_f64.is_finite() && temp_f64 > 0.0 && temp_f64 < 150.0 {
                        return Some(temp_f64);
                    }
                }
            }
        }
    }

    cpu_temperature_sysfs()
}

fn cpu_temperature_sysfs() -> Option<f64> {
    let Ok(entries) = fs::read_dir("/sys/class/thermal") else {
        return None;
    };

    let mut zones: Vec<(String, f64)> = Vec::new();
    for entry in entries.filter_map(Result::ok) {
        let name = entry.file_name();
        let name_str = name.to_string_lossy();
        if !name_str.starts_with("thermal_zone") {
            continue;
        }
        let path = entry.path();
        let zone_type = fs::read_to_string(path.join("type"))
            .unwrap_or_default()
            .trim()
            .to_lowercase();
        let Ok(raw_temp) = fs::read_to_string(path.join("temp")) else {
            continue;
        };
        let Ok(millideg) = raw_temp.trim().parse::<f64>() else {
            continue;
        };
        let temp_c = millideg / 1000.0;
        if temp_c.is_finite() && temp_c > 0.0 && temp_c < 150.0 {
            zones.push((zone_type, temp_c));
        }
    }

    for needle in [
        "x86_pkg_temp",
        "k10temp",
        "coretemp",
        "cpu_thermal",
        "cpu",
        "soc",
        "acpitz",
    ] {
        if let Some((_, temp)) = zones.iter().find(|(t, _)| t.contains(needle)) {
            return Some(*temp);
        }
    }

    zones
        .into_iter()
        .find(|(t, _)| !t.contains("nvme") && !t.contains("gpu") && !t.contains("wifi"))
        .map(|(_, temp)| temp)
}

pub fn pid_exists(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let Ok(pid_t) = libc::pid_t::try_from(pid) else {
        return false;
    };

    // SAFETY: kill(pid, 0) checks process existence without delivering a signal.
    let rc = unsafe { libc::kill(pid_t, 0) };
    if rc != 0 {
        let err = std::io::Error::last_os_error();
        if err.raw_os_error() != Some(libc::EPERM) {
            return false;
        }
    }

    // Check /proc/<pid>/stat to filter out zombie ('Z') or dead ('X') processes.
    // Note: comm inside parentheses can contain spaces and ')', so use rfind(')').
    let stat_path = format!("/proc/{pid}/stat");
    match fs::read_to_string(&stat_path) {
        Ok(stat) => {
            if let Some(end_comm) = stat.rfind(')') {
                if let Some(state) = stat[end_comm + 1..].trim_start().chars().next() {
                    return state != 'Z' && state != 'X';
                }
            }
            true
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => false,
        Err(_) => true,
    }
}

pub fn vram_margin_gb() -> f64 {
    0.6
}

// ---------------------------------------------------------------------------
// Internal Helpers
// ---------------------------------------------------------------------------

fn proc_comm(pid: u32) -> Option<String> {
    let raw = fs::read_to_string(format!("/proc/{pid}/comm")).ok()?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed.to_string())
    }
}

fn next_snapshot_id() -> String {
    let seq = NEXT_SNAPSHOT_SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    format!("{nanos:x}{seq:04x}")
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        s.to_string()
    } else {
        s.chars().take(max_chars).collect()
    }
}

fn parse_desktop_file(content: &str, stem: &str) -> Option<DesktopEntry> {
    let mut in_desktop_entry = false;
    let mut entry_type: Option<String> = None;
    let mut name: Option<String> = None;
    let mut exec_raw: Option<String> = None;
    let mut no_display = false;
    let mut hidden = false;

    for raw_line in content.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            in_desktop_entry = line == "[Desktop Entry]";
            continue;
        }
        if !in_desktop_entry {
            continue;
        }
        let Some((key, val)) = line.split_once('=') else {
            continue;
        };
        let key = key.trim();
        let val = val.trim();
        match key {
            "Type" => entry_type = Some(val.to_string()),
            "Name" if name.is_none() => name = Some(val.to_string()),
            "Exec" if exec_raw.is_none() => exec_raw = Some(val.to_string()),
            "NoDisplay" => no_display = val.eq_ignore_ascii_case("true"),
            "Hidden" => hidden = val.eq_ignore_ascii_case("true"),
            _ => {}
        }
    }

    if no_display || hidden {
        return None;
    }
    if let Some(t) = entry_type {
        if t != "Application" {
            return None;
        }
    }

    let app_name = name?;
    let exec_str = exec_raw?;
    let (exec_path, exec_args) = parse_desktop_exec(&exec_str)?;

    Some(DesktopEntry {
        app: app_name,
        desktop_stem: stem.to_string(),
        exec_path,
        exec_args,
    })
}

fn parse_desktop_exec(exec_str: &str) -> Option<(String, Vec<String>)> {
    let tokens = split_exec_tokens(exec_str);
    let mut filtered: Vec<String> = Vec::new();
    let mut skip_env_prefix = true;

    for tok in tokens {
        if skip_env_prefix {
            if tok == "env" || tok == "/usr/bin/env" || (tok.contains('=') && !tok.starts_with('/'))
            {
                continue;
            }
            skip_env_prefix = false;
        }
        if is_desktop_field_code(&tok) {
            continue;
        }
        let cleaned = strip_inline_field_codes(&tok);
        if !cleaned.is_empty() {
            filtered.push(cleaned);
        }
    }

    let mut iter = filtered.into_iter();
    let bin = iter.next()?;
    let resolved = if bin.contains('/') {
        if is_executable_file(Path::new(&bin)) {
            bin
        } else {
            return None;
        }
    } else if let Some(p) = which_exe(&bin) {
        p.to_string_lossy().into_owned()
    } else {
        bin
    };

    Some((resolved, iter.collect()))
}

fn split_exec_tokens(input: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quote: Option<char> = None;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        match in_quote {
            Some(_) if c == '\\' => {
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            }
            Some(q) if c == q => {
                in_quote = None;
            }
            Some(_) => cur.push(c),
            None if c == '"' || c == '\'' => {
                in_quote = Some(c);
            }
            None if c == '\\' => {
                if let Some(next) = chars.next() {
                    cur.push(next);
                }
            }
            None if c.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(c),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn is_desktop_field_code(tok: &str) -> bool {
    matches!(
        tok,
        "%f" | "%F" | "%u" | "%U" | "%d" | "%D" | "%n" | "%N" | "%i" | "%c" | "%k" | "%v" | "%m"
    )
}

fn strip_inline_field_codes(tok: &str) -> String {
    let mut out = tok.to_string();
    for code in [
        "%f", "%F", "%u", "%U", "%d", "%D", "%n", "%N", "%i", "%c", "%k", "%v", "%m",
    ] {
        out = out.replace(code, "");
    }
    out.replace("%%", "%")
}

fn is_valid_app_query(app: &str) -> bool {
    !app.is_empty()
        && app
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '.' | '-' | '/' | '+'))
}

fn resolve_linux_alias(lower: &str) -> Option<String> {
    let candidates: &[&str] = match lower {
        "calculator" | "calc" => &[
            "gnome-calculator",
            "kcalc",
            "galculator",
            "mate-calculator",
            "xcalc",
        ],
        "notepad" | "editor" | "text editor" => &[
            "gnome-text-editor",
            "gedit",
            "kate",
            "mousepad",
            "xed",
            "pluma",
        ],
        "explorer" | "files" => &["nautilus", "dolphin", "thunar", "nemo", "pcmanfm"],
        "terminal" => &[
            "gnome-terminal",
            "konsole",
            "xfce4-terminal",
            "alacritty",
            "kitty",
            "xterm",
        ],
        "vscode" => &["code"],
        "chrome" => &["google-chrome", "chromium", "chromium-browser"],
        "edge" | "msedge" => &["microsoft-edge", "microsoft-edge-stable"],
        _ => return None,
    };

    for candidate in candidates {
        if let Some(p) = which_exe(candidate) {
            return Some(p.to_string_lossy().into_owned());
        }
    }
    None
}

fn is_executable_file(path: &Path) -> bool {
    let Ok(meta) = fs::metadata(path) else {
        return false;
    };
    meta.is_file() && (meta.permissions().mode() & 0o111 != 0)
}

fn which_exe(bin: &str) -> Option<PathBuf> {
    if bin.is_empty() {
        return None;
    }
    if bin.contains('/') {
        let p = PathBuf::from(bin);
        return is_executable_file(&p).then_some(p);
    }
    let path_var = std::env::var_os("PATH")?;
    for dir in std::env::split_paths(&path_var) {
        let candidate = dir.join(bin);
        if is_executable_file(&candidate) {
            return Some(candidate);
        }
    }
    None
}

fn check_x11_display(
    display: Option<&OsStr>,
    wayland_display: Option<&OsStr>,
    session_type: Option<&OsStr>,
) -> Result<(), PlatformError> {
    let has_display = display.map(|v| !v.is_empty()).unwrap_or(false);
    if has_display {
        return Ok(());
    }
    let has_wayland = wayland_display.map(|v| !v.is_empty()).unwrap_or(false)
        || session_type
            .and_then(|v| v.to_str())
            .map(|s| s.eq_ignore_ascii_case("wayland"))
            .unwrap_or(false);
    if has_wayland {
        return Err(PlatformError::Unsupported(
            "Desktop window automation is unsupported under Wayland without X11/XWayland (DISPLAY is unset)"
                .to_string(),
        ));
    }
    Err(PlatformError::Unsupported(
        "Desktop window automation is unavailable in a headless environment (DISPLAY is unset)"
            .to_string(),
    ))
}

fn is_wayland_session() -> bool {
    std::env::var_os("WAYLAND_DISPLAY")
        .map(|v| !v.is_empty())
        .unwrap_or(false)
        || std::env::var_os("XDG_SESSION_TYPE")
            .and_then(|v| v.into_string().ok())
            .map(|s| s.eq_ignore_ascii_case("wayland"))
            .unwrap_or(false)
}

fn has_any_x11_inspection_tool() -> bool {
    which_exe("wmctrl").is_some() || which_exe("xdotool").is_some() || which_exe("xprop").is_some()
}

fn run_cmd_capture(program: &str, args: &[&str]) -> Option<String> {
    let output = Command::new(program)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    Some(String::from_utf8_lossy(&output.stdout).into_owned())
}

fn run_xdotool(args: &[&str]) -> Result<(), PlatformError> {
    let output = Command::new("xdotool")
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(PlatformError::Io)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr).trim().to_string();
        return Err(PlatformError::Other(if stderr.is_empty() {
            "xdotool command failed".to_string()
        } else {
            format!("xdotool failed: {stderr}")
        }));
    }
    Ok(())
}

fn activate_x11_window(window_id: &str) -> Result<(), PlatformError> {
    let xdotool_err = if which_exe("xdotool").is_some() {
        match run_xdotool(&["windowactivate", "--sync", window_id]) {
            Ok(()) => return Ok(()),
            Err(err) => Some(err),
        }
    } else {
        None
    };

    if which_exe("wmctrl").is_some() {
        let status = Command::new("wmctrl")
            .args(["-i", "-a", window_id])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map_err(PlatformError::Io)?;
        if status.success() {
            return Ok(());
        }
    }

    if let Some(err) = xdotool_err {
        return Err(err);
    }

    Err(PlatformError::Unsupported(
        "X11 window focusing requires 'wmctrl' or 'xdotool' on PATH".to_string(),
    ))
}

fn parse_window_id(window_id: &str) -> Result<u64, PlatformError> {
    let trimmed = window_id.trim();
    if let Some(hex) = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
    {
        u64::from_str_radix(hex, 16)
            .map_err(|_| PlatformError::NotFound(format!("Invalid window_id: {window_id}")))
    } else {
        trimmed
            .parse::<u64>()
            .map_err(|_| PlatformError::NotFound(format!("Invalid window_id: {window_id}")))
    }
}

struct WmctrlEntry {
    numeric_id: u64,
    pid: u32,
    title: String,
}

fn parse_wmctrl_line(line: &str) -> Option<WmctrlEntry> {
    let mut fields = [""; 4];
    let mut chars = line.char_indices().peekable();
    let mut rest_start = line.len();

    for slot in &mut fields {
        while let Some(&(_, c)) = chars.peek() {
            if c.is_whitespace() {
                chars.next();
            } else {
                break;
            }
        }
        let start = chars.peek()?.0;
        let mut end = line.len();
        while let Some(&(idx, c)) = chars.peek() {
            if c.is_whitespace() {
                end = idx;
                break;
            }
            chars.next();
        }
        *slot = &line[start..end];
        rest_start = end;
    }

    let numeric_id = parse_window_id(fields[0]).ok()?;
    let _desktop: i32 = fields[1].parse().ok()?;
    let pid: u32 = fields[2].parse().ok()?;
    let title = line[rest_start..].trim().to_string();

    Some(WmctrlEntry {
        numeric_id,
        pid,
        title,
    })
}

fn parse_xprop_u32(out: &str) -> Option<u32> {
    let (_, rhs) = out.split_once('=')?;
    rhs.trim().parse::<u32>().ok()
}

fn parse_xprop_string(out: &str) -> Option<String> {
    for line in out.lines() {
        let Some((_, rhs)) = line.split_once('=') else {
            continue;
        };
        let trimmed = rhs.trim();
        if trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2 {
            return Some(trimmed[1..trimmed.len() - 1].to_string());
        }
    }
    None
}

fn parse_xdotool_geometry(out: &str) -> Option<[i32; 4]> {
    let mut x = None;
    let mut y = None;
    let mut w = None;
    let mut h = None;
    for line in out.lines() {
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        match k.trim() {
            "X" => x = v.trim().parse::<i32>().ok(),
            "Y" => y = v.trim().parse::<i32>().ok(),
            "WIDTH" => w = v.trim().parse::<i32>().ok(),
            "HEIGHT" => h = v.trim().parse::<i32>().ok(),
            _ => {}
        }
    }
    let (x, y, w, h) = (x?, y?, w?, h?);
    if w <= 0 || h <= 0 {
        return None;
    }
    Some([x, y, x + w, y + h])
}

fn parse_xwininfo_geometry(out: &str) -> Option<[i32; 4]> {
    let mut x = None;
    let mut y = None;
    let mut w = None;
    let mut h = None;
    for line in out.lines() {
        let line = line.trim();
        if let Some(val) = line.strip_prefix("Absolute upper-left X:") {
            x = val.trim().parse::<i32>().ok();
        } else if let Some(val) = line.strip_prefix("Absolute upper-left Y:") {
            y = val.trim().parse::<i32>().ok();
        } else if let Some(val) = line.strip_prefix("Width:") {
            w = val.trim().parse::<i32>().ok();
        } else if let Some(val) = line.strip_prefix("Height:") {
            h = val.trim().parse::<i32>().ok();
        }
    }
    let (x, y, w, h) = (x?, y?, w?, h?);
    if w <= 0 || h <= 0 {
        return None;
    }
    Some([x, y, x + w, y + h])
}

fn is_protected_title(title: &str) -> bool {
    let trimmed = title.trim();
    let lower = trimmed.to_lowercase();
    lower.starts_with("orqis")
        || lower.contains("user account control")
        || lower.contains("authentication required")
        || lower.contains("policykit")
}

fn linux_browser_profile(exe_name: &str) -> Option<String> {
    let home = std::env::var_os("HOME")?;
    let config_root = PathBuf::from(home).join(".config");
    let dir = if exe_name.contains("edge") {
        "microsoft-edge"
    } else if exe_name.contains("chromium") {
        "chromium"
    } else if exe_name.contains("chrome") {
        "google-chrome"
    } else {
        return None;
    };
    browser_profile_from_local_state(&config_root.join(dir).join("Local State"))
}

fn format_x11_hotkey(keys: &str) -> Result<String, PlatformError> {
    let parts: Vec<String> = keys
        .split('+')
        .map(|p| p.trim().to_ascii_uppercase())
        .filter(|p| !p.is_empty())
        .collect();
    if parts.is_empty() {
        return Err(PlatformError::Other("Unsupported shortcut".to_string()));
    }
    let (mods, key) = parts.split_at(parts.len() - 1);
    let key = &key[0];
    let mut seen = HashSet::new();
    let mut x_mods = Vec::new();
    for m in mods {
        if !seen.insert(m.as_str()) {
            return Err(PlatformError::Other("Unsupported shortcut".to_string()));
        }
        match m.as_str() {
            "CTRL" => x_mods.push("ctrl"),
            "ALT" => x_mods.push("alt"),
            "SHIFT" => x_mods.push("shift"),
            _ => return Err(PlatformError::Other("Unsupported shortcut".to_string())),
        }
    }
    let combo = format!(
        "{}{}",
        if mods.is_empty() {
            String::new()
        } else {
            format!("{}+", mods.join("+"))
        },
        key
    );
    if matches!(
        combo.as_str(),
        "CTRL+ALT+DELETE" | "CTRL+SHIFT+ESC" | "ALT+TAB" | "ALT+SHIFT+TAB" | "CTRL+ESC" | "ALT+ESC"
    ) {
        return Err(PlatformError::Other("Unsupported shortcut".to_string()));
    }
    let x_key: String = match key.as_str() {
        "ENTER" | "RETURN" => "Return".to_string(),
        "TAB" => "Tab".to_string(),
        "ESC" | "ESCAPE" => "Escape".to_string(),
        "SPACE" => "space".to_string(),
        "BACKSPACE" => "BackSpace".to_string(),
        "DELETE" | "DEL" => "Delete".to_string(),
        "HOME" => "Home".to_string(),
        "END" => "End".to_string(),
        "PGUP" | "PAGEUP" => "Prior".to_string(),
        "PGDN" | "PAGEDOWN" => "Next".to_string(),
        "INSERT" | "INS" => "Insert".to_string(),
        "UP" => "Up".to_string(),
        "DOWN" => "Down".to_string(),
        "LEFT" => "Left".to_string(),
        "RIGHT" => "Right".to_string(),
        k if k.starts_with('F')
            && k.len() <= 3
            && k[1..].parse::<u8>().is_ok_and(|n| (1..=12).contains(&n)) =>
        {
            k.to_string()
        }
        k if k.len() == 1 && k.chars().all(|c| c.is_ascii_alphanumeric()) => k.to_ascii_lowercase(),
        _ => return Err(PlatformError::Other("Unsupported shortcut".to_string())),
    };
    if x_mods.is_empty() {
        Ok(x_key)
    } else {
        Ok(format!("{}+{}", x_mods.join("+"), x_key))
    }
}

fn is_password_control(control: &ControlInfo) -> bool {
    let role = control.role.to_lowercase();
    let name = control.name.to_lowercase();
    role.contains("password") || name.contains("password")
}

fn is_editable_role(role: &str) -> bool {
    matches!(
        role.to_lowercase().as_str(),
        "textbox" | "searchbox" | "edit" | "combobox" | "text" | "entry"
    )
}

fn normalize_png_thumbnail(png_bytes: &[u8]) -> Result<(Vec<u8>, u32, u32), PlatformError> {
    let mut decoder = Decoder::new(Cursor::new(png_bytes));
    decoder.set_transformations(Transformations::EXPAND | Transformations::STRIP_16);
    let mut reader = decoder
        .read_info()
        .map_err(|e| PlatformError::Other(format!("Failed to decode PNG screenshot: {e}")))?;

    let mut buf = vec![0u8; reader.output_buffer_size()];
    let info = reader
        .next_frame(&mut buf)
        .map_err(|e| PlatformError::Other(format!("Failed to read PNG frame: {e}")))?;

    let src_w = info.width;
    let src_h = info.height;
    if src_w <= MAX_IMAGE_DIM && src_h <= MAX_IMAGE_DIM {
        return Ok((png_bytes.to_vec(), src_w, src_h));
    }

    let bpp = match info.color_type {
        ColorType::Grayscale => 1usize,
        ColorType::GrayscaleAlpha => 2usize,
        ColorType::Rgb => 3usize,
        ColorType::Rgba => 4usize,
        ColorType::Indexed => {
            return Err(PlatformError::Other(
                "Unexpected indexed PNG after EXPAND transform".to_string(),
            ));
        }
    };

    if info.bit_depth != BitDepth::Eight {
        return Err(PlatformError::Other(
            "Unexpected PNG bit depth after STRIP_16 transform".to_string(),
        ));
    }

    let scale = (f64::from(MAX_IMAGE_DIM) / f64::from(src_w))
        .min(f64::from(MAX_IMAGE_DIM) / f64::from(src_h));
    let dst_w = ((f64::from(src_w) * scale).round() as u32).max(1);
    let dst_h = ((f64::from(src_h) * scale).round() as u32).max(1);

    let mut scaled = vec![0u8; (dst_w as usize) * (dst_h as usize) * bpp];
    for dy in 0..dst_h {
        let sy = ((dy as u64 * src_h as u64) / dst_h as u64).min((src_h - 1) as u64) as usize;
        for dx in 0..dst_w {
            let sx = ((dx as u64 * src_w as u64) / dst_w as u64).min((src_w - 1) as u64) as usize;
            let src_idx = (sy * src_w as usize + sx) * bpp;
            let dst_idx = (dy as usize * dst_w as usize + dx as usize) * bpp;
            scaled[dst_idx..dst_idx + bpp].copy_from_slice(&buf[src_idx..src_idx + bpp]);
        }
    }

    let mut out = Vec::new();
    {
        let mut encoder = Encoder::new(BufWriter::new(&mut out), dst_w, dst_h);
        encoder.set_color(info.color_type);
        encoder.set_depth(BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| PlatformError::Other(format!("Failed to write PNG header: {e}")))?;
        writer
            .write_image_data(&scaled)
            .map_err(|e| PlatformError::Other(format!("Failed to write PNG image data: {e}")))?;
    }

    Ok((out, dst_w, dst_h))
}

fn xwd_to_png(xwd: &[u8]) -> Result<Vec<u8>, PlatformError> {
    if xwd.len() < 100 {
        return Err(PlatformError::Other("Truncated XWD header".to_string()));
    }
    let be_u32 = |off: usize| -> u32 {
        u32::from_be_bytes([xwd[off], xwd[off + 1], xwd[off + 2], xwd[off + 3]])
    };

    let header_size = be_u32(0) as usize;
    let file_version = be_u32(4);
    let pixmap_format = be_u32(8);
    let width = be_u32(16);
    let height = be_u32(20);
    let byte_order = be_u32(28);
    let bits_per_pixel = be_u32(44);
    let bytes_per_line = be_u32(48) as usize;
    let red_mask = be_u32(56);
    let green_mask = be_u32(60);
    let blue_mask = be_u32(64);
    let ncolors = be_u32(76) as usize;

    if file_version != 7 || header_size < 100 || pixmap_format != 2 || width == 0 || height == 0 {
        return Err(PlatformError::Other(
            "Unsupported XWD format (expected XWD v7 ZPixmap)".to_string(),
        ));
    }

    let pixel_offset = header_size
        .checked_add(ncolors.saturating_mul(12))
        .ok_or_else(|| PlatformError::Other("XWD header size overflow".to_string()))?;
    let required_bytes = pixel_offset
        .checked_add(bytes_per_line.saturating_mul(height as usize))
        .ok_or_else(|| PlatformError::Other("XWD pixel size overflow".to_string()))?;
    if xwd.len() < required_bytes {
        return Err(PlatformError::Other(
            "Truncated XWD pixel buffer".to_string(),
        ));
    }

    if bits_per_pixel != 24 && bits_per_pixel != 32 {
        return Err(PlatformError::Other(format!(
            "Unsupported XWD bits_per_pixel: {bits_per_pixel}"
        )));
    }
    let step = (bits_per_pixel / 8) as usize;
    if bytes_per_line < (width as usize).saturating_mul(step) {
        return Err(PlatformError::Other(
            "Invalid XWD header: bytes_per_line smaller than row width".to_string(),
        ));
    }

    let r_mask = if red_mask != 0 { red_mask } else { 0x00ff_0000 };
    let g_mask = if green_mask != 0 {
        green_mask
    } else {
        0x0000_ff00
    };
    let b_mask = if blue_mask != 0 {
        blue_mask
    } else {
        0x0000_00ff
    };
    let r_shift = r_mask.trailing_zeros();
    let g_shift = g_mask.trailing_zeros();
    let b_shift = b_mask.trailing_zeros();
    let r_bits = r_mask.count_ones().clamp(1, 32);
    let g_bits = g_mask.count_ones().clamp(1, 32);
    let b_bits = b_mask.count_ones().clamp(1, 32);

    let mut rgb = vec![0u8; (width as usize) * (height as usize) * 3];

    for y in 0..height as usize {
        let row_start = pixel_offset + y * bytes_per_line;
        for x in 0..width as usize {
            let px_off = row_start + x * step;
            let px: u32 = if step == 4 {
                if byte_order == 0 {
                    u32::from_le_bytes([
                        xwd[px_off],
                        xwd[px_off + 1],
                        xwd[px_off + 2],
                        xwd[px_off + 3],
                    ])
                } else {
                    u32::from_be_bytes([
                        xwd[px_off],
                        xwd[px_off + 1],
                        xwd[px_off + 2],
                        xwd[px_off + 3],
                    ])
                }
            } else if byte_order == 0 {
                u32::from_le_bytes([xwd[px_off], xwd[px_off + 1], xwd[px_off + 2], 0])
            } else {
                u32::from_be_bytes([0, xwd[px_off], xwd[px_off + 1], xwd[px_off + 2]])
            };

            let scale_channel = |val: u32, mask: u32, shift: u32, bits: u32| -> u8 {
                let raw = (val & mask) >> shift;
                if bits == 8 {
                    raw as u8
                } else {
                    let max_val = (1u64 << bits) - 1;
                    ((u64::from(raw) * 255) / max_val) as u8
                }
            };

            let dst_off = (y * width as usize + x) * 3;
            rgb[dst_off] = scale_channel(px, r_mask, r_shift, r_bits);
            rgb[dst_off + 1] = scale_channel(px, g_mask, g_shift, g_bits);
            rgb[dst_off + 2] = scale_channel(px, b_mask, b_shift, b_bits);
        }
    }

    let mut out = Vec::new();
    {
        let mut encoder = Encoder::new(BufWriter::new(&mut out), width, height);
        encoder.set_color(ColorType::Rgb);
        encoder.set_depth(BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| PlatformError::Other(format!("Failed to write XWD PNG header: {e}")))?;
        writer
            .write_image_data(&rgb)
            .map_err(|e| PlatformError::Other(format!("Failed to write XWD PNG data: {e}")))?;
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn vram_margin_is_linux_default() {
        assert!((vram_margin_gb() - 0.6).abs() < f64::EPSILON);
    }

    #[test]
    fn pid_exists_handles_self_zero_and_invalid() {
        assert!(pid_exists(std::process::id()));
        assert!(!pid_exists(0));
        assert!(!pid_exists(u32::MAX));
    }

    #[test]
    fn cpu_name_is_non_empty() {
        assert!(!cpu_name().trim().is_empty());
    }

    #[test]
    fn child_guard_terminates_spawned_child() {
        let mut child = Command::new("/bin/sleep")
            .arg("30")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn /bin/sleep");
        let pid = child.id();
        assert!(pid_exists(pid));

        let guard = create_child_guard(false);
        guard.assign(pid).expect("assign child pid");
        guard.close();

        let _ = child.wait();
        assert!(!pid_exists(pid));
    }

    #[test]
    fn desktop_file_parsing_strips_field_codes_and_ignores_actions() {
        let desktop = r#"
[Desktop Entry]
Type=Application
Name=Demo Editor
Exec="/bin/sh" -c "echo hi" %U
NoDisplay=false

[Desktop Action NewWindow]
Name=New Window
Exec=/bin/false
"#;
        let entry = parse_desktop_file(desktop, "demo-editor").expect("parsed entry");
        assert_eq!(entry.app, "Demo Editor");
        assert_eq!(entry.exec_path, "/bin/sh");
        assert_eq!(entry.exec_args, vec!["-c", "echo hi"]);
    }

    #[test]
    fn browser_and_protected_title_checks() {
        assert!(is_protected_title("Orqis Studio"));
        assert!(is_protected_title("Authentication Required"));
        assert!(!is_protected_title("Text Editor"));
    }

    #[test]
    fn desktop_scan_deduplicates_and_prefers_user_dir() {
        let base = std::env::temp_dir().join(format!("orqis_desktop_test_{}", std::process::id()));
        let sys_dir = base.join("sys");
        let user_dir = base.join("user");
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&sys_dir).unwrap();
        fs::create_dir_all(&user_dir).unwrap();

        fs::write(
            sys_dir.join("demo.desktop"),
            "[Desktop Entry]\nType=Application\nName=Demo\nExec=/bin/sh %f\n",
        )
        .unwrap();
        fs::write(
            user_dir.join("demo.desktop"),
            "[Desktop Entry]\nType=Application\nName=Demo\nExec=/bin/true %U\n",
        )
        .unwrap();

        let apps = LinuxDesktopBackend::scan_desktop_dirs(&[sys_dir, user_dir]);
        assert_eq!(apps.len(), 1);
        assert_eq!(apps[0].app, "Demo");
        assert_eq!(apps[0].exec_path, "/bin/true");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn gpu_backend_initializes_without_panicking() {
        let gpu = create_gpu_backend(0);
        let _ = gpu.info();
        let _ = gpu.read();
        gpu.close();
    }

    #[test]
    fn wmctrl_line_parsing_handles_numeric_hostnames_and_spaces() {
        let entry = parse_wmctrl_line("0x03800003  0 1234   0  My   Window 0 ").expect("parsed");
        assert_eq!(entry.numeric_id, 0x0380_0003);
        assert_eq!(entry.pid, 1234);
        assert_eq!(entry.title, "My   Window 0");
    }

    #[test]
    fn wayland_and_headless_display_return_unsupported() {
        assert!(check_x11_display(Some(OsStr::new(":0")), None, None).is_ok());
        assert!(matches!(
            check_x11_display(None, Some(OsStr::new("wayland-0")), None),
            Err(PlatformError::Unsupported(_))
        ));
        assert!(matches!(
            check_x11_display(None, None, Some(OsStr::new("wayland"))),
            Err(PlatformError::Unsupported(_))
        ));
        assert!(matches!(
            check_x11_display(None, None, None),
            Err(PlatformError::Unsupported(_))
        ));
    }

    #[test]
    fn snapshot_validation_checks_window_title_bounds_and_ttl() {
        let backend = LinuxDesktopBackend::new();
        let ctrl = ControlInfo {
            element_id: "1".to_string(),
            name: "Editor".to_string(),
            role: "window".to_string(),
            bounds: [10, 20, 410, 320],
            enabled: true,
        };
        let mut controls = HashMap::new();
        controls.insert("1".to_string(), ctrl);
        {
            let mut guard = backend.snapshots.lock().unwrap();
            guard.insert(
                "snap1".to_string(),
                StoredSnapshot {
                    window_id: "0x00000001".to_string(),
                    title: "Editor".to_string(),
                    bounds: [10, 20, 410, 320],
                    width: 400,
                    height: 300,
                    controls,
                    created: Instant::now() - Duration::from_secs(301),
                },
            );
        }
        assert!(backend
            .validate_snapshot("0x00000001", "snap1", "Editor", [10, 20, 410, 320])
            .is_err());

        {
            let mut guard = backend.snapshots.lock().unwrap();
            guard.get_mut("snap1").unwrap().created = Instant::now();
        }
        assert!(backend
            .validate_snapshot("0x00000001", "snap1", "Editor", [10, 20, 410, 320])
            .is_ok());
        assert!(backend
            .validate_snapshot("0x00000001", "snap1", "Changed", [10, 20, 410, 320])
            .is_err());
        assert!(backend
            .validate_snapshot("0x00000001", "snap1", "Editor", [11, 20, 410, 320])
            .is_err());
        assert!(backend
            .validate_snapshot("0x00000002", "snap1", "Editor", [10, 20, 410, 320])
            .is_err());
    }

    #[test]
    fn password_control_detection_matches_role_or_name() {
        let by_role = ControlInfo {
            element_id: "2".to_string(),
            name: "Secret".to_string(),
            role: "password text".to_string(),
            bounds: [0, 0, 10, 10],
            enabled: true,
        };
        let by_name = ControlInfo {
            element_id: "3".to_string(),
            name: "Enter Password".to_string(),
            role: "text".to_string(),
            bounds: [0, 0, 10, 10],
            enabled: true,
        };
        let normal = ControlInfo {
            element_id: "4".to_string(),
            name: "Search".to_string(),
            role: "entry".to_string(),
            bounds: [0, 0, 10, 10],
            enabled: true,
        };
        assert!(is_password_control(&by_role));
        assert!(is_password_control(&by_name));
        assert!(!is_password_control(&normal));
    }
}
