use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::{c_void, CStr, CString};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use base64::Engine as _;
use sysinfo::{Components, ProcessesToUpdate, System};
use tracing::{debug, warn};

use crate::{
    browser_profile_from_local_state, is_allowed_document_ext, is_valid_http_url, ChildGuard,
    ControlInfo, DesktopAction, DesktopBackend, DesktopInspectResult, DesktopLaunchOptions,
    GpuBackend, GpuInfo, GpuReading, InstalledApp, PlatformError, ValidatedControl, WindowSummary,
};

const GB: f64 = 1024.0 * 1024.0 * 1024.0;
const SNAPSHOT_TTL: Duration = Duration::from_secs(300);
const MAX_WINDOWS: usize = 60;
const MAX_CONTROLS: usize = 240;
const MAX_AX_VISITED: usize = 1500;
const MAX_AX_DEPTH: usize = 24;
const MAX_SCREENSHOT_DIM: usize = 1280;

static SNAPSHOT_COUNTER: AtomicU64 = AtomicU64::new(1);

// ---------------------------------------------------------------------------
// macOS Framework FFI Declarations
// ---------------------------------------------------------------------------

type CFTypeRef = *const c_void;
type CFStringRef = *const c_void;
type CFArrayRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CFNumberRef = *const c_void;
type CFBooleanRef = *const c_void;
type CFDataRef = *const c_void;
type CFAllocatorRef = *const c_void;
type CGImageRef = *const c_void;
type CGDataProviderRef = *const c_void;
type CGEventRef = *const c_void;
type CGEventSourceRef = *const c_void;
type AXUIElementRef = *const c_void;
type AXValueRef = *const c_void;

type CFIndex = isize;
type CFStringEncoding = u32;
type CFNumberType = isize;
type CGWindowID = u32;
type CGWindowListOption = u32;
type CGWindowImageOption = u32;
type CGEventType = u32;
type CGMouseButton = u32;
type CGEventTapLocation = u32;
type CGEventFlags = u64;
type CGScrollEventUnit = u32;
type CGKeyCode = u16;
type AXError = i32;
type AXValueType = u32;

const K_CF_STRING_ENCODING_UTF8: CFStringEncoding = 0x0800_0100;
const K_CF_NUMBER_SINT64_TYPE: CFNumberType = 4;
const K_CF_NUMBER_FLOAT64_TYPE: CFNumberType = 6;

const K_CG_NULL_WINDOW_ID: CGWindowID = 0;
const K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY: CGWindowListOption = 1 << 0;
const K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ABOVE_WINDOW: CGWindowListOption = 1 << 1;
const K_CG_WINDOW_LIST_OPTION_INCLUDING_WINDOW: CGWindowListOption = 1 << 3;
const K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS: CGWindowListOption = 1 << 4;

const K_CG_WINDOW_IMAGE_BOUNDS_IGNORE_FRAMING: CGWindowImageOption = 1 << 0;

const K_CG_BITMAP_ALPHA_INFO_MASK: u32 = 0x1F;
const K_CG_BITMAP_BYTE_ORDER_MASK: u32 = 0x7000;
const K_CG_BITMAP_BYTE_ORDER_32_LITTLE: u32 = 2 << 12;
const K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST: u32 = 1;
const K_CG_IMAGE_ALPHA_PREMULTIPLIED_FIRST: u32 = 2;
const K_CG_IMAGE_ALPHA_LAST: u32 = 3;
const K_CG_IMAGE_ALPHA_FIRST: u32 = 4;
const K_CG_IMAGE_ALPHA_NONE_SKIP_LAST: u32 = 5;
const K_CG_IMAGE_ALPHA_NONE_SKIP_FIRST: u32 = 6;

const K_CG_EVENT_LEFT_MOUSE_DOWN: CGEventType = 1;
const K_CG_EVENT_LEFT_MOUSE_UP: CGEventType = 2;
const K_CG_EVENT_RIGHT_MOUSE_DOWN: CGEventType = 3;
const K_CG_EVENT_RIGHT_MOUSE_UP: CGEventType = 4;
const K_CG_EVENT_MOUSE_MOVED: CGEventType = 5;
const K_CG_EVENT_LEFT_MOUSE_DRAGGED: CGEventType = 6;
const K_CG_MOUSE_BUTTON_LEFT: CGMouseButton = 0;
const K_CG_MOUSE_BUTTON_RIGHT: CGMouseButton = 1;
const K_CG_HID_EVENT_TAP: CGEventTapLocation = 0;
const K_CG_SCROLL_EVENT_UNIT_LINE: CGScrollEventUnit = 1;

const K_CG_EVENT_FLAG_MASK_SHIFT: CGEventFlags = 0x0002_0000;
const K_CG_EVENT_FLAG_MASK_ALTERNATE: CGEventFlags = 0x0008_0000;
const K_CG_EVENT_FLAG_MASK_COMMAND: CGEventFlags = 0x0010_0000;

const K_AX_ERROR_SUCCESS: AXError = 0;
const K_AX_VALUE_CGPOINT_TYPE: AXValueType = 1;
const K_AX_VALUE_CGSIZE_TYPE: AXValueType = 2;

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGPoint {
    x: f64,
    y: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGSize {
    width: f64,
    height: f64,
}

#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CGRect {
    origin: CGPoint,
    size: CGSize,
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    #[allow(non_upper_case_globals)]
    static kCFBooleanTrue: CFBooleanRef;
    #[allow(non_upper_case_globals)]
    static kCFBooleanFalse: CFBooleanRef;

    fn CFRelease(cf: CFTypeRef);
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFGetTypeID(cf: CFTypeRef) -> usize;

    fn CFStringGetTypeID() -> usize;
    fn CFNumberGetTypeID() -> usize;
    fn CFBooleanGetTypeID() -> usize;
    fn CFDictionaryGetTypeID() -> usize;
    fn CFArrayGetTypeID() -> usize;

    fn CFStringCreateWithCString(
        alloc: CFAllocatorRef,
        c_str: *const libc::c_char,
        encoding: CFStringEncoding,
    ) -> CFStringRef;
    fn CFStringGetLength(the_string: CFStringRef) -> CFIndex;
    fn CFStringGetMaximumSizeForEncoding(length: CFIndex, encoding: CFStringEncoding) -> CFIndex;
    fn CFStringGetCString(
        the_string: CFStringRef,
        buffer: *mut libc::c_char,
        buffer_size: CFIndex,
        encoding: CFStringEncoding,
    ) -> u8;

    fn CFArrayGetCount(the_array: CFArrayRef) -> CFIndex;
    fn CFArrayGetValueAtIndex(the_array: CFArrayRef, idx: CFIndex) -> *const c_void;

    fn CFDictionaryGetValue(the_dict: CFDictionaryRef, key: *const c_void) -> *const c_void;

    fn CFNumberGetValue(number: CFNumberRef, the_type: CFNumberType, value_ptr: *mut c_void) -> u8;
    fn CFBooleanGetValue(boolean: CFBooleanRef) -> u8;

    fn CFDataGetLength(the_data: CFDataRef) -> CFIndex;
    fn CFDataGetBytePtr(the_data: CFDataRef) -> *const u8;
}

#[link(name = "CoreGraphics", kind = "framework")]
extern "C" {
    #[allow(non_upper_case_globals)]
    static CGRectNull: CGRect;

    fn CGWindowListCopyWindowInfo(
        option: CGWindowListOption,
        relative_to_window: CGWindowID,
    ) -> CFArrayRef;
    fn CGRectMakeWithDictionaryRepresentation(dict: CFDictionaryRef, rect: *mut CGRect) -> u8;
    fn CGPreflightScreenCaptureAccess() -> u8;
    fn CGWindowListCreateImage(
        screen_bounds: CGRect,
        list_option: CGWindowListOption,
        window_id: CGWindowID,
        image_option: CGWindowImageOption,
    ) -> CGImageRef;

    fn CGImageRelease(image: CGImageRef);
    fn CGImageGetWidth(image: CGImageRef) -> usize;
    fn CGImageGetHeight(image: CGImageRef) -> usize;
    fn CGImageGetBytesPerRow(image: CGImageRef) -> usize;
    fn CGImageGetBitsPerPixel(image: CGImageRef) -> usize;
    fn CGImageGetBitsPerComponent(image: CGImageRef) -> usize;
    fn CGImageGetBitmapInfo(image: CGImageRef) -> u32;
    fn CGImageGetDataProvider(image: CGImageRef) -> CGDataProviderRef;
    fn CGDataProviderCopyData(provider: CGDataProviderRef) -> CFDataRef;

    fn CGEventCreateMouseEvent(
        source: CGEventSourceRef,
        mouse_type: CGEventType,
        mouse_cursor_position: CGPoint,
        mouse_button: CGMouseButton,
    ) -> CGEventRef;
    fn CGEventCreateKeyboardEvent(
        source: CGEventSourceRef,
        virtual_key: CGKeyCode,
        key_down: bool,
    ) -> CGEventRef;
    fn CGEventCreateScrollWheelEvent(
        source: CGEventSourceRef,
        units: CGScrollEventUnit,
        wheel_count: u32,
        wheel1: i32,
        ...
    ) -> CGEventRef;
    fn CGEventSetFlags(event: CGEventRef, flags: CGEventFlags);
    fn CGEventKeyboardSetUnicodeString(
        event: CGEventRef,
        string_length: usize,
        unicode_string: *const u16,
    );
    fn CGEventPost(tap: CGEventTapLocation, event: CGEventRef);
}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn AXIsProcessTrusted() -> u8;
    fn AXUIElementCreateApplication(pid: libc::pid_t) -> AXUIElementRef;
    fn AXUIElementCopyAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: *mut CFTypeRef,
    ) -> AXError;
    fn AXUIElementSetAttributeValue(
        element: AXUIElementRef,
        attribute: CFStringRef,
        value: CFTypeRef,
    ) -> AXError;
    fn AXUIElementIsAttributeSettable(
        element: AXUIElementRef,
        attribute: CFStringRef,
        settable: *mut u8,
    ) -> AXError;
    fn AXUIElementPerformAction(element: AXUIElementRef, action: CFStringRef) -> AXError;
    fn AXValueGetType(value: AXValueRef) -> AXValueType;
    fn AXValueGetValue(value: AXValueRef, the_type: AXValueType, value_ptr: *mut c_void) -> u8;
}

extern "C" {
    fn proc_pidpath(pid: libc::c_int, buffer: *mut c_void, buffersize: u32) -> libc::c_int;
}

// ---------------------------------------------------------------------------
// RAII CoreFoundation / CoreGraphics Wrappers
// ---------------------------------------------------------------------------

struct CfOwned(CFTypeRef);

impl CfOwned {
    unsafe fn from_create(ptr: CFTypeRef) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self(ptr))
        }
    }

    fn as_ptr(&self) -> CFTypeRef {
        self.0
    }
}

impl Drop for CfOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

struct AxElementHandle(AXUIElementRef);

// Safety: AXUIElementRef is a reference-counted CoreFoundation object whose
// API functions are thread-safe across threads in macOS ApplicationServices.
unsafe impl Send for AxElementHandle {}
unsafe impl Sync for AxElementHandle {}

impl Clone for AxElementHandle {
    fn clone(&self) -> Self {
        if !self.0.is_null() {
            unsafe { CFRetain(self.0) };
        }
        Self(self.0)
    }
}

impl AxElementHandle {
    unsafe fn from_create(ptr: AXUIElementRef) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            Some(Self(ptr))
        }
    }

    unsafe fn from_borrowed(ptr: AXUIElementRef) -> Option<Self> {
        if ptr.is_null() {
            None
        } else {
            CFRetain(ptr);
            Some(Self(ptr))
        }
    }

    fn as_ptr(&self) -> AXUIElementRef {
        self.0
    }
}

impl Drop for AxElementHandle {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CFRelease(self.0) };
        }
    }
}

struct CgImageOwned(CGImageRef);

impl Drop for CgImageOwned {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { CGImageRelease(self.0) };
        }
    }
}

