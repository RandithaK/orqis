use crate::events::EventBus;
use crate::models::ModelRegistry;
use crate::resources::profiles::ProfileStore;
use crate::traits::{
    ChatMessage, ChatParams, CoreError, ImageHook, InferenceProvider, LoadOptions, ModelRecord,
    ModelState, GIB,
};
use futures_util::StreamExt;
use orqis_protocol::{HardwareConfig, RuntimeConfig};
use serde_json::json;
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, RwLock};
use std::time::{Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::Mutex as AsyncMutex;

fn kv_bytes_per_value(kv_type: &str) -> f64 {
    match kv_type {
        "f16" | "bf16" => 2.0,
        "q8_0" => 1.0625,
        "q5_1" => 0.75,
        "q5_0" => 0.6875,
        "q4_1" => 0.625,
        "q4_0" => 0.5625,
        _ => 2.0,
    }
}

pub fn estimate_vram_gb(rec: &ModelRecord, runtime: &RuntimeConfig) -> f64 {
    let weights = rec.size_bytes.unwrap_or(0) as f64 / (GIB as f64);
    let layers = rec.meta.layers.unwrap_or(1).max(1) as f64;
    let on_gpu = (rec.gpu_layers(runtime.gpu_layers) as f64 / layers).min(1.0);
    let kv_type = if runtime.flash_attn {
        runtime.kv_cache_type.as_str()
    } else {
        "f16"
    };
    let kv = rec
        .meta
        .kv_cache_gb(rec.ctx(), kv_bytes_per_value(kv_type))
        .unwrap_or(0.0);
    let vision_buffers = if rec.spec.ollama_tag.is_some() {
        0.5
    } else {
        0.0
    };
    weights * on_gpu + kv * on_gpu + runtime.vram_overhead_gb + vision_buffers
}

pub fn estimate_ram_gb(rec: &ModelRecord, runtime: &RuntimeConfig) -> f64 {
    let weights = rec.size_bytes.unwrap_or(0) as f64 / (GIB as f64);
    let layers = rec.meta.layers.unwrap_or(1).max(1) as f64;
    let on_gpu = (rec.gpu_layers(runtime.gpu_layers) as f64 / layers).min(1.0);
    let on_cpu = (1.0 - on_gpu).max(0.0);
    if on_cpu <= 0.0 {
        return 0.0;
    }
    let kv_type = if runtime.flash_attn {
        runtime.kv_cache_type.as_str()
    } else {
        "f16"
    };
    let kv = rec
        .meta
        .kv_cache_gb(rec.ctx(), kv_bytes_per_value(kv_type))
        .unwrap_or(0.0);
    weights * on_cpu + kv * on_cpu + 0.25
}

fn now_epoch_s() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

struct ModelManagerInner {
    provider: Arc<dyn InferenceProvider>,
    runtime: RwLock<RuntimeConfig>,
    hardware: RwLock<HardwareConfig>,
    vram_ceiling_gb: RwLock<Option<f64>>,
    profiles: ProfileStore,
    bus: RwLock<Option<EventBus>>,
    image_hook: RwLock<Option<Arc<dyn ImageHook>>>,
    records: RwLock<HashMap<String, ModelRecord>>,
    last_used: RwLock<HashMap<String, f64>>,
    last_load_s: RwLock<HashMap<String, f64>>,
    last_warmup_s: RwLock<HashMap<String, f64>>,
    locks: AsyncMutex<HashMap<String, Arc<AsyncMutex<()>>>>,
    evict_lock: AsyncMutex<()>,
}

impl std::fmt::Debug for ModelManagerInner {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ModelManagerInner")
            .field("provider", &self.provider.name())
            .finish()
    }
}

#[derive(Debug, Clone)]
pub struct ModelManager {
    inner: Arc<ModelManagerInner>,
}

