use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

use crate::config::{AgentRole, AgentSpec, CatalogEntry, ModelSource, Permission, ToolLimits};
use crate::error::DomainError;
use crate::storage::{
    AssistantMemory, AssistantSettings, Attachment, ConversationKind, ConversationSummary,
    FolderMode, GalleryEntry, Message, ModelProfile, RoutingStatsFile,
};
use crate::workflow::Workflow;

fn default_true() -> bool {
    true
}

fn default_one_u32() -> u32 {
    1
}

fn default_auto() -> String {
    "auto".to_string()
}

fn default_gallery_limit() -> usize {
    200
}

// ===============================================================================================
// 1. System (3 HTTP) & Settings (2 HTTP)
// ===============================================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HealthResponse {
    pub status: String,
    pub version: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SystemGpuView {
    pub name: String,
    pub vram_total_gb: f64,
    pub driver: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SystemBudgets {
    pub vram_gb: f64,
    pub ram_gb: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SystemResponse {
    pub os: String,
    pub cpu_name: String,
    pub cpu_cores: Option<usize>,
    pub cpu_threads: Option<usize>,
    pub ram_total_gb: f64,
    pub gpu: Option<SystemGpuView>,
    pub budgets: SystemBudgets,
    pub sample_interval_s: f64,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct GpuProcessView {
    pub pid: u32,
    pub name: Option<String>,
    pub vram_mb: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ResourceSample {
    pub ts: f64,
    pub cpu_percent: f64,
    pub ram_used_gb: f64,
    pub ram_total_gb: f64,
    pub gpu_util_percent: Option<f64>,
    pub vram_used_gb: Option<f64>,
    pub vram_total_gb: Option<f64>,
    pub gpu_temp_c: Option<f64>,
    pub gpu_power_w: Option<f64>,
    pub cpu_temp_c: Option<f64>,
    pub gpu_processes: Vec<GpuProcessView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ResourcesResponse {
    pub latest: ResourceSample,
    pub history: Vec<ResourceSample>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SettingsView {
    pub vram_budget_gb: f64,
    pub vram_ceiling_gb: Option<f64>,
    pub ram_budget_gb: f64,
    pub threads: u32,
    pub batch_size: u32,
    pub gpu_layers: u32,
    pub flash_attn: bool,
    pub provider: String,
    pub restart_required: bool,
    pub customised: Vec<String>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct SettingsPatch {
    pub vram_budget_gb: Option<f64>,
    pub ram_budget_gb: Option<f64>,
    pub threads: Option<u32>,
    pub batch_size: Option<u32>,
    pub gpu_layers: Option<i64>,
    pub flash_attn: Option<bool>,
}

impl SettingsPatch {
    pub fn validate(&self) -> Result<(), DomainError> {
        if let Some(v) = self.vram_budget_gb {
            if !v.is_finite() || v <= 0.0 || v > 512.0 {
                return Err(DomainError::validation(
                    "vram_budget_gb must be > 0 and <= 512",
                ));
            }
        }
        if let Some(v) = self.ram_budget_gb {
            if !v.is_finite() || v <= 0.0 || v > 4096.0 {
                return Err(DomainError::validation(
                    "ram_budget_gb must be > 0 and <= 4096",
                ));
            }
        }
        if let Some(t) = self.threads {
            if !(1..=256).contains(&t) {
                return Err(DomainError::validation("threads must be 1..=256"));
            }
        }
        if let Some(b) = self.batch_size {
            if !(32..=8192).contains(&b) {
                return Err(DomainError::validation("batch_size must be 32..=8192"));
            }
        }
        if let Some(g) = self.gpu_layers {
            if !(0..=999).contains(&g) {
                return Err(DomainError::validation("gpu_layers must be 0..=999"));
            }
        }
        Ok(())
    }
}

// ===============================================================================================
// 2. Models, Catalog, Downloads & Storage (12 HTTP)
// ===============================================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RuntimeInfo {
    pub provider: String,
    pub available: bool,
    pub detail: String,
    pub version: Option<String>,
    pub build: Option<String>,
    pub kv_cache_type: String,
    pub vram_overhead_gb: f64,
    pub default_gpu_layers: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DownloadStatusView {
    pub key: String,
    pub file: String,
    pub received: u64,
    pub total: Option<u64>,
    pub bytes_per_s: f64,
    pub status: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModelView {
    pub id: String,
    pub name: String,
    pub file: String,
    pub configured: bool,
    pub installed: bool,
    pub state: String,
    pub error: Option<String>,
    pub size_gb: Option<f64>,
    pub ctx: u32,
    pub caps: Vec<String>,
    pub params: Option<String>,
    pub quant: Option<String>,
    pub architecture: Option<String>,
    pub ctx_train: Option<u32>,
    pub layers: Option<u32>,
    pub kv_values_per_token: Option<u64>,
    pub overrides: Value,
    pub source: Option<ModelSource>,
    pub source_kind: String,
    pub ollama_tag: Option<String>,
    pub vram_gb: Option<f64>,
    pub vram_source: Option<String>,
    pub profile: Option<ModelProfile>,
    pub profiling: bool,
    pub download: Option<DownloadStatusView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModelsListResponse {
    pub models: Vec<ModelView>,
    pub runtime: RuntimeInfo,
    pub budget_gb: f64,
    pub committed_gb: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LoadModelResponse {
    pub id: String,
    pub load_s: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UnloadModelResponse {
    pub id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProfileStartResponse {
    pub id: String,
    pub status: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ModelConfigPatch {
    pub ctx: Option<u32>,
    pub gpu_layers: Option<i64>,
}

impl ModelConfigPatch {
    pub fn validate(&self) -> Result<(), DomainError> {
        if let Some(c) = self.ctx {
            if !(512..=262_144).contains(&c) {
                return Err(DomainError::validation("ctx must be 512..=262144"));
            }
        }
        if let Some(g) = self.gpu_layers {
            if !(0..=999).contains(&g) {
                return Err(DomainError::validation("gpu_layers must be 0..=999"));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DownloadStartResponse {
    pub key: String,
    pub file: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CatalogView {
    #[serde(flatten)]
    pub entry: CatalogEntry,
    pub installed: bool,
    pub download: Option<DownloadStatusView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct CatalogListResponse {
    pub models: Vec<CatalogView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CancelDownloadResponse {
    pub key: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImportModelBody {
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StorageFileEntry {
    pub file: String,
    pub size_gb: f64,
    pub model_id: Option<String>,
    pub partial: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct StorageResponse {
    pub directory: String,
    pub files: Vec<StorageFileEntry>,
    pub used_gb: f64,
    pub disk_free_gb: f64,
    pub disk_total_gb: f64,
}

// ===============================================================================================
// 3. Chat & Conversations (8 HTTP)
// ===============================================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AttachmentInput {
    pub name: String,
    pub content: String,
}

impl AttachmentInput {
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.name.chars().count() > 260 {
            return Err(DomainError::validation(
                "attachment name must be <= 260 characters",
            ));
        }
        if self.content.chars().count() > 200_000 {
            return Err(DomainError::validation(
                "attachment content must be <= 200000 characters",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatRequestBody {
    pub text: String,
    #[serde(default)]
    pub conversation_id: Option<String>,
    #[serde(default = "default_auto")]
    pub model: String,
    #[serde(default)]
    pub thinking: bool,
    #[serde(default = "default_true")]
    pub tools: bool,
    #[serde(default)]
    pub attachments: Vec<AttachmentInput>,
    #[serde(default)]
    pub project_id: Option<String>,
}

impl ChatRequestBody {
    pub fn validate(&self) -> Result<(), DomainError> {
        let len = self.text.chars().count();
        if !(1..=100_000).contains(&len) {
            return Err(DomainError::validation(
                "text must be 1..=100000 characters",
            ));
        }
        if self.attachments.len() > 10 {
            return Err(DomainError::validation("attachments must have <= 10 items"));
        }
        for a in &self.attachments {
            a.validate()?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatStartResponse {
    pub conversation_id: String,
    pub conversation_title: String,
    pub user_message_id: String,
    pub user_text: String,
    pub attachments: Vec<String>,
    pub message_id: String,
    pub model_id: Option<String>,
    pub reason: String,
    pub preferred: Option<String>,
    pub avoided_switch: bool,
    pub thinking: bool,
    pub tools: bool,
    pub project_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub image: Option<bool>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ChatCancelQuery {
    pub message_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatCancelResponse {
    pub cancelled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatRouteQuery {
    pub text: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChatRouteResponse {
    pub model_id: String,
    pub reason: String,
    pub preferred: Option<String>,
    pub avoided_switch: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ConversationsQuery {
    pub kind: Option<ConversationKind>,
    pub q: Option<String>,
    pub project: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ActiveChatRef {
    pub conversation_id: String,
    pub message_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ConversationsListResponse {
    pub conversations: Vec<ConversationSummary>,
    pub active: Option<ActiveChatRef>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeleteAllConversationsResponse {
    pub deleted: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ConversationDetailResponse {
    pub id: String,
    pub title: String,
    pub kind: String,
    pub project: Option<String>,
    pub created_at: f64,
    pub updated_at: f64,
    pub messages: Vec<Message>,
    pub runs: Vec<Workflow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RenameConversationBody {
    pub title: String,
}

impl RenameConversationBody {
    pub fn validate(&self) -> Result<(), DomainError> {
        let len = self.title.chars().count();
        if !(1..=120).contains(&len) {
            return Err(DomainError::validation("title must be 1..=120 characters"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeleteConversationResponse {
    pub deleted: String,
}

// ===============================================================================================
// 4. Projects (7 HTTP)
// ===============================================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectCreateBody {
    pub name: String,
    #[serde(default)]
    pub folder: Option<String>,
    #[serde(default = "default_readwrite")]
    pub mode: FolderMode,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub instructions: String,
}

fn default_readwrite() -> FolderMode {
    FolderMode::Readwrite
}

impl ProjectCreateBody {
    pub fn validate(&self) -> Result<(), DomainError> {
        let name_len = self.name.chars().count();
        if !(1..=80).contains(&name_len) {
            return Err(DomainError::validation("name must be 1..=80 characters"));
        }
        if let Some(f) = &self.folder {
            if f.chars().count() > 1000 {
                return Err(DomainError::validation("folder must be <= 1000 characters"));
            }
        }
        if self.description.chars().count() > 500 {
            return Err(DomainError::validation(
                "description must be <= 500 characters",
            ));
        }
        if self.instructions.chars().count() > 8000 {
            return Err(DomainError::validation(
                "instructions must be <= 8000 characters",
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ProjectUpdateBody {
    pub name: Option<String>,
    pub folder: Option<String>,
    #[serde(default = "default_readwrite")]
    pub mode: FolderMode,
    pub description: Option<String>,
    pub instructions: Option<String>,
    pub memory: Option<Vec<String>>,
}

impl ProjectUpdateBody {
    pub fn validate(&self) -> Result<(), DomainError> {
        if let Some(n) = &self.name {
            let len = n.chars().count();
            if !(1..=80).contains(&len) {
                return Err(DomainError::validation("name must be 1..=80 characters"));
            }
        }
        if let Some(f) = &self.folder {
            if f.chars().count() > 1000 {
                return Err(DomainError::validation("folder must be <= 1000 characters"));
            }
        }
        if let Some(d) = &self.description {
            if d.chars().count() > 500 {
                return Err(DomainError::validation(
                    "description must be <= 500 characters",
                ));
            }
        }
        if let Some(i) = &self.instructions {
            if i.chars().count() > 8000 {
                return Err(DomainError::validation(
                    "instructions must be <= 8000 characters",
                ));
            }
        }
        if let Some(m) = &self.memory {
            if m.len() > 200 {
                return Err(DomainError::validation("memory must have <= 200 items"));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProjectView {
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
    pub folder_exists: bool,
    pub folder_mode: Option<FolderMode>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProjectsListResponse {
    pub projects: Vec<ProjectView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeleteProjectResponse {
    pub deleted: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum FileNode {
    Dir {
        name: String,
        children: Vec<FileNode>,
    },
    File {
        name: String,
        size: Option<u64>,
        path: String,
        generated: bool,
    },
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ProjectFilesResponse {
    pub folder: Option<String>,
    pub tree: Vec<FileNode>,
    pub truncated: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ArtifactEntry {
    pub path: String,
    pub run_id: String,
    pub conversation_id: String,
    pub task: String,
    pub agent: Option<String>,
    pub created_at: f64,
    pub name: String,
    pub exists: bool,
    pub size: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ProjectArtifactsResponse {
    pub artifacts: Vec<ArtifactEntry>,
}

// ===============================================================================================
// 5. Workflow Runs, Agents, Orchestration & Routing (14 HTTP)
// ===============================================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunCreateBody {
    pub prompt: String,
    #[serde(default)]
    pub conversation_id: Option<String>,
    #[serde(default)]
    pub approvals: Option<bool>,
    #[serde(default)]
    pub attachments: Vec<AttachmentInput>,
    #[serde(default)]
    pub project_id: Option<String>,
}

impl RunCreateBody {
    pub fn validate(&self) -> Result<(), DomainError> {
        let len = self.prompt.chars().count();
        if !(1..=50_000).contains(&len) {
            return Err(DomainError::validation(
                "prompt must be 1..=50000 characters",
            ));
        }
        if self.attachments.len() > 10 {
            return Err(DomainError::validation("attachments must have <= 10 items"));
        }
        for a in &self.attachments {
            a.validate()?;
        }
        Ok(())
    }

    pub fn attachments_dto(&self) -> Vec<Attachment> {
        self.attachments
            .iter()
            .map(|a| Attachment {
                name: a.name.clone(),
                content: a.content.clone(),
            })
            .collect()
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RunStartResponse {
    pub run_id: String,
    pub conversation_id: String,
    pub message_id: String,
    pub user_message_id: String,
    pub run: Workflow,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ActiveRunResponse {
    pub run: Option<Workflow>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct StopRunResponse {
    pub stopped: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheckpointBody {
    pub approve: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CheckpointResponse {
    pub approved: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AgentBody {
    pub name: Option<String>,
    pub role: Option<AgentRole>,
    pub model: Option<String>,
    pub tools: Option<Vec<String>>,
    pub description: Option<String>,
    pub instructions: Option<String>,
    pub active: Option<bool>,
}

impl AgentBody {
    pub fn validate(&self) -> Result<(), DomainError> {
        if let Some(n) = &self.name {
            let len = n.chars().count();
            if !(1..=60).contains(&len) {
                return Err(DomainError::validation("name must be 1..=60 characters"));
            }
        }
        if let Some(d) = &self.description {
            if d.chars().count() > 500 {
                return Err(DomainError::validation(
                    "description must be <= 500 characters",
                ));
            }
        }
        if let Some(i) = &self.instructions {
            if i.chars().count() > 4000 {
                return Err(DomainError::validation(
                    "instructions must be <= 4000 characters",
                ));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AgentsListResponse {
    pub agents: Vec<AgentSpec>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeleteAgentResponse {
    pub deleted: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChoiceInfo {
    pub id: String,
    pub label: String,
    pub description: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct OrchestrationView {
    pub router: String,
    pub routers: Vec<String>,
    #[serde(default)]
    pub router_info: Vec<ChoiceInfo>,
    pub residency_policy: String,
    pub policies: Vec<String>,
    #[serde(default)]
    pub policy_info: Vec<ChoiceInfo>,
    pub preload: bool,
    pub allow_downgrade: bool,
    pub approvals: bool,
    pub max_plan_steps: usize,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct OrchestrationPatch {
    pub router: Option<String>,
    pub residency_policy: Option<String>,
    pub preload: Option<bool>,
    pub approvals: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ModelCostView {
    pub name: String,
    pub vram_gb: f64,
    pub load_s: f64,
    pub gen_tps: f64,
    pub prefill_tps: f64,
    pub capability: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RoutingStatsResponse {
    #[serde(flatten)]
    pub stats: RoutingStatsFile,
    pub costs: BTreeMap<String, ModelCostView>,
}

// ===============================================================================================
// 6. Tools & Approvals (12 HTTP)
// ===============================================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolGroupView {
    pub id: String,
    pub name: String,
    pub description: String,
    pub destructive: bool,
    pub sandboxed: bool,
    pub always_ask: bool,
    pub permission: Permission,
    pub effective: Permission,
    pub enabled: bool,
    pub tools: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolRootView {
    pub path: String,
    pub mode: FolderMode,
    pub label: String,
    pub builtin: bool,
    pub exists: bool,
    pub default: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SandboxStatusView {
    pub ready: bool,
    pub path: String,
    pub packages_wanted: Vec<String>,
    pub setting_up: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ApprovalRequestView {
    pub id: String,
    pub tool: String,
    pub group: String,
    pub title: String,
    pub detail: String,
    pub context: Value,
    pub created_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolsView {
    pub groups: Vec<ToolGroupView>,
    pub roots: Vec<ToolRootView>,
    pub snapshot: bool,
    pub shell_allowlist: Vec<String>,
    pub limits: ToolLimits,
    pub sandbox: SandboxStatusView,
    pub approvals: Vec<ApprovalRequestView>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ToolGroupPatch {
    pub permission: Option<Permission>,
    pub enabled: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolRootAddBody {
    pub path: String,
    #[serde(default)]
    pub mode: FolderMode,
}

impl ToolRootAddBody {
    pub fn validate(&self) -> Result<(), DomainError> {
        if self.path.is_empty() {
            return Err(DomainError::validation("path must not be empty"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolRootRemoveQuery {
    pub path: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct ToolsSettingsPatch {
    pub snapshot: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SandboxSetupResponse {
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolActivityView {
    pub id: String,
    pub name: String,
    pub group: String,
    pub title: String,
    pub status: String,
    pub error: Option<String>,
    pub preview: String,
    pub duration_ms: u64,
    pub snapshot: Option<String>,
    pub files: Vec<String>,
    pub files_abs: Vec<String>,
    pub approval: Option<String>,
    pub started_at: f64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolsActivityResponse {
    pub activity: Vec<ToolActivityView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolRunBody {
    pub name: String,
    #[serde(default)]
    pub args: Value,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ToolRunResponse {
    #[serde(flatten)]
    pub activity: ToolActivityView,
    pub output: Option<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SnapshotRestoreBody {
    pub snapshot: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct SnapshotRestoreResponse {
    pub restored: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ApprovalsListResponse {
    pub approvals: Vec<ApprovalRequestView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApprovalResolveBody {
    pub approve: bool,
    #[serde(default)]
    pub remember: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ApprovalResolveResponse {
    pub id: String,
    pub approved: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ToolFileQuery {
    pub path: String,
}

// ===============================================================================================
// 7. Images (9 HTTP)
// ===============================================================================================

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImageRuntimeView {
    pub ready: bool,
    pub setting_up: bool,
    pub error: Option<String>,
    pub log: Vec<String>,
    pub packages: Vec<String>,
    pub path: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ImageDownloadStateView {
    pub model_id: String,
    pub received: u64,
    pub total: u64,
    pub bytes_per_s: f64,
    pub file: String,
    pub status: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ImageModelView {
    pub id: String,
    pub name: String,
    pub publisher: String,
    pub description: String,
    pub repo: String,
    pub revision: String,
    pub include: Vec<String>,
    pub size_gb: f64,
    pub vram_gb: f64,
    pub width: u32,
    pub height: u32,
    pub steps: u32,
    pub max_steps: u32,
    pub guidance: f64,
    pub architecture: String,
    pub sampler: String,
    pub timestep_spacing: Option<String>,
    pub cpu_text_encoders: bool,
    pub fp16: bool,
    pub tags: Vec<String>,
    pub content_note: String,
    pub license: String,
    pub license_url: String,
    pub installed: bool,
    pub optimized: bool,
    pub optimizing: bool,
    pub download: Option<ImageDownloadStateView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ImagesStatusView {
    pub runtime: ImageRuntimeView,
    pub models: Vec<ImageModelView>,
    pub ready: bool,
    pub default_model: Option<String>,
    pub active: Option<Value>,
    pub resident: Option<String>,
    pub device: Option<String>,
    pub output_folder: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CancelImageDownloadResponse {
    pub cancelled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ImageGenerateBody {
    pub prompt: String,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub negative_prompt: String,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub steps: Option<u32>,
    #[serde(default)]
    pub guidance: Option<f64>,
    #[serde(default)]
    pub seed: Option<i64>,
    #[serde(default = "default_one_u32")]
    pub count: u32,
    #[serde(default)]
    pub project_id: Option<String>,
}

impl ImageGenerateBody {
    pub fn validate(&self) -> Result<(), DomainError> {
        let plen = self.prompt.chars().count();
        if !(1..=1000).contains(&plen) {
            return Err(DomainError::validation(
                "prompt must be 1..=1000 characters",
            ));
        }
        if self.negative_prompt.chars().count() > 1000 {
            return Err(DomainError::validation(
                "negative_prompt must be <= 1000 characters",
            ));
        }
        if let Some(w) = self.width {
            if !(256..=1536).contains(&w) {
                return Err(DomainError::validation("width must be 256..=1536"));
            }
        }
        if let Some(h) = self.height {
            if !(256..=1536).contains(&h) {
                return Err(DomainError::validation("height must be 256..=1536"));
            }
        }
        if let Some(s) = self.steps {
            if !(1..=50).contains(&s) {
                return Err(DomainError::validation("steps must be 1..=50"));
            }
        }
        if let Some(g) = self.guidance {
            if !g.is_finite() || !(0.0..=20.0).contains(&g) {
                return Err(DomainError::validation("guidance must be 0..=20"));
            }
        }
        if let Some(seed) = self.seed {
            if !(0..=2_147_483_647).contains(&seed) {
                return Err(DomainError::validation("seed must be 0..=2147483647"));
            }
        }
        if !(1..=4).contains(&self.count) {
            return Err(DomainError::validation("count must be 1..=4"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImageGenerateResponse {
    pub model: String,
    pub seed: u64,
    pub count: u32,
    pub outputs: Vec<String>,
    pub steps: u32,
    pub width: u32,
    pub height: u32,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImageChatBody {
    pub text: String,
    #[serde(default)]
    pub conversation_id: Option<String>,
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub steps: Option<u32>,
    #[serde(default)]
    pub seed: Option<i64>,
}

impl ImageChatBody {
    pub fn validate(&self) -> Result<(), DomainError> {
        let len = self.text.chars().count();
        if !(1..=1000).contains(&len) {
            return Err(DomainError::validation("text must be 1..=1000 characters"));
        }
        if let Some(w) = self.width {
            if !(256..=1536).contains(&w) {
                return Err(DomainError::validation("width must be 256..=1536"));
            }
        }
        if let Some(h) = self.height {
            if !(256..=1536).contains(&h) {
                return Err(DomainError::validation("height must be 256..=1536"));
            }
        }
        if let Some(s) = self.steps {
            if !(1..=50).contains(&s) {
                return Err(DomainError::validation("steps must be 1..=50"));
            }
        }
        if let Some(seed) = self.seed {
            if !(0..=2_147_483_647).contains(&seed) {
                return Err(DomainError::validation("seed must be 0..=2147483647"));
            }
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CancelImageResponse {
    pub cancelled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct GalleryQuery {
    pub project: Option<String>,
    #[serde(default = "default_gallery_limit")]
    pub limit: usize,
}

impl Default for GalleryQuery {
    fn default() -> Self {
        Self {
            project: None,
            limit: default_gallery_limit(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct GalleryResponse {
    pub images: Vec<GalleryEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeleteImageResponse {
    pub deleted: String,
}

// ===============================================================================================
// 8. Assistant (17 HTTP)
// ===============================================================================================

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct MicrophoneStatus {
    pub connected: bool,
    pub level: f64,
    pub last_frame_at: f64,
    pub last_sound_at: f64,
    pub label: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrowserStatus {
    pub connected: bool,
    pub paired: bool,
    pub name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AssistantSetupStatus {
    pub state: String,
    pub stage: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub received: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub total: Option<u64>,
}

impl Default for AssistantSetupStatus {
    fn default() -> Self {
        Self {
            state: "idle".to_string(),
            stage: String::new(),
            received: None,
            total: None,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct AssistantStatusView {
    pub state: String,
    pub error: Option<String>,
    pub session_id: Option<String>,
    pub turn_id: String,
    pub conversation_id: Option<String>,
    pub voice: bool,
    pub muted: bool,
    pub microphone: MicrophoneStatus,
    pub testing: bool,
    pub runtime_ready: bool,
    pub model_ready: bool,
    pub visual_ready: bool,
    pub settings: AssistantSettings,
    pub setup: AssistantSetupStatus,
    pub browser: BrowserStatus,
    pub memories: Vec<AssistantMemory>,
    pub messages: Vec<Message>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AssistantStartBody {
    pub voice: bool,
    pub conversation_id: Option<String>,
    pub project_id: Option<String>,
    pub test_only: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AssistantStartResponse {
    pub session_id: String,
    pub audio_token: String,
    pub conversation_id: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AssistantStopResponse {
    pub stopped: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AssistantInterruptResponse {
    pub interrupted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AssistantListenResponse {
    pub listening: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AssistantTurnBody {
    pub text: String,
}

impl AssistantTurnBody {
    pub fn validate(&self) -> Result<(), DomainError> {
        let len = self.text.chars().count();
        if !(1..=12_000).contains(&len) {
            return Err(DomainError::validation("text must be 1..=12000 characters"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AssistantTurnResponse {
    pub conversation_id: String,
    pub message_id: String,
    pub turn_id: String,
    pub session_id: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VoicePreviewResponse {
    pub wav: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrowserPairResponse {
    pub code: String,
    pub expires_in: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrowserRevokeResponse {
    pub revoked: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MemoriesResponse {
    pub memories: Vec<AssistantMemory>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct DeleteMemoriesResponse {
    pub deleted: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MemoryUpdateBody {
    pub text: String,
}

impl MemoryUpdateBody {
    pub fn validate(&self) -> Result<(), DomainError> {
        let len = self.text.chars().count();
        if !(1..=300).contains(&len) {
            return Err(DomainError::validation("text must be 1..=300 characters"));
        }
        Ok(())
    }
}