fn cf_string(s: &str) -> Option<CfOwned> {
    let cstr = CString::new(s).ok()?;
    unsafe {
        CfOwned::from_create(CFStringCreateWithCString(
            std::ptr::null(),
            cstr.as_ptr(),
            K_CF_STRING_ENCODING_UTF8,
        ))
    }
}

unsafe fn cfstring_to_string(s: CFStringRef) -> Option<String> {
    if s.is_null() || CFGetTypeID(s) != CFStringGetTypeID() {
        return None;
    }
    let len = CFStringGetLength(s);
    let max_size = CFStringGetMaximumSizeForEncoding(len, K_CF_STRING_ENCODING_UTF8) + 1;
    if max_size <= 0 {
        return Some(String::new());
    }
    let mut buf = vec![0u8; max_size as usize];
    if CFStringGetCString(
        s,
        buf.as_mut_ptr() as *mut libc::c_char,
        max_size,
        K_CF_STRING_ENCODING_UTF8,
    ) != 0
    {
        let cstr = CStr::from_ptr(buf.as_ptr() as *const libc::c_char);
        Some(cstr.to_string_lossy().into_owned())
    } else {
        None
    }
}

unsafe fn cfdict_get_string(dict: CFDictionaryRef, key: &str) -> Option<String> {
    let k = cf_string(key)?;
    let val = CFDictionaryGetValue(dict, k.as_ptr());
    cfstring_to_string(val)
}

unsafe fn cfdict_get_i64(dict: CFDictionaryRef, key: &str) -> Option<i64> {
    let k = cf_string(key)?;
    let val = CFDictionaryGetValue(dict, k.as_ptr());
    if val.is_null() || CFGetTypeID(val) != CFNumberGetTypeID() {
        return None;
    }
    let mut out: i64 = 0;
    if CFNumberGetValue(
        val,
        K_CF_NUMBER_SINT64_TYPE,
        &mut out as *mut i64 as *mut c_void,
    ) != 0
    {
        Some(out)
    } else {
        None
    }
}

unsafe fn cfdict_get_bool(dict: CFDictionaryRef, key: &str) -> Option<bool> {
    let k = cf_string(key)?;
    let val = CFDictionaryGetValue(dict, k.as_ptr());
    if val.is_null() || CFGetTypeID(val) != CFBooleanGetTypeID() {
        return None;
    }
    Some(CFBooleanGetValue(val) != 0)
}

unsafe fn cfdict_get_f64(dict: CFDictionaryRef, key: &str) -> Option<f64> {
    let k = cf_string(key)?;
    let val = CFDictionaryGetValue(dict, k.as_ptr());
    if val.is_null() || CFGetTypeID(val) != CFNumberGetTypeID() {
        return None;
    }
    let mut out: f64 = 0.0;
    if CFNumberGetValue(
        val,
        K_CF_NUMBER_FLOAT64_TYPE,
        &mut out as *mut f64 as *mut c_void,
    ) != 0
    {
        Some(out)
    } else {
        None
    }
}

