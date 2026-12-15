use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

use crate::config::{AgentRole, Permission};
use crate::error::DomainError;

// ===============================================================================================
// 11 .orqis/ JSON / JSONL File Schemas + Runtime Markers
// ===============================================================================================

/// 1. `.orqis/settings.json`
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SettingsFile {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub vram_budget_gb: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ram_budget_gb: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub threads: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub batch_size: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_layers: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flash_attn: Option<bool>,
}

/// 2. `.orqis/agents.json` (`BTreeMap<String, AgentPatch>`)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AgentPatch {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub role: Option<AgentRole>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub active: Option<bool>,
}

pub type AgentsFile = BTreeMap<String, AgentPatch>;

/// 3. `.orqis/orchestration.json`
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OrchestrationFile {
    pub router: String,
    pub residency_policy: String,
    pub preload: bool,
    pub approvals: bool,
}

/// 4. `.orqis/routing_stats.json`
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ModelRoutingStat {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gen_tps: Option<f64>,
    pub gen_n: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prefill_tps: Option<f64>,
    pub prefill_n: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub load_s: Option<f64>,
    pub load_n: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AgentRoutingStat {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub prompt_tokens: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub completion_tokens: Option<f64>,
    pub n: u64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct RoutingStatsFile {
    pub models: BTreeMap<String, ModelRoutingStat>,
    pub agents: BTreeMap<String, AgentRoutingStat>,
}

/// 5. `.orqis/model_overrides.json` (`BTreeMap<String, ModelOverride>`)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ModelOverride {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ctx: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub gpu_layers: Option<u32>,
}

pub type ModelOverridesFile = BTreeMap<String, ModelOverride>;

/// 6. `.orqis/profiles.json` (`BTreeMap<String, ModelProfile>`)
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ModelProfile {
    pub load_s: Option<f64>,
    pub warmup_s: Option<f64>,
    pub vram_gb: Option<f64>,
    pub vram_source: Option<String>,
    pub ttft_ms: Option<i64>,
    pub tok_s: Option<f64>,
    pub prompt_tok_s: Option<f64>,
    pub completion_tokens: Option<u64>,
    pub ctx: Option<u32>,
    pub gpu_layers: Option<u32>,
    pub runtime_build: Option<String>,
    pub measured_at: Option<f64>,
}

pub type ProfilesFile = BTreeMap<String, ModelProfile>;

/// 7. `.orqis/tools.json`
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum FolderMode {
    Read,
    Readwrite,
}

impl Default for FolderMode {
    fn default() -> Self {
        Self::Read
    }
}

impl FolderMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Read => "read",
            Self::Readwrite => "readwrite",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolRootEntry {
    pub path: String,
    #[serde(default)]
    pub mode: FolderMode,
}

fn default_true() -> bool {
    true
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ToolsFile {
    pub permissions: BTreeMap<String, Permission>,
    pub enabled: BTreeMap<String, bool>,
    pub roots: Vec<ToolRootEntry>,
    #[serde(default = "default_true")]
    pub snapshot: bool,
}

/// 8. `.orqis/assistant.json`
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct AssistantSettings {
    pub wake_phrase: String,
    pub voice: u32,
    pub speed: f64,
    pub auto_memory: bool,
    pub followup_seconds: u32,
    pub wake_threshold: f64,
}

impl Default for AssistantSettings {
    fn default() -> Self {
        Self {
            wake_phrase: "Hey Orquis".to_string(),
            voice: 3,
            speed: 1.0,
            auto_memory: true,
            followup_seconds: 30,
            wake_threshold: 0.35,
        }
    }
}

impl AssistantSettings {
    pub fn validate(&self) -> Result<(), DomainError> {
        let trimmed_len = self.wake_phrase.chars().count();
        if !(3..=60).contains(&trimmed_len) {
            return Err(DomainError::bad_request(
                "wake_phrase must be 3..=60 characters",
            ));
        }
        let all_ascii_alpha_or_space = self
            .wake_phrase
            .chars()
            .all(|c| c.is_ascii() && (c.is_ascii_alphabetic() || c == ' '));
        let words: Vec<&str> = self.wake_phrase.split_whitespace().collect();
        if !all_ascii_alpha_or_space || words.len() < 2 {
            return Err(DomainError::bad_request(
                "Use at least two English words for the wake phrase",
            ));
        }
        if self.voice > 27 {
            return Err(DomainError::bad_request("voice must be between 0 and 27"));
        }
        if !(0.7..=1.4).contains(&self.speed) || !self.speed.is_finite() {
            return Err(DomainError::bad_request("speed must be between 0.7 and 1.4"));
        }
        if !(5..=120).contains(&self.followup_seconds) {
            return Err(DomainError::bad_request(
                "followup_seconds must be between 5 and 120",
            ));
        }
        if !(0.1..=0.9).contains(&self.wake_threshold) || !self.wake_threshold.is_finite() {
            return Err(DomainError::bad_request(
                "wake_threshold must be between 0.1 and 0.9",
            ));
        }
        Ok(())
    }

    pub fn normalized(mut self) -> Self {
        self.wake_phrase = self
            .wake_phrase
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        self
    }
}

/// 9. `.orqis/assistant-browser.json`
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrowserPairingFile {
    pub origin: String,
    pub digest: String,
    pub name: String,
}

/// 10. `.orqis/images/gallery.jsonl` (one JSON object per line)
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GalleryEntry {
    pub id: String,
    pub path: String,
    pub prompt: String,
    #[serde(default)]
    pub negative_prompt: String,
    pub width: u32,
    pub height: u32,
    pub steps: u32,
    pub guidance: f64,
    pub seed: u64,
    pub model: String,
    pub model_name: String,
    #[serde(default)]
    pub load_s: Option<f64>,
    #[serde(default)]
    pub generate_s: Option<f64>,
    #[serde(default)]
    pub device: Option<String>,
    pub source: String,
    pub created_at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub folder: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_id: Option<String>,
}

/// 11. `.orqis/ollama/digests.json` (`{"<path>|<size>|<mtime_ns>": "<sha256_hex>"}`)
pub type OllamaDigestsFile = BTreeMap<String, String>;

// ---- Runtime Marker Files ---------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AssistantReadyMarker {
    pub asr_model: String,
    pub tts_rules: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub python: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub packages: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub native: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct VisionProfileMarker {
    pub vram_gb: Option<f64>,
    pub ctx: u32,
    pub width: u32,
    pub height: u32,
    pub at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImageCompleteMarker {
    pub repo: String,
    pub revision: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fp16: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ModelMeta {
    pub architecture: Option<String>,
    pub size_label: Option<String>,
    pub quantization: Option<String>,
    pub ctx_train: Option<u32>,
    pub layers: Option<u32>,
    pub kv_heads: Option<u32>,
    pub head_dim: Option<u32>,
}

impl ModelMeta {
    pub fn kv_cache_gb(&self, ctx: u32, bytes_per_value: f64) -> Option<f64> {
        let layers = self.layers? as f64;
        let kv_heads = self.kv_heads? as f64;
        let head_dim = self.head_dim? as f64;
        if layers == 0.0 || kv_heads == 0.0 || head_dim == 0.0 {
            return None;
        }
        Some(2.0 * layers * kv_heads * head_dim * (ctx as f64) * bytes_per_value / (1024.0 * 1024.0 * 1024.0))
    }

    pub fn kv_values_per_token(&self) -> Option<u64> {
        let l = self.layers? as u64;
        let h = self.kv_heads? as u64;
        let d = self.head_dim? as u64;
        if l == 0 || h == 0 || d == 0 {
            return None;
        }
        Some(2 * l * h * d)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OllamaModelCache {
    pub size_bytes: u64,
    pub meta: ModelMeta,
}

// ===============================================================================================
// SQLite Row / View DTOs (`.orqis/orqis.db`)
// ===============================================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConversationKind {
    Chat,
    Task,
    Assistant,
}

impl Default for ConversationKind {
    fn default() -> Self {
        Self::Chat
    }
}

impl ConversationKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Task => "task",
            Self::Assistant => "assistant",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Conversation {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub project: Option<String>,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ConversationSummary {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub project: Option<String>,
    pub created_at: f64,
    pub updated_at: f64,
    pub message_count: i64,
    pub last_model: Option<String>,
    pub preview: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Attachment {
    pub name: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolCallEntry {
    pub id: String,
    pub name: String,
    pub title: String,
    #[serde(default)]
    pub args: Value,
    pub status: String,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub preview: Option<String>,
    #[serde(default)]
    pub duration_ms: Option<u64>,
    #[serde(default)]
    pub files: Option<Vec<String>>,
    #[serde(default)]
    pub files_abs: Option<Vec<String>>,
    #[serde(default)]
    pub snapshot: Option<String>,
    #[serde(default)]
    pub approval: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Message {
    pub id: String,
    pub conversation_id: String,
    pub role: String,
    pub content: String,
    pub reasoning: String,
    pub model_id: Option<String>,
    pub route_reason: Option<String>,
    pub status: String,
    pub error: Option<String>,
    pub stats: Option<Value>,
    pub attachments: Option<Vec<Attachment>>,
    pub created_at: f64,
    pub tool_calls: Option<Vec<ToolCallEntry>>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Run {
    pub id: String,
    pub conversation_id: String,
    pub message_id: String,
    pub status: String,
    pub data: Value,
    pub created_at: f64,
    pub updated_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Project {
    pub id: String,
    pub name: String,
    pub folder: Option<String>,
    pub description: String,
    pub instructions: String,
    pub memory: Vec<String>,
    pub created_at: f64,
    pub updated_at: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub conversation_count: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AssistantMemory {
    pub key: String,
    pub text: String,
    pub source_message: String,
    pub updated_at: f64,
}
