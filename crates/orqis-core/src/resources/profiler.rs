use crate::events::EventBus;
use crate::inference::fakes_active;
use crate::resources::manager::ModelManager;
use crate::resources::monitor::ResourceMonitor;
use crate::traits::{ChatMessage, ChatParams, CoreError, ModelState};
use futures_util::StreamExt;
use orqis_protocol::ModelProfile;
use serde_json::{json, Value};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use tokio::task::JoinHandle;

pub const PROFILE_PROMPT: &str = "Write a concise explanation of how a hash map handles collisions, \
then give a short Python example. Use about 150 words.";

fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

fn now_epoch_s() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

#[derive(Debug)]
struct ProfilerInner {
    manager: ModelManager,
    monitor: ResourceMonitor,
    bus: Option<EventBus>,
    build: RwLock<Option<String>>,
    busy: Mutex<HashSet<String>>,
}

struct BusyGuard {
    model_id: String,
    inner: Arc<ProfilerInner>,
}

impl Drop for BusyGuard {
    fn drop(&mut self) {
        if let Ok(mut g) = self.inner.busy.lock() {
            g.remove(&self.model_id);
        }
        if let Some(bus) = &self.inner.bus {
            bus.publish(
                "model.profiling",
                json!({
                    "id": self.model_id,
                    "active": false,
                }),
            );
        }
    }
}

#[derive(Debug, Clone)]
pub struct Profiler {
    inner: Arc<ProfilerInner>,
}

impl Profiler {
    pub fn new(
        manager: ModelManager,
        monitor: ResourceMonitor,
        bus: Option<EventBus>,
        build: Option<String>,
    ) -> Self {
        Self {
            inner: Arc::new(ProfilerInner {
                manager,
                monitor,
                bus,
                build: RwLock::new(build),
                busy: Mutex::new(HashSet::new()),
            }),
        }
    }

    pub fn set_build(&self, build: Option<String>) {
        if let Ok(mut g) = self.inner.build.write() {
            *g = build;
        }
    }

    pub fn busy(&self, model_id: &str) -> bool {
        self.inner
            .busy
            .lock()
            .map(|g| g.contains(model_id))
            .unwrap_or(false)
    }

    fn publish(&self, event_type: &str, data: Value) {
        if let Some(bus) = &self.inner.bus {
            bus.publish(event_type, data);
        }
    }

    async fn vram_used(&self) -> Option<f64> {
        let settle = if fakes_active() {
            Duration::from_millis(50)
        } else {
            Duration::from_millis(500)
        };
        tokio::time::sleep(settle).await;
        let mon = self.inner.monitor.clone();
        tokio::task::spawn_blocking(move || mon.sample().vram_used_gb)
            .await
            .ok()
            .flatten()
    }

    pub async fn profile(
        &self,
        model_id: &str,
        max_tokens: u32,
    ) -> Result<ModelProfile, CoreError> {
        let rec = self.inner.manager.get_record(model_id)?;
        if !rec.installed() {
            return Err(CoreError::Busy(format!(
                "{} isn't downloaded yet",
                rec.spec.name
            )));
        }
        {
            let mut guard = self
                .inner
                .busy
                .lock()
                .map_err(|_| CoreError::Other("Profiler lock poisoned".to_string()))?;
            if guard.contains(model_id) {
                return Err(CoreError::Busy(
                    "Already profiling this model".to_string(),
                ));
            }
            guard.insert(model_id.to_string());
        }
        let _busy_guard = BusyGuard {
            model_id: model_id.to_string(),
            inner: Arc::clone(&self.inner),
        };
        self.publish(
            "model.profiling",
            json!({
                "id": model_id,
                "active": true,
            }),
        );

        let was_loaded = rec.state == ModelState::Loaded;
        let result = self
            .run_profile(model_id, &rec, was_loaded, max_tokens)
            .await;

        if !was_loaded && self.inner.manager.state_of(model_id) == Some(ModelState::Loaded) {
            let _ = self.inner.manager.unload(model_id).await;
        }
        result
    }

