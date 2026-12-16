use crate::agents::{AgentStore, ModelHost, ToolHost};
use crate::assistant::{AssistantDeps, AssistantService};
use crate::chat::ChatService;
use crate::config::{config_dir, data_dir, models_dir, ConfigStore};
use crate::events::EventBus;
use crate::history::ConversationStore;
use crate::images::{ImageLlmCoordinator, ImageService};
use crate::inference::{fakes_active, FakeProvider, LlamaCppProvider, OllamaProvider};
use crate::models::{DownloadManager, ModelRegistry};
use crate::orchestration::Orchestrator;
use crate::resources::{ModelManager, ProfileStore, Profiler, ResourceMonitor};
use crate::routing::RoutingStats;
use crate::settings::SettingsStore;
use crate::tools::ToolRunner;
use crate::traits::{
    CoreError, InferenceProvider, ModelRecord, ModelState, ToolExecutionOutput, ToolExecutor, GIB,
};
use async_trait::async_trait;
use orqis_protocol::{
    CatalogEntry, CatalogView, DownloadStatusView, HardwareConfig, ModelProfile, ModelView,
    ModelsConfig, OrchestrationConfig, ProviderKind, RuntimeConfig, RuntimeInfo, SettingsPatch,
    SettingsView, StorageResponse,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use tracing::{info, warn};

#[derive(Deserialize, Default)]
#[serde(default)]
struct OrchestrationOverridePatch {
    router: Option<String>,
    residency_policy: Option<String>,
    preload: Option<bool>,
    approvals: Option<bool>,
}

fn apply_orchestration_overrides(mut cfg: OrchestrationConfig, path: &Path) -> OrchestrationConfig {
    if let Ok(text) = std::fs::read_to_string(path) {
        if let Ok(ov) = serde_json::from_str::<OrchestrationOverridePatch>(&text) {
            if let Some(r) = ov.router {
                cfg.router = r;
            }
            if let Some(p) = ov.residency_policy {
                cfg.residency_policy = p;
            }
            if let Some(pr) = ov.preload {
                cfg.preload = pr;
            }
            if let Some(ap) = ov.approvals {
                cfg.approvals = ap;
            }
        }
    }
    cfg
}

struct EngineModelHost {
    registry: ModelRegistry,
    manager: ModelManager,
    profiles: ProfileStore,
    provider: Arc<dyn InferenceProvider>,
}

impl EngineModelHost {
    fn merge_manager_state(&self, mut rec: ModelRecord) -> ModelRecord {
        if rec.installed() && rec.state != ModelState::Downloading {
            if let Ok(mrec) = self.manager.get_record(rec.id()) {
                rec.state = mrec.state;
                rec.error = mrec.error;
            }
        }
        rec
    }
}

#[async_trait]
impl ModelHost for EngineModelHost {
    fn list_models(&self) -> Vec<ModelRecord> {
        self.registry
            .list()
            .into_iter()
            .map(|r| self.merge_manager_state(r))
            .collect()
    }

    fn get_model(&self, model_id: &str) -> Result<ModelRecord, CoreError> {
        let rec = self.registry.get(model_id)?;
        Ok(self.merge_manager_state(rec))
    }

    fn profile(&self, model_id: &str) -> Option<ModelProfile> {
        self.profiles.get(model_id)
    }

    fn vram_needed(&self, rec: &ModelRecord) -> (f64, String) {
        let (vram, src) = self.manager.vram_needed(rec);
        (vram, src.to_string())
    }

    fn vram_committed(&self, exclude: Option<&str>) -> f64 {
        self.manager.vram_committed_excluding(exclude)
    }

    fn vram_budget_gb(&self) -> f64 {
        self.manager.effective_vram_budget_gb()
    }

    fn loaded_ids(&self) -> Vec<String> {
        self.manager.loaded_ids()
    }

    fn is_loaded(&self, model_id: &str) -> bool {
        self.provider.is_loaded(model_id)
            || matches!(self.manager.state_of(model_id), Some(ModelState::Loaded))
    }

    fn provider(&self) -> Arc<dyn InferenceProvider> {
        self.provider.clone()
    }

    async fn load(&self, model_id: &str) -> Result<f64, CoreError> {
        if let Ok(rec) = self.registry.get(model_id) {
            self.manager.upsert_record(rec);
        }
        self.manager.ensure_loaded(model_id).await
    }

    async fn unload(&self, model_id: &str) -> Result<(), CoreError> {
        self.manager.unload(model_id).await
    }
}

struct EngineToolHost {
    tools: ToolRunner,
    images: ImageService,
}

#[async_trait]
impl ToolExecutor for EngineToolHost {
    fn schemas(&self, groups: Option<&HashSet<String>>) -> Vec<Value> {
        self.tools.schemas(groups)
    }

    fn system_note(&self) -> String {
        self.tools.system_note()
    }

    async fn execute(
        &self,
        name: &str,
        args: Value,
        context: Option<Value>,
        user_initiated: bool,
    ) -> Result<ToolExecutionOutput, CoreError> {
        self.tools.execute(name, args, context, user_initiated).await
    }

    fn max_output_chars(&self) -> usize {
        self.tools.max_output_chars()
    }

    fn max_tool_steps(&self) -> usize {
        self.tools.max_tool_steps()
    }
}

impl ToolHost for EngineToolHost {
    fn as_executor(&self) -> &dyn ToolExecutor {
        self
    }

    fn set_focus(&self, folder: Option<&str>) {
        self.tools.set_focus(folder.map(str::to_string));
    }

    fn images_ready(&self) -> bool {
        self.images.ready()
    }

    fn path_exists(&self, rel_path: &str) -> bool {
        self.tools
            .guard()
            .resolve(rel_path, false)
            .map(|p| p.exists())
            .unwrap_or(false)
    }
}

struct EngineLlmCoordinator {
    manager: ModelManager,
    registry: ModelRegistry,
}

#[async_trait]
impl ImageLlmCoordinator for EngineLlmCoordinator {
    async fn loaded_ids(&self) -> Vec<String> {
        self.manager.loaded_ids()
    }

    async fn unload(&self, model_id: &str) -> Result<(), CoreError> {
        self.manager.unload(model_id).await
    }

    async fn load(&self, model_id: &str) -> Result<(), CoreError> {
        if let Ok(rec) = self.registry.get(model_id) {
            self.manager.upsert_record(rec);
        }
        self.manager.ensure_loaded(model_id).await?;
        Ok(())
    }
}

type RuntimeUpdateHook = Arc<dyn Fn(RuntimeConfig) + Send + Sync>;

/// Top-level Orqis engine owning every long-lived subsystem and coordinating lifecycle.
pub struct Engine {
    pub version: String,
    pub bus: EventBus,
    pub data: PathBuf,
    pub models_dir: PathBuf,
    pub hardware: Arc<RwLock<HardwareConfig>>,
    pub models_config: ModelsConfig,
    pub catalog: Vec<CatalogEntry>,
    pub monitor: ResourceMonitor,
    pub registry: ModelRegistry,
    pub provider: Arc<dyn InferenceProvider>,
    pub profiles: ProfileStore,
    pub settings: SettingsStore,
    pub manager: ModelManager,
    pub profiler: Profiler,
    pub downloads: DownloadManager,
    pub history: Arc<ConversationStore>,
    pub tools: ToolRunner,
    pub agents: Arc<AgentStore>,
    pub routing_stats: RoutingStats,
    pub orchestrator: Orchestrator,
    pub chat: ChatService,
    pub images: ImageService,
    pub assistant: AssistantService,
    runtime_version: RwLock<Option<String>>,
    runtime_update_hook: RuntimeUpdateHook,
}

impl Engine {
    pub fn create() -> Result<Self, CoreError> {
        Self::create_with_dirs(config_dir(), data_dir()?, models_dir()?)
    }

    pub fn create_with_dirs(
        cfg_dir: PathBuf,
        data: PathBuf,
        directory: PathBuf,
    ) -> Result<Self, CoreError> {
        std::fs::create_dir_all(&data)?;
        std::fs::create_dir_all(&directory)?;

        let cfg = ConfigStore::load_from(&cfg_dir)?;
        let bus = EventBus::default();

        let hardware_lock = Arc::new(RwLock::new(cfg.hardware.clone()));
        let runtime_lock = Arc::new(RwLock::new(cfg.models.runtime.clone()));
        let settings = SettingsStore::new_shared(
            data.join("settings.json"),
            hardware_lock.clone(),
            runtime_lock.clone(),
            Some(bus.clone()),
        );

        let initial_hw = settings.hardware();
        let initial_rt = settings.runtime();

        let monitor = ResourceMonitor::new(initial_hw.clone(), Some(bus.clone()));
        let registry = ModelRegistry::new(
            cfg.models.clone(),
            directory.clone(),
            Some(bus.clone()),
            Some(data.join("model_overrides.json")),
        );

        let (provider, runtime_update_hook): (Arc<dyn InferenceProvider>, RuntimeUpdateHook) =
            if fakes_active() {
                (
                    Arc::new(FakeProvider::from_env().with_provider_kind(initial_rt.provider)),
                    Arc::new(|_| {}),
                )
            } else {
                match initial_rt.provider {
                    ProviderKind::Ollama => {
                        let p = Arc::new(OllamaProvider::new(initial_rt.clone(), data.clone()));
                        let p_hook = p.clone();
                        (p, Arc::new(move |rt| p_hook.update_runtime(rt)))
                    }
                    ProviderKind::LlamaCpp => {
                        let p = Arc::new(LlamaCppProvider::new(
                            initial_rt.clone(),
                            data.join("logs"),
                        ));
                        let p_hook = p.clone();
                        (p, Arc::new(move |rt| p_hook.update_runtime(rt)))
                    }
                }
            };

        let profiles = ProfileStore::new(data.join("profiles.json"));
        let manager = ModelManager::new(
            provider.clone(),
            initial_rt.clone(),
            initial_hw,
            profiles.clone(),
            Some(bus.clone()),
        );
        manager.sync_from_registry(&registry);

        let profiler = Profiler::new(
            manager.clone(),
            monitor.clone(),
            Some(bus.clone()),
            initial_rt.build.clone(),
        );

        let reg_cb = registry.clone();
        let mgr_cb = manager.clone();
        let downloads = DownloadManager::new(directory.clone(), Some(bus.clone())).with_on_finish(
            Arc::new(move |st| {
                if st.status != "done" && reg_cb.list().iter().any(|r| r.id() == st.key) {
                    let _ = reg_cb.set_state(&st.key, ModelState::NotInstalled, st.error.clone());
                }
                reg_cb.refresh();
                mgr_cb.sync_from_registry(&reg_cb);
            }),
        );

        let history = Arc::new(ConversationStore::open(data.join("orqis.db"))?);
        let tools = ToolRunner::new(data.join("tools.json"), data.clone(), Some(bus.clone()))
            .with_config(cfg.tools.clone());

        let images = ImageService::new(
            data.clone(),
            directory.clone(),
            bus.clone(),
            cfg.images.clone(),
        );
        images.set_llm_coordinator(Arc::new(EngineLlmCoordinator {
            manager: manager.clone(),
            registry: registry.clone(),
        }));
        manager.set_image_hook(Arc::new(images.clone()));
        tools.set_image_hook(Arc::new(images.clone()));

        let model_host: Arc<dyn ModelHost> = Arc::new(EngineModelHost {
            registry: registry.clone(),
            manager: manager.clone(),
            profiles: profiles.clone(),
            provider: provider.clone(),
        });
        let tool_host: Arc<dyn ToolHost> = Arc::new(EngineToolHost {
            tools: tools.clone(),
            images: images.clone(),
        });

        let agents = Arc::new(AgentStore::with_bus(
            data.join("agents.json"),
            bus.clone(),
        ));
        let orch_override_path = data.join("orchestration.json");
        let orch_cfg = apply_orchestration_overrides(cfg.orchestration.clone(), &orch_override_path);
        let routing_stats = RoutingStats::new(Some(data.join("routing_stats.json")));
        let orchestrator = Orchestrator::with_deps(
            orch_cfg,
            Some(orch_override_path),
            model_host.clone(),
            tool_host.clone(),
            agents.clone(),
            history.clone(),
            bus.clone(),
            routing_stats.clone(),
        );
        let chat = ChatService::new(
            model_host,
            history.clone(),
            bus.clone(),
            Some(tool_host),
        );

        let assistant = AssistantService::new(data.clone());
        let external_busy: Arc<dyn Fn() -> bool + Send + Sync> = {
            let chat = chat.clone();
            let orch = orchestrator.clone();
            let images = images.clone();
            Arc::new(move || {
                chat.active().is_some() || orch.active().is_some() || images.active().is_some()
            })
        };
        assistant.bind_dependencies(AssistantDeps {
            bus: bus.clone(),
            history: history.clone(),
            registry: registry.clone(),
            profiles: profiles.clone(),
            provider: provider.clone(),
            tools: tools.clone(),
            chat: chat.clone(),
            models_dir: directory.clone(),
            external_busy_check: Some(external_busy),
        });

        let page_image = {
            let images = images.clone();
            move || {
                images
                    .active()
                    .and_then(|v| {
                        v.get("owner")
                            .and_then(|o| o.as_str())
                            .map(|s| s == "page")
                    })
                    .unwrap_or(false)
            }
        };
        chat.set_gpu_busy_check(Arc::new({
            let orch = orchestrator.clone();
            let asst = assistant.clone();
            let page_image = page_image.clone();
            move || orch.active().is_some() || page_image() || asst.active()
        }));
        orchestrator.set_gpu_busy_check(Arc::new({
            let chat = chat.clone();
            let asst = assistant.clone();
            let page_image = page_image.clone();
            move || chat.active().is_some() || page_image() || asst.active()
        }));
        images.set_gpu_busy_check({
            let chat = chat.clone();
            let orch = orchestrator.clone();
            let asst = assistant.clone();
            move || chat.active().is_some() || orch.active().is_some() || asst.active()
        });

        let version = std::env::var("ORQIS_VERSION")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());

        Ok(Self {
            version,
            bus,
            data,
            models_dir: directory,
            hardware: hardware_lock,
            models_config: cfg.models,
            catalog: cfg.catalog,
            monitor,
            registry,
            provider,
            profiles,
            settings,
            manager,
            profiler,
            downloads,
            history,
            tools,
            agents,
            routing_stats,
            orchestrator,
            chat,
            images,
            assistant,
            runtime_version: RwLock::new(None),
            runtime_update_hook,
        })
    }

    pub async fn start(&self) {
        self.monitor.start();
        if let Some(gpu) = self.monitor.system_info().gpu {
            let hw_before = self.settings.hardware();
            let ceiling = self.manager.apply_gpu_ceiling(gpu.vram_total_gb);
            if hw_before.vram_budget_gb > ceiling {
                info!(
                    "VRAM budget {:.1} GB exceeds what {} can hold; using {:.1} GB",
                    hw_before.vram_budget_gb, gpu.name, ceiling
                );
            }
            self.settings.set_ceiling(ceiling);
            let hw_after = self.settings.hardware();
            self.monitor.update_config(hw_after.clone());
            self.manager.update_hardware(hw_after);
        }

        self.registry.refresh();
        self.manager.sync_from_registry(&self.registry);
        if let Err(e) = self.manager.reconcile().await {
            warn!("Initial model reconcile failed: {}", e);
        }

        let ver = self.provider.version().await;
        if let Ok(mut guard) = self.runtime_version.write() {
            *guard = ver;
        }
        self.profiler.set_build(self.runtime_build());
    }

    pub async fn stop(&self) {
        self.assistant.shutdown().await;
        self.images.shutdown().await;
        self.orchestrator.shutdown().await;
        self.chat.shutdown().await;
        self.downloads.shutdown().await;
        self.manager.shutdown().await;
        self.monitor.stop().await;
        self.history.close();
    }

    pub fn kill_sync(&self) {
        self.provider.kill_all_sync();
    }

    pub fn sync_models(&self) {
        self.registry.refresh();
        self.manager.sync_from_registry(&self.registry);
    }

    pub fn update_settings(&self, patch: SettingsPatch) -> Result<SettingsView, CoreError> {
        let view = self.settings.update(patch)?;
        let hw = self.settings.hardware();
        let rt = self.settings.runtime();
        self.monitor.update_config(hw.clone());
        self.manager.update_hardware(hw);
        self.manager.update_runtime(rt.clone());
        (self.runtime_update_hook)(rt);
        Ok(view)
    }

    pub fn runtime_build(&self) -> Option<String> {
        let rt = self.settings.runtime();
        if rt.provider == ProviderKind::LlamaCpp {
            Some(match rt.build.as_deref().filter(|b| !b.is_empty()) {
                Some(b) => format!("llama.cpp-{b}"),
                None => "llama.cpp".to_string(),
            })
        } else {
            let name = self.provider.name().to_lowercase();
            let ver = self
                .runtime_version
                .read()
                .ok()
                .and_then(|g| g.clone());
            Some(match ver.as_deref().filter(|v| !v.is_empty()) {
                Some(v) => format!("{name}-{v}"),
                None => name,
            })
        }
    }

    pub fn runtime_info(&self) -> RuntimeInfo {
        let (available, detail) = self.provider.availability();
        let rt = self.settings.runtime();
        let version = self
            .runtime_version
            .read()
            .ok()
            .and_then(|g| g.clone());
        RuntimeInfo {
            provider: self.provider.name().to_string(),
            available,
            detail,
            version,
            build: self.runtime_build(),
            kv_cache_type: if rt.flash_attn {
                rt.kv_cache_type.clone()
            } else {
                "f16".to_string()
            },
            vram_overhead_gb: rt.vram_overhead_gb,
            default_gpu_layers: rt.gpu_layers,
        }
    }

    pub fn model_view(&self, model_id: &str) -> Result<ModelView, CoreError> {
        let rec = self.registry.get(model_id)?;
        let (state, error) = if rec.installed() && rec.state != ModelState::Downloading {
            if let Ok(mr) = self.manager.get_record(model_id) {
                (mr.state, mr.error)
            } else {
                (rec.state, rec.error.clone())
            }
        } else {
            (rec.state, rec.error.clone())
        };

        let size_gb = rec
            .size_bytes
            .filter(|&b| b > 0)
            .map(|b| b as f64 / GIB as f64);
        let source_kind = if rec.spec.ollama_tag.is_some() {
            "ollama".to_string()
        } else {
            "gguf".to_string()
        };
        let (vram_gb, vram_source) = if rec.installed() {
            let (v, src) = self.manager.vram_needed(&rec);
            (Some(v), Some(src.to_string()))
        } else {
            (None, None)
        };
        let download = self
            .downloads
            .status(model_id)
            .filter(|d| d.status == "running")
            .map(DownloadStatusView::from);

        Ok(ModelView {
            id: rec.id().to_string(),
            name: rec.spec.name.clone(),
            file: rec.spec.file.clone(),
            configured: rec.configured,
            installed: rec.installed(),
            state: state.as_str().to_string(),
            error,
            size_gb,
            ctx: rec.ctx(),
            caps: rec.spec.caps.clone(),
            params: rec.meta.size_label.clone(),
            quant: rec.meta.quantization.clone(),
            architecture: rec.meta.architecture.clone(),
            ctx_train: rec.meta.ctx_train,
            layers: rec.meta.layers,
            kv_values_per_token: rec.meta.kv_values_per_token(),
            overrides: serde_json::to_value(&rec.overrides).unwrap_or_else(|_| json!({})),
            source: rec.spec.source.clone(),
            source_kind,
            ollama_tag: rec.spec.ollama_tag.clone(),
            vram_gb,
            vram_source,
            profile: self.profiles.get(model_id),
            profiling: self.profiler.busy(model_id),
            download,
        })
    }

    pub fn models_view(&self) -> Vec<ModelView> {
        self.registry
            .list()
            .into_iter()
            .filter_map(|r| self.model_view(r.id()).ok())
            .collect()
    }

    pub fn catalog_view(&self) -> Vec<CatalogView> {
        self.catalog
            .iter()
            .map(|entry| {
                let key = format!("catalog:{}", entry.id);
                let installed = self.models_dir.join(&entry.file).is_file();
                let download = self
                    .downloads
                    .status(&key)
                    .filter(|d| d.status == "running")
                    .map(DownloadStatusView::from);
                CatalogView {
                    entry: entry.clone(),
                    installed,
                    download,
                }
            })
            .collect()
    }

    pub fn storage_view(&self) -> Result<StorageResponse, CoreError> {
        self.registry.storage_summary()
    }
}
