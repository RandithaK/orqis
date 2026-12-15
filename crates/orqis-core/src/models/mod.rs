use crate::events::EventBus;
use crate::traits::{CoreError, ModelRecord};
use orqis_protocol::{CatalogEntry, ModelMeta, ModelsConfig};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DownloadStatus {
    pub key: String,
    pub file: String,
    pub received: u64,
    pub total: Option<u64>,
    pub bytes_per_s: f64,
    pub status: String,
    pub error: Option<String>,
}

#[derive(Debug)]
pub struct ModelRegistry {
    pub config: ModelsConfig,
    pub directory: PathBuf,
}

impl ModelRegistry {
    pub fn new(
        config: ModelsConfig,
        directory: PathBuf,
        _bus: Option<EventBus>,
        _overrides_path: Option<PathBuf>,
    ) -> Self {
        Self { config, directory }
    }

    pub fn list(&self) -> Vec<ModelRecord> {
        Vec::new()
    }

    pub fn get(&self, model_id: &str) -> Result<ModelRecord, CoreError> {
        Err(CoreError::NotFound(format!("Unknown model '{model_id}'")))
    }

    pub fn refresh(&mut self) {}
}

#[derive(Debug)]
pub struct DownloadManager {
    pub directory: PathBuf,
}

impl DownloadManager {
    pub fn new(directory: PathBuf, _bus: Option<EventBus>) -> Self {
        Self { directory }
    }

    pub async fn shutdown(&self) {}
}

pub fn read_gguf_meta(_path: &std::path::Path) -> Result<ModelMeta, CoreError> {
    Ok(ModelMeta::default())
}

pub fn load_models_config() -> Result<ModelsConfig, CoreError> {
    crate::config::load_yaml("models.yaml")
}

pub fn load_catalog() -> Result<Vec<CatalogEntry>, CoreError> {
    crate::config::load_yaml("catalog.yaml")
}
