pub mod agents;
pub mod assistant;
pub mod history;
pub mod images;
pub mod models;
pub mod orchestration;
pub mod projects;
pub mod resources;
pub mod settings;
pub mod tools;
pub mod workspace;

use gpui::{AnyElement, App, AppContext as _, Entity, IntoElement as _};

use crate::stores::{AppStores, PageId};

pub use agents::AgentsView;
pub use assistant::{AssistantOverlayView, AssistantView};
pub use history::HistoryView;
pub use images::ImagesView;
pub use models::ModelsView;
pub use orchestration::OrchestrationView;
pub use projects::ProjectsView;
pub use resources::ResourcesView;
pub use settings::SettingsView;
pub use tools::ToolsView;
pub use workspace::WorkspaceView;

/// Tagged handle to the active page's GPUI view entity.
#[derive(Clone)]
pub enum ActiveViewEntity {
    Workspace(Entity<WorkspaceView>),
    Assistant(Entity<AssistantView>),
    Images(Entity<ImagesView>),
    Projects(Entity<ProjectsView>),
    History(Entity<HistoryView>),
    Models(Entity<ModelsView>),
    Agents(Entity<AgentsView>),
    Tools(Entity<ToolsView>),
    Orchestration(Entity<OrchestrationView>),
    Resources(Entity<ResourcesView>),
    Settings(Entity<SettingsView>),
}

impl ActiveViewEntity {
    pub fn into_any_element(&self) -> AnyElement {
        match self {
            Self::Workspace(v) => v.clone().into_any_element(),
            Self::Assistant(v) => v.clone().into_any_element(),
            Self::Images(v) => v.clone().into_any_element(),
            Self::Projects(v) => v.clone().into_any_element(),
            Self::History(v) => v.clone().into_any_element(),
            Self::Models(v) => v.clone().into_any_element(),
            Self::Agents(v) => v.clone().into_any_element(),
            Self::Tools(v) => v.clone().into_any_element(),
            Self::Orchestration(v) => v.clone().into_any_element(),
            Self::Resources(v) => v.clone().into_any_element(),
            Self::Settings(v) => v.clone().into_any_element(),
        }
    }
}

/// Owns persistent GPUI view entities for all 11 active [`PageId`] routes.
#[derive(Clone)]
pub struct ViewRegistry {
    pub workspace: Entity<WorkspaceView>,
    pub assistant: Entity<AssistantView>,
    pub images: Entity<ImagesView>,
    pub projects: Entity<ProjectsView>,
    pub history: Entity<HistoryView>,
    pub models: Entity<ModelsView>,
    pub agents: Entity<AgentsView>,
    pub tools: Entity<ToolsView>,
    pub orchestration: Entity<OrchestrationView>,
    pub resources: Entity<ResourcesView>,
    pub settings: Entity<SettingsView>,
}

impl ViewRegistry {
    pub fn new(stores: AppStores, cx: &mut App) -> Self {
        Self {
            workspace: cx.new(|cx| WorkspaceView::new(stores.clone(), cx)),
            assistant: cx.new(|cx| AssistantView::new(stores.clone(), cx)),
            images: cx.new(|cx| ImagesView::new(stores.clone(), cx)),
            projects: cx.new(|cx| ProjectsView::new(stores.clone(), cx)),
            history: cx.new(|cx| HistoryView::new(stores.clone(), cx)),
            models: cx.new(|cx| ModelsView::new(stores.clone(), cx)),
            agents: cx.new(|cx| AgentsView::new(stores.clone(), cx)),
            tools: cx.new(|cx| ToolsView::new(stores.clone(), cx)),
            orchestration: cx.new(|cx| OrchestrationView::new(stores.clone(), cx)),
            resources: cx.new(|cx| ResourcesView::new(stores.clone(), cx)),
            settings: cx.new(|cx| SettingsView::new(stores, cx)),
        }
    }

    pub fn view_for(&self, page: PageId, _cx: &mut App) -> ActiveViewEntity {
        match page {
            PageId::Workspace => ActiveViewEntity::Workspace(self.workspace.clone()),
            PageId::Assistant => ActiveViewEntity::Assistant(self.assistant.clone()),
            PageId::Images => ActiveViewEntity::Images(self.images.clone()),
            PageId::Projects => ActiveViewEntity::Projects(self.projects.clone()),
            PageId::History => ActiveViewEntity::History(self.history.clone()),
            PageId::Models => ActiveViewEntity::Models(self.models.clone()),
            PageId::Agents => ActiveViewEntity::Agents(self.agents.clone()),
            PageId::Tools => ActiveViewEntity::Tools(self.tools.clone()),
            PageId::Orchestration => ActiveViewEntity::Orchestration(self.orchestration.clone()),
            PageId::Resources => ActiveViewEntity::Resources(self.resources.clone()),
            PageId::Settings => ActiveViewEntity::Settings(self.settings.clone()),
        }
    }

    pub fn render_page(&self, page: PageId, cx: &mut App) -> AnyElement {
        self.view_for(page, cx).into_any_element()
    }
}
