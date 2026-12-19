pub mod agents;
pub mod assistant;
pub mod history;
pub mod home;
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
pub use home::{ComingSoonView, HomeView};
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
    Home(Entity<HomeView>),
    Workspace(Entity<WorkspaceView>),
    Assistant(Entity<AssistantView>),
    Images(Entity<ImagesView>),
    Projects(Entity<ProjectsView>),
    Agents(Entity<AgentsView>),
    Models(Entity<ModelsView>),
    Orchestration(Entity<OrchestrationView>),
    Resources(Entity<ResourcesView>),
    Tools(Entity<ToolsView>),
    History(Entity<HistoryView>),
    Settings(Entity<SettingsView>),
    ComingSoon(Entity<ComingSoonView>),
}

impl ActiveViewEntity {
    pub fn into_any_element(&self) -> AnyElement {
        match self {
            Self::Home(v) => v.clone().into_any_element(),
            Self::Workspace(v) => v.clone().into_any_element(),
            Self::Assistant(v) => v.clone().into_any_element(),
            Self::Images(v) => v.clone().into_any_element(),
            Self::Projects(v) => v.clone().into_any_element(),
            Self::Agents(v) => v.clone().into_any_element(),
            Self::Models(v) => v.clone().into_any_element(),
            Self::Orchestration(v) => v.clone().into_any_element(),
            Self::Resources(v) => v.clone().into_any_element(),
            Self::Tools(v) => v.clone().into_any_element(),
            Self::History(v) => v.clone().into_any_element(),
            Self::Settings(v) => v.clone().into_any_element(),
            Self::ComingSoon(v) => v.clone().into_any_element(),
        }
    }
}

/// Owns persistent GPUI view entities for all 14 [`PageId`] routes.
#[derive(Clone)]
pub struct ViewRegistry {
    pub home: Entity<HomeView>,
    pub workspace: Entity<WorkspaceView>,
    pub assistant: Entity<AssistantView>,
    pub images: Entity<ImagesView>,
    pub projects: Entity<ProjectsView>,
    pub agents: Entity<AgentsView>,
    pub models: Entity<ModelsView>,
    pub orchestration: Entity<OrchestrationView>,
    pub resources: Entity<ResourcesView>,
    pub tools: Entity<ToolsView>,
    pub history: Entity<HistoryView>,
    pub settings: Entity<SettingsView>,
    pub coming_soon: Entity<ComingSoonView>,
}

impl ViewRegistry {
    pub fn new(stores: AppStores, cx: &mut App) -> Self {
        Self {
            home: cx.new(|cx| HomeView::new(stores.clone(), cx)),
            workspace: cx.new(|cx| WorkspaceView::new(stores.clone(), cx)),
            assistant: cx.new(|cx| AssistantView::new(stores.clone(), cx)),
            images: cx.new(|cx| ImagesView::new(stores.clone(), cx)),
            projects: cx.new(|cx| ProjectsView::new(stores.clone(), cx)),
            agents: cx.new(|cx| AgentsView::new(stores.clone(), cx)),
            models: cx.new(|cx| ModelsView::new(stores.clone(), cx)),
            orchestration: cx.new(|cx| OrchestrationView::new(stores.clone(), cx)),
            resources: cx.new(|cx| ResourcesView::new(stores.clone(), cx)),
            tools: cx.new(|cx| ToolsView::new(stores.clone(), cx)),
            history: cx.new(|cx| HistoryView::new(stores.clone(), cx)),
            settings: cx.new(|cx| SettingsView::new(stores.clone(), cx)),
            coming_soon: cx.new(|cx| ComingSoonView::new(PageId::Automations, stores, cx)),
        }
    }

    pub fn view_for(&self, page: PageId, cx: &mut App) -> ActiveViewEntity {
        match page {
            PageId::Home => ActiveViewEntity::Home(self.home.clone()),
            PageId::Workspace => ActiveViewEntity::Workspace(self.workspace.clone()),
            PageId::Assistant => ActiveViewEntity::Assistant(self.assistant.clone()),
            PageId::Images => ActiveViewEntity::Images(self.images.clone()),
            PageId::Projects => ActiveViewEntity::Projects(self.projects.clone()),
            PageId::Agents => ActiveViewEntity::Agents(self.agents.clone()),
            PageId::Models => ActiveViewEntity::Models(self.models.clone()),
            PageId::Orchestration => ActiveViewEntity::Orchestration(self.orchestration.clone()),
            PageId::Resources => ActiveViewEntity::Resources(self.resources.clone()),
            PageId::Tools => ActiveViewEntity::Tools(self.tools.clone()),
            PageId::History => ActiveViewEntity::History(self.history.clone()),
            PageId::Settings => ActiveViewEntity::Settings(self.settings.clone()),
            PageId::Automations | PageId::Integrations => {
                self.coming_soon.update(cx, |v, cx| v.set_page(page, cx));
                ActiveViewEntity::ComingSoon(self.coming_soon.clone())
            }
        }
    }

    pub fn render_page(&self, page: PageId, cx: &mut App) -> AnyElement {
        self.view_for(page, cx).into_any_element()
    }
}
