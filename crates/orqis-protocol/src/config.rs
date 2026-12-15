use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use crate::error::DomainError;

fn default_true() -> bool {
    true
}

// ---- 1. hardware.yaml -------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct HardwareConfig {
    pub gpu_index: u32,
    pub vram_budget_gb: f64,
    pub ram_budget_gb: f64,
    pub sample_interval_s: f64,
    pub history_len: usize,
}

impl Default for HardwareConfig {
    fn default() -> Self {
        Self {
            gpu_index: 0,
            vram_budget_gb: 8.0,
            ram_budget_gb: 32.0,
            sample_interval_s: 1.0,
            history_len: 90,
        }
    }
}

impl HardwareConfig {
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.vram_budget_gb <= 0.0 || !self.vram_budget_gb.is_finite() {
            return Err(DomainError::validation("vram_budget_gb must be > 0"));
        }
        if self.ram_budget_gb <= 0.0 || !self.ram_budget_gb.is_finite() {
            return Err(DomainError::validation("ram_budget_gb must be > 0"));
        }
        if self.sample_interval_s <= 0.0 || !self.sample_interval_s.is_finite() {
            return Err(DomainError::validation("sample_interval_s must be > 0"));
        }
        if self.history_len < 2 {
            return Err(DomainError::validation("history_len must be >= 2"));
        }
        Ok(())
    }
}

// ---- 2. models.yaml ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderKind {
    LlamaCpp,
    Ollama,
}

impl Default for ProviderKind {
    fn default() -> Self {
        Self::LlamaCpp
    }
}

impl ProviderKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::LlamaCpp => "llama_cpp",
            Self::Ollama => "ollama",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelSource {
    pub repo: String,
    pub file: String,
}

impl ModelSource {
    pub fn url(&self) -> String {
        format!("https://huggingface.co/{}/resolve/main/{}", self.repo, self.file)
    }
}

