//! Cost model shared by every workflow router (`CostRouter` + built-in `GreedyRouter`).

use crate::routing::residency::{ResidencyPolicy, ResidencyState};
use crate::traits::CoreError;
use orqis_protocol::{PlanStepSummary, RouteCandidate, RoutePlanSummary};
use regex::Regex;
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;

pub const UNLOAD_S: f64 = 0.15;
pub const PREFER_OWN_S: f64 = 1e-3;
pub const EPS: f64 = 1e-9;

#[derive(Debug, Clone)]
pub struct StepDemand {
    pub step_id: String,
    pub label: String,
    pub agent: String,
    pub preferred: String,
    pub prompt_tokens: f64,
    pub completion_tokens: f64,
}

impl StepDemand {
    pub fn new(
        step_id: impl Into<String>,
        label: impl Into<String>,
        agent: impl Into<String>,
        preferred: impl Into<String>,
        prompt_tokens: f64,
        completion_tokens: f64,
    ) -> Self {
        Self {
            step_id: step_id.into(),
            label: label.into(),
            agent: agent.into(),
            preferred: preferred.into(),
            prompt_tokens,
            completion_tokens,
        }
    }
}

#[derive(Debug, Clone)]
pub struct ModelCost {
    pub id: String,
    pub name: String,
    pub vram_gb: f64,
    pub load_s: f64,
    pub gen_tps: f64,
    pub prefill_tps: f64,
    pub capability: f64,
    pub ctx: u32,
}

impl ModelCost {
    pub fn exec_s(&self, d: &StepDemand) -> f64 {
        d.prompt_tokens / self.prefill_tps.max(1.0) + d.completion_tokens / self.gen_tps.max(0.1)
    }
}

#[derive(Debug, Clone)]
pub struct PlanChoice {
    pub step_id: String,
    pub label: String,
    pub model_id: String,
    pub load_s: f64,
    pub exec_s: f64,
    pub evicted: Vec<String>,
    pub resident: Vec<String>,
}

impl PlanChoice {
    pub fn total_s(&self) -> f64 {
        self.load_s + self.exec_s + UNLOAD_S * (self.evicted.len() as f64)
    }
}

#[derive(Debug, Clone, Default)]
pub struct RoutePlan {
    pub choices: Vec<PlanChoice>,
}

impl RoutePlan {
    pub fn total_s(&self) -> f64 {
        self.choices.iter().map(PlanChoice::total_s).sum()
    }

    pub fn load_s(&self) -> f64 {
        self.choices.iter().map(|c| c.load_s).sum()
    }

    pub fn exec_s(&self) -> f64 {
        self.choices.iter().map(|c| c.exec_s).sum()
    }

    pub fn switches(&self) -> usize {
        self.choices.iter().filter(|c| c.load_s > 0.0).count()
    }

    pub fn models(&self) -> Vec<String> {
        self.choices.iter().map(|c| c.model_id.clone()).collect()
    }

