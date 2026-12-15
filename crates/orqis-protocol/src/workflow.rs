use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::storage::{Attachment, ToolCallEntry};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepStatus {
    Pending,
    Loading,
    Running,
    Awaiting,
    Done,
    Failed,
    Skipped,
    Cancelled,
}

impl Default for StepStatus {
    fn default() -> Self {
        Self::Pending
    }
}

impl StepStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::Loading => "loading",
            Self::Running => "running",
            Self::Awaiting => "awaiting",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Skipped => "skipped",
            Self::Cancelled => "cancelled",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum RunStatus {
    Planning,
    Running,
    Awaiting,
    Done,
    Failed,
    Stopped,
}

impl Default for RunStatus {
    fn default() -> Self {
        Self::Planning
    }
}

impl RunStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Planning => "planning",
            Self::Running => "running",
            Self::Awaiting => "awaiting",
            Self::Done => "done",
            Self::Failed => "failed",
            Self::Stopped => "stopped",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct WorkflowStep {
    pub id: String,
    pub title: String,
    pub short: String,
    pub agent: String,
    pub instructions: String,
    #[serde(default)]
    pub depends_on: Vec<String>,
    #[serde(default)]
    pub checkpoint: bool,
    #[serde(default)]
    pub status: StepStatus,
    #[serde(default)]
    pub model_id: Option<String>,
    #[serde(default)]
    pub output: String,
    #[serde(default)]
    pub reasoning: String,
    #[serde(default)]
    pub tool_calls: Vec<ToolCallEntry>,
    #[serde(default)]
    pub files: Vec<String>,
    #[serde(default)]
    pub files_abs: Vec<String>,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub warning: Option<String>,
    #[serde(default)]
    pub tokens: u64,
    #[serde(default)]
    pub started_at: Option<f64>,
    #[serde(default)]
    pub finished_at: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Workflow {
    pub id: String,
    pub conversation_id: String,
    pub message_id: String,
    pub prompt: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub steps: Vec<WorkflowStep>,
    #[serde(default)]
    pub status: RunStatus,
    #[serde(default = "default_true")]
    pub approvals: bool,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(rename = "final", default)]
    pub final_output: String,
    #[serde(default)]
    pub plan_s: Option<f64>,
    #[serde(default)]
    pub attachments: Vec<Attachment>,
    #[serde(default)]
    pub created_at: f64,
    #[serde(default)]
    pub updated_at: f64,
    #[serde(default)]
    pub finished_at: Option<f64>,
    #[serde(default)]
    pub estimate: Value,
    #[serde(default)]
    pub routes: Vec<Value>,
    #[serde(default)]
    pub project_id: Option<String>,
}

fn default_true() -> bool {
    true
}

// ---- Routing DTOs -----------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RouteDecision {
    pub model_id: String,
    pub reason: String,
    #[serde(default)]
    pub preferred: Option<String>,
    #[serde(default)]
    pub avoided_switch: bool,
    #[serde(default)]
    pub candidates: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PlanStepSummary {
    pub step_id: String,
    pub label: String,
    pub model_id: String,
    pub load_s: f64,
    pub exec_s: f64,
    #[serde(default)]
    pub evicted: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RoutePlanSummary {
    pub total_s: f64,
    pub load_s: f64,
    pub exec_s: f64,
    pub switches: usize,
    pub steps: Vec<PlanStepSummary>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RouteCandidate {
    pub model_id: String,
    pub score: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub est_s: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switches: Option<usize>,
    #[serde(default)]
    pub own: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct EvictionNotice {
    pub model_id: String,
    pub why: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RouteDecidedPayload {
    pub run_id: String,
    pub id: String,
    pub time: String,
    pub step_id: String,
    pub step: String,
    pub agent: String,
    pub model_id: String,
    pub reason: String,
    pub preferred: Option<String>,
    pub switch_s: Option<f64>,
    pub preloaded: bool,
    pub evicted: Vec<EvictionNotice>,
    pub candidates: Vec<RouteCandidate>,
    pub plan: Option<RoutePlanSummary>,
    pub router: String,
    pub policy: String,
}