fn default_ctx() -> u32 {
    8192
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModelSpec {
    pub id: String,
    pub name: String,
    pub file: String,
    #[serde(default)]
    pub source: Option<ModelSource>,
    #[serde(default = "default_ctx")]
    pub ctx: u32,
    #[serde(default)]
    pub caps: Vec<String>,
    #[serde(default)]
    pub ollama_tag: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RuntimeConfig {
    pub provider: ProviderKind,
    pub ollama_binary: Option<String>,
    pub ollama_port: u16,
    pub llama_server: String,
    pub build: Option<String>,
    pub host: String,
    pub base_port: u16,
    pub gpu_layers: u32,
    pub flash_attn: bool,
    pub kv_cache_type: String,
    pub threads: u32,
    pub batch_size: u32,
    pub startup_timeout_s: f64,
    pub vram_overhead_gb: f64,
}

impl Default for RuntimeConfig {
    fn default() -> Self {
        Self {
            provider: ProviderKind::LlamaCpp,
            ollama_binary: None,
            ollama_port: 11500,
            llama_server: "runtime/llama.cpp/llama-server.exe".to_string(),
            build: None,
            host: "127.0.0.1".to_string(),
            base_port: 8801,
            gpu_layers: 99,
            flash_attn: true,
            kv_cache_type: "q8_0".to_string(),
            threads: 8,
            batch_size: 512,
            startup_timeout_s: 180.0,
            vram_overhead_gb: 0.35,
        }
    }
}

impl RuntimeConfig {
    /// Resolve `llama_server` path relative to `repo_root` (or config parent),
    /// handling `.exe` vs Unix binary names cleanly across platforms.
    pub fn server_path(&self, base_dir: &Path) -> PathBuf {
        let p = Path::new(&self.llama_server);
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
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ModelsConfig {
    pub runtime: RuntimeConfig,
    pub models: Vec<ModelSpec>,
}

// ---- 3. catalog.yaml --------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CatalogEntry {
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub params: String,
    pub quant: String,
    pub repo: String,
    pub file: String,
    pub size_gb: f64,
    pub ctx: u32,
    #[serde(default)]
    pub caps: Vec<String>,
}

impl CatalogEntry {
    pub fn source(&self) -> ModelSource {
        ModelSource {
            repo: self.repo.clone(),
            file: self.file.clone(),
        }
    }
}

// ---- 4. agents.yaml ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum AgentRole {
    Planner,
    Executor,
    Reviewer,
    Custom,
}

impl Default for AgentRole {
    fn default() -> Self {
        Self::Custom
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentSpec {
    pub id: String,
    pub name: String,
    pub role: AgentRole,
    pub model: String,
    #[serde(default)]
    pub tools: Vec<String>,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub instructions: String,
    #[serde(default = "default_true")]
    pub active: bool,
    #[serde(default = "default_true")]
    pub builtin: bool,
}

// ---- 5. orchestration.yaml --------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct OrchestrationConfig {
    pub router: String,
    pub residency_policy: String,
    pub preload: bool,
    pub allow_downgrade: bool,
    pub seed: Option<u64>,
    pub max_plan_steps: usize,
    pub step_tool_rounds: usize,
    pub step_max_tokens: u32,
    pub approvals: bool,
    pub reorder_steps: bool,
}

impl Default for OrchestrationConfig {
    fn default() -> Self {
        Self {
            router: "static".to_string(),
            residency_policy: "lru".to_string(),
            preload: true,
            allow_downgrade: false,
            seed: None,
            max_plan_steps: 6,
            step_tool_rounds: 6,
            step_max_tokens: 2048,
            approvals: true,
            reorder_steps: true,
        }
    }
}

// ---- 6. tools.yaml ----------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Permission {
    Allow,
    Ask,
    Deny,
}

impl Default for Permission {
    fn default() -> Self {
        Self::Ask
    }
}

impl Permission {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Allow => "allow",
            Self::Ask => "ask",
            Self::Deny => "deny",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ToolLimits {
    pub python_timeout_s: f64,
    pub shell_timeout_s: f64,
    pub max_output_chars: usize,
    pub max_read_bytes: usize,
    pub max_tool_steps: usize,
    pub approval_timeout_s: f64,
}

impl Default for ToolLimits {
    fn default() -> Self {
        Self {
            python_timeout_s: 120.0,
            shell_timeout_s: 30.0,
            max_output_chars: 12_000,
            max_read_bytes: 5_000_000,
            max_tool_steps: 8,
            approval_timeout_s: 300.0,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ToolsConfig {
    pub permissions: BTreeMap<String, Permission>,
    pub limits: ToolLimits,
    pub sandbox_packages: Vec<String>,
    pub shell_allowlist: Vec<String>,
}

// ---- 7. images.yaml ---------------------------------------------------------------------------

fn default_revision() -> String {
    "main".to_string()
}

fn default_vram_gb() -> f64 {
    4.0
}

fn default_dim() -> u32 {
    512
}

fn default_steps() -> u32 {
    1
}

fn default_max_steps() -> u32 {
    4
}

fn default_arch() -> String {
    "sd".to_string()
}

fn default_sampler() -> String {
    "auto".to_string()
}

fn default_output_folder() -> String {
    "images".to_string()
}

fn default_idle_release_s() -> f64 {
    90.0
}

fn default_runtime_packages() -> Vec<String> {
    vec![
        "onnxruntime-directml".to_string(),
        "numpy".to_string(),
        "pillow".to_string(),
        "tokenizers".to_string(),
    ]
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ImageModelSpec {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub publisher: String,
    #[serde(default)]
    pub description: String,
    pub repo: String,
    #[serde(default = "default_revision")]
    pub revision: String,
    #[serde(default)]
    pub include: Vec<String>,
    #[serde(default)]
    pub size_gb: f64,
    #[serde(default = "default_vram_gb")]
    pub vram_gb: f64,
    #[serde(default = "default_dim")]
    pub width: u32,
    #[serde(default = "default_dim")]
    pub height: u32,
    #[serde(default = "default_steps")]
    pub steps: u32,
    #[serde(default = "default_max_steps")]
    pub max_steps: u32,
    #[serde(default)]
    pub guidance: f64,
    #[serde(default = "default_arch")]
    pub architecture: String,
    #[serde(default = "default_sampler")]
    pub sampler: String,
    #[serde(default)]
    pub timestep_spacing: Option<String>,
    #[serde(default = "default_true")]
    pub cpu_text_encoders: bool,
    #[serde(default)]
    pub fp16: bool,
    #[serde(default)]
    pub tags: Vec<String>,
    #[serde(default)]
    pub content_note: String,
    #[serde(default)]
    pub license: String,
    #[serde(default)]
    pub license_url: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ImageConfig {
    #[serde(default = "default_runtime_packages")]
    pub runtime_packages: Vec<String>,
    #[serde(default = "default_output_folder")]
    pub output_folder: String,
    #[serde(default = "default_idle_release_s")]
    pub idle_release_s: f64,
    pub models: Vec<ImageModelSpec>,
}

impl Default for ImageConfig {
    fn default() -> Self {
        Self {
            runtime_packages: default_runtime_packages(),
            output_folder: default_output_folder(),
            idle_release_s: default_idle_release_s(),
            models: Vec::new(),
        }
    }
}
