pub mod app;
pub mod assistant;
pub mod bridge;
pub mod chat;
pub mod client;
pub mod connection;
pub mod images;
pub mod live_agents;
pub mod live_runs;
pub mod models;
pub mod prefs;
pub mod projects;
pub mod resources;
pub mod run;
pub mod settings;
pub mod tools;

use std::sync::Arc;

use gpui::{App, AppContext as _, Entity};

pub use app::{AppStore, PageId, ThemePref};
pub use assistant::AssistantStore;
pub use bridge::{HostBridge, NoopHostBridge};
pub use chat::{
    ChatStats, ChatStore, LiveMessage, MessageAttachmentRef, MessageStatus, SwitchingInfo,
};
pub use client::{ApiError, EngineClient};
pub use connection::{ConnectionStatus, ConnectionStore};
pub use images::{size_for, ImageJob, ImagesStore, SizeId};
pub use live_agents::AgentsStore;
pub use models::{live_model_label, ModelPendingOp, ModelsStore};
pub use projects::ProjectsStore;
pub use resources::{fmt_metric, Metrics, ResourceHistory, ResourcesStore, HISTORY_LEN};
pub use run::{
    ArtifactKind, EvictionInfo, LiveRun, LiveStep, LogLevel, RouteActualView, RouteEstimateView,
    RoutingCandidate, RoutingDecision, RunArtifact, RunLogEntry, RunStore, RunThreadMessage,
    StepIcon, WorkspaceMode, RUN_DECISIONS_CAP, RUN_LOGS_CAP,
};
pub use settings::SettingsStore;
pub use tools::{file_preview_url, ToolsStore, SANDBOX_LOG_CAP, TOOL_ACTIVITY_CAP};

#[derive(Clone)]
pub struct AppStores {
    pub client: EngineClient,
    pub bridge: Arc<dyn HostBridge>,
    pub app: Entity<AppStore>,
    pub connection: Entity<ConnectionStore>,
    pub chat: Entity<ChatStore>,
    pub run: Entity<RunStore>,
    pub models: Entity<ModelsStore>,
    pub projects: Entity<ProjectsStore>,
    pub resources: Entity<ResourcesStore>,
    pub settings: Entity<SettingsStore>,
    pub tools: Entity<ToolsStore>,
    pub images: Entity<ImagesStore>,
    pub assistant: Entity<AssistantStore>,
    pub agents: Entity<AgentsStore>,
}

impl AppStores {
    pub fn new(
        base_url: Option<String>,
        bridge: Option<Arc<dyn HostBridge>>,
        cx: &mut App,
    ) -> Self {
        let client = EngineClient::new(base_url);
        let bridge = bridge.unwrap_or_else(|| Arc::new(NoopHostBridge));
        let app = cx.new(|_| AppStore::new());
        let theme_pref = app.read(cx).theme;
        AppStore::apply_theme(theme_pref, cx);

        Self {
            client,
            bridge,
            app,
            connection: cx.new(|_| ConnectionStore::new()),
            chat: cx.new(|_| ChatStore::new()),
            run: cx.new(|_| RunStore::new()),
            models: cx.new(|_| ModelsStore::new()),
            projects: cx.new(|_| ProjectsStore::new()),
            resources: cx.new(|_| ResourcesStore::new()),
            settings: cx.new(|_| SettingsStore::new()),
            tools: cx.new(|_| ToolsStore::new()),
            images: cx.new(|_| ImagesStore::new()),
            assistant: cx.new(|_| AssistantStore::new()),
            agents: cx.new(|_| AgentsStore::new()),
        }
    }

    /// Start the background `/ws` EventBus connection loop.
    pub fn start_connection(&self, cx: &mut App) {
        let stores = self.clone();
        self.connection.update(cx, |conn, cx| {
            conn.start(stores, cx);
        });
    }
}