    pub fn to_summary(&self) -> RoutePlanSummary {
        RoutePlanSummary {
            total_s: (self.total_s() * 10.0).round() / 10.0,
            load_s: (self.load_s() * 10.0).round() / 10.0,
            exec_s: (self.exec_s() * 10.0).round() / 10.0,
            switches: self.switches(),
            steps: self
                .choices
                .iter()
                .map(|c| PlanStepSummary {
                    step_id: c.step_id.clone(),
                    label: c.label.clone(),
                    model_id: c.model_id.clone(),
                    load_s: (c.load_s * 100.0).round() / 100.0,
                    exec_s: (c.exec_s * 100.0).round() / 100.0,
                    evicted: c.evicted.clone(),
                })
                .collect(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct Decision {
    pub model_id: String,
    pub reason: String,
    pub plan: RoutePlan,
    pub candidates: Vec<RouteCandidate>,
    pub preferred: String,
}

fn cap_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(\d+(?:\.\d+)?)\s*([BbMm])").expect("valid cap regex"))
}

pub fn capability_of(size_label: Option<&str>, size_bytes: Option<u64>) -> f64 {
    if let Some(label) = size_label {
        if let Some(caps) = cap_re().captures(label) {
            if let Ok(n) = caps[1].parse::<f64>() {
                return if caps[2].eq_ignore_ascii_case("m") {
                    n / 1000.0
                } else {
                    n
                };
            }
        }
    }
    (size_bytes.unwrap_or(0) as f64) / 0.6e9
}

#[derive(Debug, Clone)]
pub struct CostModel {
    pub models: HashMap<String, ModelCost>,
    pub budget_gb: f64,
    pub allow_downgrade: bool,
    pub downgrade_penalty_s: f64,
}

impl CostModel {
    pub fn new(models: HashMap<String, ModelCost>, budget_gb: f64, allow_downgrade: bool) -> Self {
        Self {
            models,
            budget_gb,
            allow_downgrade,
            downgrade_penalty_s: 30.0,
        }
    }

    pub fn with_downgrade_penalty(mut self, penalty_s: f64) -> Self {
        self.downgrade_penalty_s = penalty_s;
        self
    }

    pub fn eligible(&self, d: &StepDemand) -> Vec<String> {
        let Some(own) = self.models.get(&d.preferred) else {
            let mut out: Vec<String> = self
                .models
                .keys()
                .filter(|m| self.fits_iter([m.as_str()].into_iter()))
                .cloned()
                .collect();
            out.sort();
            return out;
        };
        let mut out: Vec<String> = self
            .models
            .values()
            .filter(|m| {
                self.fits_iter([m.id.as_str()].into_iter())
                    && (self.allow_downgrade
                        || (m.capability >= own.capability - EPS && m.ctx >= own.ctx))
            })
            .map(|m| m.id.clone())
            .collect();
        out.sort();
        if out.is_empty() {
            vec![own.id.clone()]
        } else {
            out
        }
    }

    pub fn fits_iter<'a>(&self, ids: impl Iterator<Item = &'a str>) -> bool {
        let total: f64 = ids
            .filter_map(|id| self.models.get(id))
            .map(|m| m.vram_gb)
            .sum();
        total <= self.budget_gb + EPS
    }

    pub fn fits_set(&self, set: &BTreeSet<String>) -> bool {
        self.fits_iter(set.iter().map(String::as_str))
    }

    pub fn penalty(&self, d: &StepDemand, m: &str) -> f64 {
        let Some(own) = self.models.get(&d.preferred) else {
            return 0.0;
        };
        if m == own.id {
            return 0.0;
        }
        let weaker = self
            .models
            .get(m)
            .is_some_and(|mc| mc.capability < own.capability - EPS);
        (if weaker {
            self.downgrade_penalty_s
        } else {
            0.0
        }) + PREFER_OWN_S
    }

    pub fn keep_sets(&self, held: &BTreeSet<String>, need: &str) -> Vec<BTreeSet<String>> {
        let others: Vec<String> = held
            .iter()
            .filter(|m| m.as_str() != need)
            .cloned()
            .collect();
        let mut out = Vec::new();
        for r in (0..=others.len()).rev() {
            let mut cur = Vec::new();
            gen_combinations(&others, r, 0, &mut cur, &mut |combo| {
                let mut s = BTreeSet::new();
                for item in combo {
                    s.insert((*item).clone());
                }
                s.insert(need.to_string());
                if self.fits_set(&s) {
                    out.push(s);
                }
            });
        }
        out
    }

    pub fn moves(
        &self,
        d: &StepDemand,
        held: &BTreeSet<String>,
        options: Option<&[String]>,
    ) -> Vec<(f64, BTreeSet<String>, PlanChoice)> {
        let eligible_owned;
        let opts: &[String] = match options {
            Some(o) => o,
            None => {
                eligible_owned = self.eligible(d);
                &eligible_owned
            }
        };
        let mut out = Vec::new();
        for m in opts {
            let Some(mc) = self.models.get(m) else {
                continue;
            };
            let load = if held.contains(m) { 0.0 } else { mc.load_s };
            let run = mc.exec_s(d);
            for keep in self.keep_sets(held, m) {
                let evicted: Vec<String> = held.difference(&keep).cloned().collect();
                let cost = load + run + UNLOAD_S * (evicted.len() as f64) + self.penalty(d, m);
                out.push((
                    cost,
                    keep.clone(),
                    PlanChoice {
                        step_id: d.step_id.clone(),
                        label: d.label.clone(),
                        model_id: m.clone(),
                        load_s: load,
                        exec_s: run,
                        evicted,
                        resident: keep.iter().cloned().collect(),
                    },
                ));
            }
        }
        out
    }

    pub fn start(&self, resident: &[String]) -> BTreeSet<String> {
        resident
            .iter()
            .filter(|m| self.models.contains_key(*m))
            .cloned()
            .collect()
    }

    pub fn explain(
        &self,
        d: &StepDemand,
        best: &RoutePlan,
        alts: &HashMap<String, RoutePlan>,
        resident: &HashSet<String>,
    ) -> String {
        let first = &best.choices[0];
        let chosen = &first.model_id;
        let name = self
            .models
            .get(chosen)
            .map(|m| m.name.as_str())
            .unwrap_or(chosen.as_str());
        let loaded = resident.contains(chosen);
        let later = best.choices[1..]
            .iter()
            .filter(|c| &c.model_id == chosen)
            .count();

        if chosen == &d.preferred {
            let mut text = if loaded {
                format!("{}'s own model, already loaded", d.agent)
            } else {
                format!(
                    "{}'s own model; switching takes ~{:.1}s",
                    d.agent, first.load_s
                )
            };
            let others: Vec<&RoutePlan> = alts
                .iter()
                .filter(|(m, _)| *m != chosen)
                .map(|(_, p)| p)
                .collect();
            if !others.is_empty() && !loaded {
                if let Some(runner) = others.into_iter().min_by(|a, b| {
                    a.total_s()
                        .partial_cmp(&b.total_s())
                        .unwrap_or(std::cmp::Ordering::Equal)
                }) {
                    let gap = runner.total_s() - best.total_s();
                    let runner_name = self
                        .models
                        .get(&runner.choices[0].model_id)
                        .map(|m| m.name.as_str())
                        .unwrap_or(runner.choices[0].model_id.as_str());
                    text.push_str(&format!(
                        ", which still beats running it on {runner_name} (~{gap:.1}s slower overall)"
                    ));
                }
            }
            return text;
        }

        let Some(own) = self.models.get(&d.preferred) else {
            return format!(
                "{}'s model isn't installed; {name} is the quickest model that fits",
                d.agent
            );
        };
        let slower = first.exec_s - own.exec_s(d);
        let why = if loaded {
            "already loaded".to_string()
        } else if later > 0 {
            format!(
                "loading it now also covers {later} later step{}",
                if later != 1 { "s" } else { "" }
            )
        } else {
            "lowest estimated time".to_string()
        };
        let mut text = format!("{name} instead of {}'s {}: {why}", d.agent, own.name);
        if let Some(own_plan) = alts.get(&d.preferred) {
            let fewer = own_plan.switches() as isize - best.switches() as isize;
            let saved = own_plan.total_s() - best.total_s();
            text.push_str(&format!(
                ". About {slower:.1}s slower to generate, but {fewer} fewer model switch{} saves ~{saved:.1}s overall",
                if fewer != 1 { "es" } else { "" }
            ));
        }
        if self
            .models
            .get(chosen)
            .is_some_and(|mc| mc.capability < own.capability)
        {
            text.push_str(" (a smaller model: downgrades are allowed in settings)");
        }
        text
    }
}

/// A router that assigns models to steps by minimizing the cost model.
pub trait CostRouter: Send + Sync {
    fn name(&self) -> &'static str;
    fn label(&self) -> &'static str;
    fn description(&self) -> &'static str;
    fn lookahead(&self) -> bool {
        false
    }
    fn reorder_steps(&self) -> bool {
        false
    }
    fn cost_model(&self) -> &CostModel;

    fn plan(
        &self,
        steps: &[StepDemand],
        resident: &[String],
        fixed: Option<&HashMap<usize, String>>,
    ) -> Result<RoutePlan, CoreError>;

    fn decide(&self, steps: &[StepDemand], resident: &[String]) -> Result<Decision, CoreError> {
        if steps.is_empty() {
            return Err(CoreError::BadRequest("No steps to route".to_string()));
        }
        let best = self.plan(steps, resident, None)?;
        let first = best
            .choices
            .first()
            .ok_or_else(|| CoreError::BadRequest("Empty route plan".to_string()))?;
        let d = &steps[0];
        let mut alts: HashMap<String, RoutePlan> = HashMap::new();
        for m in self.cost_model().eligible(d) {
            if m == first.model_id {
                alts.insert(m, best.clone());
            } else {
                let mut fixed = HashMap::new();
                fixed.insert(0usize, m.clone());
                if let Ok(p) = self.plan(steps, resident, Some(&fixed)) {
                    alts.insert(m, p);
                }
            }
        }

        let best_total = best.total_s();
        let mut candidates: Vec<RouteCandidate> = alts
            .iter()
            .map(|(m, p)| {
                let pt = p.total_s();
                let raw_score = if pt > 0.0 { best_total / pt } else { 1.0 };
                let score = (raw_score.min(1.0) * 1000.0).round() / 1000.0;
                RouteCandidate {
                    model_id: m.clone(),
                    score,
                    est_s: Some((pt * 10.0).round() / 10.0),
                    switches: Some(p.switches()),
                    own: m == &d.preferred,
                }
            })
            .collect();
        candidates.sort_by(|a, b| {
            b.score
                .partial_cmp(&a.score)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.model_id.cmp(&b.model_id))
        });

        let resident_set: HashSet<String> = resident.iter().cloned().collect();
        let reason = self.cost_model().explain(d, &best, &alts, &resident_set);
        Ok(Decision {
            model_id: first.model_id.clone(),
            reason,
            plan: best,
            candidates,
            preferred: d.preferred.clone(),
        })
    }
}

/// Chooses each step's model and resident set by the cheapest cost for that step alone.
#[derive(Debug, Clone)]
pub struct GreedyRouter {
    cost: CostModel,
}

impl GreedyRouter {
    pub const NAME: &'static str = "greedy";
    pub const LABEL: &'static str = "Greedy";
    pub const DESCRIPTION: &'static str = "Picks the quickest model for each step on its own, counting load time. Agents never get a weaker model.";

