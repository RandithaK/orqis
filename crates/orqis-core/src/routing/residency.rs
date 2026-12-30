//! Built-in VRAM residency policies (`lru`, `static`) plus an extensible registry.

use orqis_protocol::ChoiceInfo;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::{Arc, OnceLock, RwLock};
use tracing::warn;

pub const DEFAULT_POLICY: &str = "lru";
pub const BUILTIN_POLICIES: [&str; 2] = ["lru", "static"];

pub struct ResidencyState<'a> {
    pub loaded: Vec<String>,
    pub vram_of: &'a dyn Fn(&str) -> f64,
    pub budget_gb: f64,
    pub last_used: HashMap<String, f64>,
    pub upcoming: Vec<String>,
    pub reload_s: HashMap<String, f64>,
    pub plan_known: bool,
}

impl<'a> ResidencyState<'a> {
    pub fn committed(&self, ids: &[String]) -> f64 {
        ids.iter().map(|id| (self.vram_of)(id)).sum()
    }
}

pub trait ResidencyPolicy: Send + Sync {
    fn name(&self) -> &'static str;

    fn victims(&self, need: &str, state: &ResidencyState<'_>) -> Vec<(String, String)> {
        let others: Vec<String> = state
            .loaded
            .iter()
            .filter(|m| m.as_str() != need)
            .cloned()
            .collect();
        if state.committed(&others) + (state.vram_of)(need) <= state.budget_gb {
            return Vec::new();
        }
        let mut out = Vec::new();
        let mut evicted_set = HashSet::new();
        for (victim, why) in self.order(need, &others, state) {
            evicted_set.insert(victim.clone());
            out.push((victim, why));
            let remaining: Vec<String> = others
                .iter()
                .filter(|m| !evicted_set.contains(*m))
                .cloned()
                .collect();
            if state.committed(&remaining) + (state.vram_of)(need) <= state.budget_gb {
                break;
            }
        }
        out
    }

    fn order(
        &self,
        need: &str,
        candidates: &[String],
        state: &ResidencyState<'_>,
    ) -> Vec<(String, String)>;
}

#[derive(Debug, Default, Clone, Copy)]
pub struct LruPolicy;

impl ResidencyPolicy for LruPolicy {
    fn name(&self) -> &'static str {
        "lru"
    }

    fn order(
        &self,
        _need: &str,
        candidates: &[String],
        state: &ResidencyState<'_>,
    ) -> Vec<(String, String)> {
        let mut ranked = candidates.to_vec();
        ranked.sort_by(|a, b| {
            let la = state.last_used.get(a).copied().unwrap_or(0.0);
            let lb = state.last_used.get(b).copied().unwrap_or(0.0);
            la.partial_cmp(&lb).unwrap_or(std::cmp::Ordering::Equal)
        });
        ranked
            .into_iter()
            .map(|m| (m, "least recently used".to_string()))
            .collect()
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct StaticPolicy;

impl ResidencyPolicy for StaticPolicy {
    fn name(&self) -> &'static str {
        "static"
    }

    fn victims(&self, need: &str, state: &ResidencyState<'_>) -> Vec<(String, String)> {
        state
            .loaded
            .iter()
            .filter(|m| m.as_str() != need)
            .map(|m| {
                (
                    m.clone(),
                    "static policy keeps one model at a time".to_string(),
                )
            })
            .collect()
    }

    fn order(
        &self,
        _need: &str,
        candidates: &[String],
        _state: &ResidencyState<'_>,
    ) -> Vec<(String, String)> {
        candidates
            .iter()
            .map(|m| {
                (
                    m.clone(),
                    "static policy keeps one model at a time".to_string(),
                )
            })
            .collect()
    }
}

pub type PolicyBuilder = Arc<dyn Fn() -> Box<dyn ResidencyPolicy> + Send + Sync>;

#[derive(Clone)]
pub struct PolicyRegistration {
    pub id: String,
    pub label: String,
    pub description: String,
    pub builder: PolicyBuilder,
}

fn custom_policies() -> &'static RwLock<BTreeMap<String, PolicyRegistration>> {
    static REG: OnceLock<RwLock<BTreeMap<String, PolicyRegistration>>> = OnceLock::new();
    REG.get_or_init(|| RwLock::new(BTreeMap::new()))
}

pub fn register_policy(reg: PolicyRegistration) -> bool {
    if BUILTIN_POLICIES.contains(&reg.id.as_str()) {
        warn!(
            "Ignoring residency policy plugin {:?}: the name is built in",
            reg.id
        );
        return false;
    }
    let mut map = custom_policies().write().unwrap_or_else(|e| e.into_inner());
    map.insert(reg.id.clone(), reg);
    true
}

pub fn available_policies() -> Vec<PolicyRegistration> {
    let mut out = vec![
        PolicyRegistration {
            id: "lru".to_string(),
            label: "LRU".to_string(),
            description: "Unloads the least recently used model first.".to_string(),
            builder: Arc::new(|| Box::new(LruPolicy)),
        },
        PolicyRegistration {
            id: "static".to_string(),
            label: "Static".to_string(),
            description: "Keeps only the model in use; unloads the others.".to_string(),
            builder: Arc::new(|| Box::new(StaticPolicy)),
        },
    ];
    let map = custom_policies().read().unwrap_or_else(|e| e.into_inner());
    out.extend(map.values().cloned());
    out
}

pub fn policy_names() -> Vec<String> {
    let mut names: Vec<String> = available_policies().into_iter().map(|p| p.id).collect();
    names.sort();
    names
}

pub fn describe_policies() -> Vec<ChoiceInfo> {
    available_policies()
        .into_iter()
        .map(|p| ChoiceInfo {
            id: p.id,
            label: p.label,
            description: p.description,
        })
        .collect()
}

pub fn make_policy(name: &str) -> Box<dyn ResidencyPolicy> {
    let all = available_policies();
    if let Some(found) = all.into_iter().find(|p| p.id == name) {
        return (found.builder)();
    }
    warn!(
        "Residency policy {:?} is not installed; using {:?}",
        name, DEFAULT_POLICY
    );
    Box::new(LruPolicy)
}
