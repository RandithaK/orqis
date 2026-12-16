use crate::events::EventBus;
use crate::inference::fakes_active;
use crate::traits::GIB;
use orqis_platform::{GpuBackend, GpuInfo, GpuProcess, GpuReading};
use orqis_protocol::{
    GpuProcessView, HardwareConfig, ResourceSample, SystemBudgets, SystemGpuView, SystemResponse,
};
use serde_json::Value;
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use sysinfo::System;
use tokio::sync::{Mutex as AsyncMutex, Notify};
use tokio::task::JoinHandle;

/// Deterministic GPU backend matching SPEC §3.3 (`FakeGpu`).
#[derive(Debug, Clone, Default)]
pub struct FakeGpu {
    closed: Arc<AtomicBool>,
}

impl FakeGpu {
    pub fn new() -> Self {
        Self {
            closed: Arc::new(AtomicBool::new(false)),
        }
    }

    pub fn is_closed(&self) -> bool {
        self.closed.load(Ordering::SeqCst)
    }
}

impl GpuBackend for FakeGpu {
    fn info(&self) -> Option<GpuInfo> {
        Some(GpuInfo {
            name: "Fake RTX".to_string(),
            vram_total_gb: 8.0,
            driver: Some("999.99".to_string()),
        })
    }

    fn read(&self) -> GpuReading {
        GpuReading {
            util_percent: Some(42.0),
            vram_used_gb: Some(3.5),
            vram_total_gb: Some(8.0),
            temp_c: Some(61.0),
            power_w: Some(55.5),
            processes: vec![GpuProcess {
                pid: 1234,
                name: Some("llama-server.exe".to_string()),
                vram_mb: None,
            }],
        }
    }

    fn close(&self) {
        self.closed.store(true, Ordering::SeqCst);
    }
}

struct ResourceMonitorInner {
    config: RwLock<HardwareConfig>,
    bus: RwLock<Option<EventBus>>,
    gpu: Box<dyn GpuBackend>,
    sys: Mutex<System>,
    history: RwLock<VecDeque<ResourceSample>>,
    stop_notify: Notify,
    running: AtomicBool,
    task: AsyncMutex<Option<JoinHandle<()>>>,
}

impl std::fmt::Debug for ResourceMonitorInner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ResourceMonitorInner")
            .field("config", &self.config)
            .field("running", &self.running.load(Ordering::Relaxed))
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct ResourceMonitor {
    inner: Arc<ResourceMonitorInner>,
}

impl ResourceMonitor {
    pub fn new(config: HardwareConfig, bus: Option<EventBus>) -> Self {
        let gpu: Box<dyn GpuBackend> = if fakes_active() {
            Box::new(FakeGpu::new())
        } else {
            orqis_platform::create_gpu_backend(config.gpu_index)
        };
        Self::with_gpu(config, bus, gpu)
    }

    pub fn with_gpu(
        config: HardwareConfig,
        bus: Option<EventBus>,
        gpu: Box<dyn GpuBackend>,
    ) -> Self {
        let mut sys = System::new();
        sys.refresh_memory();
        sys.refresh_cpu_usage();
        let cap = config.history_len.max(2);
        Self {
            inner: Arc::new(ResourceMonitorInner {
                config: RwLock::new(config),
                bus: RwLock::new(bus),
                gpu,
                sys: Mutex::new(sys),
                history: RwLock::new(VecDeque::with_capacity(cap)),
                stop_notify: Notify::new(),
                running: AtomicBool::new(false),
                task: AsyncMutex::new(None),
            }),
        }
    }

