pub mod downloader;
pub mod gguf;
pub mod registry;

pub use downloader::{DownloadManager, DownloadStatus, FinishCallback};
pub use gguf::{file_type_name, read_gguf, read_gguf_meta, GgufInfo, GgufValue};
pub use registry::{record_to_summary_value, slugify, ModelRegistry};

use crate::traits::CoreError;
use orqis_protocol::{CatalogEntry, ModelsConfig};
use std::path::Path;

pub fn load_models_config() -> Result<ModelsConfig, CoreError> {
    crate::config::load_models_config()
}

pub fn load_models_config_from(dir: &Path) -> Result<ModelsConfig, CoreError> {
    crate::config::load_models_config_from(dir)
}

pub fn load_catalog() -> Result<Vec<CatalogEntry>, CoreError> {
    crate::config::load_catalog()
}

pub fn load_catalog_from(dir: &Path) -> Result<Vec<CatalogEntry>, CoreError> {
    crate::config::load_catalog_from(dir)
}
