use crate::traits::CoreError;
use orqis_protocol::{HardwareConfig, RuntimeConfig, SettingsFile, SettingsPatch, SettingsView};
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct SettingsStore {
    pub path: PathBuf,
    pub hardware: HardwareConfig,
    pub runtime: RuntimeConfig,
    pub vram_ceiling_gb: Option<f64>,
    pub saved: SettingsFile,
}

impl SettingsStore {
    pub fn new(path: PathBuf, hardware: HardwareConfig, runtime: RuntimeConfig) -> Self {
        Self {
            path,
            hardware,
            runtime,
            vram_ceiling_gb: None,
            saved: SettingsFile::default(),
        }
    }

    pub fn set_ceiling(&mut self, ceiling_gb: f64) {
        self.vram_ceiling_gb = Some(ceiling_gb);
        if self.hardware.vram_budget_gb > ceiling_gb {
            self.hardware.vram_budget_gb = ceiling_gb;
        }
    }

    pub fn update(&mut self, _patch: SettingsPatch) -> Result<SettingsView, CoreError> {
        Ok(self.view())
    }

    pub fn view(&self) -> SettingsView {
        SettingsView {
            vram_budget_gb: self.hardware.vram_budget_gb,
            vram_ceiling_gb: self.vram_ceiling_gb,
            ram_budget_gb: self.hardware.ram_budget_gb,
            threads: self.runtime.threads,
            batch_size: self.runtime.batch_size,
            gpu_layers: self.runtime.gpu_layers,
            flash_attn: self.runtime.flash_attn,
            provider: self.runtime.provider.as_str().to_string(),
            restart_required: false,
            customised: Vec::new(),
        }
    }
}
