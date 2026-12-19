use std::collections::HashMap;

use gpui::Context;
use orqis_protocol::{RoutePlanSummary, RunStatus, StepStatus, ToolCallEntry};
use serde::{Deserialize, Serialize};

pub const RUN_LOGS_CAP: usize = 300;
pub const RUN_DECISIONS_CAP: usize = 200;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum WorkspaceMode {
    #[default]
    Chat,
    Autonomous,
    Image,
}

impl WorkspaceMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Chat => "chat",
            Self::Autonomous => "autonomous",
            Self::Image => "image",
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Chat => "Chat",
            Self::Autonomous => "Autonomous",
            Self::Image => "Image",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StepIcon {
    Folder,
    Chart,
    Code,
    Shield,
    File,
    Search,
    Brain,
    #[default]
    Pen,
}

impl StepIcon {
    pub fn for_agent(agent_id: &str) -> Self {
        match agent_id {
            "data" => Self::Folder,
            "analysis" => Self::Chart,
            "coding" => Self::Code,
            "reviewer" => Self::Shield,
            "writing" => Self::File,
            "planner" => Self::Brain,
            _ => Self::Pen,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ArtifactKind {
    Chart,
    Pdf,
    Csv,
    #[default]
    Md,
}

impl ArtifactKind {
    pub fn from_filename(name: &str) -> Self {
        let lower = name.to_ascii_lowercase();
        if [".png", ".jpg", ".jpeg", ".svg", ".gif", ".webp"]
            .iter()
            .any(|ext| lower.ends_with(ext))
        {
            Self::Chart
        } else if lower.ends_with(".pdf") {
            Self::Pdf
        } else if [".csv", ".tsv", ".xlsx"]
            .iter()
            .any(|ext| lower.ends_with(ext))
        {
            Self::Csv
        } else {
            Self::Md
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunArtifact {
    pub id: String,
    pub name: String,
    pub kind: ArtifactKind,
    pub size: String,
    pub path: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LiveStep {
    pub id: String,
    pub title: String,
    pub short: String,
    pub agent_id: String,
    pub model_id: String,
    pub icon: StepIcon,
    pub depends_on: Vec<String>,
    pub status: StepStatus,
    pub progress: f32,
    pub duration_sec: Option<u64>,
    pub tokens: u64,
    pub token_budget: u32,
    pub approval: bool,
    pub output: String,
    pub reasoning: String,
    pub tool_calls: Vec<ToolCallEntry>,
    pub files: Vec<String>,
    pub files_abs: Vec<String>,
    pub error: Option<String>,
    pub warning: Option<String>,
    pub started_at: Option<f64>,
    pub finished_at: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RouteEstimateView {
    pub router: String,
    pub policy: String,
    pub plan: RoutePlanSummary,
    pub baseline: RoutePlanSummary,
    pub baseline_label: String,
    #[serde(default)]
    pub actual: Option<RouteActualView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RouteActualView {
    pub switches: usize,
    pub load_s: f64,
    #[serde(default)]
    pub hidden_load_s: Option<f64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LiveRun {
    pub id: String,
    pub title: String,
    pub prompt: String,
    pub steps: Vec<LiveStep>,
    pub status: RunStatus,
    pub elapsed: f64,
    pub artifacts: Vec<RunArtifact>,
    pub started_at: String,
    pub conversation_id: String,
    pub message_id: String,
    pub error: Option<String>,
    pub final_output: String,
    pub created_ts: f64,
    pub finished_ts: Option<f64>,
    pub plan_sec: Option<f64>,
    pub estimate: Option<RouteEstimateView>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunThreadMessage {
    pub id: String,
    pub role: String,
    pub content: String,
    pub time: String,
    pub run_id: Option<String>,
    pub attachments: Vec<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum LogLevel {
    #[default]
    Info,
    Route,
    Tool,
    Warn,
    Error,
    Ok,
}

impl LogLevel {
    pub fn from_wire(s: &str) -> Self {
        match s {
            "route" => Self::Route,
            "tool" => Self::Tool,
            "warn" => Self::Warn,
            "error" => Self::Error,
            "ok" => Self::Ok,
            _ => Self::Info,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RunLogEntry {
    pub id: String,
    pub time: String,
    pub level: LogLevel,
    pub source: String,
    pub msg: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RoutingCandidate {
    pub model_id: String,
    pub score: f64,
    pub est_sec: Option<f64>,
    pub switches: Option<usize>,
    pub own: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct EvictionInfo {
    pub model_id: String,
    pub why: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RoutingDecision {
    pub id: String,
    pub run_id: Option<String>,
    pub time: String,
    pub step: String,
    pub agent: String,
    pub model_id: String,
    pub reason: String,
    pub candidates: Vec<RoutingCandidate>,
    pub preferred: Option<String>,
    pub preloaded: bool,
    pub router: Option<String>,
    pub switch_sec: Option<f64>,
    pub evicted: Vec<EvictionInfo>,
}

pub struct RunStore {
    pub mode: WorkspaceMode,
    pub model_choice: String,
    pub messages: Vec<RunThreadMessage>,
    pub runs: HashMap<String, LiveRun>,
    pub active_run_id: Option<String>,
    pub logs: Vec<RunLogEntry>,
    pub decisions: Vec<RoutingDecision>,
    pub selected_step_id: Option<String>,
    next_log_seq: u64,
}

impl Default for RunStore {
    fn default() -> Self {
        Self::new()
    }
}

impl RunStore {
    pub fn new() -> Self {
        Self {
            mode: WorkspaceMode::Chat,
            model_choice: "auto".to_string(),
            messages: Vec::new(),
            runs: HashMap::new(),
            active_run_id: None,
            logs: Vec::new(),
            decisions: Vec::new(),
            selected_step_id: None,
            next_log_seq: 1,
        }
    }

    pub fn active_run(&self) -> Option<&LiveRun> {
        let id = self.active_run_id.as_deref()?;
        self.runs.get(id)
    }

    pub fn current_step(run: &LiveRun) -> Option<&LiveStep> {
        run.steps.iter().find(|st| {
            matches!(
                st.status,
                StepStatus::Running | StepStatus::Loading | StepStatus::Awaiting
            )
        })
    }

    pub fn set_mode(&mut self, mode: WorkspaceMode, cx: &mut Context<Self>) {
        if self.mode != mode {
            self.mode = mode;
            cx.notify();
        }
    }

    pub fn set_model_choice(&mut self, model: impl Into<String>, cx: &mut Context<Self>) {
        self.model_choice = model.into();
        cx.notify();
    }

    pub fn set_selected_step_id(&mut self, step_id: Option<String>, cx: &mut Context<Self>) {
        self.selected_step_id = step_id;
        cx.notify();
    }

    pub fn push_log(&mut self, time: String, level: LogLevel, source: String, msg: String) {
        let id = format!("log-{}", self.next_log_seq);
        self.next_log_seq = self.next_log_seq.wrapping_add(1);
        self.logs.push(RunLogEntry {
            id,
            time,
            level,
            source,
            msg,
        });
        if self.logs.len() > RUN_LOGS_CAP {
            let drop_n = self.logs.len() - RUN_LOGS_CAP;
            self.logs.drain(0..drop_n);
        }
    }

    pub fn push_decision(&mut self, decision: RoutingDecision) {
        self.decisions.retain(|d| d.id != decision.id);
        self.decisions.push(decision);
        if self.decisions.len() > RUN_DECISIONS_CAP {
            let drop_n = self.decisions.len() - RUN_DECISIONS_CAP;
            self.decisions.drain(0..drop_n);
        }
    }

    pub fn reset_for_live(&mut self, cx: &mut Context<Self>) {
        self.messages.clear();
        self.runs.clear();
        self.active_run_id = None;
        self.logs.clear();
        self.decisions.clear();
        self.selected_step_id = None;
        cx.notify();
    }
}