    async fn run_profile(
        &self,
        model_id: &str,
        rec: &crate::traits::ModelRecord,
        was_loaded: bool,
        max_tokens: u32,
    ) -> Result<ModelProfile, CoreError> {
        let mgr = &self.inner.manager;
        if was_loaded {
            mgr.unload(model_id).await?;
        }
        let before = self.vram_used().await;
        let load_s = mgr.load(model_id).await?;
        let after = self.vram_used().await;
        let reported = mgr.provider().resident_vram_gb(model_id).await;

        let params = ChatParams {
            max_tokens,
            temperature: 0.0,
            thinking: Some(false),
            ..Default::default()
        };
        let msgs = [ChatMessage::user(PROFILE_PROMPT)];
        let mut stream = mgr.provider().chat_stream(model_id, &msgs, &params).await?;
        let mut stats = Value::Null;
        while let Some(item) = stream.next().await {
            let chunk = item?;
            if chunk.done {
                stats = chunk.stats;
            }
        }

        let (vram_gb, vram_source) = match reported.filter(|&v| v > 0.0) {
            Some(rep) => (Some(round2(rep)), Some("runtime".to_string())),
            None => match (before, after) {
                (Some(b), Some(a)) => (Some(round2(a - b)), Some("nvml-delta".to_string())),
                _ => (None, Some("nvml-delta".to_string())),
            },
        };

        let ttft_ms = stats
            .get("ttft_ms")
            .and_then(Value::as_f64)
            .filter(|v| *v > 0.0)
            .map(|v| v.round() as i64);
        let tok_s = stats
            .get("tok_s")
            .and_then(Value::as_f64)
            .filter(|v| *v > 0.0)
            .map(round1);
        let prompt_tok_s = stats
            .get("prompt_tok_s")
            .and_then(Value::as_f64)
            .filter(|v| *v > 0.0)
            .map(round1);
        let completion_tokens = stats.get("completion_tokens").and_then(Value::as_u64);
        let runtime_build = self.inner.build.read().ok().and_then(|g| g.clone());

        let profile = ModelProfile {
            load_s: Some(round2(load_s)),
            warmup_s: Some(round2(mgr.last_warmup_s(model_id).unwrap_or(0.0))),
            vram_gb,
            vram_source,
            ttft_ms,
            tok_s,
            prompt_tok_s,
            completion_tokens,
            ctx: Some(rec.ctx()),
            gpu_layers: Some(rec.gpu_layers(mgr.runtime().gpu_layers)),
            runtime_build,
            measured_at: Some(now_epoch_s()),
        };

        mgr.profiles().put(model_id, profile.clone())?;
        self.publish(
            "model.profile",
            json!({
                "id": model_id,
                "profile": profile,
            }),
        );
        tracing::info!("Profiled {model_id}: {:?}", profile);
        Ok(profile)
    }

    pub fn start_background(&self, model_id: &str) -> Result<JoinHandle<()>, CoreError> {
        let rec = self.inner.manager.get_record(model_id)?;
        if !rec.installed() {
            return Err(CoreError::Busy(format!(
                "{} isn't downloaded yet",
                rec.spec.name
            )));
        }
        if self.busy(model_id) {
            return Err(CoreError::Busy(
                "Already profiling this model".to_string(),
            ));
        }

        let profiler = self.clone();
        let mid = model_id.to_string();
        Ok(tokio::spawn(async move {
            if let Err(err) = profiler.profile(&mid, 192).await {
                tracing::warn!("Profiling {mid} failed: {err}");
                profiler.publish(
                    "model.profile",
                    json!({
                        "id": mid,
                        "error": err.to_string(),
                    }),
                );
            }
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::FakeProvider;
    use crate::resources::monitor::FakeGpu;
    use crate::resources::profiles::ProfileStore;
    use crate::traits::{ModelRecord, GIB};
    use orqis_protocol::{HardwareConfig, ModelMeta, ModelOverride, ModelSpec, RuntimeConfig};
    use std::path::PathBuf;

    #[tokio::test]
    async fn profiler_measures_and_saves_profile() {
        let dir =
            std::env::temp_dir().join(format!("orqis_profiler_test_{}", uuid::Uuid::new_v4()));
        let profiles = ProfileStore::new(dir.join("profiles.json"));
        let bus = EventBus::default();
        let sub = bus.subscribe();
        let hw = HardwareConfig::default();
        let monitor = ResourceMonitor::with_gpu(hw.clone(), Some(bus.clone()), Box::new(FakeGpu::new()));
        let provider = Arc::new(FakeProvider::new());
        let mgr = ModelManager::new(
            provider,
            RuntimeConfig::default(),
            hw,
            profiles.clone(),
            Some(bus.clone()),
        );
        mgr.register_models(vec![ModelRecord {
            spec: ModelSpec {
                id: "small".to_string(),
                name: "Small".to_string(),
                file: "small.gguf".to_string(),
                source: None,
                ctx: 8192,
                caps: vec!["chat".to_string()],
                ollama_tag: None,
            },
            path: PathBuf::from("/tmp/small.gguf"),
            configured: true,
            state: ModelState::OnDemand,
            error: None,
            meta: ModelMeta::default(),
            size_bytes: Some(GIB),
            overrides: ModelOverride::default(),
        }]);

        let profiler = Profiler::new(mgr.clone(), monitor, Some(bus), Some("fake-1".to_string()));
        let prof = profiler.profile("small", 192).await.unwrap();
        assert_eq!(prof.ttft_ms, Some(12));
        assert_eq!(prof.tok_s, Some(50.0));
        assert_eq!(prof.prompt_tok_s, Some(900.0));
        assert_eq!(prof.vram_gb, Some(2.0));
        assert_eq!(prof.vram_source.as_deref(), Some("runtime"));
        assert!(!profiler.busy("small"));
        assert_eq!(mgr.state_of("small"), Some(ModelState::OnDemand));
        assert_eq!(profiles.get("small"), Some(prof));

        let mut saw_profile = false;
        while let Ok(Some(ev)) = tokio::time::timeout(Duration::from_millis(50), sub.recv()).await {
            if ev.event_type == "model.profile" && ev.data["id"] == "small" {
                saw_profile = true;
                break;
            }
        }
        assert!(saw_profile);
        let _ = std::fs::remove_dir_all(dir);
    }
}