impl ModelManager {
    pub fn new(
        provider: Arc<dyn InferenceProvider>,
        runtime: RuntimeConfig,
        hardware: HardwareConfig,
        profiles: ProfileStore,
        bus: Option<EventBus>,
    ) -> Self {
        Self {
            inner: Arc::new(ModelManagerInner {
                provider,
                runtime: RwLock::new(runtime),
                hardware: RwLock::new(hardware),
                vram_ceiling_gb: RwLock::new(None),
                profiles,
                bus: RwLock::new(bus),
                image_hook: RwLock::new(None),
                records: RwLock::new(HashMap::new()),
                last_used: RwLock::new(HashMap::new()),
                last_load_s: RwLock::new(HashMap::new()),
                last_warmup_s: RwLock::new(HashMap::new()),
                locks: AsyncMutex::new(HashMap::new()),
                evict_lock: AsyncMutex::new(()),
            }),
        }
    }

    pub fn provider(&self) -> &Arc<dyn InferenceProvider> {
        &self.inner.provider
    }

    pub fn profiles(&self) -> &ProfileStore {
        &self.inner.profiles
    }

    pub fn runtime(&self) -> RuntimeConfig {
        self.inner
            .runtime
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn hardware(&self) -> HardwareConfig {
        self.inner
            .hardware
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn update_runtime(&self, runtime: RuntimeConfig) {
        if let Ok(mut g) = self.inner.runtime.write() {
            *g = runtime;
        }
    }

    pub fn update_hardware(&self, hardware: HardwareConfig) {
        if let Ok(mut g) = self.inner.hardware.write() {
            *g = hardware;
        }
    }

    pub fn set_bus(&self, bus: EventBus) {
        if let Ok(mut g) = self.inner.bus.write() {
            *g = Some(bus);
        }
    }

    pub fn set_image_hook(&self, hook: Arc<dyn ImageHook>) {
        if let Ok(mut g) = self.inner.image_hook.write() {
            *g = Some(hook);
        }
    }

    pub fn set_vram_ceiling(&self, ceiling_gb: f64) {
        if let Ok(mut g) = self.inner.vram_ceiling_gb.write() {
            *g = Some(ceiling_gb.max(0.0));
        }
    }

    pub fn apply_gpu_ceiling(&self, gpu_vram_total_gb: f64) -> f64 {
        let margin = orqis_platform::vram_margin_gb();
        let ceiling = (((gpu_vram_total_gb - margin) * 10.0).round() / 10.0).max(0.0);
        self.set_vram_ceiling(ceiling);
        ceiling
    }

    pub fn effective_vram_budget_gb(&self) -> f64 {
        let budget = self.hardware().vram_budget_gb;
        match self.inner.vram_ceiling_gb.read().ok().and_then(|g| *g) {
            Some(ceiling) => budget.min(ceiling),
            None => budget,
        }
    }

    pub fn register_models(&self, models: impl IntoIterator<Item = ModelRecord>) {
        let Ok(mut map) = self.inner.records.write() else {
            return;
        };
        let mut next_ids = HashSet::new();
        for mut rec in models {
            let id = rec.id().to_string();
            next_ids.insert(id.clone());
            if let Some(prev) = map.get(&id) {
                if matches!(
                    prev.state,
                    ModelState::Loading | ModelState::Loaded | ModelState::Unloading
                ) && rec.installed()
                {
                    rec.state = prev.state;
                    rec.error = prev.error.clone();
                }
            }
            map.insert(id, rec);
        }
        map.retain(|k, _| next_ids.contains(k));
    }

    pub fn upsert_record(&self, mut rec: ModelRecord) {
        if let Ok(mut map) = self.inner.records.write() {
            let id = rec.id().to_string();
            if let Some(prev) = map.get(&id) {
                if matches!(
                    prev.state,
                    ModelState::Loading | ModelState::Loaded | ModelState::Unloading
                ) && rec.installed()
                {
                    rec.state = prev.state;
                    rec.error = prev.error.clone();
                }
            }
            map.insert(id, rec);
        }
    }

    pub fn sync_from_registry(&self, registry: &ModelRegistry) {
        self.register_models(registry.list());
    }

    pub fn get_record(&self, model_id: &str) -> Result<ModelRecord, CoreError> {
        let guard = self
            .inner
            .records
            .read()
            .map_err(|_| CoreError::Other("ModelManager lock poisoned".to_string()))?;
        guard
            .get(model_id)
            .cloned()
            .ok_or_else(|| CoreError::NotFound(format!("Unknown model '{model_id}'")))
    }

    pub fn state_of(&self, model_id: &str) -> Option<ModelState> {
        self.inner
            .records
            .read()
            .ok()
            .and_then(|g| g.get(model_id).map(|r| r.state))
    }

    pub fn error_of(&self, model_id: &str) -> Option<String> {
        self.inner
            .records
            .read()
            .ok()
            .and_then(|g| g.get(model_id).and_then(|r| r.error.clone()))
    }

    pub fn loaded_ids(&self) -> Vec<String> {
        self.inner
            .records
            .read()
            .map(|g| {
                g.values()
                    .filter(|r| matches!(r.state, ModelState::Loaded | ModelState::Loading))
                    .map(|r| r.id().to_string())
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn last_load_s(&self, model_id: &str) -> Option<f64> {
        self.inner
            .last_load_s
            .read()
            .ok()
            .and_then(|g| g.get(model_id).copied())
    }

    pub fn last_warmup_s(&self, model_id: &str) -> Option<f64> {
        self.inner
            .last_warmup_s
            .read()
            .ok()
            .and_then(|g| g.get(model_id).copied())
    }

    pub fn touch(&self, model_id: &str) {
        if let Ok(mut g) = self.inner.last_used.write() {
            g.insert(model_id.to_string(), now_epoch_s());
        }
    }

    pub fn vram_needed(&self, rec: &ModelRecord) -> (f64, &'static str) {
        let rt = self.runtime();
        if let Some(profile) = self.inner.profiles.get(rec.id()) {
            if let Some(vram) = profile.vram_gb {
                if vram > 0.0 && profile.ctx == Some(rec.ctx()) {
                    let mut measured = vram;
                    if profile.vram_source.as_deref() == Some("runtime") {
                        measured += rt.vram_overhead_gb;
                        if rec.spec.ollama_tag.is_some() {
                            measured += 0.5;
                        }
                    }
                    return (measured, "measured");
                }
            }
        }
        (estimate_vram_gb(rec, &rt), "estimated")
    }

    pub fn vram_committed(&self) -> f64 {
        self.vram_committed_excluding(None)
    }

    pub fn vram_committed_excluding(&self, exclude: Option<&str>) -> f64 {
        let recs: Vec<ModelRecord> = self
            .inner
            .records
            .read()
            .map(|g| {
                g.values()
                    .filter(|r| {
                        matches!(r.state, ModelState::Loaded | ModelState::Loading)
                            && Some(r.id()) != exclude
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();

        let models_vram: f64 = recs.iter().map(|r| self.vram_needed(r).0).sum();
        let ext_vram = self
            .inner
            .image_hook
            .read()
            .ok()
            .and_then(|g| g.as_ref().map(|h| h.resident_vram_gb()))
            .unwrap_or(0.0);
        models_vram + ext_vram
    }

    pub fn ram_committed_excluding(&self, exclude: Option<&str>) -> f64 {
        let rt = self.runtime();
        let recs: Vec<ModelRecord> = self
            .inner
            .records
            .read()
            .map(|g| {
                g.values()
                    .filter(|r| {
                        matches!(r.state, ModelState::Loaded | ModelState::Loading)
                            && Some(r.id()) != exclude
                    })
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();
        recs.iter().map(|r| estimate_ram_gb(r, &rt)).sum()
    }

    fn publish(&self, event_type: &str, data: serde_json::Value) {
        if let Ok(guard) = self.inner.bus.read() {
            if let Some(bus) = guard.as_ref() {
                bus.publish(event_type, data);
            }
        }
    }

    fn set_state(&self, model_id: &str, state: ModelState, error: Option<String>) {
        if let Ok(mut guard) = self.inner.records.write() {
            if let Some(rec) = guard.get_mut(model_id) {
                rec.state = state;
                rec.error = error.clone();
            }
        }
        self.publish(
            "model.state",
            json!({
                "id": model_id,
                "state": state.as_str(),
                "error": error,
            }),
        );
    }

    async fn model_lock(&self, model_id: &str) -> Arc<AsyncMutex<()>> {
        let mut guard = self.inner.locks.lock().await;
        Arc::clone(
            guard
                .entry(model_id.to_string())
                .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
        )
    }

    async fn warm_up(&self, model_id: &str) {
        let params = ChatParams {
            max_tokens: 1,
            temperature: 0.0,
            thinking: Some(false),
            ..Default::default()
        };
        let msgs = [ChatMessage::user("Hi")];
        match self
            .inner
            .provider
            .chat_stream(model_id, &msgs, &params)
            .await
        {
            Ok(mut stream) => {
                while let Some(item) = stream.next().await {
                    if let Err(e) = item {
                        tracing::warn!("Warm-up of {model_id} stream error: {e}");
                        break;
                    }
                }
            }
            Err(e) => {
                tracing::warn!("Warm-up of {model_id} failed: {e}");
            }
        }
    }

    pub async fn reconcile(&self) -> Result<Vec<String>, CoreError> {
        let Some(resident) = self.inner.provider.resident_ids().await else {
            return Ok(Vec::new());
        };
        let gone: Vec<String> = self
            .inner
            .records
            .read()
            .map(|g| {
                g.values()
                    .filter(|r| r.state == ModelState::Loaded && !resident.contains(r.id()))
                    .map(|r| r.id().to_string())
                    .collect()
            })
            .unwrap_or_default();

        for mid in &gone {
            tracing::warn!("{mid} was unloaded by the runtime without Orqis asking");
            self.set_state(mid, ModelState::OnDemand, None);
            self.publish(
                "model.evicted",
                json!({
                    "id": mid,
                    "by": "runtime",
                    "reason": format!("{} unloaded it to free memory", self.inner.provider.name()),
                }),
            );
        }
        Ok(gone)
    }

    pub async fn load_record(&self, rec: &ModelRecord) -> Result<f64, CoreError> {
        self.upsert_record(rec.clone());
        self.load(rec.id()).await
    }

    pub async fn load(&self, model_id: &str) -> Result<f64, CoreError> {
        let lock = self.model_lock(model_id).await;
        let _guard = lock.lock().await;
        self.load_locked(model_id).await
    }

    async fn load_locked(&self, model_id: &str) -> Result<f64, CoreError> {
        let rec = self.get_record(model_id)?;
        let is_fake = self.inner.provider.availability().1 == "fake";
        if rec.spec.ollama_tag.is_some() && !is_fake && self.inner.provider.name() != "Ollama" {
            return Err(CoreError::Provider(
                "This native vision model requires the Ollama runtime".to_string(),
            ));
        }
        if rec.state == ModelState::Loaded && self.inner.provider.is_loaded(model_id) {
            self.touch(model_id);
            return Ok(0.0);
        }
        if !rec.installed() {
            return Err(CoreError::Provider(format!(
                "{} isn't downloaded yet",
                rec.spec.name
            )));
        }

        let hook = self
            .inner
            .image_hook
            .read()
            .ok()
            .and_then(|g| g.clone());
        if let Some(img_hook) = hook {
            img_hook.before_llm_load(model_id).await?;
        }

        let rt = self.runtime();
        let hw = self.hardware();
        let (need, source) = self.vram_needed(&rec);
        let committed = self.vram_committed_excluding(Some(model_id));
        let budget = self.effective_vram_budget_gb();
        if committed + need > budget {
            let others = self.other_loaded_names(model_id);
            return Err(CoreError::Budget(format!(
                "{} needs ~{need:.1} GB ({source}) but only {:.1} GB of the {budget} GB VRAM budget is free. Unload {} first.",
                rec.spec.name,
                (budget - committed).max(0.0),
                if others.is_empty() {
                    "another model".to_string()
                } else {
                    others.join(", ")
                }
            )));
        }

        let ram_need = estimate_ram_gb(&rec, &rt);
        if ram_need > 0.0 {
            let ram_committed = self.ram_committed_excluding(Some(model_id));
            if ram_committed + ram_need > hw.ram_budget_gb {
                let others = self.other_loaded_names(model_id);
                return Err(CoreError::Budget(format!(
                    "{} needs ~{ram_need:.1} GB RAM but only {:.1} GB of the {} GB RAM budget is free. Unload {} first.",
                    rec.spec.name,
                    (hw.ram_budget_gb - ram_committed).max(0.0),
                    hw.ram_budget_gb,
                    if others.is_empty() {
                        "another model".to_string()
                    } else {
                        others.join(", ")
                    }
                )));
            }
        }

        self.set_state(model_id, ModelState::Loading, None);
        let started = Instant::now();
        let opts = LoadOptions {
            ctx: rec.ctx(),
            gpu_layers: rec.gpu_layers(rt.gpu_layers),
        };
        if let Err(err) = self.inner.provider.load(&rec, opts).await {
            self.set_state(model_id, ModelState::Error, Some(err.to_string()));
            return Err(err);
        }
        let loaded_at = Instant::now();
        self.warm_up(model_id).await;
        let _ = self.reconcile().await;
        let done = Instant::now();
        let load_s = done.duration_since(started).as_secs_f64();
        let warmup_s = done.duration_since(loaded_at).as_secs_f64();

        if let Ok(mut g) = self.inner.last_load_s.write() {
            g.insert(model_id.to_string(), load_s);
        }
        if let Ok(mut g) = self.inner.last_warmup_s.write() {
            g.insert(model_id.to_string(), warmup_s);
        }
        self.touch(model_id);
        self.set_state(model_id, ModelState::Loaded, None);
        tracing::info!(
            "Loaded {model_id} in {load_s:.1}s (incl. {warmup_s:.1}s warm-up)"
        );
        Ok(load_s)
    }

    pub async fn ensure_loaded_record(&self, rec: &ModelRecord) -> Result<f64, CoreError> {
        self.upsert_record(rec.clone());
        self.ensure_loaded(rec.id()).await
    }

    pub async fn ensure_loaded(&self, model_id: &str) -> Result<f64, CoreError> {
        let _evict_guard = self.inner.evict_lock.lock().await;
        let rec = self.get_record(model_id)?;
        if rec.state == ModelState::Loaded && self.inner.provider.is_loaded(model_id) {
            self.touch(model_id);
            return Ok(0.0);
        }
        let is_fake = self.inner.provider.availability().1 == "fake";
        if rec.spec.ollama_tag.is_some() && !is_fake && self.inner.provider.name() != "Ollama" {
            return Err(CoreError::Provider(
                "This native vision model requires the Ollama runtime".to_string(),
            ));
        }
        if !rec.installed() {
            return Err(CoreError::Provider(format!(
                "{} isn't downloaded yet",
                rec.spec.name
            )));
        }

        let hook = self
            .inner
            .image_hook
            .read()
            .ok()
            .and_then(|g| g.clone());
        if let Some(img_hook) = hook {
            img_hook.before_llm_load(model_id).await?;
        }

        let rt = self.runtime();
        let hw = self.hardware();
        let (need, _) = self.vram_needed(&rec);
        let budget = self.effective_vram_budget_gb();
        let ram_need = estimate_ram_gb(&rec, &rt);

        loop {
            let vram_over = self.vram_committed_excluding(Some(model_id)) + need > budget;
            let ram_over = ram_need > 0.0
                && self.ram_committed_excluding(Some(model_id)) + ram_need > hw.ram_budget_gb;
            if !vram_over && !ram_over {
                break;
            }
            let Some(victim) = self.pick_lru_victim(model_id) else {
                break;
            };
            self.unload(&victim).await?;
            self.publish(
                "model.evicted",
                json!({
                    "id": victim,
                    "by": "lru",
                    "reason": "least recently used",
                }),
            );
        }

        let lock = self.model_lock(model_id).await;
        let _guard = lock.lock().await;
        self.load_locked(model_id).await
    }

    pub async fn unload(&self, model_id: &str) -> Result<(), CoreError> {
        let lock = self.model_lock(model_id).await;
        let _guard = lock.lock().await;
        let rec = self.get_record(model_id)?;
        if !matches!(rec.state, ModelState::Loaded | ModelState::Error)
            && !self.inner.provider.is_loaded(model_id)
        {
            return Ok(());
        }
        self.set_state(model_id, ModelState::Unloading, None);
        let res = self.inner.provider.unload(model_id).await;
        let next_state = if rec.installed() {
            ModelState::OnDemand
        } else {
            ModelState::NotInstalled
        };
        self.set_state(model_id, next_state, None);
        if res.is_ok() {
            let _ = self.reconcile().await;
        }
        res
    }

    pub async fn shutdown(&self) {
        let _ = self.inner.provider.shutdown().await;
    }

    fn pick_lru_victim(&self, exclude: &str) -> Option<String> {
        let candidates: Vec<String> = self
            .loaded_ids()
            .into_iter()
            .filter(|id| id != exclude)
            .collect();
        if candidates.is_empty() {
            return None;
        }
        let last_used = self.inner.last_used.read().ok();
        candidates.into_iter().min_by(|a, b| {
            let ta = last_used
                .as_ref()
                .and_then(|m| m.get(a).copied())
                .unwrap_or(0.0);
            let tb = last_used
                .as_ref()
                .and_then(|m| m.get(b).copied())
                .unwrap_or(0.0);
            ta.partial_cmp(&tb)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.cmp(b))
        })
    }

    fn other_loaded_names(&self, exclude: &str) -> Vec<String> {
        let Ok(guard) = self.inner.records.read() else {
            return Vec::new();
        };
        let mut names: Vec<String> = guard
            .values()
            .filter(|r| {
                r.id() != exclude && matches!(r.state, ModelState::Loaded | ModelState::Loading)
            })
            .map(|r| r.spec.name.clone())
            .collect();
        names.sort();
        names
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::FakeProvider;
    use orqis_protocol::{ModelMeta, ModelOverride, ModelProfile, ModelSpec};
    use std::path::PathBuf;

    fn make_record(id: &str, name: &str, ctx: u32, installed: bool) -> ModelRecord {
        ModelRecord {
            spec: ModelSpec {
                id: id.to_string(),
                name: name.to_string(),
                file: format!("{id}.gguf"),
                source: None,
                ctx,
                caps: vec!["chat".to_string()],
                ollama_tag: None,
            },
            path: PathBuf::from(format!("/tmp/{id}.gguf")),
            configured: true,
            state: if installed {
                ModelState::OnDemand
            } else {
                ModelState::NotInstalled
            },
            error: None,
            meta: ModelMeta {
                layers: Some(24),
                kv_heads: Some(8),
                head_dim: Some(64),
                ..Default::default()
            },
            size_bytes: if installed { Some(GIB) } else { None },
            overrides: ModelOverride::default(),
        }
    }

    fn make_mgr(budget: f64, provider: Arc<FakeProvider>) -> (ModelManager, EventBus) {
        let bus = EventBus::default();
        let dir = std::env::temp_dir().join(format!("orqis_mgr_test_{}", uuid::Uuid::new_v4()));
        let profiles = ProfileStore::new(dir.join("profiles.json"));
        let hw = HardwareConfig {
            vram_budget_gb: budget,
            ..Default::default()
        };
        let mgr = ModelManager::new(
            provider,
            RuntimeConfig::default(),
            hw,
            profiles,
            Some(bus.clone()),
        );
        mgr.register_models(vec![
            make_record("small", "Small", 8192, true),
            make_record("big", "Big", 16384, true),
            make_record("missing", "Missing", 8192, false),
        ]);
        (mgr, bus)
    }

    #[tokio::test]
    async fn load_unload_and_budget_check() {
        let provider = Arc::new(FakeProvider::new());
        let (mgr, _bus) = make_mgr(8.0, provider.clone());
        mgr.profiles()
            .put(
                "big",
                ModelProfile {
                    vram_gb: Some(6.0),
                    ctx: Some(16384),
                    ..Default::default()
                },
            )
            .unwrap();
        mgr.profiles()
            .put(
                "small",
                ModelProfile {
                    vram_gb: Some(2.5),
                    ctx: Some(8192),
                    ..Default::default()
                },
            )
            .unwrap();

        mgr.load("big").await.unwrap();
        assert_eq!(mgr.state_of("big"), Some(ModelState::Loaded));
        assert_eq!(mgr.loaded_ids(), vec!["big".to_string()]);

        let err = mgr.load("small").await.unwrap_err();
        assert!(matches!(err, CoreError::Budget(_)));
        assert!(err.to_string().contains("Unload Big"));
        assert_eq!(mgr.state_of("small"), Some(ModelState::OnDemand));

        mgr.unload("big").await.unwrap();
        assert_eq!(mgr.state_of("big"), Some(ModelState::OnDemand));
        assert!(!provider.is_loaded("big"));
    }

    #[tokio::test]
    async fn ensure_loaded_evicts_lru_and_emits_event() {
        let provider = Arc::new(FakeProvider::new());
        let (mgr, bus) = make_mgr(6.5, provider.clone());
        let sub = bus.subscribe();
        mgr.profiles()
            .put(
                "big",
                ModelProfile {
                    vram_gb: Some(4.0),
                    ctx: Some(16384),
                    ..Default::default()
                },
            )
            .unwrap();
        mgr.profiles()
            .put(
                "small",
                ModelProfile {
                    vram_gb: Some(3.0),
                    ctx: Some(8192),
                    ..Default::default()
                },
            )
            .unwrap();

        mgr.ensure_loaded("big").await.unwrap();
        mgr.ensure_loaded("small").await.unwrap();
        assert_eq!(mgr.state_of("big"), Some(ModelState::OnDemand));
        assert_eq!(mgr.state_of("small"), Some(ModelState::Loaded));

        let mut saw_evicted = false;
        while let Ok(ev) = tokio::time::timeout(std::time::Duration::from_millis(50), sub.recv()).await {
            if let Some(ev) = ev {
                if ev.event_type == "model.evicted" && ev.data["id"] == "big" {
                    saw_evicted = true;
                    break;
                }
            }
        }
        assert!(saw_evicted);
    }

    #[tokio::test]
    async fn reconcile_detects_runtime_eviction() {
        let provider = Arc::new(FakeProvider::new());
        let (mgr, bus) = make_mgr(12.0, provider.clone());
        let sub = bus.subscribe();
        mgr.load("small").await.unwrap();
        mgr.load("big").await.unwrap();
        provider.drop_resident("small");

        let gone = mgr.reconcile().await.unwrap();
        assert_eq!(gone, vec!["small".to_string()]);
        assert_eq!(mgr.state_of("small"), Some(ModelState::OnDemand));
        assert_eq!(mgr.state_of("big"), Some(ModelState::Loaded));

        let mut saw_evicted = false;
        while let Ok(ev) = tokio::time::timeout(std::time::Duration::from_millis(50), sub.recv()).await {
            if let Some(ev) = ev {
                if ev.event_type == "model.evicted"
                    && ev.data["id"] == "small"
                    && ev.data["by"] == "runtime"
                {
                    saw_evicted = true;
                    break;
                }
            }
        }
        assert!(saw_evicted);
    }
}