    pub fn config(&self) -> HardwareConfig {
        self.inner
            .config
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn set_bus(&self, bus: EventBus) {
        if let Ok(mut g) = self.inner.bus.write() {
            *g = Some(bus);
        }
    }

    pub fn update_config(&self, config: HardwareConfig) {
        if let Ok(mut g) = self.inner.config.write() {
            *g = config.clone();
        }
        if let Ok(mut hist) = self.inner.history.write() {
            let cap = config.history_len.max(2);
            while hist.len() > cap {
                hist.pop_front();
            }
        }
    }

    pub fn update_budgets(&self, vram_gb: f64, ram_gb: f64) {
        if let Ok(mut g) = self.inner.config.write() {
            g.vram_budget_gb = vram_gb;
            g.ram_budget_gb = ram_gb;
        }
    }

    pub fn gpu_info(&self) -> Option<SystemGpuView> {
        self.inner.gpu.info().map(|g| SystemGpuView {
            name: g.name,
            vram_total_gb: g.vram_total_gb,
            driver: g.driver,
        })
    }

    pub fn system_info(&self) -> SystemResponse {
        let cfg = self.config();
        let (cpu_cores, cpu_threads, ram_total_gb) = match self.inner.sys.lock() {
            Ok(mut sys) => {
                sys.refresh_memory();
                sys.refresh_cpu_usage();
                let cores = sys.physical_core_count();
                let threads = sys.cpus().len();
                let ram = sys.total_memory() as f64 / (GIB as f64);
                (cores, if threads > 0 { Some(threads) } else { None }, ram)
            }
            Err(_) => (None, None, 0.0),
        };
        let os_name = match (System::name(), System::os_version()) {
            (Some(n), Some(v)) if !v.is_empty() => format!("{n} {v}"),
            (Some(n), _) => n,
            _ => std::env::consts::OS.to_string(),
        };
        SystemResponse {
            os: os_name,
            cpu_name: orqis_platform::cpu_name(),
            cpu_cores,
            cpu_threads,
            ram_total_gb,
            gpu: self.gpu_info(),
            budgets: SystemBudgets {
                vram_gb: cfg.vram_budget_gb,
                ram_gb: cfg.ram_budget_gb,
            },
            sample_interval_s: cfg.sample_interval_s,
        }
    }

    pub fn sample(&self) -> ResourceSample {
        let ts = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs_f64())
            .unwrap_or(0.0);

        let (cpu_percent, ram_used_gb, ram_total_gb) = match self.inner.sys.lock() {
            Ok(mut sys) => {
                sys.refresh_memory();
                sys.refresh_cpu_usage();
                let cpu = (sys.global_cpu_usage() as f64).clamp(0.0, 100.0);
                let total = sys.total_memory();
                let avail = sys.available_memory();
                let used = if total >= avail && avail > 0 {
                    total - avail
                } else {
                    sys.used_memory()
                };
                (
                    cpu,
                    used as f64 / (GIB as f64),
                    total as f64 / (GIB as f64),
                )
            }
            Err(_) => (0.0, 0.0, 0.0),
        };

        let gpu = self.inner.gpu.read();
        let gpu_processes = gpu
            .processes
            .into_iter()
            .map(|p| GpuProcessView {
                pid: p.pid,
                name: p.name,
                vram_mb: p.vram_mb,
            })
            .collect();

        ResourceSample {
            ts,
            cpu_percent,
            ram_used_gb,
            ram_total_gb,
            gpu_util_percent: gpu.util_percent,
            vram_used_gb: gpu.vram_used_gb,
            vram_total_gb: gpu.vram_total_gb,
            gpu_temp_c: gpu.temp_c,
            gpu_power_w: gpu.power_w,
            cpu_temp_c: orqis_platform::cpu_temperature(),
            gpu_processes,
        }
    }

    fn record_sample(&self, sample: ResourceSample) {
        let cap = self.config().history_len.max(2);
        if let Ok(mut hist) = self.inner.history.write() {
            while hist.len() >= cap {
                hist.pop_front();
            }
            hist.push_back(sample.clone());
        }
        if let Ok(bus_guard) = self.inner.bus.read() {
            if let Some(bus) = bus_guard.as_ref() {
                let payload = serde_json::to_value(&sample).unwrap_or(Value::Null);
                bus.publish("resources.sample", payload);
            }
        }
    }

    pub fn latest(&self) -> Option<ResourceSample> {
        self.inner
            .history
            .read()
            .ok()
            .and_then(|h| h.back().cloned())
    }

