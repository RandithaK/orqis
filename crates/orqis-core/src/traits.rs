use async_trait::async_trait;
use futures_util::Stream;
use orqis_platform::PlatformError;
use orqis_protocol::{
    AssistantSettings, DomainError, ErrorKind, ModelMeta, ModelOverride, ModelSpec,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use thiserror::Error;

pub const GIB: u64 = 1024 * 1024 * 1024;
pub const MIB: u64 = 1024 * 1024;

/// Core domain and runtime errors mapped cleanly to HTTP `DomainError` status codes.
#[derive(Debug, Error)]
pub enum CoreError {
    #[error("{0}")]
    Busy(String),
    #[error("{0}")]
    NotFound(String),
    #[error("{0}")]
    Validation(String),
    #[error("{0}")]
    BadRequest(String),
    #[error("{0}")]
    Forbidden(String),
    #[error("{0}")]
    Budget(String),
    #[error("{0}")]
    Provider(String),
    #[error("{0}")]
    Tool(String),
    #[error("{0}")]
    Image(String),
    #[error("{0}")]
    ImageBusy(String),
    #[error("platform error: {0}")]
    Platform(#[from] PlatformError),
    #[error("I/O error: {0}")]
    Io(#[from] std::io::Error),
    #[error("database error: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("JSON error: {0}")]
    Json(#[from] serde_json::Error),
    #[error("YAML error: {0}")]
    Yaml(#[from] serde_yaml_ng::Error),
    #[error("HTTP error: {0}")]
    Http(#[from] reqwest::Error),
    #[error("Cancelled")]
    Cancelled,
    #[error("{0}")]
    Other(String),
}

impl From<CoreError> for DomainError {
    fn from(err: CoreError) -> Self {
        let kind = match &err {
            CoreError::Validation(_) => ErrorKind::Validation422,
            CoreError::BadRequest(_) | CoreError::Image(_) | CoreError::Tool(_) => {
                ErrorKind::BadRequest400
            }
            CoreError::Forbidden(_) => ErrorKind::Forbidden403,
            CoreError::NotFound(_) => ErrorKind::NotFound404,
            CoreError::Busy(_) | CoreError::Budget(_) | CoreError::ImageBusy(_) => {
                ErrorKind::Conflict409
            }
            CoreError::Provider(_)
            | CoreError::Platform(_)
            | CoreError::Io(_)
            | CoreError::Sqlite(_)
            | CoreError::Json(_)
            | CoreError::Yaml(_)
            | CoreError::Http(_)
            | CoreError::Cancelled
            | CoreError::Other(_) => ErrorKind::Internal500,
        };
        DomainError::new(kind, err.to_string())
    }
}

/// Lifecycle state of a configured or discovered model.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModelState {
    #[serde(rename = "not-installed")]
    NotInstalled,
    #[serde(rename = "downloading")]
    Downloading,
    #[serde(rename = "on-demand")]
    OnDemand,
    #[serde(rename = "loading")]
    Loading,
    #[serde(rename = "loaded")]
    Loaded,
    #[serde(rename = "unloading")]
    Unloading,
    #[serde(rename = "error")]
    Error,
}

impl Default for ModelState {
    fn default() -> Self {
        Self::NotInstalled
    }
}

impl ModelState {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::NotInstalled => "not-installed",
            Self::Downloading => "downloading",
            Self::OnDemand => "on-demand",
            Self::Loading => "loading",
            Self::Loaded => "loaded",
            Self::Unloading => "unloading",
            Self::Error => "error",
        }
    }
}

/// Runtime model record combining YAML spec, on-disk GGUF/Ollama metadata, and overrides.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModelRecord {
    pub spec: ModelSpec,
    pub path: PathBuf,
    pub configured: bool,
    pub state: ModelState,
    pub error: Option<String>,
    pub meta: ModelMeta,
    pub size_bytes: Option<u64>,
    pub overrides: ModelOverride,
}

impl ModelRecord {
    pub fn id(&self) -> &str {
        &self.spec.id
    }

    pub fn installed(&self) -> bool {
        self.size_bytes.is_some()
    }

    pub fn ctx(&self) -> u32 {
        let base = self.overrides.ctx.unwrap_or(self.spec.ctx);
        match self.meta.ctx_train {
            Some(train) if train > 0 => base.min(train),
            _ => base,
        }
    }

    pub fn gpu_layers(&self, default: u32) -> u32 {
        self.overrides.gpu_layers.unwrap_or(default)
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct LoadOptions {
    pub ctx: u32,
    pub gpu_layers: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChatToolCall {
    pub id: String,
    pub name: String,
    pub arguments: Value,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ChatChunk {
    pub content: String,
    pub reasoning: String,
    pub tool_calls: Vec<ChatToolCall>,
    pub done: bool,
    pub finish_reason: Option<String>,
    pub stats: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChatParams {
    pub max_tokens: u32,
    pub temperature: f64,
    pub top_p: f64,
    pub thinking: Option<bool>,
    pub stop: Option<Vec<String>>,
    pub tools: Option<Vec<Value>>,
    pub json_schema: Option<Value>,
    pub seed: Option<u64>,
    pub extra: Value,
}

impl Default for ChatParams {
    fn default() -> Self {
        Self {
            max_tokens: 1024,
            temperature: 0.7,
            top_p: 0.95,
            thinking: None,
            stop: None,
            tools: None,
            json_schema: None,
            seed: None,
            extra: Value::Object(Default::default()),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ChatMessage {
    pub role: String,
    pub content: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_calls: Option<Vec<ChatToolCall>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tool_call_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub images: Option<Vec<String>>,
}

impl ChatMessage {
    pub fn system(content: impl Into<String>) -> Self {
        Self {
            role: "system".to_string(),
            content: content.into(),
            tool_calls: None,
            tool_call_id: None,
            name: None,
            images: None,
        }
    }

    pub fn user(content: impl Into<String>) -> Self {
        Self {
            role: "user".to_string(),
            content: content.into(),
            tool_calls: None,
            tool_call_id: None,
            name: None,
            images: None,
        }
    }

    pub fn assistant(content: impl Into<String>, tool_calls: Option<Vec<ChatToolCall>>) -> Self {
        Self {
            role: "assistant".to_string(),
            content: content.into(),
            tool_calls,
            tool_call_id: None,
            name: None,
            images: None,
        }
    }

    pub fn tool(
        tool_call_id: impl Into<String>,
        name: impl Into<String>,
        content: impl Into<String>,
    ) -> Self {
        Self {
            role: "tool".to_string(),
            content: content.into(),
            tool_calls: None,
            tool_call_id: Some(tool_call_id.into()),
            name: Some(name.into()),
            images: None,
        }
    }
}

pub type ChatStream = Pin<Box<dyn Stream<Item = Result<ChatChunk, CoreError>> + Send>>;

pub type NativePullProgressCb = Arc<dyn Fn(u64, u64, &str) + Send + Sync>;

/// Frozen inference backend interface implemented by `LlamaCppProvider`, `OllamaProvider`, and `FakeProvider`.
#[async_trait]
pub trait InferenceProvider: Send + Sync {
    fn name(&self) -> &str;
    fn availability(&self) -> (bool, String);
    async fn version(&self) -> Option<String>;
    async fn load(&self, model: &ModelRecord, opts: LoadOptions) -> Result<(), CoreError>;
    async fn unload(&self, model_id: &str) -> Result<(), CoreError>;
    fn is_loaded(&self, model_id: &str) -> bool;
    async fn chat_stream(
        &self,
        model_id: &str,
        messages: &[ChatMessage],
        params: &ChatParams,
    ) -> Result<ChatStream, CoreError>;
    async fn shutdown(&self) -> Result<(), CoreError>;

    async fn resident_ids(&self) -> Option<HashSet<String>> {
        None
    }

    async fn resident_vram_gb(&self, _model_id: &str) -> Option<f64> {
        None
    }

    fn supports_native_pull(&self) -> bool {
        false
    }

    async fn pull_native(
        &self,
        _model: &ModelRecord,
        _on_progress: Option<NativePullProgressCb>,
    ) -> Result<(), CoreError> {
        Err(CoreError::Provider(
            "Native model pull is not supported by this provider".to_string(),
        ))
    }

    fn kill_all_sync(&self) {}
}

/// Output returned by `ToolExecutor::execute` for use by `run_agent_loop` and `ToolRunner`.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ToolExecutionOutput {
    pub id: String,
    pub name: String,
    pub group: String,
    pub args: Value,
    pub status: String,
    pub output: Option<Value>,
    pub error: Option<String>,
    pub duration_ms: u64,
    pub snapshot: Option<String>,
    pub files: Vec<String>,
    pub files_abs: Vec<String>,
    pub approval: Option<String>,
    pub started_at: f64,
    pub preview: String,
    pub for_model_text: String,
    pub images: Vec<String>,
}

/// Frozen tool execution interface shared between `tools`, `chat`, `agents`, `orchestration`, and `assistant`.
#[async_trait]
pub trait ToolExecutor: Send + Sync {
    fn schemas(&self, groups: Option<&HashSet<String>>) -> Vec<Value>;
    fn system_note(&self) -> String;
    async fn execute(
        &self,
        name: &str,
        args: Value,
        context: Option<Value>,
        user_initiated: bool,
    ) -> Result<ToolExecutionOutput, CoreError>;
    fn max_output_chars(&self) -> usize;
    fn max_tool_steps(&self) -> usize;
}

/// Frozen image hook shared between `images`, `resources` (`ModelManager`), `tools`, and `orchestration`.
#[async_trait]
pub trait ImageHook: Send + Sync {
    fn is_ready(&self) -> bool;
    fn resident_vram_gb(&self) -> f64;
    async fn before_llm_load(&self, model_id: &str) -> Result<(), CoreError>;
    async fn generate_for_tool(
        &self,
        prompt: &str,
        negative_prompt: &str,
        width: Option<u32>,
        height: Option<u32>,
        steps: Option<u32>,
        seed: Option<u64>,
        out_path: &Path,
        folder: Option<&str>,
    ) -> Result<Value, CoreError>;
}

/// Frozen speech pipeline trait implemented by real `sherpa-onnx` backend and `FakeSpeechPipeline`.
#[async_trait]
pub trait SpeechPipeline: Send + Sync {
    async fn configure(&self, settings: &AssistantSettings) -> Result<(), CoreError>;
    async fn speak(&self, text: &str, voice: u32, speed: f64) -> Result<String, CoreError>;
    async fn feed_audio(&self, pcm16: &[u8]) -> Result<(), CoreError>;
    async fn listen(&self, seconds: u32) -> Result<(), CoreError>;
    async fn reset(&self) -> Result<(), CoreError>;
    async fn stop(&self) -> Result<(), CoreError>;
    fn check_assets(&self, assets_dir: &Path) -> Result<(), CoreError>;
}
