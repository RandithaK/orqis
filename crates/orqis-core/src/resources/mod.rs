use crate::events::EventBus;
use crate::traits::CoreError;
use orqis_protocol::{HardwareConfig, ModelProfile, ResourceSample, SystemResponse};
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Default)]
pub struct ProfileStore {
    pub path: PathBuf,
    data: BTreeMap<String, ModelProfile>,
}

impl ProfileStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            data: BTreeMap::new(),
        }
    }

    pub fn get(&self, model_id: &str) -> Option<&ModelProfile> {
        self.data.get(model_id)
    }

    pub fn put(&mut self, model_id: impl Into<String>, profile: ModelProfile) {
        self.data.insert(model_id.into(), profile);
    }
}

#[derive(Debug)]
pub struct ResourceMonitor {
    pub config: HardwareConfig,
    pub bus: Option<EventBus>,
}

impl ResourceMonitor {
    pub fn new(config: HardwareConfig, bus: Option<EventBus>) -> Self {
        Self { config, bus }
    }

    pub fn start(&self) {}

    pub async fn stop(&self) {}

    pub fn system_info(&self) -> SystemResponse {
        SystemResponse {
            os: std::env::consts::OS.to_string(),
            cpu_name: orqis_platform::cpu_name(),
            cpu_cores: None,
            cpu_threads: None,
            ram_total_gb: 0.0,
            gpu: None,
            budgets: orqis_protocol::SystemBudgets {
                vram_gb: self.config.vram_budget_gb,
                ram_gb: self.config.ram_budget_gb,
            },
            sample_interval_s: self.config.sample_interval_s,
        }
    }

    pub fn history(&self) -> Vec<ResourceSample> {
        Vec::new()
    }
}

#[derive(Debug, Default)]
pub struct ModelManager;

impl ModelManager {
    pub async fn shutdown(&self) {}
    pub fn vram_committed(&self) -> f64 {
        0.0
    }
    pub async fn reconcile(&self) -> Result<Vec<String>, CoreError> {
        Ok(Vec::new())
    }
}

#[derive(Debug, Default)]
pub struct Profiler;

impl Profiler {
    pub fn busy(&self, _model_id: &str) -> bool {
        false
    }
}
