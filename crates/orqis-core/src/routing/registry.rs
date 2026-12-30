//! Registry of available workflow routers: built-ins (`static`, `greedy`) plus optional extensions.

use crate::routing::cost_model::{CostRouter, GreedyRouter, ModelCost};
use orqis_protocol::ChoiceInfo;
use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, OnceLock, RwLock};
use tracing::warn;

pub const STATIC: &str = "static";
pub const DEFAULT: &str = "greedy";

pub type RouterBuilder =
    Arc<dyn Fn(HashMap<String, ModelCost>, f64, bool) -> Box<dyn CostRouter> + Send + Sync>;

#[derive(Clone)]
pub struct RouterRegistration {
    pub id: String,
    pub label: String,
    pub description: String,
    pub lookahead: bool,
    pub reorder_steps: bool,
    pub builder: RouterBuilder,
}

fn custom_routers() -> &'static RwLock<BTreeMap<String, RouterRegistration>> {
    static REG: OnceLock<RwLock<BTreeMap<String, RouterRegistration>>> = OnceLock::new();
    REG.get_or_init(|| RwLock::new(BTreeMap::new()))
}

fn builtin_greedy() -> RouterRegistration {
    RouterRegistration {
        id: GreedyRouter::NAME.to_string(),
        label: GreedyRouter::LABEL.to_string(),
        description: GreedyRouter::DESCRIPTION.to_string(),
        lookahead: false,
        reorder_steps: false,
        builder: Arc::new(|models, budget, allow_downgrade| {
            Box::new(GreedyRouter::new(models, budget, allow_downgrade))
        }),
    }
}

/// Register an optional cost-based router extension. Built-in names (`static`, `greedy`) cannot
/// be replaced.
pub fn register_router(reg: RouterRegistration) -> bool {
    if reg.id == STATIC || reg.id == DEFAULT {
        warn!("Ignoring router plugin {:?}: the name is built in", reg.id);
        return false;
    }
    let mut map = custom_routers().write().unwrap_or_else(|e| e.into_inner());
    map.insert(reg.id.clone(), reg);
    true
}

pub fn cost_routers() -> Vec<RouterRegistration> {
    let mut out = vec![builtin_greedy()];
    let map = custom_routers().read().unwrap_or_else(|e| e.into_inner());
    out.extend(map.values().cloned());
    out
}

pub fn names() -> Vec<String> {
    let mut out = vec![STATIC.to_string()];
    out.extend(cost_routers().into_iter().map(|r| r.id));
    out
}

pub fn describe() -> Vec<ChoiceInfo> {
    let mut out = vec![ChoiceInfo {
        id: STATIC.to_string(),
        label: "Agent's own model".to_string(),
        description: "Every step runs on its agent's own model.".to_string(),
    }];
    for r in cost_routers() {
        out.push(ChoiceInfo {
            id: r.id,
            label: r.label,
            description: r.description,
        });
    }
    out
}

/// The name that will actually be used for `name` (falls back to `greedy` when unknown).
pub fn resolve(name: &str) -> String {
    if name == STATIC {
        return STATIC.to_string();
    }
    if cost_routers().iter().any(|r| r.id == name) {
        return name.to_string();
    }
    DEFAULT.to_string()
}

pub fn get(name: &str) -> Option<RouterRegistration> {
    if name == STATIC {
        return None;
    }
    let all = cost_routers();
    if let Some(found) = all.into_iter().find(|r| r.id == name) {
        return Some(found);
    }
    warn!("Router {:?} is not installed; using {:?}", name, DEFAULT);
    Some(builtin_greedy())
}

pub fn build(
    name: &str,
    models: HashMap<String, ModelCost>,
    budget_gb: f64,
    allow_downgrade: bool,
) -> Option<Box<dyn CostRouter>> {
    get(name).map(|reg| (reg.builder)(models, budget_gb, allow_downgrade))
}