    pub fn new(models: HashMap<String, ModelCost>, budget_gb: f64, allow_downgrade: bool) -> Self {
        Self {
            cost: CostModel::new(models, budget_gb, allow_downgrade),
        }
    }

    pub fn with_downgrade_penalty(mut self, penalty_s: f64) -> Self {
        self.cost = self.cost.with_downgrade_penalty(penalty_s);
        self
    }
}

impl CostRouter for GreedyRouter {
    fn name(&self) -> &'static str {
        Self::NAME
    }

    fn label(&self) -> &'static str {
        Self::LABEL
    }

    fn description(&self) -> &'static str {
        Self::DESCRIPTION
    }

    fn cost_model(&self) -> &CostModel {
        &self.cost
    }

    fn plan(
        &self,
        steps: &[StepDemand],
        resident: &[String],
        fixed: Option<&HashMap<usize, String>>,
    ) -> Result<RoutePlan, CoreError> {
        let mut held = self.cost.start(resident);
        let mut choices = Vec::with_capacity(steps.len());
        for (i, d) in steps.iter().enumerate() {
            let fixed_opt = fixed.and_then(|f| f.get(&i)).map(|m| vec![m.clone()]);
            let moves = self.cost.moves(d, &held, fixed_opt.as_deref());
            let mut best: Option<(f64, BTreeSet<String>, PlanChoice)> = None;
            for (cost, keep, choice) in moves {
                let better = best
                    .as_ref()
                    .map(|(best_cost, _, _)| cost < *best_cost - EPS)
                    .unwrap_or(true);
                if better {
                    best = Some((cost, keep, choice));
                }
            }
            let Some((_, keep, choice)) = best else {
                return Err(CoreError::BadRequest(format!(
                    "No installed model fits the VRAM budget for \u{201c}{}\u{201d}",
                    d.label
                )));
            };
            held = keep;
            choices.push(choice);
        }
        Ok(RoutePlan { choices })
    }
}

