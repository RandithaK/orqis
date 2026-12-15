use crate::agents::AgentStore;
use crate::assistant::AssistantService;
use crate::chat::ChatService;
use crate::config::{data_dir, load_hardware_config, models_dir};
use crate::events::EventBus;
use crate::history::ConversationStore;
use crate::images::ImageService;
use crate::models::{load_catalog, load_models_config, DownloadManager, ModelRegistry};
use crate::orchestration::Orchestrator;
use crate::resources::{ModelManager, ProfileStore, Profiler, ResourceMonitor};
use crate::routing::RoutingStats;
use crate::settings::SettingsStore;
use crate::tools::ToolRunner;
use crate::traits::CoreError;
use orqis_protocol::{CatalogEntry, HardwareConfig, ImageConfig, ModelsConfig, OrchestrationConfig};
use std::path::PathBuf;

pub struct Engine {
    pub bus: EventBus,
    pub hardware: HardwareConfig,
    pub models_config: ModelsConfig,
    pub monitor: ResourceMonitor,
    pub registry: ModelRegistry,
    pub profiles: ProfileStore,
    pub catalog: Vec<CatalogEntry>,
    pub models_dir: PathBuf,
    pub data_dir: PathBuf,
    pub settings: SettingsStore,
    pub manager: ModelManager,
    pub profiler: Profiler,
    pub downloads: DownloadManager,
    pub history: ConversationStore,
    pub tools: ToolRunner,
    pub chat: ChatService,
    pub agents: AgentStore,
    pub orchestrator: Orchestrator,
    pub images: ImageService,
    pub assistant: AssistantService,
}

impl Engine {
    pub fn create() -> Result<Self, CoreError> {
        let bus = EventBus::default();
        let hardware = load_hardware_config()?;
        let models_config = load_models_config()?;
        let directory = models_dir()?;
        let data = data_dir()?;
        let monitor = ResourceMonitor::new(hardware.clone(), Some(bus.clone()));
        let registry = ModelRegistry::new(
            models_config.clone(),
            directory.clone(),
            Some(bus.clone()),
            Some(data.join("model_overrides.json")),
        );
        let profiles = ProfileStore::new(data.join("profiles.json"));
        let catalog = load_catalog()?;
        let settings = SettingsStore::new(
            data.join("settings.json"),
            hardware.clone(),
            models_config.runtime.clone(),
        );
        let history = ConversationStore::open(data.join("orqis.db"))?;
        let tools = ToolRunner::new(data.join("tools.json"), data.clone(), Some(bus.clone()));
        let agents = AgentStore::new(data.join("agents.json"));
        let orchestrator = Orchestrator::new(OrchestrationConfig::default());
        let images = ImageService::new(
            data.clone(),
            directory.clone(),
            bus.clone(),
            ImageConfig::default(),
        );
        let assistant = AssistantService::new(data.clone());
        let _stats = RoutingStats::new(Some(data.join("routing_stats.json")));

        Ok(Self {
            bus: bus.clone(),
            hardware,
            models_config,
            monitor,
            registry,
            profiles,
            catalog,
            models_dir: directory.clone(),
            data_dir: data,
            settings,
            manager: ModelManager,
            profiler: Profiler,
            downloads: DownloadManager::new(directory, Some(bus)),
            history,
            tools,
            chat: ChatService,
            agents,
            orchestrator,
            images,
            assistant,
        })
    }

    pub async fn start(&self) -> Result<(), CoreError> {
        self.monitor.start();
        Ok(())
    }

    pub async fn stop(&self) -> Result<(), CoreError> {
        self.assistant.shutdown().await;
        self.images.shutdown().await;
        self.orchestrator.shutdown().await;
        self.chat.shutdown().await;
        self.downloads.shutdown().await;
        self.manager.shutdown().await;
        self.monitor.stop().await;
        self.history.close();
        Ok(())
    }

    pub fn kill_sync(&self) {}
}
