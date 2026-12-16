use crate::events::EventBus;
use crate::traits::CoreError;
use orqis_protocol::{
    HardwareConfig, ProviderKind, RuntimeConfig, SettingsFile, SettingsPatch, SettingsView,
};
use std::path::PathBuf;
use std::sync::{Arc, RwLock};
use tracing::warn;

#[derive(Debug)]
struct SettingsInner {
    path: PathBuf,
    hardware: Arc<RwLock<HardwareConfig>>,
    extra_hardware: Vec<Arc<RwLock<HardwareConfig>>>,
    runtime: Arc<RwLock<RuntimeConfig>>,
    vram_ceiling_gb: Option<f64>,
    flash_attn_at_start: bool,
    saved: SettingsFile,
    bus: Option<EventBus>,
}

/// Applies saved overrides (`.orqis/settings.json`) to shared hardware and runtime configs.
#[derive(Debug, Clone)]
pub struct SettingsStore {
    inner: Arc<RwLock<SettingsInner>>,
}

fn round_tenth(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn load_saved_settings(path: &PathBuf) -> SettingsFile {
    if !path.is_file() {
        return SettingsFile::default();
    }
    let text = match std::fs::read_to_string(path) {
        Ok(t) => t,
        Err(e) => {
            warn!("Ignoring unreadable {}: {}", path.display(), e);
            return SettingsFile::default();
        }
    };
    let patch: SettingsPatch = match serde_json::from_str(&text) {
        Ok(p) => p,
        Err(e) => {
            warn!("Ignoring invalid {}: {}", path.display(), e);
            return SettingsFile::default();
        }
    };
    if let Err(e) = patch.validate() {
        warn!("Ignoring out-of-bounds {}: {}", path.display(), e.detail);
        return SettingsFile::default();
    }
    SettingsFile {
        vram_budget_gb: patch.vram_budget_gb,
        ram_budget_gb: patch.ram_budget_gb,
        threads: patch.threads,
        batch_size: patch.batch_size,
        gpu_layers: patch.gpu_layers.map(|g| g as u32),
        flash_attn: patch.flash_attn,
    }
}

impl SettingsStore {
    pub fn new(path: PathBuf, hardware: HardwareConfig, runtime: RuntimeConfig) -> Self {
        Self::new_shared(
            path,
            Arc::new(RwLock::new(hardware)),
            Arc::new(RwLock::new(runtime)),
            None,
        )
    }

    pub fn new_shared(
        path: PathBuf,
        hardware: Arc<RwLock<HardwareConfig>>,
        runtime: Arc<RwLock<RuntimeConfig>>,
        bus: Option<EventBus>,
    ) -> Self {
        let saved = load_saved_settings(&path);
        let mut inner = SettingsInner {
            path,
            hardware,
            extra_hardware: Vec::new(),
            runtime,
            vram_ceiling_gb: None,
            flash_attn_at_start: false,
            saved: saved.clone(),
            bus,
        };
        Self::apply_file(&mut inner, &saved);
        inner.flash_attn_at_start = inner
            .runtime
            .read()
            .map(|r| r.flash_attn)
            .unwrap_or(true);
        Self {
            inner: Arc::new(RwLock::new(inner)),
        }
    }

    pub fn with_bus(self, bus: EventBus) -> Self {
        self.set_bus(bus);
        self
    }

    pub fn set_bus(&self, bus: EventBus) {
        if let Ok(mut guard) = self.inner.write() {
            guard.bus = Some(bus);
        }
    }

    pub fn add_hardware_view(&self, hw: Arc<RwLock<HardwareConfig>>) {
        if let Ok(mut guard) = self.inner.write() {
            let current = guard.hardware.read().map(|h| h.clone()).ok();
            if let Some(cur) = current {
                if let Ok(mut target) = hw.write() {
                    target.vram_budget_gb = cur.vram_budget_gb;
                    target.ram_budget_gb = cur.ram_budget_gb;
                }
            }
            guard.extra_hardware.push(hw);
        }
    }

    pub fn hardware_handle(&self) -> Arc<RwLock<HardwareConfig>> {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .hardware
            .clone()
    }

    pub fn runtime_handle(&self) -> Arc<RwLock<RuntimeConfig>> {
        self.inner
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .runtime
            .clone()
    }

    pub fn hardware(&self) -> HardwareConfig {
        self.hardware_handle()
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn runtime(&self) -> RuntimeConfig {
        self.runtime_handle()
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn set_ceiling(&self, ceiling_gb: f64) {
        let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
        guard.vram_ceiling_gb = Some(ceiling_gb);
        let exceeds = guard
            .hardware
            .read()
            .map(|h| h.vram_budget_gb > ceiling_gb)
            .unwrap_or(false);
        if exceeds {
            Self::set_hardware_field(&guard, true, ceiling_gb);
        }
    }

    pub fn update(&self, patch: SettingsPatch) -> Result<SettingsView, CoreError> {
        patch
            .validate()
            .map_err(|e| CoreError::Validation(e.detail))?;

        let (view, bus) = {
            let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
            let mut vram = patch.vram_budget_gb;
            if let (Some(val), Some(ceiling)) = (vram, guard.vram_ceiling_gb) {
                vram = Some(val.min(ceiling));
            }
            let delta = SettingsFile {
                vram_budget_gb: vram,
                ram_budget_gb: patch.ram_budget_gb,
                threads: patch.threads,
                batch_size: patch.batch_size,
                gpu_layers: patch.gpu_layers.map(|g| g as u32),
                flash_attn: patch.flash_attn,
            };
            Self::apply_file(&mut guard, &delta);
            Self::merge_saved(&mut guard.saved, &delta);
            if let Some(parent) = guard.path.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
            let json = serde_json::to_string_pretty(&guard.saved)?;
            std::fs::write(&guard.path, json)?;
            let view = Self::build_view(&guard);
            (view, guard.bus.clone())
        };

        if let Some(bus) = bus {
            if let Ok(data) = serde_json::to_value(&view) {
                bus.publish("settings.changed", data);
            }
        }
        Ok(view)
    }

    pub fn view(&self) -> SettingsView {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        Self::build_view(&guard)
    }

    fn set_hardware_field(inner: &SettingsInner, is_vram: bool, value: f64) {
        if let Ok(mut hw) = inner.hardware.write() {
            if is_vram {
                hw.vram_budget_gb = value;
            } else {
                hw.ram_budget_gb = value;
            }
        }
        for extra in &inner.extra_hardware {
            if let Ok(mut hw) = extra.write() {
                if is_vram {
                    hw.vram_budget_gb = value;
                } else {
                    hw.ram_budget_gb = value;
                }
            }
        }
    }

    fn apply_file(inner: &mut SettingsInner, values: &SettingsFile) {
        if let Some(v) = values.vram_budget_gb {
            Self::set_hardware_field(inner, true, round_tenth(v));
        }
        if let Some(r) = values.ram_budget_gb {
            Self::set_hardware_field(inner, false, round_tenth(r));
        }
        if let Ok(mut rt) = inner.runtime.write() {
            if let Some(t) = values.threads {
                rt.threads = t;
            }
            if let Some(b) = values.batch_size {
                rt.batch_size = b;
            }
            if let Some(g) = values.gpu_layers {
                rt.gpu_layers = g;
            }
            if let Some(f) = values.flash_attn {
                rt.flash_attn = f;
            }
        }
    }

    fn merge_saved(saved: &mut SettingsFile, delta: &SettingsFile) {
        if delta.vram_budget_gb.is_some() {
            saved.vram_budget_gb = delta.vram_budget_gb;
        }
        if delta.ram_budget_gb.is_some() {
            saved.ram_budget_gb = delta.ram_budget_gb;
        }
        if delta.threads.is_some() {
            saved.threads = delta.threads;
        }
        if delta.batch_size.is_some() {
            saved.batch_size = delta.batch_size;
        }
        if delta.gpu_layers.is_some() {
            saved.gpu_layers = delta.gpu_layers;
        }
        if delta.flash_attn.is_some() {
            saved.flash_attn = delta.flash_attn;
        }
    }

    fn build_view(inner: &SettingsInner) -> SettingsView {
        let hw = inner.hardware.read().unwrap_or_else(|e| e.into_inner());
        let rt = inner.runtime.read().unwrap_or_else(|e| e.into_inner());
        let restart = rt.provider == ProviderKind::Ollama && rt.flash_attn != inner.flash_attn_at_start;
        let mut customised = Vec::new();
        if inner.saved.batch_size.is_some() {
            customised.push("batch_size".to_string());
        }
        if inner.saved.flash_attn.is_some() {
            customised.push("flash_attn".to_string());
        }
        if inner.saved.gpu_layers.is_some() {
            customised.push("gpu_layers".to_string());
        }
        if inner.saved.ram_budget_gb.is_some() {
            customised.push("ram_budget_gb".to_string());
        }
        if inner.saved.threads.is_some() {
            customised.push("threads".to_string());
        }
        if inner.saved.vram_budget_gb.is_some() {
            customised.push("vram_budget_gb".to_string());
        }
        SettingsView {
            vram_budget_gb: hw.vram_budget_gb,
            vram_ceiling_gb: inner.vram_ceiling_gb,
            ram_budget_gb: hw.ram_budget_gb,
            threads: rt.threads,
            batch_size: rt.batch_size,
            gpu_layers: rt.gpu_layers,
            flash_attn: rt.flash_attn,
            provider: rt.provider.as_str().to_string(),
            restart_required: restart,
            customised,
        }
    }
}
