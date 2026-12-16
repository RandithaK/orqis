use orqis_protocol::{AgentRoutingStat, ModelRoutingStat, RoutingStatsFile};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

pub const ALPHA: f64 = 0.3;
pub const DEFAULT_PROMPT_TOKENS: f64 = 2000.0;
pub const DEFAULT_COMPLETION_TOKENS: f64 = 400.0;

fn ema(old: Option<f64>, new: f64) -> f64 {
    match old {
        Some(o) => (1.0 - ALPHA) * o + ALPHA * new,
        None => new,
    }
}

fn round_dp(v: f64, places: i32) -> f64 {
    let factor = 10f64.powi(places);
    (v * factor).round() / factor
}

#[derive(Debug, Clone, Default)]
pub struct RoutingStats {
    pub path: Option<PathBuf>,
    inner: Arc<Mutex<RoutingStatsFile>>,
}

impl RoutingStats {
    pub fn new(path: Option<PathBuf>) -> Self {
        let mut data = RoutingStatsFile::default();
        if let Some(ref p) = path {
            if let Ok(text) = std::fs::read_to_string(p) {
                if let Ok(parsed) = serde_json::from_str::<RoutingStatsFile>(&text) {
                    data = parsed;
                }
            }
        }
        Self {
            path,
            inner: Arc::new(Mutex::new(data)),
        }
    }

    pub fn observe_generation(
        &self,
        model_id: &str,
        prompt_tokens: u64,
        completion_tokens: u64,
        prefill_s: f64,
        gen_s: f64,
    ) {
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard
                .models
                .entry(model_id.to_string())
                .or_insert_with(ModelRoutingStat::default);
            if completion_tokens >= 16 && gen_s > 0.0 && gen_s.is_finite() {
                let tps = completion_tokens as f64 / gen_s;
                entry.gen_tps = Some(round_dp(ema(entry.gen_tps, tps), 2));
                entry.gen_n += 1;
            }
            if prompt_tokens >= 128 && prefill_s > 0.0 && prefill_s.is_finite() {
                let tps = prompt_tokens as f64 / prefill_s;
                entry.prefill_tps = Some(round_dp(ema(entry.prefill_tps, tps), 1));
                entry.prefill_n += 1;
            }
        }
        self.save();
    }

    pub fn observe_load(&self, model_id: &str, seconds: f64) {
        if !seconds.is_finite() || seconds <= 0.05 {
            return;
        }
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard
                .models
                .entry(model_id.to_string())
                .or_insert_with(ModelRoutingStat::default);
            entry.load_s = Some(round_dp(ema(entry.load_s, seconds), 3));
            entry.load_n += 1;
        }
        self.save();
    }

    pub fn observe_step(&self, agent_id: &str, prompt_tokens: u64, completion_tokens: u64) {
        if prompt_tokens == 0 && completion_tokens == 0 {
            return;
        }
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let entry = guard
                .agents
                .entry(agent_id.to_string())
                .or_insert_with(AgentRoutingStat::default);
            entry.prompt_tokens = Some(round_dp(
                ema(entry.prompt_tokens, prompt_tokens as f64),
                1,
            ));
            entry.completion_tokens = Some(round_dp(
                ema(entry.completion_tokens, completion_tokens as f64),
                1,
            ));
            entry.n += 1;
        }
        self.save();
    }

    pub fn record_model(
        &self,
        model_id: &str,
        prompt_tokens: u64,
        completion_tokens: u64,
        prefill_s: f64,
        gen_s: f64,
        load_s: Option<f64>,
    ) {
        self.observe_generation(model_id, prompt_tokens, completion_tokens, prefill_s, gen_s);
        if let Some(sec) = load_s {
            self.observe_load(model_id, sec);
        }
    }

    pub fn record_agent(&self, agent_id: &str, prompt_tokens: u64, completion_tokens: u64) {
        self.observe_step(agent_id, prompt_tokens, completion_tokens);
    }

    pub fn demand(&self, agent_id: &str) -> (f64, f64) {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        match guard.agents.get(agent_id) {
            Some(a) => (
                a.prompt_tokens
                    .filter(|v| *v > 0.0)
                    .unwrap_or(DEFAULT_PROMPT_TOKENS),
                a.completion_tokens
                    .filter(|v| *v > 0.0)
                    .unwrap_or(DEFAULT_COMPLETION_TOKENS),
            ),
            None => (DEFAULT_PROMPT_TOKENS, DEFAULT_COMPLETION_TOKENS),
        }
    }

    pub fn model_stat(&self, model_id: &str) -> Option<ModelRoutingStat> {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.models.get(model_id).cloned()
    }

    pub fn snapshot(&self) -> RoutingStatsFile {
        let guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        guard.clone()
    }

    pub fn view(&self) -> RoutingStatsFile {
        self.snapshot()
    }

    pub fn reset(&self) {
        {
            let mut guard = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            guard.models.clear();
            guard.agents.clear();
        }
        self.save();
    }

    pub fn save(&self) {
        let Some(ref path) = self.path else {
            return;
        };
        let data = self.snapshot();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                let _ = std::fs::create_dir_all(parent);
            }
        }
        let tmp = path.with_extension("tmp");
        if let Ok(json) = serde_json::to_string_pretty(&data) {
            if std::fs::write(&tmp, json).is_ok() {
                let _ = std::fs::rename(&tmp, path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn stats_learn_with_ema_and_persist() {
        let dir = std::env::temp_dir().join(format!("orqis-routing-stats-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("routing_stats.json");

        let s = RoutingStats::new(Some(path.clone()));
        s.observe_generation("coding", 2000, 400, 0.5, 4.0);
        s.observe_generation("coding", 2000, 400, 0.5, 8.0);
        let snap = s.snapshot();
        assert!((snap.models["coding"].gen_tps.unwrap() - 85.0).abs() < 1e-6);
        assert_eq!(snap.models["coding"].prefill_tps, Some(4000.0));

        s.observe_generation("coding", 10, 3, 0.1, 0.1);
        assert_eq!(s.snapshot().models["coding"].gen_n, 2);

        s.observe_load("coding", 2.6);
        s.observe_step("data", 1500, 300);

        let reloaded = RoutingStats::new(Some(path.clone()));
        assert_eq!(reloaded.snapshot().models["coding"].load_s, Some(2.6));
        assert_eq!(reloaded.demand("data"), (1500.0, 300.0));
        assert_eq!(reloaded.demand("unknown"), (2000.0, 400.0));

        reloaded.reset();
        assert!(RoutingStats::new(Some(path)).snapshot().models.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
