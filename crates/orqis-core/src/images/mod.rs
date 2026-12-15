use crate::events::EventBus;
use crate::traits::{CoreError, ImageHook};
use async_trait::async_trait;
use orqis_protocol::ImageConfig;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ImageRequest {
    pub prompt: String,
    pub model: Option<String>,
    pub negative_prompt: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub steps: Option<u32>,
    pub guidance: Option<f64>,
    pub seed: Option<u64>,
}

#[derive(Debug)]
pub struct ImageService {
    pub data_dir: PathBuf,
    pub models_dir: PathBuf,
    pub config: ImageConfig,
    pub bus: EventBus,
}

impl ImageService {
    pub fn new(data_dir: PathBuf, models_root: PathBuf, bus: EventBus, config: ImageConfig) -> Self {
        Self {
            data_dir,
            models_dir: models_root.join("images"),
            config,
            bus,
        }
    }

    pub fn runtime_ready(&self) -> bool {
        false
    }

    pub fn ready(&self) -> bool {
        false
    }

    pub async fn shutdown(&self) {}
}

#[async_trait]
impl ImageHook for ImageService {
    fn is_ready(&self) -> bool {
        self.ready()
    }

    fn resident_vram_gb(&self) -> f64 {
        0.0
    }

    async fn before_llm_load(&self, _model_id: &str) -> Result<(), CoreError> {
        Ok(())
    }

    async fn generate_for_tool(
        &self,
        _prompt: &str,
        _negative_prompt: &str,
        _width: Option<u32>,
        _height: Option<u32>,
        _steps: Option<u32>,
        _seed: Option<u64>,
        _out_path: &Path,
        _folder: Option<&str>,
    ) -> Result<Value, CoreError> {
        Err(CoreError::Image("ImageService stub".to_string()))
    }
}
