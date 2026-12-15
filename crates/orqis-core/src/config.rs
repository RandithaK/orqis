use crate::traits::CoreError;
use orqis_protocol::HardwareConfig;
use serde::de::DeserializeOwned;
use std::path::PathBuf;

pub fn config_dir() -> PathBuf {
    std::env::var_os("ORQIS_CONFIG_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("configs"))
}

pub fn data_dir() -> Result<PathBuf, CoreError> {
    let dir = std::env::var_os("ORQIS_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(".orqis"));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn models_dir() -> Result<PathBuf, CoreError> {
    let dir = std::env::var_os("ORQIS_MODELS_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("models"));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn load_yaml<T: DeserializeOwned + Default>(name: &str) -> Result<T, CoreError> {
    let path = config_dir().join(name);
    if !path.exists() {
        return Ok(T::default());
    }
    let content = std::fs::read_to_string(&path)?;
    if content.trim().is_empty() {
        return Ok(T::default());
    }
    Ok(serde_yaml_ng::from_str(&content)?)
}

pub fn load_hardware_config() -> Result<HardwareConfig, CoreError> {
    let cfg: HardwareConfig = load_yaml("hardware.yaml")?;
    cfg.validate().map_err(|e| CoreError::Validation(e.detail))?;
    Ok(cfg)
}