fn gen_combinations<'a, F: FnMut(&[&'a String])>(
    items: &'a [String],
    r: usize,
    start: usize,
    cur: &mut Vec<&'a String>,
    cb: &mut F,
) {
    if cur.len() == r {
        cb(cur);
        return;
    }
    let need = r - cur.len();
    if start + need > items.len() {
        return;
    }
    for i in start..=(items.len() - need) {
        cur.push(&items[i]);
        gen_combinations(items, r, i + 1, cur, cb);
        cur.pop();
    }
}

pub fn simulate(
    models: &HashMap<String, ModelCost>,
    steps: &[StepDemand],
    assignment: &[String],
    resident: &[String],
    policy: &dyn ResidencyPolicy,
    budget_gb: f64,
) -> Result<RoutePlan, CoreError> {
    if steps.len() != assignment.len() {
        return Err(CoreError::BadRequest(
            "steps and assignment length mismatch".to_string(),
        ));
    }
    let mut held: Vec<String> = resident
        .iter()
        .filter(|m| models.contains_key(*m))
        .cloned()
        .collect();
    let held_len = held.len() as isize;
    let mut last_used: HashMap<String, f64> = held
        .iter()
        .enumerate()
        .map(|(i, m)| (m.clone(), (-held_len + i as isize) as f64))
        .collect();
    let reload_s: HashMap<String, f64> =
        models.iter().map(|(k, v)| (k.clone(), v.load_s)).collect();

    let mut choices = Vec::with_capacity(steps.len());
    for (i, (d, m)) in steps.iter().zip(assignment.iter()).enumerate() {
        let mc = models
            .get(m)
            .ok_or_else(|| CoreError::NotFound(format!("Unknown model '{m}'")))?;
        let mut evicted = Vec::new();
        let mut load = 0.0;
        if !held.contains(m) {
            let vram_of = |x: &str| models.get(x).map(|c| c.vram_gb).unwrap_or(0.0);
            let reload_subset: HashMap<String, f64> = held
                .iter()
                .filter_map(|x| reload_s.get(x).map(|v| (x.clone(), *v)))
                .collect();
            let state = ResidencyState {
                loaded: held.clone(),
                vram_of: &vram_of,
                budget_gb,
                last_used: last_used.clone(),
                upcoming: assignment[i + 1..].to_vec(),
                reload_s: reload_subset,
                plan_known: true,
            };
            for (victim, _) in policy.victims(m, &state) {
                held.retain(|x| x != &victim);
                evicted.push(victim);
            }
            held.push(m.clone());
            load = mc.load_s;
        }
        last_used.insert(m.clone(), i as f64);
        let mut sorted_held = held.clone();
        sorted_held.sort();
        choices.push(PlanChoice {
            step_id: d.step_id.clone(),
            label: d.label.clone(),
            model_id: m.clone(),
            load_s: load,
            exec_s: mc.exec_s(d),
            evicted,
            resident: sorted_held,
        });
    }
    Ok(RoutePlan { choices })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::routing::residency::LruPolicy;

    fn sample_costs() -> HashMap<String, ModelCost> {
        let mut m = HashMap::new();
        m.insert(
            "small".into(),
            ModelCost {
                id: "small".into(),
                name: "Qwen3 1.7B".into(),
                vram_gb: 2.64,
                load_s: 2.6,
                gen_tps: 150.0,
                prefill_tps: 6000.0,
                capability: 1.7,
                ctx: 8192,
            },
        );
        m.insert(
            "coding".into(),
            ModelCost {
                id: "coding".into(),
                name: "Qwen3 4B".into(),
                vram_gb: 4.05,
                load_s: 2.6,
                gen_tps: 91.0,
                prefill_tps: 4500.0,
                capability: 4.0,
                ctx: 16384,
            },
        );
        m.insert(
            "reasoning".into(),
            ModelCost {
                id: "reasoning".into(),
                name: "Qwen3 8B".into(),
                vram_gb: 6.02,
                load_s: 2.9,
                gen_tps: 61.0,
                prefill_tps: 2600.0,
                capability: 8.0,
                ctx: 16384,
            },
        );
        m
    }

    fn step(i: usize, agent: &str, model: &str, completion: f64) -> StepDemand {
        StepDemand::new(
            format!("s{i}"),
            format!("Step {i}"),
            agent,
            model,
            2000.0,
            completion,
        )
    }

    #[test]
    fn capability_from_labels_and_bytes() {
        assert_eq!(capability_of(Some("8B"), None), 8.0);
        assert_eq!(capability_of(Some("1.7B"), None), 1.7);
        assert_eq!(capability_of(Some("600M"), None), 0.6);
        assert!((capability_of(None, Some(2_400_000_000)) - 4.0).abs() < 1e-6);
    }

    #[test]
    fn greedy_avoids_switch_when_resident_capable_model_is_faster() {
        let costs = sample_costs();
        let steps = vec![step(1, "Data Agent", "coding", 200.0)];
        let router = GreedyRouter::new(costs.clone(), 6.4, false);
        let plan = router.plan(&steps, &["reasoning".into()], None).unwrap();
        assert_eq!(plan.models(), vec!["reasoning"]);
        assert_eq!(plan.switches(), 0);
        let own: Vec<String> = steps.iter().map(|s| s.preferred.clone()).collect();
        let static_plan =
            simulate(&costs, &steps, &own, &["reasoning".into()], &LruPolicy, 6.4).unwrap();
        assert_eq!(static_plan.switches(), 1);
        assert!(plan.total_s() < static_plan.total_s());
    }

    #[test]
    fn decision_explains_and_ranks_candidates() {
        let costs = sample_costs();
        let steps = vec![step(1, "Data Agent", "coding", 200.0)];
        let d = GreedyRouter::new(costs, 6.4, false)
            .decide(&steps, &["reasoning".into()])
            .unwrap();
        assert_eq!(d.model_id, "reasoning");
        assert_eq!(d.preferred, "coding");
        assert!(d
            .reason
            .contains("Qwen3 8B instead of Data Agent's Qwen3 4B"));
        assert!(d.reason.contains("already loaded"));
        assert_eq!(d.candidates[0].model_id, "reasoning");
        assert_eq!(d.candidates[0].score, 1.0);
        assert!(d.candidates[1].own);
    }
}