    pub fn history(&self) -> Vec<ResourceSample> {
        self.inner
            .history
            .read()
            .map(|h| h.iter().cloned().collect())
            .unwrap_or_default()
    }

    pub fn start(&self) {
        if self
            .inner
            .running
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        let Ok(handle) = tokio::runtime::Handle::try_current() else {
            self.inner.running.store(false, Ordering::SeqCst);
            return;
        };
        let monitor = self.clone();
        let join = handle.spawn(async move {
            while monitor.inner.running.load(Ordering::SeqCst) {
                let started = Instant::now();
                let mon_blocking = monitor.clone();
                match tokio::task::spawn_blocking(move || mon_blocking.sample()).await {
                    Ok(sample) => monitor.record_sample(sample),
                    Err(e) => tracing::warn!("resource sample task failed: {e}"),
                }
                let interval_s = monitor.config().sample_interval_s.max(0.01);
                let interval = Duration::from_secs_f64(interval_s);
                let sleep_dur = interval.saturating_sub(started.elapsed());
                tokio::select! {
                    _ = monitor.inner.stop_notify.notified() => break,
                    _ = tokio::time::sleep(sleep_dur) => {}
                }
            }
        });
        if let Ok(mut slot) = self.inner.task.try_lock() {
            *slot = Some(join);
        }
    }

    pub async fn stop(&self) {
        self.inner.running.store(false, Ordering::SeqCst);
        self.inner.stop_notify.notify_waiters();
        let handle = self.inner.task.lock().await.take();
        if let Some(join) = handle {
            let _ = join.await;
        }
        self.inner.gpu.close();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use orqis_platform::NullGpu;

    #[test]
    fn sample_with_fake_gpu_and_null_gpu() {
        let cfg = HardwareConfig::default();
        let fake_gpu = FakeGpu::new();
        let mon = ResourceMonitor::with_gpu(cfg.clone(), None, Box::new(fake_gpu));
        let s = mon.sample();
        assert!((0.0..=100.0).contains(&s.cpu_percent));
        assert!(s.ram_total_gb > 0.0);
        assert_eq!(s.gpu_util_percent, Some(42.0));
        assert_eq!(s.vram_used_gb, Some(3.5));
        assert_eq!(s.gpu_temp_c, Some(61.0));
        assert_eq!(s.gpu_power_w, Some(55.5));
        assert_eq!(s.gpu_processes.len(), 1);
        assert_eq!(
            s.gpu_processes[0].name.as_deref(),
            Some("llama-server.exe")
        );

        let info = mon.system_info();
        assert_eq!(info.gpu.as_ref().unwrap().name, "Fake RTX");

        let null_mon = ResourceMonitor::with_gpu(cfg, None, Box::new(NullGpu));
        let ns = null_mon.sample();
        assert_eq!(ns.gpu_util_percent, None);
        assert_eq!(ns.vram_used_gb, None);
        assert!(ns.gpu_processes.is_empty());
        assert!(null_mon.system_info().gpu.is_none());
    }

    #[tokio::test]
    async fn monitor_loop_caps_history_and_publishes() {
        let cfg = HardwareConfig {
            gpu_index: 0,
            vram_budget_gb: 8.0,
            ram_budget_gb: 32.0,
            sample_interval_s: 0.02,
            history_len: 3,
        };
        let bus = EventBus::default();
        let sub = bus.subscribe();
        let gpu = FakeGpu::new();
        let gpu_ref = gpu.clone();
        let mon = ResourceMonitor::with_gpu(cfg, Some(bus), Box::new(gpu));
        mon.start();
        let ev = tokio::time::timeout(Duration::from_secs(2), sub.recv())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ev.event_type, "resources.sample");
        assert_eq!(ev.data["vram_used_gb"], serde_json::json!(3.5));

        tokio::time::sleep(Duration::from_millis(120)).await;
        mon.stop().await;
        assert!(mon.history().len() <= 3);
        assert!(!mon.history().is_empty());
        assert!(mon.latest().is_some());
        assert!(gpu_ref.is_closed());
    }
}
