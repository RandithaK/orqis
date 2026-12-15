use crate::{ChildGuard, DesktopBackend, GpuBackend, NullGpu, StubChildGuard, StubDesktopBackend};

pub fn create_child_guard(_allow_breakaway: bool) -> Box<dyn ChildGuard> {
    Box::new(StubChildGuard)
}

pub fn create_gpu_backend(_gpu_index: u32) -> Box<dyn GpuBackend> {
    Box::new(NullGpu)
}

pub fn create_desktop_backend() -> Box<dyn DesktopBackend> {
    Box::new(StubDesktopBackend)
}

pub fn cpu_name() -> String {
    "Unknown CPU".to_string()
}

pub fn cpu_temperature() -> Option<f64> {
    None
}

pub fn pid_exists(_pid: u32) -> bool {
    false
}
