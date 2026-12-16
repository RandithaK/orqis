use std::collections::{HashMap, HashSet};

pub const ALL_POLICIES: [&str; 3] = ["lru", "static", "workflow"];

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

#[derive(Debug, Default, Clone, Copy)]
pub struct WorkflowAwarePolicy;

impl ResidencyPolicy for WorkflowAwarePolicy {
    fn name(&self) -> &'static str {
        "workflow"
    }

    fn order(
        &self,
        _need: &str,
        candidates: &[String],
        state: &ResidencyState<'_>,
    ) -> Vec<(String, String)> {
        if !state.plan_known {
            let mut ranked = candidates.to_vec();
            ranked.sort_by(|a, b| {
                let la = state.last_used.get(a).copied().unwrap_or(0.0);
                let lb = state.last_used.get(b).copied().unwrap_or(0.0);
                la.partial_cmp(&lb).unwrap_or(std::cmp::Ordering::Equal)
            });
            return ranked
                .into_iter()
                .map(|m| {
                    (
                        m,
                        "least recently used (no plan to look ahead in yet)".to_string(),
                    )
                })
                .collect();
        }

        let next_use = |m: &str| -> f64 {
            state
                .upcoming
                .iter()
                .position(|u| u == m)
                .map(|idx| (idx + 1) as f64)
                .unwrap_or(f64::INFINITY)
        };

        let mut ranked = candidates.to_vec();
        ranked.sort_by(|a, b| {
            let na = next_use(a);
            let nb = next_use(b);
            let ord_use = (-na)
                .partial_cmp(&(-nb))
                .unwrap_or(std::cmp::Ordering::Equal);
            if ord_use != std::cmp::Ordering::Equal {
                return ord_use;
            }
            let ra = state.reload_s.get(a).copied().unwrap_or(0.0);
            let rb = state.reload_s.get(b).copied().unwrap_or(0.0);
            let ord_rel = ra.partial_cmp(&rb).unwrap_or(std::cmp::Ordering::Equal);
            if ord_rel != std::cmp::Ordering::Equal {
                return ord_rel;
            }
            let la = state.last_used.get(a).copied().unwrap_or(0.0);
            let lb = state.last_used.get(b).copied().unwrap_or(0.0);
            la.partial_cmp(&lb).unwrap_or(std::cmp::Ordering::Equal)
        });

        ranked
            .into_iter()
            .map(|m| {
                let k = next_use(&m);
                let why = if k.is_infinite() {
                    "not needed again in this workflow".to_string()
                } else {
                    let steps = k as usize;
                    format!(
                        "next needed {} step{} from now, later than the other loaded models",
                        steps,
                        if steps != 1 { "s" } else { "" }
                    )
                };
                (m, why)
            })
            .collect()
    }
}

pub fn make_policy(name: &str) -> Box<dyn ResidencyPolicy> {
    match name {
        "static" => Box::new(StaticPolicy),
        "workflow" => Box::new(WorkflowAwarePolicy),
        _ => Box::new(LruPolicy),
    }
}