unsafe fn cfdict_get_rect(dict: CFDictionaryRef, key: &str) -> Option<CGRect> {
    let k = cf_string(key)?;
    let val = CFDictionaryGetValue(dict, k.as_ptr());
    if val.is_null() || CFGetTypeID(val) != CFDictionaryGetTypeID() {
        return None;
    }
    let mut rect = CGRect::default();
    if CGRectMakeWithDictionaryRepresentation(val, &mut rect) != 0 {
        Some(rect)
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// Sysctl & Process Utilities
// ---------------------------------------------------------------------------

fn sysctl_string(name: &str) -> Option<String> {
    let cname = CString::new(name).ok()?;
    let mut len: libc::size_t = 0;
    let rc = unsafe {
        libc::sysctlbyname(
            cname.as_ptr(),
            std::ptr::null_mut(),
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 || len == 0 {
        return None;
    }
    let mut buf = vec![0u8; len];
    let rc = unsafe {
        libc::sysctlbyname(
            cname.as_ptr(),
            buf.as_mut_ptr() as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc != 0 {
        return None;
    }
    let trimmed = buf.split(|&b| b == 0).next().unwrap_or(&[]).to_vec();
    let s = String::from_utf8_lossy(&trimmed).trim().to_string();
    if s.is_empty() {
        None
    } else {
        Some(s)
    }
}

fn sysctl_u64(name: &str) -> Option<u64> {
    let cname = CString::new(name).ok()?;
    let mut val: u64 = 0;
    let mut len: libc::size_t = std::mem::size_of::<u64>();
    let rc = unsafe {
        libc::sysctlbyname(
            cname.as_ptr(),
            &mut val as *mut u64 as *mut c_void,
            &mut len,
            std::ptr::null_mut(),
            0,
        )
    };
    if rc == 0 && len == std::mem::size_of::<u64>() {
        Some(val)
    } else {
        None
    }
}

fn process_path(pid: u32) -> Option<String> {
    if pid == 0 || pid > i32::MAX as u32 {
        return None;
    }
    // PROC_PIDPATHINFO_MAXSIZE is 4096 on macOS.
    let mut buf = vec![0u8; 4096];
    let ret = unsafe {
        proc_pidpath(
            pid as libc::c_int,
            buf.as_mut_ptr() as *mut c_void,
            buf.len() as u32,
        )
    };
    if ret <= 0 {
        return None;
    }
    let slice = &buf[..ret as usize];
    Some(String::from_utf8_lossy(slice).into_owned())
}

pub fn cpu_name() -> String {
    sysctl_string("machdep.cpu.brand_string")
        .or_else(|| sysctl_string("hw.model"))
        .unwrap_or_else(|| std::env::consts::ARCH.to_string())
}

pub fn cpu_temperature() -> Option<f64> {
    let components = Components::new_with_refreshed_list();
    let mut fallback: Option<f64> = None;
    for comp in components.list() {
        let Some(temp) = comp.temperature() else {
            continue;
        };
        let t = f64::from(temp);
        if !t.is_finite() || !(1.0..150.0).contains(&t) {
            continue;
        }
        let label = comp.label().to_ascii_lowercase();
        if label.contains("cpu") || label.contains("soc") || label.contains("die") {
            return Some(t);
        }
        if fallback.is_none() {
            fallback = Some(t);
        }
    }
    fallback
}

pub fn pid_exists(pid: u32) -> bool {
    if pid == 0 || pid > i32::MAX as u32 {
        return false;
    }
    let rc = unsafe { libc::kill(pid as libc::pid_t, 0) };
    if rc == 0 {
        return true;
    }
    matches!(
        std::io::Error::last_os_error().raw_os_error(),
        Some(libc::EPERM)
    )
}

// ---------------------------------------------------------------------------
// MacChildGuard
// ---------------------------------------------------------------------------

pub struct MacChildGuard {
    _allow_breakaway: bool,
    pids: Mutex<Vec<u32>>,
}

impl MacChildGuard {
    pub fn new(allow_breakaway: bool) -> Self {
        Self {
            _allow_breakaway: allow_breakaway,
            pids: Mutex::new(Vec::new()),
        }
    }

    fn terminate_pids(pids: Vec<u32>) {
        if pids.is_empty() {
            return;
        }
        let self_pid = std::process::id();
        let self_pgid = unsafe { libc::getpgrp() };

        let reap_and_check = |pid: u32| -> bool {
            if pid == 0 || pid == self_pid || pid > i32::MAX as u32 {
                return false;
            }
            unsafe {
                libc::waitpid(pid as libc::pid_t, std::ptr::null_mut(), libc::WNOHANG);
            }
            pid_exists(pid)
        };

        let mut alive: Vec<(u32, Option<libc::pid_t>)> = Vec::new();
        for pid in pids {
            if reap_and_check(pid) {
                let p = pid as libc::pid_t;
                let pgid = unsafe { libc::getpgid(p) };
                let group_target = if pgid == p && pgid > 1 && pgid != self_pgid {
                    Some(pgid)
                } else {
                    None
                };
                unsafe {
                    libc::kill(p, libc::SIGTERM);
                    if let Some(g) = group_target {
                        libc::kill(-g, libc::SIGTERM);
                    }
                }
                alive.push((pid, group_target));
            }
        }

        if alive.is_empty() {
            return;
        }

        // Wait briefly for graceful SIGTERM exit before escalating to SIGKILL.
        for _ in 0..20 {
            alive.retain(|&(pid, _)| reap_and_check(pid));
            if alive.is_empty() {
                return;
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        for &(pid, group_target) in &alive {
            let p = pid as libc::pid_t;
            unsafe {
                libc::kill(p, libc::SIGKILL);
                if let Some(g) = group_target {
                    libc::kill(-g, libc::SIGKILL);
                }
                libc::waitpid(p, std::ptr::null_mut(), libc::WNOHANG);
            }
        }
    }
}

impl ChildGuard for MacChildGuard {
    fn assign(&self, pid: u32) -> Result<(), PlatformError> {
        if pid == 0 || pid == std::process::id() || pid > i32::MAX as u32 {
            return Err(PlatformError::Other(format!("Invalid child pid: {pid}")));
        }
        let mut guard = self
            .pids
            .lock()
            .map_err(|_| PlatformError::Other("ChildGuard mutex poisoned".to_string()))?;
        guard.retain(|&p| pid_exists(p));
        if !guard.contains(&pid) {
            guard.push(pid);
        }
        Ok(())
    }

    fn close(&self) {
        let pids = match self.pids.lock() {
            Ok(mut guard) => std::mem::take(&mut *guard),
            Err(poisoned) => std::mem::take(&mut *poisoned.into_inner()),
        };
        Self::terminate_pids(pids);
    }
}

impl Drop for MacChildGuard {
    fn drop(&mut self) {
        self.close();
    }
}

pub fn create_child_guard(allow_breakaway: bool) -> Box<dyn ChildGuard> {
    Box::new(MacChildGuard::new(allow_breakaway))
}

// ---------------------------------------------------------------------------
// MacGpuBackend
// ---------------------------------------------------------------------------

struct ProbedGpu {
    info: GpuInfo,
    unified_memory: bool,
}

pub struct MacGpuBackend {
    info: Option<GpuInfo>,
    unified_memory: bool,
    sys: Mutex<System>,
}

impl MacGpuBackend {
    pub fn new(gpu_index: u32) -> Self {
        let probed = Self::probe_gpus();
        let selected = probed.into_iter().nth(gpu_index as usize);
        let (info, unified_memory) = match selected {
            Some(g) => (Some(g.info), g.unified_memory),
            None => (None, false),
        };
        Self {
            info,
            unified_memory,
            sys: Mutex::new(System::new()),
        }
    }

    fn os_driver_label() -> Option<String> {
        match sysctl_string("kern.osproductversion") {
            Some(ver) => Some(format!("Metal (macOS {ver})")),
            None => Some("Metal".to_string()),
        }
    }

    fn probe_gpus() -> Vec<ProbedGpu> {
        let hw_mem_gb = sysctl_u64("hw.memsize")
            .map(|b| b as f64 / GB)
            .unwrap_or(0.0);
        let cpu = cpu_name();
        let is_apple_silicon = cfg!(target_arch = "aarch64")
            || sysctl_u64("hw.optional.arm64").unwrap_or(0) == 1
            || cpu.starts_with("Apple ");

        // Fast probe via ioreg for Apple Silicon AGXAccelerator.
        if is_apple_silicon {
            let mut gpu_name = cpu.clone();
            if let Some((model, cores)) = Self::probe_ioreg_agx() {
                gpu_name = match cores {
                    Some(c) => format!("{model} ({c}-core GPU)"),
                    None => model,
                };
            }
            if hw_mem_gb > 0.0 {
                return vec![ProbedGpu {
                    info: GpuInfo {
                        name: gpu_name,
                        vram_total_gb: hw_mem_gb,
                        driver: Self::os_driver_label(),
                    },
                    unified_memory: true,
                }];
            }
        }

        // Fallback probe once at init via system_profiler SPDisplaysDataType.
        let parsed = Self::probe_system_profiler(hw_mem_gb);
        if !parsed.is_empty() {
            return parsed;
        }

        if hw_mem_gb > 0.0 && is_apple_silicon {
            return vec![ProbedGpu {
                info: GpuInfo {
                    name: cpu,
                    vram_total_gb: hw_mem_gb,
                    driver: Self::os_driver_label(),
                },
                unified_memory: true,
            }];
        }

        Vec::new()
    }

    fn probe_ioreg_agx() -> Option<(String, Option<u32>)> {
        let out = Command::new("/usr/sbin/ioreg")
            .args(["-r", "-c", "AGXAccelerator", "-d", "1"])
            .output()
            .ok()?;
        if !out.status.success() {
            return None;
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut model: Option<String> = None;
        let mut cores: Option<u32> = None;
        for line in text.lines() {
            let trimmed = line.trim();
            if let Some(rest) = trimmed.strip_prefix("\"model\" = ") {
                let cleaned = rest
                    .trim()
                    .trim_matches(|c| c == '"' || c == '<' || c == '>')
                    .trim();
                if !cleaned.is_empty() {
                    model = Some(cleaned.to_string());
                }
            } else if let Some(rest) = trimmed.strip_prefix("\"gpu-core-count\" = ") {
                if let Ok(n) = rest.trim().parse::<u32>() {
                    cores = Some(n);
                }
            }
        }
        model.map(|m| (m, cores))
    }

    fn probe_system_profiler(hw_mem_gb: f64) -> Vec<ProbedGpu> {
        let Ok(out) = Command::new("/usr/sbin/system_profiler")
            .arg("SPDisplaysDataType")
            .output()
        else {
            return Vec::new();
        };
        if !out.status.success() {
            return Vec::new();
        }
        let text = String::from_utf8_lossy(&out.stdout);
        let mut gpus = Vec::new();
        let mut cur_name: Option<String> = None;
        let mut cur_cores: Option<u32> = None;
        let mut cur_vram_gb: Option<f64> = None;
        let mut cur_vendor_apple = false;

        let flush = |gpus: &mut Vec<ProbedGpu>,
                     name: &mut Option<String>,
                     cores: &mut Option<u32>,
                     vram: &mut Option<f64>,
                     vendor_apple: &mut bool| {
            if let Some(chip) = name.take() {
                let unified = *vendor_apple && vram.is_none();
                let total_gb = vram.take().unwrap_or(hw_mem_gb);
                let display_name = match cores.take() {
                    Some(c) if *vendor_apple => format!("{chip} ({c}-core GPU)"),
                    _ => chip,
                };
                if total_gb > 0.0 {
                    gpus.push(ProbedGpu {
                        info: GpuInfo {
                            name: display_name,
                            vram_total_gb: total_gb,
                            driver: Self::os_driver_label(),
                        },
                        unified_memory: unified,
                    });
                }
            } else {
                *cores = None;
                *vram = None;
            }
            *vendor_apple = false;
        };

        for line in text.lines() {
            let trimmed = line.trim();
            if let Some(val) = trimmed.strip_prefix("Chipset Model:") {
                flush(
                    &mut gpus,
                    &mut cur_name,
                    &mut cur_cores,
                    &mut cur_vram_gb,
                    &mut cur_vendor_apple,
                );
                let v = val.trim();
                if !v.is_empty() {
                    cur_name = Some(v.to_string());
                }
            } else if let Some(val) = trimmed.strip_prefix("Vendor:") {
                if val.to_ascii_lowercase().contains("apple") {
                    cur_vendor_apple = true;
                }
            } else if let Some(val) = trimmed.strip_prefix("Total Number of Cores:") {
                if let Ok(c) = val.trim().parse::<u32>() {
                    cur_cores = Some(c);
                }
            } else if let Some(val) = trimmed
                .strip_prefix("VRAM (Total):")
                .or_else(|| trimmed.strip_prefix("VRAM (Dynamic, Max):"))
            {
                cur_vram_gb = Self::parse_vram_str(val.trim());
            }
        }
        flush(
            &mut gpus,
            &mut cur_name,
            &mut cur_cores,
            &mut cur_vram_gb,
            &mut cur_vendor_apple,
        );
        gpus
    }

    fn parse_vram_str(s: &str) -> Option<f64> {
        let mut parts = s.split_whitespace();
        let num: f64 = parts.next()?.parse().ok()?;
        let unit = parts.next()?.to_ascii_uppercase();
        if unit.starts_with("GB") {
            Some(num)
        } else if unit.starts_with("MB") {
            Some(num / 1024.0)
        } else {
            None
        }
    }
}

impl GpuBackend for MacGpuBackend {
    fn info(&self) -> Option<GpuInfo> {
        self.info.clone()
    }

    fn read(&self) -> GpuReading {
        let Some(info) = &self.info else {
            return GpuReading::default();
        };
        let vram_used_gb = if self.unified_memory {
            match self.sys.lock() {
                Ok(mut sys) => {
                    sys.refresh_memory();
                    Some(sys.used_memory() as f64 / GB)
                }
                Err(_) => None,
            }
        } else {
            None
        };
        GpuReading {
            util_percent: None,
            vram_used_gb,
            vram_total_gb: Some(info.vram_total_gb),
            temp_c: None,
            power_w: None,
            processes: Vec::new(),
        }
    }

    fn close(&self) {}
}

pub fn create_gpu_backend(gpu_index: u32) -> Box<dyn GpuBackend> {
    let backend = MacGpuBackend::new(gpu_index);
    if backend.info().is_none() {
        debug!("No macOS Metal/GPU info detected for gpu_index={gpu_index}");
    }
    Box::new(backend)
}

// ---------------------------------------------------------------------------
// MacDesktopBackend
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct CgWindowRecord {
    window_id: CGWindowID,
    pid: u32,
    owner_name: String,
    window_name: String,
    bounds: [i32; 4],
    rect: CGRect,
    layer: i64,
    is_onscreen: bool,
    alpha: f64,
}

struct StoredControl {
    element: AxElementHandle,
    name: String,
    role: String,
    bounds: [i32; 4],
}

struct DesktopSnapshot {
    snapshot_id: String,
    window_id: CGWindowID,
    title: String,
    bounds: [i32; 4],
    width: u32,
    height: u32,
    controls: HashMap<String, StoredControl>,
    created: Instant,
}

pub struct MacDesktopBackend {
    protected_pids: Mutex<HashSet<u32>>,
    snapshot: Mutex<Option<DesktopSnapshot>>,
}

impl Default for MacDesktopBackend {
    fn default() -> Self {
        Self::new()
    }
}

impl MacDesktopBackend {
    pub fn new() -> Self {
        Self {
            protected_pids: Mutex::new(HashSet::new()),
            snapshot: Mutex::new(None),
        }
    }

    fn require_accessibility() -> Result<(), PlatformError> {
        if unsafe { AXIsProcessTrusted() } == 0 {
            return Err(PlatformError::PermissionDenied(
                "Accessibility permission is required; enable it in System Settings -> Privacy & Security -> Accessibility"
                    .to_string(),
            ));
        }
        Ok(())
    }

    fn require_screen_recording() -> Result<(), PlatformError> {
        if unsafe { CGPreflightScreenCaptureAccess() } == 0 {
            return Err(PlatformError::PermissionDenied(
                "Screen Recording permission is required; enable it in System Settings -> Privacy & Security -> Screen Recording"
                    .to_string(),
            ));
        }
        Ok(())
    }

    fn is_protected_pid(&self, pid: u32) -> bool {
        if pid == 0 || pid == std::process::id() {
            return true;
        }
        match self.protected_pids.lock() {
            Ok(set) => set.contains(&pid),
            Err(poisoned) => poisoned.into_inner().contains(&pid),
        }
    }

    fn is_protected_name(name: &str) -> bool {
        let lower = name.trim().to_ascii_lowercase();
        lower.starts_with("orqis")
            || lower == "securityagent"
            || lower == "usernotificationcenter"
            || lower == "loginwindow"
            || lower == "coreautha"
    }

    fn query_cg_windows(
        option: CGWindowListOption,
        relative_to: CGWindowID,
    ) -> Result<Vec<CgWindowRecord>, PlatformError> {
        let arr_ptr = unsafe { CGWindowListCopyWindowInfo(option, relative_to) };
        let Some(arr) = (unsafe { CfOwned::from_create(arr_ptr) }) else {
            return Err(PlatformError::Other(
                "CGWindowListCopyWindowInfo returned null".to_string(),
            ));
        };
        if unsafe { CFGetTypeID(arr.as_ptr()) != CFArrayGetTypeID() } {
            return Err(PlatformError::Other(
                "CGWindowListCopyWindowInfo returned non-array".to_string(),
            ));
        }
        let count = unsafe { CFArrayGetCount(arr.as_ptr()) };
        let mut out = Vec::with_capacity(count.max(0) as usize);
        for i in 0..count {
            let dict = unsafe { CFArrayGetValueAtIndex(arr.as_ptr(), i) };
            if dict.is_null() || unsafe { CFGetTypeID(dict) != CFDictionaryGetTypeID() } {
                continue;
            }
            let Some(wid) = (unsafe { cfdict_get_i64(dict, "kCGWindowNumber") }) else {
                continue;
            };
            if wid <= 0 || wid > u32::MAX as i64 {
                continue;
            }
            let pid = unsafe { cfdict_get_i64(dict, "kCGWindowOwnerPID") }.unwrap_or(0);
            if pid <= 0 || pid > u32::MAX as i64 {
                continue;
            }
            let layer = unsafe { cfdict_get_i64(dict, "kCGWindowLayer") }.unwrap_or(0);
            let owner_name =
                unsafe { cfdict_get_string(dict, "kCGWindowOwnerName") }.unwrap_or_default();
            let window_name =
                unsafe { cfdict_get_string(dict, "kCGWindowName") }.unwrap_or_default();
            let rect = unsafe { cfdict_get_rect(dict, "kCGWindowBounds") }.unwrap_or_default();
            let is_onscreen =
                unsafe { cfdict_get_bool(dict, "kCGWindowIsOnscreen") }.unwrap_or(true);
            let alpha = unsafe { cfdict_get_f64(dict, "kCGWindowAlpha") }.unwrap_or(1.0);
            let bounds = [
                rect.origin.x.round() as i32,
                rect.origin.y.round() as i32,
                (rect.origin.x + rect.size.width).round() as i32,
                (rect.origin.y + rect.size.height).round() as i32,
            ];
            out.push(CgWindowRecord {
                window_id: wid as CGWindowID,
                pid: pid as u32,
                owner_name,
                window_name,
                bounds,
                rect,
                layer,
                is_onscreen,
                alpha,
            });
        }
        Ok(out)
    }

    fn find_cg_window(&self, window_id: &str) -> Result<CgWindowRecord, PlatformError> {
        let wid: CGWindowID = window_id
            .trim()
            .parse()
            .map_err(|_| PlatformError::NotFound(format!("Invalid window_id: {window_id}")))?;
        let windows = Self::query_cg_windows(K_CG_WINDOW_LIST_OPTION_INCLUDING_WINDOW, wid)?;
        let record = windows
            .into_iter()
            .find(|w| w.window_id == wid)
            .ok_or_else(|| PlatformError::NotFound(format!("Window {window_id} not found")))?;

        if self.is_protected_pid(record.pid)
            || Self::is_protected_name(&record.owner_name)
            || Self::is_protected_name(&record.window_name)
        {
            return Err(PlatformError::PermissionDenied(
                "This protected window needs your direct interaction".to_string(),
            ));
        }

        Ok(record)
    }

    // --- AXUIElement helpers ---

    unsafe fn ax_copy_attr(elem: AXUIElementRef, attr: &str) -> Result<Option<CfOwned>, AXError> {
        let Some(attr_cf) = cf_string(attr) else {
            return Ok(None);
        };
        let mut val: CFTypeRef = std::ptr::null();
        let err = AXUIElementCopyAttributeValue(elem, attr_cf.as_ptr(), &mut val);
        if err == K_AX_ERROR_SUCCESS {
            Ok(CfOwned::from_create(val))
        } else {
            Err(err)
        }
    }

    unsafe fn ax_attr_string(elem: AXUIElementRef, attr: &str) -> Option<String> {
        let val = Self::ax_copy_attr(elem, attr).ok()??;
        cfstring_to_string(val.as_ptr())
    }

    unsafe fn ax_attr_bool(elem: AXUIElementRef, attr: &str) -> Option<bool> {
        let val = Self::ax_copy_attr(elem, attr).ok()??;
        if CFGetTypeID(val.as_ptr()) == CFBooleanGetTypeID() {
            Some(CFBooleanGetValue(val.as_ptr()) != 0)
        } else {
            None
        }
    }

    unsafe fn ax_attr_point(elem: AXUIElementRef, attr: &str) -> Option<CGPoint> {
        let val = Self::ax_copy_attr(elem, attr).ok()??;
        if AXValueGetType(val.as_ptr()) != K_AX_VALUE_CGPOINT_TYPE {
            return None;
        }
        let mut pt = CGPoint::default();
        if AXValueGetValue(
            val.as_ptr(),
            K_AX_VALUE_CGPOINT_TYPE,
            &mut pt as *mut CGPoint as *mut c_void,
        ) != 0
        {
            Some(pt)
        } else {
            None
        }
    }

    unsafe fn ax_attr_size(elem: AXUIElementRef, attr: &str) -> Option<CGSize> {
        let val = Self::ax_copy_attr(elem, attr).ok()??;
        if AXValueGetType(val.as_ptr()) != K_AX_VALUE_CGSIZE_TYPE {
            return None;
        }
        let mut sz = CGSize::default();
        if AXValueGetValue(
            val.as_ptr(),
            K_AX_VALUE_CGSIZE_TYPE,
            &mut sz as *mut CGSize as *mut c_void,
        ) != 0
        {
            Some(sz)
        } else {
            None
        }
    }

    unsafe fn ax_attr_bounds(elem: AXUIElementRef) -> Option<[i32; 4]> {
        let pos = Self::ax_attr_point(elem, "AXPosition")?;
        let sz = Self::ax_attr_size(elem, "AXSize")?;
        if !pos.x.is_finite()
            || !pos.y.is_finite()
            || !sz.width.is_finite()
            || !sz.height.is_finite()
        {
            return None;
        }
        Some([
            pos.x.round() as i32,
            pos.y.round() as i32,
            (pos.x + sz.width).round() as i32,
            (pos.y + sz.height).round() as i32,
        ])
    }

    unsafe fn ax_children(elem: AXUIElementRef, attr: &str) -> Vec<AxElementHandle> {
        let Ok(Some(val)) = Self::ax_copy_attr(elem, attr) else {
            return Vec::new();
        };
        if CFGetTypeID(val.as_ptr()) != CFArrayGetTypeID() {
            return Vec::new();
        }
        let count = CFArrayGetCount(val.as_ptr());
        let mut out = Vec::with_capacity(count.max(0) as usize);
        for i in 0..count {
            let item = CFArrayGetValueAtIndex(val.as_ptr(), i);
            if let Some(handle) = AxElementHandle::from_borrowed(item) {
                out.push(handle);
            }
        }
        out
    }

    unsafe fn ax_set_bool(elem: AXUIElementRef, attr: &str, value: bool) -> bool {
        let Some(attr_cf) = cf_string(attr) else {
            return false;
        };
        let b = if value {
            kCFBooleanTrue
        } else {
            kCFBooleanFalse
        };
        AXUIElementSetAttributeValue(elem, attr_cf.as_ptr(), b) == K_AX_ERROR_SUCCESS
    }

    unsafe fn ax_set_string(elem: AXUIElementRef, attr: &str, value: &str) -> bool {
        let Some(attr_cf) = cf_string(attr) else {
            return false;
        };
        let Some(val_cf) = cf_string(value) else {
            return false;
        };
        AXUIElementSetAttributeValue(elem, attr_cf.as_ptr(), val_cf.as_ptr()) == K_AX_ERROR_SUCCESS
    }

    unsafe fn ax_perform(elem: AXUIElementRef, action: &str) -> bool {
        let Some(act_cf) = cf_string(action) else {
            return false;
        };
        AXUIElementPerformAction(elem, act_cf.as_ptr()) == K_AX_ERROR_SUCCESS
    }

    fn resolve_ax_window(
        &self,
        record: &CgWindowRecord,
        unminimize: bool,
    ) -> Result<(AxElementHandle, AxElementHandle, String, [i32; 4]), PlatformError> {
        let ax_app = unsafe {
            AxElementHandle::from_create(AXUIElementCreateApplication(record.pid as libc::pid_t))
        }
        .ok_or_else(|| {
            PlatformError::Other("Failed to create AXUIElement for target process".to_string())
        })?;

        let mut windows = unsafe { Self::ax_children(ax_app.as_ptr(), "AXWindows") };
        if windows.is_empty() {
            if let Ok(Some(focused)) =
                unsafe { Self::ax_copy_attr(ax_app.as_ptr(), "AXFocusedWindow") }
            {
                if let Some(h) = unsafe { AxElementHandle::from_borrowed(focused.as_ptr()) } {
                    windows.push(h);
                }
            }
        }
        if windows.is_empty() {
            return Err(PlatformError::Other(
                "Target application exposed no accessible windows".to_string(),
            ));
        }

        // Match AXWindow against CGWindow bounds and title.
        let mut best_idx = 0usize;
        let mut best_score = i64::MIN;
        for (idx, w) in windows.iter().enumerate() {
            let mut score: i64 = 0;
            if let Some(b) = unsafe { Self::ax_attr_bounds(w.as_ptr()) } {
                let diff = (b[0] - record.bounds[0]).abs()
                    + (b[1] - record.bounds[1]).abs()
                    + (b[2] - record.bounds[2]).abs()
                    + (b[3] - record.bounds[3]).abs();
                score -= i64::from(diff) * 10;
                if diff <= 4 {
                    score += 1000;
                }
            }
            if !record.window_name.is_empty() {
                if let Some(ax_title) = unsafe { Self::ax_attr_string(w.as_ptr(), "AXTitle") } {
                    if ax_title == record.window_name {
                        score += 500;
                    }
                }
            }
            if score > best_score {
                best_score = score;
                best_idx = idx;
            }
        }

        let ax_win = windows.swap_remove(best_idx);

        let is_minimized =
            unsafe { Self::ax_attr_bool(ax_win.as_ptr(), "AXMinimized") }.unwrap_or(false);
        if is_minimized {
            if unminimize {
                unsafe {
                    Self::ax_set_bool(ax_win.as_ptr(), "AXMinimized", false);
                }
                std::thread::sleep(Duration::from_millis(80));
            }
            if unsafe { Self::ax_attr_bool(ax_win.as_ptr(), "AXMinimized") }.unwrap_or(false) {
                return Err(PlatformError::Other(
                    "The target window must be visible and restored".to_string(),
                ));
            }
        }

        let ax_title = unsafe { Self::ax_attr_string(ax_win.as_ptr(), "AXTitle") }
            .filter(|s| !s.is_empty())
            .or_else(|| {
                if !record.window_name.is_empty() {
                    Some(record.window_name.clone())
                } else if !record.owner_name.is_empty() {
                    Some(record.owner_name.clone())
                } else {
                    None
                }
            })
            .unwrap_or_else(|| format!("Window {}", record.window_id));

        if Self::is_protected_name(&ax_title) {
            return Err(PlatformError::PermissionDenied(
                "This protected window needs your direct interaction".to_string(),
            ));
        }

        let bounds = unsafe { Self::ax_attr_bounds(ax_win.as_ptr()) }.unwrap_or(record.bounds);
        Ok((ax_app, ax_win, ax_title, bounds))
    }

    fn focus_ax_window(
        ax_app: &AxElementHandle,
        ax_win: &AxElementHandle,
    ) -> Result<(), PlatformError> {
        unsafe {
            Self::ax_set_bool(ax_win.as_ptr(), "AXMain", true);
            Self::ax_perform(ax_win.as_ptr(), "AXRaise");
            Self::ax_set_bool(ax_app.as_ptr(), "AXFrontmost", true);
        }
        for _ in 0..10 {
            if unsafe { Self::ax_attr_bool(ax_app.as_ptr(), "AXFrontmost") }.unwrap_or(false) {
                return Ok(());
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        Err(PlatformError::Other(
            "Could not focus the target window; no input was sent".to_string(),
        ))
    }

    fn is_password_element(elem: AXUIElementRef) -> bool {
        let role = unsafe { Self::ax_attr_string(elem, "AXRole") }.unwrap_or_default();
        let subrole = unsafe { Self::ax_attr_string(elem, "AXSubrole") }.unwrap_or_default();
        role == "AXSecureTextField" || subrole == "AXSecureTextField"
    }

    fn normalize_role(role: &str, subrole: &str) -> String {
        if subrole == "AXSearchField" {
            return "searchbox".to_string();
        }
        if subrole == "AXTabButton" {
            return "tab".to_string();
        }
        match role {
            "AXTextField" | "AXTextArea" => "textbox".to_string(),
            "AXSecureTextField" => "password".to_string(),
            "AXComboBox" | "AXPopUpButton" => "combobox".to_string(),
            "AXButton" => "button".to_string(),
            "AXCheckBox" => "checkbox".to_string(),
            "AXRadioButton" => "radiobutton".to_string(),
            "AXLink" => "link".to_string(),
            "AXTabGroup" => "tablist".to_string(),
            "AXMenuItem" => "menuitem".to_string(),
            "AXStaticText" => "text".to_string(),
            "AXImage" => "image".to_string(),
            "AXSlider" => "slider".to_string(),
            "AXRow" | "AXOutline" => "treeitem".to_string(),
            other => other
                .strip_prefix("AX")
                .unwrap_or(other)
                .to_ascii_lowercase(),
        }
    }

    fn read_control_label(elem: AXUIElementRef, role: &str) -> String {
        for attr in ["AXTitle", "AXDescription", "AXPlaceholderValue"] {
            if let Some(s) = unsafe { Self::ax_attr_string(elem, attr) } {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return trimmed.chars().take(160).collect();
                }
            }
        }
        if role != "AXSecureTextField" && !Self::is_password_element(elem) {
            if let Some(s) = unsafe { Self::ax_attr_string(elem, "AXValue") } {
                let trimmed = s.trim();
                if !trimmed.is_empty() {
                    return trimmed.chars().take(160).collect();
                }
            }
        }
        String::new()
    }

    fn check_not_occluded(cg_wid: CGWindowID, x: f64, y: f64) -> Result<(), PlatformError> {
        let above = Self::query_cg_windows(
            K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ABOVE_WINDOW
                | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS,
            cg_wid,
        )?;
        for win in above {
            if win.window_id == cg_wid || win.layer != 0 || !win.is_onscreen || win.alpha <= 0.01 {
                continue;
            }
            let r = win.rect;
            if r.size.width <= 1.0 || r.size.height <= 1.0 {
                continue;
            }
            if x >= r.origin.x
                && x <= r.origin.x + r.size.width
                && y >= r.origin.y
                && y <= r.origin.y + r.size.height
            {
                return Err(PlatformError::Other(
                    "Another window covers the target; move it away and inspect again".to_string(),
                ));
            }
        }
        Ok(())
    }

    fn capture_window_png_base64(cg_wid: CGWindowID) -> Result<(String, u32, u32), PlatformError> {
        Self::require_screen_recording()?;
        let img_ptr = unsafe {
            CGWindowListCreateImage(
                CGRectNull,
                K_CG_WINDOW_LIST_OPTION_INCLUDING_WINDOW,
                cg_wid,
                K_CG_WINDOW_IMAGE_BOUNDS_IGNORE_FRAMING,
            )
        };
        if img_ptr.is_null() {
            return Err(PlatformError::PermissionDenied(
                "Could not capture window image; verify Screen Recording permission".to_string(),
            ));
        }
        let img = CgImageOwned(img_ptr);

        let src_w = unsafe { CGImageGetWidth(img.0) };
        let src_h = unsafe { CGImageGetHeight(img.0) };
        let bytes_per_row = unsafe { CGImageGetBytesPerRow(img.0) };
        let bits_per_pixel = unsafe { CGImageGetBitsPerPixel(img.0) };
        let bits_per_component = unsafe { CGImageGetBitsPerComponent(img.0) };
        let bitmap_info = unsafe { CGImageGetBitmapInfo(img.0) };

        if src_w == 0 || src_h == 0 || bits_per_pixel != 32 || bits_per_component != 8 {
            return Err(PlatformError::Other(format!(
                "Unsupported captured image format ({src_w}x{src_h}, bpp={bits_per_pixel}, bpc={bits_per_component})"
            )));
        }

        let provider = unsafe { CGImageGetDataProvider(img.0) };
        if provider.is_null() {
            return Err(PlatformError::Other(
                "CGImageGetDataProvider returned null".to_string(),
            ));
        }
        let Some(cf_data) = (unsafe { CfOwned::from_create(CGDataProviderCopyData(provider)) })
        else {
            return Err(PlatformError::Other(
                "CGDataProviderCopyData returned null".to_string(),
            ));
        };
        let data_len = unsafe { CFDataGetLength(cf_data.as_ptr()) } as usize;
        let data_ptr = unsafe { CFDataGetBytePtr(cf_data.as_ptr()) };
        let min_row_bytes = src_w.saturating_mul(4);
        let required_bytes = bytes_per_row.checked_mul(src_h);
        if data_ptr.is_null()
            || bytes_per_row < min_row_bytes
            || required_bytes.is_none_or(|req| data_len < req)
        {
            return Err(PlatformError::Other(
                "Captured image buffer was truncated".to_string(),
            ));
        }
        let raw = unsafe { std::slice::from_raw_parts(data_ptr, data_len) };

        let alpha_info = bitmap_info & K_CG_BITMAP_ALPHA_INFO_MASK;
        let byte_order = bitmap_info & K_CG_BITMAP_BYTE_ORDER_MASK;
        let little_endian = byte_order == K_CG_BITMAP_BYTE_ORDER_32_LITTLE;

        let mut rgba = vec![0u8; src_w * src_h * 4];
        for y in 0..src_h {
            let row = &raw[y * bytes_per_row..y * bytes_per_row + src_w * 4];
            let dst_row = &mut rgba[y * src_w * 4..(y + 1) * src_w * 4];
            for x in 0..src_w {
                let p = &row[x * 4..x * 4 + 4];
                let (mut r, mut g, mut b, a) = if little_endian {
                    match alpha_info {
                        K_CG_IMAGE_ALPHA_PREMULTIPLIED_FIRST | K_CG_IMAGE_ALPHA_FIRST => {
                            (p[2], p[1], p[0], p[3])
                        }
                        K_CG_IMAGE_ALPHA_NONE_SKIP_FIRST => (p[2], p[1], p[0], 255),
                        K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST | K_CG_IMAGE_ALPHA_LAST => {
                            (p[3], p[2], p[1], p[0])
                        }
                        K_CG_IMAGE_ALPHA_NONE_SKIP_LAST => (p[3], p[2], p[1], 255),
                        _ => (p[2], p[1], p[0], p[3]),
                    }
                } else {
                    match alpha_info {
                        K_CG_IMAGE_ALPHA_PREMULTIPLIED_FIRST | K_CG_IMAGE_ALPHA_FIRST => {
                            (p[1], p[2], p[3], p[0])
                        }
                        K_CG_IMAGE_ALPHA_NONE_SKIP_FIRST => (p[1], p[2], p[3], 255),
                        K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST | K_CG_IMAGE_ALPHA_LAST => {
                            (p[0], p[1], p[2], p[3])
                        }
                        K_CG_IMAGE_ALPHA_NONE_SKIP_LAST => (p[0], p[1], p[2], 255),
                        _ => (p[0], p[1], p[2], p[3]),
                    }
                };
                if (alpha_info == K_CG_IMAGE_ALPHA_PREMULTIPLIED_FIRST
                    || alpha_info == K_CG_IMAGE_ALPHA_PREMULTIPLIED_LAST)
                    && a > 0
                    && a < 255
                {
                    let af = u16::from(a);
                    r = ((u16::from(r) * 255) / af).min(255) as u8;
                    g = ((u16::from(g) * 255) / af).min(255) as u8;
                    b = ((u16::from(b) * 255) / af).min(255) as u8;
                }
                dst_row[x * 4] = r;
                dst_row[x * 4 + 1] = g;
                dst_row[x * 4 + 2] = b;
                dst_row[x * 4 + 3] = a;
            }
        }

        let (out_rgba, out_w, out_h) = if src_w > MAX_SCREENSHOT_DIM || src_h > MAX_SCREENSHOT_DIM {
            let scale = (MAX_SCREENSHOT_DIM as f64 / src_w as f64)
                .min(MAX_SCREENSHOT_DIM as f64 / src_h as f64);
            let dw = ((src_w as f64 * scale).round() as usize).max(1);
            let dh = ((src_h as f64 * scale).round() as usize).max(1);
            (Self::downscale_rgba(&rgba, src_w, src_h, dw, dh), dw, dh)
        } else {
            (rgba, src_w, src_h)
        };

        let mut png_bytes = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png_bytes, out_w as u32, out_h as u32);
            encoder.set_color(png::ColorType::Rgba);
            encoder.set_depth(png::BitDepth::Eight);
            let mut writer = encoder
                .write_header()
                .map_err(|e| PlatformError::Other(format!("PNG header encode failed: {e}")))?;
            writer
                .write_image_data(&out_rgba)
                .map_err(|e| PlatformError::Other(format!("PNG data encode failed: {e}")))?;
        }

        let encoded = base64::engine::general_purpose::STANDARD.encode(&png_bytes);
        Ok((encoded, out_w as u32, out_h as u32))
    }

    fn downscale_rgba(src: &[u8], sw: usize, sh: usize, dw: usize, dh: usize) -> Vec<u8> {
        let mut dst = vec![0u8; dw * dh * 4];
        for dy in 0..dh {
            let fy = (dy as f64 + 0.5) * (sh as f64 / dh as f64) - 0.5;
            let sy0 = (fy.floor().max(0.0) as usize).min(sh - 1);
            let sy1 = (sy0 + 1).min(sh - 1);
            let wy = (fy - sy0 as f64).clamp(0.0, 1.0);
            for dx in 0..dw {
                let fx = (dx as f64 + 0.5) * (sw as f64 / dw as f64) - 0.5;
                let sx0 = (fx.floor().max(0.0) as usize).min(sw - 1);
                let sx1 = (sx0 + 1).min(sw - 1);
                let wx = (fx - sx0 as f64).clamp(0.0, 1.0);

                let i00 = (sy0 * sw + sx0) * 4;
                let i10 = (sy0 * sw + sx1) * 4;
                let i01 = (sy1 * sw + sx0) * 4;
                let i11 = (sy1 * sw + sx1) * 4;
                let out_i = (dy * dw + dx) * 4;

                for c in 0..4 {
                    let v00 = f64::from(src[i00 + c]);
                    let v10 = f64::from(src[i10 + c]);
                    let v01 = f64::from(src[i01 + c]);
                    let v11 = f64::from(src[i11 + c]);
                    let top = v00 * (1.0 - wx) + v10 * wx;
                    let bot = v01 * (1.0 - wx) + v11 * wx;
                    let val = top * (1.0 - wy) + bot * wy;
                    dst[out_i + c] = val.round().clamp(0.0, 255.0) as u8;
                }
            }
        }
        dst
    }

    fn post_mouse_click(x: f64, y: f64) -> Result<(), PlatformError> {
        let pt = CGPoint { x, y };
        unsafe {
            let Some(mv) = CfOwned::from_create(CGEventCreateMouseEvent(
                std::ptr::null(),
                K_CG_EVENT_MOUSE_MOVED,
                pt,
                K_CG_MOUSE_BUTTON_LEFT,
            )) else {
                return Err(PlatformError::Other(
                    "CGEventCreateMouseEvent (move) failed".to_string(),
                ));
            };
            CGEventPost(K_CG_HID_EVENT_TAP, mv.as_ptr());

            let Some(down) = CfOwned::from_create(CGEventCreateMouseEvent(
                std::ptr::null(),
                K_CG_EVENT_LEFT_MOUSE_DOWN,
                pt,
                K_CG_MOUSE_BUTTON_LEFT,
            )) else {
                return Err(PlatformError::Other(
                    "CGEventCreateMouseEvent (down) failed".to_string(),
                ));
            };
            CGEventPost(K_CG_HID_EVENT_TAP, down.as_ptr());

            let Some(up) = CfOwned::from_create(CGEventCreateMouseEvent(
                std::ptr::null(),
                K_CG_EVENT_LEFT_MOUSE_UP,
                pt,
                K_CG_MOUSE_BUTTON_LEFT,
            )) else {
                return Err(PlatformError::Other(
                    "CGEventCreateMouseEvent (up) failed".to_string(),
                ));
            };
            CGEventPost(K_CG_HID_EVENT_TAP, up.as_ptr());
        }
        Ok(())
    }

    fn post_keycode(keycode: CGKeyCode, flags: CGEventFlags) -> Result<(), PlatformError> {
        unsafe {
            let Some(down) =
                CfOwned::from_create(CGEventCreateKeyboardEvent(std::ptr::null(), keycode, true))
            else {
                return Err(PlatformError::Other(
                    "CGEventCreateKeyboardEvent (down) failed".to_string(),
                ));
            };
            CGEventSetFlags(down.as_ptr(), flags);
            CGEventPost(K_CG_HID_EVENT_TAP, down.as_ptr());

            let Some(up) =
                CfOwned::from_create(CGEventCreateKeyboardEvent(std::ptr::null(), keycode, false))
            else {
                return Err(PlatformError::Other(
                    "CGEventCreateKeyboardEvent (up) failed".to_string(),
                ));
            };
            CGEventSetFlags(up.as_ptr(), flags);
            CGEventPost(K_CG_HID_EVENT_TAP, up.as_ptr());
        }
        Ok(())
    }

    fn post_mouse_right_click(x: f64, y: f64) -> Result<(), PlatformError> {
        let pt = CGPoint { x, y };
        unsafe {
            if let Some(mv) = CfOwned::from_create(CGEventCreateMouseEvent(
                std::ptr::null(),
                K_CG_EVENT_MOUSE_MOVED,
                pt,
                K_CG_MOUSE_BUTTON_LEFT,
            )) {
                CGEventPost(K_CG_HID_EVENT_TAP, mv.as_ptr());
            }
            let Some(down) = CfOwned::from_create(CGEventCreateMouseEvent(
                std::ptr::null(),
                K_CG_EVENT_RIGHT_MOUSE_DOWN,
                pt,
                K_CG_MOUSE_BUTTON_RIGHT,
            )) else {
                return Err(PlatformError::Other(
                    "CGEventCreateMouseEvent (right down) failed".to_string(),
                ));
            };
            CGEventPost(K_CG_HID_EVENT_TAP, down.as_ptr());
            let Some(up) = CfOwned::from_create(CGEventCreateMouseEvent(
                std::ptr::null(),
                K_CG_EVENT_RIGHT_MOUSE_UP,
                pt,
                K_CG_MOUSE_BUTTON_RIGHT,
            )) else {
                return Err(PlatformError::Other(
                    "CGEventCreateMouseEvent (right up) failed".to_string(),
                ));
            };
            CGEventPost(K_CG_HID_EVENT_TAP, up.as_ptr());
        }
        Ok(())
    }

    fn post_mouse_drag(sx: f64, sy: f64, ex: f64, ey: f64) -> Result<(), PlatformError> {
        let start = CGPoint { x: sx, y: sy };
        let end = CGPoint { x: ex, y: ey };
        unsafe {
            if let Some(mv) = CfOwned::from_create(CGEventCreateMouseEvent(
                std::ptr::null(),
                K_CG_EVENT_MOUSE_MOVED,
                start,
                K_CG_MOUSE_BUTTON_LEFT,
            )) {
                CGEventPost(K_CG_HID_EVENT_TAP, mv.as_ptr());
            }
            let Some(down) = CfOwned::from_create(CGEventCreateMouseEvent(
                std::ptr::null(),
                K_CG_EVENT_LEFT_MOUSE_DOWN,
                start,
                K_CG_MOUSE_BUTTON_LEFT,
            )) else {
                return Err(PlatformError::Other(
                    "CGEventCreateMouseEvent (drag down) failed".to_string(),
                ));
            };
            CGEventPost(K_CG_HID_EVENT_TAP, down.as_ptr());
            for step in 1..=10 {
                std::thread::sleep(Duration::from_millis(30));
                let pt = CGPoint {
                    x: sx + (ex - sx) * (f64::from(step) / 10.0),
                    y: sy + (ey - sy) * (f64::from(step) / 10.0),
                };
                if let Some(drag) = CfOwned::from_create(CGEventCreateMouseEvent(
                    std::ptr::null(),
                    K_CG_EVENT_LEFT_MOUSE_DRAGGED,
                    pt,
                    K_CG_MOUSE_BUTTON_LEFT,
                )) {
                    CGEventPost(K_CG_HID_EVENT_TAP, drag.as_ptr());
                }
            }
            if let Some(up) = CfOwned::from_create(CGEventCreateMouseEvent(
                std::ptr::null(),
                K_CG_EVENT_LEFT_MOUSE_UP,
                end,
                K_CG_MOUSE_BUTTON_LEFT,
            )) {
                CGEventPost(K_CG_HID_EVENT_TAP, up.as_ptr());
            }
        }
        Ok(())
    }

    fn post_hotkey(keys: &str) -> Result<(), PlatformError> {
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
        let mut flags: CGEventFlags = 0;
        let mut seen = HashSet::new();
        for m in mods {
            if !seen.insert(m.as_str()) {
                return Err(PlatformError::Other("Unsupported shortcut".to_string()));
            }
            match m.as_str() {
                "CTRL" | "CMD" => flags |= K_CG_EVENT_FLAG_MASK_COMMAND,
                "ALT" => flags |= K_CG_EVENT_FLAG_MASK_ALTERNATE,
                "SHIFT" => flags |= K_CG_EVENT_FLAG_MASK_SHIFT,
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
            "CTRL+ALT+DELETE"
                | "CTRL+SHIFT+ESC"
                | "ALT+TAB"
                | "ALT+SHIFT+TAB"
                | "CTRL+ESC"
                | "ALT+ESC"
        ) {
            return Err(PlatformError::Other("Unsupported shortcut".to_string()));
        }
        let keycode: CGKeyCode = match key.as_str() {
            "A" => 0,
            "S" => 1,
            "D" => 2,
            "F" => 3,
            "H" => 4,
            "G" => 5,
            "Z" => 6,
            "X" => 7,
            "C" => 8,
            "V" => 9,
            "B" => 11,
            "Q" => 12,
            "W" => 13,
            "E" => 14,
            "R" => 15,
            "Y" => 16,
            "T" => 17,
            "1" => 18,
            "2" => 19,
            "3" => 20,
            "4" => 21,
            "6" => 22,
            "5" => 23,
            "9" => 25,
            "7" => 26,
            "8" => 28,
            "0" => 29,
            "O" => 31,
            "U" => 32,
            "I" => 34,
            "P" => 35,
            "ENTER" | "RETURN" => 36,
            "L" => 37,
            "J" => 38,
            "K" => 40,
            "N" => 45,
            "M" => 46,
            "TAB" => 48,
            "SPACE" => 49,
            "BACKSPACE" => 51,
            "ESC" | "ESCAPE" => 53,
            "F5" => 96,
            "F6" => 97,
            "F7" => 98,
            "F3" => 99,
            "F8" => 100,
            "F9" => 101,
            "F11" => 103,
            "F10" => 109,
            "F12" => 111,
            "INSERT" | "INS" => 114,
            "HOME" => 115,
            "PGUP" | "PAGEUP" => 116,
            "DELETE" | "DEL" => 117,
            "F4" => 118,
            "END" => 119,
            "F2" => 120,
            "PGDN" | "PAGEDOWN" => 121,
            "F1" => 122,
            "LEFT" => 123,
            "RIGHT" => 124,
            "DOWN" => 125,
            "UP" => 126,
            _ => return Err(PlatformError::Other("Unsupported shortcut".to_string())),
        };
        Self::post_keycode(keycode, flags)
    }

    fn post_unicode_text(text: &str) -> Result<(), PlatformError> {
        let utf16: Vec<u16> = text.encode_utf16().collect();
        // CGEventKeyboardSetUnicodeString supports small chunks reliably (<= 20 UTF-16 units).
        // Avoid splitting UTF-16 surrogate pairs across chunk boundaries.
        let mut idx = 0usize;
        while idx < utf16.len() {
            let mut end = (idx + 16).min(utf16.len());
            if end < utf16.len() && (0xD800..=0xDBFF).contains(&utf16[end - 1]) && end > idx + 1 {
                end -= 1;
            }
            let chunk = &utf16[idx..end];
            idx = end;
            unsafe {
                let Some(down) =
                    CfOwned::from_create(CGEventCreateKeyboardEvent(std::ptr::null(), 0, true))
                else {
                    return Err(PlatformError::Other(
                        "CGEventCreateKeyboardEvent (text down) failed".to_string(),
                    ));
                };
                CGEventKeyboardSetUnicodeString(down.as_ptr(), chunk.len(), chunk.as_ptr());
                CGEventPost(K_CG_HID_EVENT_TAP, down.as_ptr());

                let Some(up) =
                    CfOwned::from_create(CGEventCreateKeyboardEvent(std::ptr::null(), 0, false))
                else {
                    return Err(PlatformError::Other(
                        "CGEventCreateKeyboardEvent (text up) failed".to_string(),
                    ));
                };
                CGEventKeyboardSetUnicodeString(up.as_ptr(), chunk.len(), chunk.as_ptr());
                CGEventPost(K_CG_HID_EVENT_TAP, up.as_ptr());
            }
        }
        Ok(())
    }

    fn post_scroll(x: f64, y: f64, amount: i32) -> Result<(), PlatformError> {
        let clamped = amount.clamp(-10, 10);
        let pt = CGPoint { x, y };
        unsafe {
            if let Some(mv) = CfOwned::from_create(CGEventCreateMouseEvent(
                std::ptr::null(),
                K_CG_EVENT_MOUSE_MOVED,
                pt,
                K_CG_MOUSE_BUTTON_LEFT,
            )) {
                CGEventPost(K_CG_HID_EVENT_TAP, mv.as_ptr());
            }
            let Some(ev) = CfOwned::from_create(CGEventCreateScrollWheelEvent(
                std::ptr::null(),
                K_CG_SCROLL_EVENT_UNIT_LINE,
                1,
                clamped,
            )) else {
                return Err(PlatformError::Other(
                    "CGEventCreateScrollWheelEvent failed".to_string(),
                ));
            };
            CGEventPost(K_CG_HID_EVENT_TAP, ev.as_ptr());
        }
        Ok(())
    }

    fn validate_snapshot_fresh(
        snap: &DesktopSnapshot,
        snapshot_id: &str,
        cg_wid: CGWindowID,
        live_title: &str,
        live_bounds: [i32; 4],
    ) -> Result<(), PlatformError> {
        if snap.snapshot_id != snapshot_id
            || snap.window_id != cg_wid
            || snap.title != live_title
            || snap.bounds != live_bounds
            || snap.created.elapsed() > SNAPSHOT_TTL
        {
            return Err(PlatformError::Other(
                "Window observation is stale; inspect the window again".to_string(),
            ));
        }
        Ok(())
    }

    fn next_snapshot_id() -> String {
        let seq = SNAPSHOT_COUNTER.fetch_add(1, Ordering::Relaxed);
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!("snap-{ts:016x}-{seq:08x}")
    }

    fn scan_app_dir(dir: &Path, depth: usize, out: &mut HashMap<String, String>) {
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let is_dir = path.is_dir();
            if !is_dir {
                continue;
            }
            if path.extension().and_then(|e| e.to_str()) == Some("app") {
                if let Some(stem) = path.file_stem().and_then(|s| s.to_str()) {
                    let key = stem.to_string();
                    out.entry(key)
                        .or_insert_with(|| path.to_string_lossy().into_owned());
                }
            } else if depth == 0 {
                Self::scan_app_dir(&path, depth + 1, out);
            }
        }
    }

    fn find_bundle_pids(bundle_path: &Path) -> HashSet<u32> {
        let prefix = bundle_path.to_string_lossy().into_owned();
        let mut sys = System::new();
        sys.refresh_processes(ProcessesToUpdate::All, true);
        let mut pids = HashSet::new();
        for pid in sys.processes().keys() {
            let pid_u32 = pid.as_u32();
            if let Some(exe) = process_path(pid_u32) {
                if exe.starts_with(&prefix) {
                    pids.insert(pid_u32);
                }
            }
        }
        pids
    }

    fn resolve_bundle_executable(bundle_path: &Path) -> Option<PathBuf> {
        let macos_dir = bundle_path.join("Contents").join("MacOS");
        if !macos_dir.is_dir() {
            return None;
        }
        if let Some(stem) = bundle_path.file_stem().and_then(|s| s.to_str()) {
            let candidate = macos_dir.join(stem);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
        let entries = std::fs::read_dir(&macos_dir).ok()?;
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_file() {
                return Some(p);
            }
        }
        None
    }

    fn valid_app_input(app: &str) -> bool {
        !app.is_empty()
            && app
                .chars()
                .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '_' | '.' | '-' | '/' | '+'))
    }
}

impl DesktopBackend for MacDesktopBackend {
    fn set_protected_pids(&self, pids: Vec<u32>) {
        let set: HashSet<u32> = pids.into_iter().filter(|&p| p != 0).collect();
        match self.protected_pids.lock() {
            Ok(mut guard) => *guard = set,
            Err(poisoned) => *poisoned.into_inner() = set,
        }
    }

    fn list_apps(&self) -> Result<Vec<InstalledApp>, PlatformError> {
        let mut found: HashMap<String, String> = HashMap::new();
        if let Some(home) = std::env::var_os("HOME") {
            Self::scan_app_dir(&PathBuf::from(home).join("Applications"), 0, &mut found);
        }
        Self::scan_app_dir(Path::new("/Applications"), 0, &mut found);
        Self::scan_app_dir(Path::new("/System/Applications"), 0, &mut found);

        let mut list: Vec<InstalledApp> = found
            .into_iter()
            .map(|(app, path)| InstalledApp { app, path })
            .collect();
        list.sort_by_key(|a| a.app.to_ascii_lowercase());
        Ok(list)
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
        if !Self::valid_app_input(trimmed) {
            return Err(PlatformError::Other(
                "Supply one application name or bundle path, without arguments".to_string(),
            ));
        }
        if options.file.is_some() && options.url.is_some() {
            return Err(PlatformError::Other(
                "Open either a file or a url, not both".to_string(),
            ));
        }

        let lower = trimmed.to_ascii_lowercase();
        let alias = match lower.as_str() {
            "notepad" | "textedit" => "TextEdit",
            "calculator" | "calc" => "Calculator",
            "explorer" | "finder" => "Finder",
            "chrome" => "Google Chrome",
            "edge" => "Microsoft Edge",
            "vscode" => "Visual Studio Code",
            "terminal" => "Terminal",
            _ => trimmed,
        };

        let mut bundle_path: Option<PathBuf> = None;
        let candidate_path = Path::new(alias);
        if candidate_path.is_absolute() && candidate_path.exists() {
            if candidate_path.extension().and_then(|e| e.to_str()) == Some("app") {
                bundle_path = Some(candidate_path.to_path_buf());
            } else if candidate_path.is_file() {
                let child = Command::new(candidate_path).spawn()?;
                return Ok(child.id());
            }
        }

        if bundle_path.is_none() {
            let alias_lower = alias
                .strip_suffix(".app")
                .unwrap_or(alias)
                .to_ascii_lowercase();
            let apps = self.list_apps()?;
            if let Some(found) = apps
                .into_iter()
                .find(|a| a.app.to_ascii_lowercase() == alias_lower)
            {
                bundle_path = Some(PathBuf::from(found.path));
            } else if alias_lower == "finder" {
                let finder = Path::new("/System/Library/CoreServices/Finder.app");
                if finder.is_dir() {
                    bundle_path = Some(finder.to_path_buf());
                }
            }
        }

        let Some(bundle) = bundle_path else {
            return Err(PlatformError::NotFound(format!(
                "Application '{app}' not found in /Applications or ~/Applications"
            )));
        };

        let bundle_lower = bundle
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let is_browser = bundle_lower.contains("chrome") || bundle_lower.contains("edge");
        let browser_profile = if is_browser {
            std::env::var_os("HOME").and_then(|home| {
                let sub = if bundle_lower.contains("edge") {
                    "Microsoft Edge"
                } else {
                    "Google/Chrome"
                };
                browser_profile_from_local_state(
                    &PathBuf::from(home)
                        .join("Library/Application Support")
                        .join(sub)
                        .join("Local State"),
                )
            })
        } else {
            None
        };

        if let Some(ref url) = options.url {
            if !is_browser || !is_valid_http_url(url) {
                return Err(PlatformError::Other(
                    "Only chrome or edge can open a web address, and it must be http(s)"
                        .to_string(),
                ));
            }
        }
        let resolved_file = if let Some(ref file) = options.file {
            let target = Path::new(file);
            if !target.is_absolute() || !target.exists() {
                return Err(PlatformError::NotFound(
                    "File not found; give its full path".to_string(),
                ));
            }
            let target = std::fs::canonicalize(target).unwrap_or_else(|_| target.to_path_buf());
            if target.is_file() && !is_allowed_document_ext(&target) {
                return Err(PlatformError::PermissionDenied(
                    "Only documents and images can be opened this way".to_string(),
                ));
            }
            Some(target)
        } else {
            None
        };

        let before = Self::find_bundle_pids(&bundle);
        let mut cmd = Command::new("/usr/bin/open");
        if options.url.is_none() && resolved_file.is_none() {
            cmd.arg("-n");
        }
        cmd.arg("-a").arg(&bundle);
        if let Some(ref target) = resolved_file {
            cmd.arg(target);
        } else if let Some(ref url) = options.url {
            if let Some(ref prof) = browser_profile {
                cmd.arg("--args")
                    .arg(format!("--profile-directory={prof}"))
                    .arg(url);
            } else {
                cmd.arg(url);
            }
        } else if let Some(ref prof) = browser_profile {
            cmd.arg("--args").arg(format!("--profile-directory={prof}"));
        }
        let mut status = cmd.status()?;

        if !status.success() {
            status = Command::new("/usr/bin/open")
                .arg("-a")
                .arg(&bundle)
                .status()?;
        }

        if status.success() {
            for _ in 0..25 {
                let after = Self::find_bundle_pids(&bundle);
                if let Some(&new_pid) = after.difference(&before).next() {
                    return Ok(new_pid);
                }
                std::thread::sleep(Duration::from_millis(80));
            }
            if let Some(&existing_pid) = before.iter().next() {
                return Ok(existing_pid);
            }
        }

        // Fallback: direct spawn of the bundle binary if LaunchServices did not yield a PID.
        if let Some(bin) = Self::resolve_bundle_executable(&bundle) {
            let child = Command::new(bin).spawn()?;
            return Ok(child.id());
        }

        Err(PlatformError::Other(format!(
            "Failed to launch application '{}'",
            bundle.display()
        )))
    }

    fn list_windows(&self) -> Result<Vec<WindowSummary>, PlatformError> {
        let records = Self::query_cg_windows(
            K_CG_WINDOW_LIST_OPTION_ON_SCREEN_ONLY | K_CG_WINDOW_LIST_EXCLUDE_DESKTOP_ELEMENTS,
            K_CG_NULL_WINDOW_ID,
        )?;
        let mut out = Vec::new();
        for rec in records {
            if rec.layer != 0 || !rec.is_onscreen {
                continue;
            }
            if rec.rect.size.width < 10.0 || rec.rect.size.height < 10.0 {
                continue;
            }
            if self.is_protected_pid(rec.pid)
                || Self::is_protected_name(&rec.owner_name)
                || Self::is_protected_name(&rec.window_name)
            {
                continue;
            }
            let raw_title = if !rec.window_name.is_empty() {
                &rec.window_name
            } else if !rec.owner_name.is_empty() {
                &rec.owner_name
            } else {
                continue;
            };
            let title: String = raw_title.chars().take(180).collect();
            out.push(WindowSummary {
                window_id: rec.window_id.to_string(),
                title,
                pid: rec.pid,
            });
            if out.len() >= MAX_WINDOWS {
                break;
            }
        }
        Ok(out)
    }

    fn focus_window(&self, window_id: &str) -> Result<String, PlatformError> {
        Self::require_accessibility()?;
        let record = self.find_cg_window(window_id)?;
        let (ax_app, ax_win, title, _) = self.resolve_ax_window(&record, true)?;
        Self::focus_ax_window(&ax_app, &ax_win)?;
        self.clear_snapshots();
        Ok(title)
    }

    fn inspect_window(&self, window_id: &str) -> Result<DesktopInspectResult, PlatformError> {
        Self::require_accessibility()?;
        Self::require_screen_recording()?;
        let record = self.find_cg_window(window_id)?;
        let (_ax_app, ax_win, title, bounds) = self.resolve_ax_window(&record, false)?;

        let mut controls = Vec::new();
        let mut stored_controls: HashMap<String, StoredControl> = HashMap::new();
        let mut queue: VecDeque<(AxElementHandle, usize)> = VecDeque::new();
        queue.push_back((ax_win, 0));

        let mut visited = 0usize;
        while let Some((elem, depth)) = queue.pop_front() {
            if controls.len() >= MAX_CONTROLS || visited >= MAX_AX_VISITED {
                break;
            }
            visited += 1;

            if depth > 0 {
                let role_raw =
                    unsafe { Self::ax_attr_string(elem.as_ptr(), "AXRole") }.unwrap_or_default();
                let subrole_raw =
                    unsafe { Self::ax_attr_string(elem.as_ptr(), "AXSubrole") }.unwrap_or_default();

                // Never include password fields or leak their values.
                if role_raw == "AXSecureTextField" || subrole_raw == "AXSecureTextField" {
                    continue;
                }

                let hidden =
                    unsafe { Self::ax_attr_bool(elem.as_ptr(), "AXHidden") }.unwrap_or(false);
                if !hidden {
                    if let Some(c_bounds) = unsafe { Self::ax_attr_bounds(elem.as_ptr()) } {
                        let w = c_bounds[2] - c_bounds[0];
                        let h = c_bounds[3] - c_bounds[1];
                        if w > 0 && h > 0 {
                            let role = Self::normalize_role(&role_raw, &subrole_raw);
                            let name = Self::read_control_label(elem.as_ptr(), &role_raw);
                            let enabled = unsafe { Self::ax_attr_bool(elem.as_ptr(), "AXEnabled") }
                                .unwrap_or(true);
                            let key = (stored_controls.len() + 1).to_string();
                            controls.push(ControlInfo {
                                element_id: key.clone(),
                                name: name.clone(),
                                role: role.clone(),
                                bounds: c_bounds,
                                enabled,
                            });
                            stored_controls.insert(
                                key,
                                StoredControl {
                                    element: elem.clone(),
                                    name,
                                    role,
                                    bounds: c_bounds,
                                },
                            );
                        }
                    }
                }
            }

            if depth < MAX_AX_DEPTH {
                let children = unsafe { Self::ax_children(elem.as_ptr(), "AXChildren") };
                for child in children {
                    queue.push_back((child, depth + 1));
                }
            }
        }

        let (image_png_base64, width, height) = Self::capture_window_png_base64(record.window_id)?;
        let snapshot_id = Self::next_snapshot_id();

        let new_snap = DesktopSnapshot {
            snapshot_id: snapshot_id.clone(),
            window_id: record.window_id,
            title: title.clone(),
            bounds,
            width,
            height,
            controls: stored_controls,
            created: Instant::now(),
        };

        match self.snapshot.lock() {
            Ok(mut guard) => *guard = Some(new_snap),
            Err(poisoned) => *poisoned.into_inner() = Some(new_snap),
        }

        Ok(DesktopInspectResult {
            snapshot_id,
            title,
            controls,
            width,
            height,
            image_png_base64,
        })
    }

    fn validate_control(
        &self,
        window_id: &str,
        snapshot_id: &str,
        element_id: &str,
    ) -> Result<ValidatedControl, PlatformError> {
        Self::require_accessibility()?;
        let record = self.find_cg_window(window_id)?;
        let (_ax_app, _ax_win, live_title, live_bounds) = self.resolve_ax_window(&record, false)?;

        let guard = self
            .snapshot
            .lock()
            .map_err(|_| PlatformError::Other("Desktop snapshot lock poisoned".to_string()))?;
        let Some(snap) = guard.as_ref() else {
            return Err(PlatformError::Other(
                "Window observation is stale; inspect the window again".to_string(),
            ));
        };
        Self::validate_snapshot_fresh(
            snap,
            snapshot_id,
            record.window_id,
            &live_title,
            live_bounds,
        )?;

        let stored = snap
            .controls
            .get(element_id)
            .ok_or_else(|| PlatformError::NotFound("Unknown control; inspect again".to_string()))?;

        let live_role = unsafe { Self::ax_attr_string(stored.element.as_ptr(), "AXRole") };
        let live_subrole = unsafe { Self::ax_attr_string(stored.element.as_ptr(), "AXSubrole") };
        let password = Self::is_password_element(stored.element.as_ptr());

        let role = match (live_role.as_deref(), live_subrole.as_deref()) {
            (Some(r), sub) => Self::normalize_role(r, sub.unwrap_or("")),
            _ => stored.role.clone(),
        };
        let name = if password {
            String::new()
        } else {
            let live_name = Self::read_control_label(
                stored.element.as_ptr(),
                live_role.as_deref().unwrap_or(""),
            );
            if live_name.is_empty() {
                stored.name.clone()
            } else {
                live_name
            }
        };

        Ok(ValidatedControl {
            name,
            role,
            password,
        })
    }

    fn perform_action(
        &self,
        window_id: &str,
        action: DesktopAction,
    ) -> Result<String, PlatformError> {
        Self::require_accessibility()?;
        let record = self.find_cg_window(window_id)?;
        let (ax_app, ax_win, live_title, live_bounds) = self.resolve_ax_window(&record, false)?;

        let snapshot_id = action.snapshot_id().to_string();

        let (snap_bounds, snap_w, snap_h, target_elem, to_elem) = {
            let guard = self
                .snapshot
                .lock()
                .map_err(|_| PlatformError::Other("Desktop snapshot lock poisoned".to_string()))?;
            let Some(snap) = guard.as_ref() else {
                return Err(PlatformError::Other(
                    "Window observation is stale; inspect the window again".to_string(),
                ));
            };
            Self::validate_snapshot_fresh(
                snap,
                &snapshot_id,
                record.window_id,
                &live_title,
                live_bounds,
            )?;

            let lookup = |eid: Option<&str>| -> Result<Option<(AxElementHandle, String, [i32; 4])>, PlatformError> {
                match eid {
                    Some(id) => {
                        let stored = snap.controls.get(id).ok_or_else(|| {
                            PlatformError::NotFound(
                                "Unknown control; inspect the window again".to_string(),
                            )
                        })?;
                        Ok(Some((stored.element.clone(), stored.role.clone(), stored.bounds)))
                    }
                    None => Ok(None),
                }
            };

            let primary_id = match &action {
                DesktopAction::Click { element_id, .. }
                | DesktopAction::Invoke { element_id, .. }
                | DesktopAction::Select { element_id, .. }
                | DesktopAction::ReadText { element_id, .. }
                | DesktopAction::Type { element_id, .. } => Some(element_id.as_str()),
                DesktopAction::DoubleClick { element_id, .. }
                | DesktopAction::RightClick { element_id, .. }
                | DesktopAction::TypeText { element_id, .. }
                | DesktopAction::Drag { element_id, .. } => element_id.as_deref(),
                DesktopAction::ClickCoordinate { .. }
                | DesktopAction::Hotkey { .. }
                | DesktopAction::Scroll { .. } => None,
            };
            let secondary_id = match &action {
                DesktopAction::Drag { to_element_id, .. } => to_element_id.as_deref(),
                _ => None,
            };

            (
                snap.bounds,
                snap.width,
                snap.height,
                lookup(primary_id)?,
                lookup(secondary_id)?,
            )
        };

        if let DesktopAction::ReadText { .. } = &action {
            let (elem, _role, _) = target_elem.ok_or_else(|| {
                PlatformError::NotFound("Unknown control; inspect the window again".to_string())
            })?;
            if Self::is_password_element(elem.as_ptr()) {
                return Err(PlatformError::PermissionDenied(
                    "Password fields are never read".to_string(),
                ));
            }
            let text = unsafe { Self::ax_attr_string(elem.as_ptr(), "AXValue") }
                .filter(|s| !s.is_empty())
                .unwrap_or_else(|| Self::read_control_label(elem.as_ptr(), ""));
            return Ok(text.chars().take(4000).collect());
        }

        Self::focus_ax_window(&ax_app, &ax_win)?;

        let resolve_point = |elem: Option<&(AxElementHandle, String, [i32; 4])>,
                             x: Option<i32>,
                             y: Option<i32>|
         -> Result<(f64, f64), PlatformError> {
            let (px, py) = if let Some((el, _, fallback_bounds)) = elem {
                let b = unsafe { Self::ax_attr_bounds(el.as_ptr()) }.unwrap_or(*fallback_bounds);
                (
                    (f64::from(b[0]) + f64::from(b[2])) / 2.0,
                    (f64::from(b[1]) + f64::from(b[3])) / 2.0,
                )
            } else if let (Some(cx), Some(cy)) = (x, y) {
                if cx < 0
                    || cy < 0
                    || (cx as u32) >= snap_w
                    || (cy as u32) >= snap_h
                    || snap_w == 0
                    || snap_h == 0
                {
                    return Err(PlatformError::Other(
                        "Coordinates are outside the screenshot".to_string(),
                    ));
                }
                if snap_bounds[2] <= snap_bounds[0] || snap_bounds[3] <= snap_bounds[1] {
                    return Err(PlatformError::Other(
                        "Target window has invalid bounds".to_string(),
                    ));
                }
                let sx = f64::from(snap_bounds[0])
                    + (f64::from(cx) * f64::from(snap_bounds[2] - snap_bounds[0])
                        / f64::from(snap_w));
                let sy = f64::from(snap_bounds[1])
                    + (f64::from(cy) * f64::from(snap_bounds[3] - snap_bounds[1])
                        / f64::from(snap_h));
                (sx, sy)
            } else {
                return Err(PlatformError::Other(
                    "Give an element_id or screenshot coordinates".to_string(),
                ));
            };
            Self::check_not_occluded(record.window_id, px, py)?;
            Ok((px, py))
        };

        match action {
            DesktopAction::Click { .. } => {
                let (cx, cy) = resolve_point(target_elem.as_ref(), None, None)?;
                Self::post_mouse_click(cx, cy)?;
            }
            DesktopAction::Invoke { .. } => {
                let (elem, _, _) = target_elem.ok_or_else(|| {
                    PlatformError::NotFound("Unknown control; inspect the window again".to_string())
                })?;
                if !unsafe { Self::ax_perform(elem.as_ptr(), "AXPress") } {
                    return Err(PlatformError::Other(
                        "This control cannot be invoked; use click".to_string(),
                    ));
                }
            }
            DesktopAction::DoubleClick { x, y, .. } => {
                let (cx, cy) = resolve_point(target_elem.as_ref(), x, y)?;
                Self::post_mouse_click(cx, cy)?;
                std::thread::sleep(Duration::from_millis(40));
                Self::post_mouse_click(cx, cy)?;
            }
            DesktopAction::RightClick { x, y, .. } => {
                let (cx, cy) = resolve_point(target_elem.as_ref(), x, y)?;
                Self::post_mouse_right_click(cx, cy)?;
            }
            DesktopAction::Select { .. } => {
                if let Some((ref elem, _, _)) = target_elem {
                    if !unsafe { Self::ax_perform(elem.as_ptr(), "AXPress") } {
                        let (cx, cy) = resolve_point(target_elem.as_ref(), None, None)?;
                        Self::post_mouse_click(cx, cy)?;
                    }
                }
            }
            DesktopAction::ReadText { .. } => unreachable!(),
            DesktopAction::Type { text, .. } => {
                let (elem, cached_role, fallback_bounds) = target_elem.ok_or_else(|| {
                    PlatformError::NotFound("Unknown control; inspect the window again".to_string())
                })?;
                if Self::is_password_element(elem.as_ptr()) {
                    return Err(PlatformError::PermissionDenied(
                        "Enter passwords yourself".to_string(),
                    ));
                }
                let live_role = unsafe { Self::ax_attr_string(elem.as_ptr(), "AXRole") };
                let live_subrole = unsafe { Self::ax_attr_string(elem.as_ptr(), "AXSubrole") };
                let role = match (live_role.as_deref(), live_subrole.as_deref()) {
                    (Some(r), sub) => Self::normalize_role(r, sub.unwrap_or("")),
                    _ => cached_role,
                };
                let mut settable: u8 = 0;
                let can_set_value = if let Some(attr) = cf_string("AXValue") {
                    unsafe {
                        AXUIElementIsAttributeSettable(elem.as_ptr(), attr.as_ptr(), &mut settable)
                            == K_AX_ERROR_SUCCESS
                            && settable != 0
                    }
                } else {
                    false
                };
                if !matches!(role.as_str(), "textbox" | "searchbox" | "combobox") && !can_set_value
                {
                    return Err(PlatformError::Other(
                        "This control is not an editable field; use type_text".to_string(),
                    ));
                }

                unsafe {
                    Self::ax_set_bool(elem.as_ptr(), "AXFocused", true);
                }
                if !(can_set_value
                    && unsafe { Self::ax_set_string(elem.as_ptr(), "AXValue", &text) })
                {
                    let b =
                        unsafe { Self::ax_attr_bounds(elem.as_ptr()) }.unwrap_or(fallback_bounds);
                    let cx = (f64::from(b[0]) + f64::from(b[2])) / 2.0;
                    let cy = (f64::from(b[1]) + f64::from(b[3])) / 2.0;
                    Self::check_not_occluded(record.window_id, cx, cy)?;
                    Self::post_mouse_click(cx, cy)?;
                    Self::post_hotkey("CMD+A")?;
                    if text.is_empty() {
                        Self::post_keycode(51, 0)?;
                    } else {
                        Self::post_unicode_text(&text)?;
                    }
                }
            }
            DesktopAction::TypeText { text, .. } => {
                if let Some((ref elem, _, _)) = target_elem {
                    if Self::is_password_element(elem.as_ptr()) {
                        return Err(PlatformError::PermissionDenied(
                            "Enter passwords yourself".to_string(),
                        ));
                    }
                    let (cx, cy) = resolve_point(target_elem.as_ref(), None, None)?;
                    Self::post_mouse_click(cx, cy)?;
                }
                Self::post_unicode_text(&text)?;
            }
            DesktopAction::Drag {
                x, y, to_x, to_y, ..
            } => {
                let (sx, sy) = resolve_point(target_elem.as_ref(), x, y)?;
                let (ex, ey) = resolve_point(to_elem.as_ref(), to_x, to_y)?;
                Self::post_mouse_drag(sx, sy, ex, ey)?;
            }
            DesktopAction::ClickCoordinate { x, y, .. } => {
                let (px, py) = resolve_point(None, Some(x), Some(y))?;
                Self::post_mouse_click(px, py)?;
            }
            DesktopAction::Hotkey { keys, .. } => {
                Self::post_hotkey(&keys)?;
            }
            DesktopAction::Scroll { amount, .. } => {
                let cx = (f64::from(live_bounds[0]) + f64::from(live_bounds[2])) / 2.0;
                let cy = (f64::from(live_bounds[1]) + f64::from(live_bounds[3])) / 2.0;
                Self::post_scroll(cx, cy, amount)?;
            }
        }

        self.clear_snapshots();
        Ok("Action completed; inspect again to verify the result".to_string())
    }

    fn clear_snapshots(&self) {
        match self.snapshot.lock() {
            Ok(mut guard) => *guard = None,
            Err(poisoned) => *poisoned.into_inner() = None,
        }
    }
}

pub fn create_desktop_backend() -> Box<dyn DesktopBackend> {
    if let Err(e) = MacDesktopBackend::require_accessibility() {
        warn!("macOS Accessibility not currently trusted: {e}");
    }
    Box::new(MacDesktopBackend::new())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trait_objects_are_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<MacChildGuard>();
        assert_send_sync::<MacGpuBackend>();
        assert_send_sync::<MacDesktopBackend>();
    }

    #[test]
    fn child_guard_rejects_invalid_pids() {
        let guard = MacChildGuard::new(false);
        assert!(guard.assign(0).is_err());
        assert!(guard.assign(std::process::id()).is_err());
        assert!(guard.assign(u32::MAX).is_err());
        guard.close();
    }

    #[test]
    fn protected_and_browser_checks() {
        let backend = MacDesktopBackend::new();
        assert!(backend.is_protected_pid(0));
        assert!(backend.is_protected_pid(std::process::id()));
        backend.set_protected_pids(vec![0, 4242]);
        assert!(backend.is_protected_pid(4242));
        assert!(!backend.is_protected_pid(9999));

        assert!(MacDesktopBackend::is_protected_name("Orqis Studio"));
        assert!(MacDesktopBackend::is_protected_name("SecurityAgent"));
        assert!(!MacDesktopBackend::is_protected_name("TextEdit"));
    }

    #[test]
    fn role_normalization_and_vram_parsing() {
        assert_eq!(
            MacDesktopBackend::normalize_role("AXTextField", "AXSearchField"),
            "searchbox"
        );
        assert_eq!(
            MacDesktopBackend::normalize_role("AXButton", "AXTabButton"),
            "tab"
        );
        assert_eq!(
            MacDesktopBackend::normalize_role("AXSecureTextField", ""),
            "password"
        );
        assert_eq!(
            MacDesktopBackend::normalize_role("AXTextArea", ""),
            "textbox"
        );
        assert_eq!(MacGpuBackend::parse_vram_str("16 GB"), Some(16.0));
        assert_eq!(MacGpuBackend::parse_vram_str("1536 MB"), Some(1.5));
    }

    #[test]
    fn snapshot_freshness_validation() {
        let now = Instant::now();
        let snap = DesktopSnapshot {
            snapshot_id: "snap-1".to_string(),
            window_id: 77,
            title: "Notes".to_string(),
            bounds: [10, 20, 410, 320],
            width: 400,
            height: 300,
            controls: HashMap::new(),
            created: now,
        };
        assert!(MacDesktopBackend::validate_snapshot_fresh(
            &snap,
            "snap-1",
            77,
            "Notes",
            [10, 20, 410, 320]
        )
        .is_ok());
        assert!(MacDesktopBackend::validate_snapshot_fresh(
            &snap,
            "snap-2",
            77,
            "Notes",
            [10, 20, 410, 320]
        )
        .is_err());
        assert!(MacDesktopBackend::validate_snapshot_fresh(
            &snap,
            "snap-1",
            77,
            "Changed",
            [10, 20, 410, 320]
        )
        .is_err());
        assert!(MacDesktopBackend::validate_snapshot_fresh(
            &snap,
            "snap-1",
            77,
            "Notes",
            [11, 20, 410, 320]
        )
        .is_err());

        if let Some(old) = now.checked_sub(Duration::from_secs(301)) {
            let stale = DesktopSnapshot {
                created: old,
                ..snap
            };
            assert!(MacDesktopBackend::validate_snapshot_fresh(
                &stale,
                "snap-1",
                77,
                "Notes",
                [10, 20, 410, 320]
            )
            .is_err());
        }
    }

    #[test]
    fn app_input_validation_and_downscale() {
        assert!(MacDesktopBackend::valid_app_input("TextEdit"));
        assert!(MacDesktopBackend::valid_app_input(
            "/Applications/Visual Studio Code.app"
        ));
        assert!(!MacDesktopBackend::valid_app_input(""));
        assert!(!MacDesktopBackend::valid_app_input("TextEdit; rm -rf /"));

        let src = vec![255u8; 4 * 4 * 4];
        let dst = MacDesktopBackend::downscale_rgba(&src, 4, 4, 2, 2);
        assert_eq!(dst.len(), 2 * 2 * 4);
        assert!(dst.iter().all(|&b| b == 255));
    }
}
