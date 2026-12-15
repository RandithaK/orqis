use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::api::{ResourceSample, SystemResponse};

/// Canonical EventBus wire frame: `{"type": str, "ts": float, "data": any}`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Event {
    #[serde(rename = "type")]
    pub event_type: String,
    pub ts: f64,
    pub data: Value,
}

impl Event {
    pub fn new(event_type: impl Into<String>, data: Value, ts: f64) -> Self {
        Self {
            event_type: event_type.into(),
            ts,
            data,
        }
    }
}

/// Snapshot sent immediately on `/ws` connect: `{"type": "hello", "data": {...}}`.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HelloEvent {
    #[serde(rename = "type")]
    pub event_type: String,
    pub data: HelloData,
}

impl HelloEvent {
    pub fn new(data: HelloData) -> Self {
        Self {
            event_type: EventKind::Hello.as_str().to_string(),
            data,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HelloData {
    pub version: String,
    pub system: SystemResponse,
    pub history: Vec<ResourceSample>,
}

/// All 51 EventBus event types (`hello` snapshot + 50 published events).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum EventKind {
    // Snapshot (1)
    #[serde(rename = "hello")]
    Hello,

    // Resources (1)
    #[serde(rename = "resources.sample")]
    ResourcesSample,

    // Models (7)
    #[serde(rename = "model.state")]
    ModelState,
    #[serde(rename = "model.download")]
    ModelDownload,
    #[serde(rename = "model.profile")]
    ModelProfile,
    #[serde(rename = "model.profiling")]
    ModelProfiling,
    #[serde(rename = "model.import")]
    ModelImport,
    #[serde(rename = "model.evicted")]
    ModelEvicted,
    #[serde(rename = "models.changed")]
    ModelsChanged,

    // Chat (5)
    #[serde(rename = "chat.started")]
    ChatStarted,
    #[serde(rename = "chat.status")]
    ChatStatus,
    #[serde(rename = "chat.delta")]
    ChatDelta,
    #[serde(rename = "chat.tool")]
    ChatTool,
    #[serde(rename = "chat.done")]
    ChatDone,

    // Runs / Steps / Routing (9)
    #[serde(rename = "run.created")]
    RunCreated,
    #[serde(rename = "run.planned")]
    RunPlanned,
    #[serde(rename = "run.status")]
    RunStatus,
    #[serde(rename = "run.log")]
    RunLog,
    #[serde(rename = "run.done")]
    RunDone,
    #[serde(rename = "step.status")]
    StepStatus,
    #[serde(rename = "step.delta")]
    StepDelta,
    #[serde(rename = "step.tool")]
    StepTool,
    #[serde(rename = "route.decided")]
    RouteDecided,

    // Tools / Approvals (5)
    #[serde(rename = "tool.activity")]
    ToolActivity,
    #[serde(rename = "tools.changed")]
    ToolsChanged,
    #[serde(rename = "tools.sandbox")]
    ToolsSandbox,
    #[serde(rename = "approval.requested")]
    ApprovalRequested,
    #[serde(rename = "approval.resolved")]
    ApprovalResolved,

    // Images (8)
    #[serde(rename = "image.started")]
    ImageStarted,
    #[serde(rename = "image.progress")]
    ImageProgress,
    #[serde(rename = "image.created")]
    ImageCreated,
    #[serde(rename = "image.done")]
    ImageDone,
    #[serde(rename = "images.setup")]
    ImagesSetup,
    #[serde(rename = "images.download")]
    ImagesDownload,
    #[serde(rename = "images.optimize")]
    ImagesOptimize,
    #[serde(rename = "images.changed")]
    ImagesChanged,

    // Domain sync (3)
    #[serde(rename = "agents.changed")]
    AgentsChanged,
    #[serde(rename = "projects.changed")]
    ProjectsChanged,
    #[serde(rename = "settings.changed")]
    SettingsChanged,

    // Assistant (12)
    #[serde(rename = "assistant.state")]
    AssistantState,
    #[serde(rename = "assistant.microphone")]
    AssistantMicrophone,
    #[serde(rename = "assistant.setup")]
    AssistantSetup,
    #[serde(rename = "assistant.browser")]
    AssistantBrowser,
    #[serde(rename = "assistant.memories")]
    AssistantMemories,
    #[serde(rename = "assistant.transcript")]
    AssistantTranscript,
    #[serde(rename = "assistant.error")]
    AssistantError,
    #[serde(rename = "assistant.started")]
    AssistantStarted,
    #[serde(rename = "assistant.delta")]
    AssistantDelta,
    #[serde(rename = "assistant.tool")]
    AssistantTool,
    #[serde(rename = "assistant.done")]
    AssistantDone,
    #[serde(rename = "assistant.settings")]
    AssistantSettings,
}

impl EventKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Hello => "hello",
            Self::ResourcesSample => "resources.sample",
            Self::ModelState => "model.state",
            Self::ModelDownload => "model.download",
            Self::ModelProfile => "model.profile",
            Self::ModelProfiling => "model.profiling",
            Self::ModelImport => "model.import",
            Self::ModelEvicted => "model.evicted",
            Self::ModelsChanged => "models.changed",
            Self::ChatStarted => "chat.started",
            Self::ChatStatus => "chat.status",
            Self::ChatDelta => "chat.delta",
            Self::ChatTool => "chat.tool",
            Self::ChatDone => "chat.done",
            Self::RunCreated => "run.created",
            Self::RunPlanned => "run.planned",
            Self::RunStatus => "run.status",
            Self::RunLog => "run.log",
            Self::RunDone => "run.done",
            Self::StepStatus => "step.status",
            Self::StepDelta => "step.delta",
            Self::StepTool => "step.tool",
            Self::RouteDecided => "route.decided",
            Self::ToolActivity => "tool.activity",
            Self::ToolsChanged => "tools.changed",
            Self::ToolsSandbox => "tools.sandbox",
            Self::ApprovalRequested => "approval.requested",
            Self::ApprovalResolved => "approval.resolved",
            Self::ImageStarted => "image.started",
            Self::ImageProgress => "image.progress",
            Self::ImageCreated => "image.created",
            Self::ImageDone => "image.done",
            Self::ImagesSetup => "images.setup",
            Self::ImagesDownload => "images.download",
            Self::ImagesOptimize => "images.optimize",
            Self::ImagesChanged => "images.changed",
            Self::AgentsChanged => "agents.changed",
            Self::ProjectsChanged => "projects.changed",
            Self::SettingsChanged => "settings.changed",
            Self::AssistantState => "assistant.state",
            Self::AssistantMicrophone => "assistant.microphone",
            Self::AssistantSetup => "assistant.setup",
            Self::AssistantBrowser => "assistant.browser",
            Self::AssistantMemories => "assistant.memories",
            Self::AssistantTranscript => "assistant.transcript",
            Self::AssistantError => "assistant.error",
            Self::AssistantStarted => "assistant.started",
            Self::AssistantDelta => "assistant.delta",
            Self::AssistantTool => "assistant.tool",
            Self::AssistantDone => "assistant.done",
            Self::AssistantSettings => "assistant.settings",
        }
    }

    pub fn from_name(s: &str) -> Option<Self> {
        match s {
            "hello" => Some(Self::Hello),
            "resources.sample" => Some(Self::ResourcesSample),
            "model.state" => Some(Self::ModelState),
            "model.download" => Some(Self::ModelDownload),
            "model.profile" => Some(Self::ModelProfile),
            "model.profiling" => Some(Self::ModelProfiling),
            "model.import" => Some(Self::ModelImport),
            "model.evicted" => Some(Self::ModelEvicted),
            "models.changed" => Some(Self::ModelsChanged),
            "chat.started" => Some(Self::ChatStarted),
            "chat.status" => Some(Self::ChatStatus),
            "chat.delta" => Some(Self::ChatDelta),
            "chat.tool" => Some(Self::ChatTool),
            "chat.done" => Some(Self::ChatDone),
            "run.created" => Some(Self::RunCreated),
            "run.planned" => Some(Self::RunPlanned),
            "run.status" => Some(Self::RunStatus),
            "run.log" => Some(Self::RunLog),
            "run.done" => Some(Self::RunDone),
            "step.status" => Some(Self::StepStatus),
            "step.delta" => Some(Self::StepDelta),
            "step.tool" => Some(Self::StepTool),
            "route.decided" => Some(Self::RouteDecided),
            "tool.activity" => Some(Self::ToolActivity),
            "tools.changed" => Some(Self::ToolsChanged),
            "tools.sandbox" => Some(Self::ToolsSandbox),
            "approval.requested" => Some(Self::ApprovalRequested),
            "approval.resolved" => Some(Self::ApprovalResolved),
            "image.started" => Some(Self::ImageStarted),
            "image.progress" => Some(Self::ImageProgress),
            "image.created" => Some(Self::ImageCreated),
            "image.done" => Some(Self::ImageDone),
            "images.setup" => Some(Self::ImagesSetup),
            "images.download" => Some(Self::ImagesDownload),
            "images.optimize" => Some(Self::ImagesOptimize),
            "images.changed" => Some(Self::ImagesChanged),
            "agents.changed" => Some(Self::AgentsChanged),
            "projects.changed" => Some(Self::ProjectsChanged),
            "settings.changed" => Some(Self::SettingsChanged),
            "assistant.state" => Some(Self::AssistantState),
            "assistant.microphone" => Some(Self::AssistantMicrophone),
            "assistant.setup" => Some(Self::AssistantSetup),
            "assistant.browser" => Some(Self::AssistantBrowser),
            "assistant.memories" => Some(Self::AssistantMemories),
            "assistant.transcript" => Some(Self::AssistantTranscript),
            "assistant.error" => Some(Self::AssistantError),
            "assistant.started" => Some(Self::AssistantStarted),
            "assistant.delta" => Some(Self::AssistantDelta),
            "assistant.tool" => Some(Self::AssistantTool),
            "assistant.done" => Some(Self::AssistantDone),
            "assistant.settings" => Some(Self::AssistantSettings),
            _ => None,
        }
    }
}

/// All 50 published EventBus event names (excluding `hello`).
pub const PUBLISHED_EVENT_TYPES: [&str; 50] = [
    "resources.sample",
    "model.state",
    "model.download",
    "model.profile",
    "model.profiling",
    "model.import",
    "model.evicted",
    "models.changed",
    "chat.started",
    "chat.status",
    "chat.delta",
    "chat.tool",
    "chat.done",
    "run.created",
    "run.planned",
    "run.status",
    "run.log",
    "run.done",
    "step.status",
    "step.delta",
    "step.tool",
    "route.decided",
    "tool.activity",
    "tools.changed",
    "tools.sandbox",
    "approval.requested",
    "approval.resolved",
    "image.started",
    "image.progress",
    "image.created",
    "image.done",
    "images.setup",
    "images.download",
    "images.optimize",
    "images.changed",
    "agents.changed",
    "projects.changed",
    "settings.changed",
    "assistant.state",
    "assistant.microphone",
    "assistant.setup",
    "assistant.browser",
    "assistant.memories",
    "assistant.transcript",
    "assistant.error",
    "assistant.started",
    "assistant.delta",
    "assistant.tool",
    "assistant.done",
    "assistant.settings",
];
