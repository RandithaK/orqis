use crate::traits::CoreError;
use orqis_protocol::{
    AgentSpec, CatalogEntry, HardwareConfig, ImageConfig, ModelsConfig, OrchestrationConfig,
    ToolsConfig,
};
use serde::de::DeserializeOwned;
use std::path::{Path, PathBuf};

pub fn config_dir() -> PathBuf {
    std::env::var_os("ORQIS_CONFIG_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("configs"))
}

pub fn data_dir() -> Result<PathBuf, CoreError> {
    let dir = std::env::var_os("ORQIS_DATA_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from(".orqis"));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn models_dir() -> Result<PathBuf, CoreError> {
    let dir = std::env::var_os("ORQIS_MODELS_DIR")
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("models"));
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

pub fn load_yaml<T: DeserializeOwned + Default>(name: &str) -> Result<T, CoreError> {
    load_yaml_from(&config_dir(), name)
}

pub fn load_yaml_from<T: DeserializeOwned + Default>(
    dir: &Path,
    name: &str,
) -> Result<T, CoreError> {
    let path = dir.join(name);
    if !path.exists() {
        return Ok(T::default());
    }
    let content = std::fs::read_to_string(&path)?;
    if content.trim().is_empty() {
        return Ok(T::default());
    }
    let val: serde_yaml_ng::Value = serde_yaml_ng::from_str(&content)?;
    if val.is_null() {
        return Ok(T::default());
    }
    Ok(serde_yaml_ng::from_value(val)?)
}

pub fn load_hardware_config() -> Result<HardwareConfig, CoreError> {
    load_hardware_config_from(&config_dir())
}

pub fn load_models_config() -> Result<ModelsConfig, CoreError> {
    load_models_config_from(&config_dir())
}

pub fn load_catalog() -> Result<Vec<CatalogEntry>, CoreError> {
    load_catalog_from(&config_dir())
}

pub fn load_agents_config() -> Result<Vec<AgentSpec>, CoreError> {
    load_agents_config_from(&config_dir())
}

pub fn load_orchestration_config() -> Result<OrchestrationConfig, CoreError> {
    load_orchestration_config_from(&config_dir())
}

pub fn load_tools_config() -> Result<ToolsConfig, CoreError> {
    load_tools_config_from(&config_dir())
}

pub fn load_images_config() -> Result<ImageConfig, CoreError> {
    load_images_config_from(&config_dir())
}

pub fn load_hardware_config_from(dir: &Path) -> Result<HardwareConfig, CoreError> {
    let cfg: HardwareConfig = load_yaml_from(dir, "hardware.yaml")?;
    validate_hardware_config(&cfg)?;
    Ok(cfg)
}

pub fn load_models_config_from(dir: &Path) -> Result<ModelsConfig, CoreError> {
    let cfg: ModelsConfig = load_yaml_from(dir, "models.yaml")?;
    validate_models_config(&cfg)?;
    Ok(cfg)
}

pub fn load_catalog_from(dir: &Path) -> Result<Vec<CatalogEntry>, CoreError> {
    let entries: Vec<CatalogEntry> = load_yaml_from(dir, "catalog.yaml")?;
    validate_catalog(&entries)?;
    Ok(entries)
}

pub fn load_agents_config_from(dir: &Path) -> Result<Vec<AgentSpec>, CoreError> {
    let agents: Vec<AgentSpec> = load_yaml_from(dir, "agents.yaml")?;
    validate_agents(&agents)?;
    Ok(agents)
}

pub fn load_orchestration_config_from(dir: &Path) -> Result<OrchestrationConfig, CoreError> {
    let cfg: OrchestrationConfig = load_yaml_from(dir, "orchestration.yaml")?;
    validate_orchestration_config(&cfg)?;
    Ok(cfg)
}

pub fn load_tools_config_from(dir: &Path) -> Result<ToolsConfig, CoreError> {
    let cfg: ToolsConfig = load_yaml_from(dir, "tools.yaml")?;
    validate_tools_config(&cfg)?;
    Ok(cfg)
}

pub fn load_images_config_from(dir: &Path) -> Result<ImageConfig, CoreError> {
    let cfg: ImageConfig = load_yaml_from(dir, "images.yaml")?;
    validate_images_config(&cfg)?;
    Ok(cfg)
}

pub fn resolve_llama_server_path(raw: &str, base_dir: &Path) -> PathBuf {
    let p = Path::new(raw);
    let candidate = if p.is_absolute() {
        p.to_path_buf()
    } else {
        base_dir.join(p)
    };
    #[cfg(not(windows))]
    {
        if !candidate.exists() {
            if let Some(stem) = candidate.to_str().and_then(|s| s.strip_suffix(".exe")) {
                let unix_cand = PathBuf::from(stem);
                if unix_cand.exists() {
                    return unix_cand;
                }
            }
        }
    }
    #[cfg(windows)]
    {
        if !candidate.exists() && candidate.extension().is_none() {
            let win_cand = candidate.with_extension("exe");
            if win_cand.exists() {
                return win_cand;
            }
        }
    }
    candidate
}

pub fn validate_hardware_config(cfg: &HardwareConfig) -> Result<(), CoreError> {
    cfg.validate().map_err(|e| CoreError::Validation(e.detail))
}

pub fn validate_models_config(cfg: &ModelsConfig) -> Result<(), CoreError> {
    let rt = &cfg.runtime;
    if rt.ollama_port == 0 {
        return Err(CoreError::Validation(
            "runtime.ollama_port must be > 0".to_string(),
        ));
    }
    if rt.base_port == 0 {
        return Err(CoreError::Validation(
            "runtime.base_port must be > 0".to_string(),
        ));
    }
    if rt.host.trim().is_empty() {
        return Err(CoreError::Validation(
            "runtime.host must not be empty".to_string(),
        ));
    }
    if rt.llama_server.trim().is_empty() {
        return Err(CoreError::Validation(
            "runtime.llama_server must not be empty".to_string(),
        ));
    }
    if rt.threads == 0 {
        return Err(CoreError::Validation(
            "runtime.threads must be >= 1".to_string(),
        ));
    }
    if rt.batch_size == 0 {
        return Err(CoreError::Validation(
            "runtime.batch_size must be >= 1".to_string(),
        ));
    }
    if !rt.startup_timeout_s.is_finite() || rt.startup_timeout_s <= 0.0 {
        return Err(CoreError::Validation(
            "runtime.startup_timeout_s must be > 0".to_string(),
        ));
    }
    if !rt.vram_overhead_gb.is_finite() || rt.vram_overhead_gb < 0.0 {
        return Err(CoreError::Validation(
            "runtime.vram_overhead_gb must be >= 0".to_string(),
        ));
    }
    for m in &cfg.models {
        if m.id.trim().is_empty() {
            return Err(CoreError::Validation(
                "model.id must not be empty".to_string(),
            ));
        }
        if m.name.trim().is_empty() {
            return Err(CoreError::Validation(format!(
                "model '{}' name must not be empty",
                m.id
            )));
        }
        if m.file.trim().is_empty() {
            return Err(CoreError::Validation(format!(
                "model '{}' file must not be empty",
                m.id
            )));
        }
        if m.ctx == 0 {
            return Err(CoreError::Validation(format!(
                "model '{}' ctx must be >= 1",
                m.id
            )));
        }
    }
    Ok(())
}

pub fn validate_catalog(entries: &[CatalogEntry]) -> Result<(), CoreError> {
    for c in entries {
        if c.id.trim().is_empty() {
            return Err(CoreError::Validation(
                "catalog entry id must not be empty".to_string(),
            ));
        }
        if c.repo.trim().is_empty() || c.file.trim().is_empty() {
            return Err(CoreError::Validation(format!(
                "catalog entry '{}' repo and file must not be empty",
                c.id
            )));
        }
        if !c.size_gb.is_finite() || c.size_gb <= 0.0 {
            return Err(CoreError::Validation(format!(
                "catalog entry '{}' size_gb must be > 0",
                c.id
            )));
        }
        if c.ctx == 0 {
            return Err(CoreError::Validation(format!(
                "catalog entry '{}' ctx must be >= 1",
                c.id
            )));
        }
    }
    Ok(())
}

pub fn validate_agents(agents: &[AgentSpec]) -> Result<(), CoreError> {
    for a in agents {
        if a.id.trim().is_empty() || a.name.trim().is_empty() || a.model.trim().is_empty() {
            return Err(CoreError::Validation(format!(
                "agent '{}' must have non-empty id, name, and model",
                a.id
            )));
        }
    }
    Ok(())
}

pub fn validate_orchestration_config(cfg: &OrchestrationConfig) -> Result<(), CoreError> {
    if !matches!(cfg.router.as_str(), "static" | "adaptive" | "greedy") {
        return Err(CoreError::Validation(format!(
            "orchestration.router '{}' must be static, adaptive, or greedy",
            cfg.router
        )));
    }
    if !matches!(cfg.residency_policy.as_str(), "workflow" | "lru" | "static") {
        return Err(CoreError::Validation(format!(
            "orchestration.residency_policy '{}' must be workflow, lru, or static",
            cfg.residency_policy
        )));
    }
    if cfg.max_plan_steps == 0 || cfg.step_tool_rounds == 0 || cfg.step_max_tokens == 0 {
        return Err(CoreError::Validation(
            "orchestration step limits must be >= 1".to_string(),
        ));
    }
    Ok(())
}

pub fn validate_tools_config(cfg: &ToolsConfig) -> Result<(), CoreError> {
    let l = &cfg.limits;
    if !l.python_timeout_s.is_finite()
        || l.python_timeout_s <= 0.0
        || !l.shell_timeout_s.is_finite()
        || l.shell_timeout_s <= 0.0
        || !l.approval_timeout_s.is_finite()
        || l.approval_timeout_s <= 0.0
    {
        return Err(CoreError::Validation(
            "tools.limits timeouts must be > 0".to_string(),
        ));
    }
    if l.max_output_chars == 0 || l.max_read_bytes == 0 || l.max_tool_steps == 0 {
        return Err(CoreError::Validation(
            "tools.limits max_* bounds must be >= 1".to_string(),
        ));
    }
    Ok(())
}

pub fn validate_images_config(cfg: &ImageConfig) -> Result<(), CoreError> {
    if cfg.output_folder.trim().is_empty() {
        return Err(CoreError::Validation(
            "images.output_folder must not be empty".to_string(),
        ));
    }
    if !cfg.idle_release_s.is_finite() || cfg.idle_release_s <= 0.0 {
        return Err(CoreError::Validation(
            "images.idle_release_s must be > 0".to_string(),
        ));
    }
    for m in &cfg.models {
        if m.id.trim().is_empty() || m.repo.trim().is_empty() {
            return Err(CoreError::Validation(format!(
                "image model '{}' must have non-empty id and repo",
                m.id
            )));
        }
        if m.width < 64 || m.height < 64 {
            return Err(CoreError::Validation(format!(
                "image model '{}' width/height must be >= 64",
                m.id
            )));
        }
        if m.steps == 0 || m.max_steps == 0 {
            return Err(CoreError::Validation(format!(
                "image model '{}' steps and max_steps must be >= 1",
                m.id
            )));
        }
        if !m.size_gb.is_finite()
            || m.size_gb < 0.0
            || !m.vram_gb.is_finite()
            || m.vram_gb < 0.0
            || !m.guidance.is_finite()
            || m.guidance < 0.0
        {
            return Err(CoreError::Validation(format!(
                "image model '{}' numeric bounds must be finite and >= 0",
                m.id
            )));
        }
    }
    Ok(())
}

/// Unified store loading and validating all 7 `configs/*.yaml` files.
#[derive(Debug, Clone)]
pub struct ConfigStore {
    pub config_dir: PathBuf,
    pub hardware: HardwareConfig,
    pub models: ModelsConfig,
    pub catalog: Vec<CatalogEntry>,
    pub agents: Vec<AgentSpec>,
    pub orchestration: OrchestrationConfig,
    pub tools: ToolsConfig,
    pub images: ImageConfig,
}

impl ConfigStore {
    pub fn load() -> Result<Self, CoreError> {
        Self::load_from(config_dir())
    }

    pub fn load_from(dir: impl Into<PathBuf>) -> Result<Self, CoreError> {
        let config_dir = dir.into();
        let hardware = load_hardware_config_from(&config_dir)?;
        let models = load_models_config_from(&config_dir)?;
        let catalog = load_catalog_from(&config_dir)?;
        let agents = load_agents_config_from(&config_dir)?;
        let orchestration = load_orchestration_config_from(&config_dir)?;
        let tools = load_tools_config_from(&config_dir)?;
        let images = load_images_config_from(&config_dir)?;
        Ok(Self {
            config_dir,
            hardware,
            models,
            catalog,
            agents,
            orchestration,
            tools,
            images,
        })
    }

    pub fn llama_server_path(&self, base_dir: &Path) -> PathBuf {
        resolve_llama_server_path(&self.models.runtime.llama_server, base_dir)
    }

    pub fn validate(&self) -> Result<(), CoreError> {
        validate_hardware_config(&self.hardware)?;
        validate_models_config(&self.models)?;
        validate_catalog(&self.catalog)?;
        validate_agents(&self.agents)?;
        validate_orchestration_config(&self.orchestration)?;
        validate_tools_config(&self.tools)?;
        validate_images_config(&self.images)?;
        Ok(())
    }
}
