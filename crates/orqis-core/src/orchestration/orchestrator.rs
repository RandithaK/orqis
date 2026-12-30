use crate::agents::{
    describe_call, make_plan, run_agent_loop, AgentLoopContext, AgentStore, ModelHost, ToolHost,
};
use crate::config::load_yaml;
use crate::context::{project_note, step_messages, truncate_chars};
use crate::events::EventBus;
use crate::history::{ConversationStore, MessagePatch, NewMessageFields};
use crate::orchestration::scheduler::{blocked, next_step, run_order};
use crate::orchestration::workflow::{new_workflow, now_secs, reset_step, sink_steps};
use crate::routing::{
    build_router, capability_of, describe_policies, describe_routers, get_router, make_policy,
    policy_names, resolve_router, route_static, router_names, simulate, LruPolicy, ModelCost,
    ResidencyPolicy, ResidencyState, RoutePlan, RoutingStats, StepDemand, STATIC_ROUTER,
};
use crate::traits::{ChatMessage, ChatParams, CoreError, ModelState};
use orqis_protocol::{
    AgentRole, AgentSpec, Attachment, EvictionNotice, ModelCostView, OrchestrationConfig,
    OrchestrationFile, OrchestrationPatch, OrchestrationView, RouteCandidate, RouteDecidedPayload,
    RoutingStatsResponse, RunCreateBody, RunStartResponse, RunStatus, StepStatus, ToolCallEntry,
    Workflow, WorkflowStep,
};
use regex::Regex;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::{oneshot, watch};
use tokio::task::JoinHandle;
use tracing::{error, warn};
use uuid::Uuid;

pub const FLUSH_EVERY: Duration = Duration::from_millis(80);

#[derive(serde::Deserialize, Default)]
#[serde(default)]
struct OrchestrationOverridePatch {
    router: Option<String>,
    residency_policy: Option<String>,
    preload: Option<bool>,
    approvals: Option<bool>,
}

pub fn load_orchestration_config(overrides_path: Option<&Path>) -> OrchestrationConfig {
    let mut cfg: OrchestrationConfig = load_yaml("orchestration.yaml").unwrap_or_default();
    if let Some(path) = overrides_path {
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
    }
    cfg
}

#[derive(Clone)]
pub struct OrchestratorDeps {
    pub models: Arc<dyn ModelHost>,
    pub tools: Arc<dyn ToolHost>,
    pub agents: Arc<AgentStore>,
    pub store: Arc<ConversationStore>,
    pub bus: EventBus,
}

struct ActiveRun {
    run_id: String,
    cancel_tx: watch::Sender<bool>,
    handle: Arc<tokio::sync::Mutex<Option<JoinHandle<()>>>>,
}

struct StepRoute {
    model_id: String,
    reason: String,
    preferred: Option<String>,
    candidates: Vec<RouteCandidate>,
    upcoming: Vec<String>,
    plan: Option<RoutePlan>,
}

enum RunOutcome {
    Finished,
    Cancelled,
    Rejected,
    Failed(String),
}

struct PreloadState {
    model_id: String,
    handle: JoinHandle<Result<f64, CoreError>>,
}

pub type GpuBusyCheck = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Clone)]
pub struct Orchestrator {
    config: Arc<RwLock<OrchestrationConfig>>,
    override_path: Option<PathBuf>,
    policy: Arc<RwLock<Box<dyn ResidencyPolicy>>>,
    pub stats: RoutingStats,
    deps: Option<Arc<OrchestratorDeps>>,
    runs: Arc<Mutex<HashMap<String, Workflow>>>,
    last_used: Arc<Mutex<HashMap<String, f64>>>,
    gpu_busy_elsewhere: Arc<RwLock<GpuBusyCheck>>,
    active_run: Arc<Mutex<Option<ActiveRun>>>,
    checkpoints: Arc<Mutex<HashMap<String, oneshot::Sender<bool>>>>,
    preload: Arc<Mutex<Option<PreloadState>>>,
    current_model: Arc<Mutex<Option<String>>>,
}

impl std::fmt::Debug for Orchestrator {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Orchestrator")
            .field("active", &self.active())
            .finish()
    }
}

impl Orchestrator {
    pub fn new(config: OrchestrationConfig) -> Self {
        let policy = make_policy(&config.residency_policy);
        Self {
            config: Arc::new(RwLock::new(config)),
            override_path: None,
            policy: Arc::new(RwLock::new(policy)),
            stats: RoutingStats::default(),
            deps: None,
            runs: Arc::new(Mutex::new(HashMap::new())),
            last_used: Arc::new(Mutex::new(HashMap::new())),
            gpu_busy_elsewhere: Arc::new(RwLock::new(Arc::new(|| false))),
            active_run: Arc::new(Mutex::new(None)),
            checkpoints: Arc::new(Mutex::new(HashMap::new())),
            preload: Arc::new(Mutex::new(None)),
            current_model: Arc::new(Mutex::new(None)),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn with_deps(
        config: OrchestrationConfig,
        override_path: Option<PathBuf>,
        models: Arc<dyn ModelHost>,
        tools: Arc<dyn ToolHost>,
        agents: Arc<AgentStore>,
        store: Arc<ConversationStore>,
        bus: EventBus,
        stats: RoutingStats,
    ) -> Self {
        let policy = make_policy(&config.residency_policy);
        Self {
            config: Arc::new(RwLock::new(config)),
            override_path,
            policy: Arc::new(RwLock::new(policy)),
            stats,
            deps: Some(Arc::new(OrchestratorDeps {
                models,
                tools,
                agents,
                store,
                bus,
            })),
            runs: Arc::new(Mutex::new(HashMap::new())),
            last_used: Arc::new(Mutex::new(HashMap::new())),
            gpu_busy_elsewhere: Arc::new(RwLock::new(Arc::new(|| false))),
            active_run: Arc::new(Mutex::new(None)),
            checkpoints: Arc::new(Mutex::new(HashMap::new())),
            preload: Arc::new(Mutex::new(None)),
            current_model: Arc::new(Mutex::new(None)),
        }
    }

    pub fn set_gpu_busy_check(&self, check: Arc<dyn Fn() -> bool + Send + Sync>) {
        if let Ok(mut guard) = self.gpu_busy_elsewhere.write() {
            *guard = check;
        }
    }

    fn is_gpu_busy_elsewhere(&self) -> bool {
        let f = self
            .gpu_busy_elsewhere
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        f()
    }

    pub fn config(&self) -> OrchestrationConfig {
        self.config
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone()
    }

    pub fn router_name(&self) -> String {
        resolve_router(&self.config().router)
    }

    pub fn config_view(&self) -> OrchestrationView {
        let c = self.config();
        let router = resolve_router(&c.router);
        let policy_name = self
            .policy
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .name()
            .to_string();
        OrchestrationView {
            router,
            routers: router_names(),
            router_info: describe_routers(),
            residency_policy: policy_name,
            policies: policy_names(),
            policy_info: describe_policies(),
            preload: c.preload,
            allow_downgrade: c.allow_downgrade,
            approvals: c.approvals,
            max_plan_steps: c.max_plan_steps,
        }
    }

    pub fn update_config(&self, patch: OrchestrationPatch) -> Result<OrchestrationView, CoreError> {
        let available_routers = router_names();
        if let Some(ref r) = patch.router {
            if !available_routers.iter().any(|name| name == r) {
                return Err(CoreError::BadRequest(format!(
                    "Unknown router; choose one of {}",
                    available_routers.join(", ")
                )));
            }
        }
        let available_policies = policy_names();
        if let Some(ref p) = patch.residency_policy {
            if !available_policies.iter().any(|name| name == p) {
                return Err(CoreError::BadRequest(format!(
                    "Unknown policy; choose one of {}",
                    available_policies.join(", ")
                )));
            }
        }

        let updated = {
            let mut cfg = self.config.write().unwrap_or_else(|e| e.into_inner());
            if let Some(r) = patch.router {
                cfg.router = r;
            }
            if let Some(p) = patch.residency_policy {
                cfg.residency_policy = p.clone();
                let mut pol = self.policy.write().unwrap_or_else(|e| e.into_inner());
                *pol = make_policy(&p);
            }
            if let Some(preload) = patch.preload {
                cfg.preload = preload;
            }
            if let Some(approvals) = patch.approvals {
                cfg.approvals = approvals;
            }
            cfg.clone()
        };

        if let Some(ref path) = self.override_path {
            if let Some(parent) = path.parent() {
                if !parent.as_os_str().is_empty() {
                    std::fs::create_dir_all(parent)?;
                }
            }
            let file_dto = OrchestrationFile {
                router: updated.router,
                residency_policy: updated.residency_policy,
                preload: updated.preload,
                approvals: updated.approvals,
            };
            let json = serde_json::to_string_pretty(&file_dto)?;
            std::fs::write(path, json)?;
        }

        Ok(self.config_view())
    }

    pub fn active(&self) -> Option<String> {
        let guard = self.active_run.lock().unwrap_or_else(|e| e.into_inner());
        guard.as_ref().map(|a| a.run_id.clone())
    }

    pub fn get(&self, run_id: &str) -> Result<Workflow, CoreError> {
        {
            let guard = self.runs.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(wf) = guard.get(run_id) {
                return Ok(wf.clone());
            }
        }
        let Some(ref deps) = self.deps else {
            return Err(CoreError::NotFound("Run not found".to_string()));
        };
        let wf = deps
            .store
            .run(run_id)?
            .ok_or_else(|| CoreError::NotFound("Run not found".to_string()))?;
        self.runs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(run_id.to_string(), wf.clone());
        Ok(wf)
    }

    pub async fn start(&self, body: RunCreateBody) -> Result<RunStartResponse, CoreError> {
        let deps = self
            .deps
            .as_ref()
            .ok_or_else(|| CoreError::Other("Orchestrator is not initialized".to_string()))?
            .clone();

        if self.active().is_some() || self.is_gpu_busy_elsewhere() {
            return Err(CoreError::Busy(
                "Another task or chat reply is using the GPU. Stop it or wait for it to finish."
                    .to_string(),
            ));
        }
        let prompt = body.prompt.trim().to_string();
        if prompt.is_empty() {
            return Err(CoreError::BadRequest("The task is empty".to_string()));
        }

        let conv = if let Some(ref cid) = body.conversation_id {
            Some(
                deps.store
                    .conversation(cid)?
                    .ok_or_else(|| CoreError::NotFound(format!("Unknown conversation '{cid}'")))?,
            )
        } else {
            None
        };

        if conv.is_none() {
            if let Some(ref pid) = body.project_id {
                if deps.store.project(pid)?.is_none() {
                    return Err(CoreError::NotFound(format!("Unknown project '{pid}'")));
                }
            }
        }

        let conv = match conv {
            Some(c) => c,
            None => {
                let title = truncate_chars(prompt.lines().next().unwrap_or(""), 80);
                deps.store
                    .create_conversation(&title, "task", body.project_id.as_deref())?
            }
        };

        let attachments: Vec<Attachment> = body.attachments_dto();
        let user_msg = deps.store.add_message(
            &conv.id,
            "user",
            &prompt,
            NewMessageFields {
                attachments: if attachments.is_empty() {
                    None
                } else {
                    Some(attachments.clone())
                },
                ..Default::default()
            },
        )?;
        let reply_msg = deps.store.add_message(
            &conv.id,
            "assistant",
            "",
            NewMessageFields {
                route_reason: Some("multi-agent run".to_string()),
                status: Some("streaming".to_string()),
                ..Default::default()
            },
        )?;

        let cfg = self.config();
        let wf = new_workflow(
            &conv.id,
            &reply_msg.id,
            prompt,
            body.approvals.unwrap_or(cfg.approvals),
            attachments,
            conv.project.clone(),
        );
        self.save_wf(&wf)?;
        deps.bus.publish(
            "run.created",
            json!({
                "run": wf,
                "user_message_id": user_msg.id,
                "conversation_title": conv.title,
            }),
        );
        self.launch(wf.clone());

        Ok(RunStartResponse {
            run_id: wf.id.clone(),
            conversation_id: conv.id,
            message_id: reply_msg.id,
            user_message_id: user_msg.id,
            run: wf,
        })
    }

    pub async fn stop(&self, run_id: &str) -> bool {
        let (cancel_tx, handle_arc) = {
            let guard = self.active_run.lock().unwrap_or_else(|e| e.into_inner());
            let Some(ref active) = *guard else {
                return false;
            };
            if active.run_id != run_id {
                return false;
            }
            (active.cancel_tx.clone(), Arc::clone(&active.handle))
        };

        let _ = cancel_tx.send(true);
        let handle = handle_arc.lock().await.take();
        if let Some(h) = handle {
            let _ = h.await;
        }
        true
    }

    pub async fn retry(&self, run_id: &str) -> Result<Workflow, CoreError> {
        let deps = self
            .deps
            .as_ref()
            .ok_or_else(|| CoreError::Other("Orchestrator is not initialized".to_string()))?
            .clone();

        if self.active().is_some() || self.is_gpu_busy_elsewhere() {
            return Err(CoreError::Busy(
                "Another task or chat reply is using the GPU.".to_string(),
            ));
        }

        let mut wf = self.get(run_id)?;
        if !matches!(wf.status, RunStatus::Stopped | RunStatus::Failed) {
            return Err(CoreError::BadRequest(format!(
                "Only stopped or failed runs can be retried (this one is {})",
                wf.status.as_str()
            )));
        }

        for step in &mut wf.steps {
            if step.status != StepStatus::Done {
                reset_step(step);
            }
        }
        wf.status = if wf.steps.is_empty() {
            RunStatus::Planning
        } else {
            RunStatus::Running
        };
        wf.error = None;
        wf.final_output.clear();
        wf.finished_at = None;

        deps.store.update_message(
            &wf.message_id,
            MessagePatch::default().status("streaming").error(None),
        )?;
        self.save_wf(&wf)?;
        deps.bus.publish("run.status", json!({ "run": wf }));
        self.log_wf(
            &wf.id,
            "info",
            "Orchestrator",
            "Retrying from the first unfinished step",
        );
        self.launch(wf.clone());
        Ok(wf)
    }

    pub fn answer_checkpoint(&self, run_id: &str, step_id: &str, approve: bool) -> bool {
        let key = format!("{run_id}:{step_id}");
        let tx = self
            .checkpoints
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        match tx {
            Some(sender) => sender.send(approve).is_ok(),
            None => false,
        }
    }

    pub fn resolve_checkpoint(&self, run_id: &str, step_id: &str, approve: bool) -> bool {
        self.answer_checkpoint(run_id, step_id, approve)
    }

    pub async fn shutdown(&self) {
        if let Some(rid) = self.active() {
            let _ = self.stop(&rid).await;
        }
    }

    pub fn model_costs(&self) -> HashMap<String, ModelCost> {
        let mut out = HashMap::new();
        let Some(ref deps) = self.deps else {
            return out;
        };
        let learned_all = self.stats.snapshot();
        for rec in deps.models.list_models() {
            if !rec.installed() || rec.state == ModelState::Error {
                continue;
            }
            let prof = deps.models.profile(rec.id());
            let learned = learned_all.models.get(rec.id());
            let capability = capability_of(rec.meta.size_label.as_deref(), rec.size_bytes);
            let gen = learned
                .and_then(|l| l.gen_tps)
                .or_else(|| prof.as_ref().and_then(|p| p.tok_s))
                .unwrap_or_else(|| (500.0 / capability.max(0.5)).max(5.0));
            let prof_prompt = prof.as_ref().and_then(|p| p.prompt_tok_s).unwrap_or(0.0);
            let prefill = learned
                .and_then(|l| l.prefill_tps)
                .unwrap_or_else(|| prof_prompt.max(40.0 * gen));
            let load = learned
                .and_then(|l| l.load_s)
                .or_else(|| {
                    let s = prof.as_ref().and_then(|p| p.load_s).unwrap_or(0.0)
                        + prof.as_ref().and_then(|p| p.warmup_s).unwrap_or(0.0);
                    if s > 0.0 {
                        Some(s)
                    } else {
                        None
                    }
                })
                .unwrap_or(3.0);
            let (vram_gb, _) = deps.models.vram_needed(&rec);
            out.insert(
                rec.id().to_string(),
                ModelCost {
                    id: rec.id().to_string(),
                    name: rec.spec.name.clone(),
                    vram_gb,
                    load_s: load,
                    gen_tps: gen,
                    prefill_tps: prefill,
                    capability,
                    ctx: rec.ctx(),
                },
            );
        }
        out
    }

    pub fn routing_stats_view(&self) -> RoutingStatsResponse {
        let costs = self
            .model_costs()
            .into_iter()
            .map(|(id, c)| {
                (
                    id,
                    ModelCostView {
                        name: c.name,
                        vram_gb: (c.vram_gb * 100.0).round() / 100.0,
                        load_s: (c.load_s * 100.0).round() / 100.0,
                        gen_tps: (c.gen_tps * 10.0).round() / 10.0,
                        prefill_tps: c.prefill_tps.round(),
                        capability: c.capability,
                    },
                )
            })
            .collect::<BTreeMap<String, ModelCostView>>();
        RoutingStatsResponse {
            stats: self.stats.snapshot(),
            costs,
        }
    }

    pub fn reset_routing_stats(&self) -> RoutingStatsResponse {
        self.stats.reset();
        self.routing_stats_view()
    }

    // ---- Internal orchestration execution -------------------------------------------------------

    fn launch(&self, wf: Workflow) {
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let run_id = wf.id.clone();
        let this = self.clone();
        let mut guard = self.active_run.lock().unwrap_or_else(|e| e.into_inner());
        let handle = tokio::spawn(async move {
            this.execute(wf, cancel_rx).await;
        });
        *guard = Some(ActiveRun {
            run_id,
            cancel_tx,
            handle: Arc::new(tokio::sync::Mutex::new(Some(handle))),
        });
    }

    fn save_wf(&self, wf: &Workflow) -> Result<(), CoreError> {
        let mut wf_copy = wf.clone();
        wf_copy.updated_at = now_secs();
        self.runs
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(wf_copy.id.clone(), wf_copy.clone());
        if let Some(ref deps) = self.deps {
            deps.store.save_run(&wf_copy)?;
        }
        Ok(())
    }

    fn log_wf(&self, run_id: &str, level: &str, source: &str, msg: &str) {
        if let Some(ref deps) = self.deps {
            deps.bus.publish(
                "run.log",
                json!({
                    "run_id": run_id,
                    "time": chrono::Local::now().format("%H:%M:%S").to_string(),
                    "level": level,
                    "source": source,
                    "msg": msg,
                }),
            );
        }
    }

    fn emit_step_status(&self, wf: &Workflow, step: &WorkflowStep) {
        let _ = self.save_wf(wf);
        if let Some(ref deps) = self.deps {
            deps.bus.publish(
                "step.status",
                json!({
                    "run_id": wf.id,
                    "step": step,
                }),
            );
        }
    }

    fn installed_ids(&self) -> HashSet<String> {
        let Some(ref deps) = self.deps else {
            return HashSet::new();
        };
        deps.models
            .list_models()
            .into_iter()
            .filter(|r| r.installed() && r.state != ModelState::Error)
            .map(|r| r.id().to_string())
            .collect()
    }

    fn agent_of(&self, step: &WorkflowStep) -> Result<AgentSpec, CoreError> {
        let deps = self
            .deps
            .as_ref()
            .ok_or_else(|| CoreError::Other("Missing deps".into()))?;
        if let Ok(a) = deps.agents.get(&step.agent) {
            return Ok(a);
        }
        deps.agents
            .executors()
            .into_iter()
            .next()
            .ok_or_else(|| CoreError::BadRequest("No active executor agents".to_string()))
    }

    fn plannable_agents(&self) -> Vec<AgentSpec> {
        let Some(ref deps) = self.deps else {
            return Vec::new();
        };
        let images_ready = deps.tools.images_ready();
        deps.agents
            .executors()
            .into_iter()
            .filter(|a| images_ready || !a.tools.iter().any(|t| t == "image"))
            .collect()
    }

    fn own_model(&self, agent: &AgentSpec) -> Result<String, CoreError> {
        let installed = self.installed_ids();
        Ok(route_static(agent, &installed)?.model_id)
    }

    fn model_name(&self, model_id: &str) -> String {
        self.deps
            .as_ref()
            .and_then(|d| d.models.get_model(model_id).ok())
            .map(|r| r.spec.name)
            .unwrap_or_else(|| model_id.to_string())
    }

    fn demands(&self, steps: &[WorkflowStep]) -> Result<Vec<StepDemand>, CoreError> {
        let mut out = Vec::with_capacity(steps.len());
        for s in steps {
            let agent = self.agent_of(s)?;
            let (prompt, completion) = self.stats.demand(&agent.id);
            let own = self.own_model(&agent)?;
            out.push(StepDemand::new(
                &s.id,
                &s.short,
                &agent.name,
                own,
                prompt,
                completion,
            ));
        }
        Ok(out)
    }

    fn should_reorder(&self, cfg: &OrchestrationConfig) -> bool {
        cfg.reorder_steps && get_router(&cfg.router).is_some_and(|r| r.reorder_steps)
    }

    fn order_steps(&self, wf: &Workflow, first: Option<&WorkflowStep>) -> Vec<WorkflowStep> {
        let cfg = self.config();
        let current = self
            .current_model
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if self.should_reorder(&cfg) {
            let model_of = |s: &WorkflowStep| -> String {
                self.agent_of(s)
                    .and_then(|a| self.own_model(&a))
                    .unwrap_or_default()
            };
            run_order(wf, Some(&model_of), current.as_deref(), first)
        } else {
            run_order(wf, None, None, first)
        }
    }

    fn next_step(&self, wf: &Workflow) -> Option<WorkflowStep> {
        let cfg = self.config();
        let current = self
            .current_model
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if self.should_reorder(&cfg) {
            let model_of = |s: &WorkflowStep| -> String {
                self.agent_of(s)
                    .and_then(|a| self.own_model(&a))
                    .unwrap_or_default()
            };
            next_step(wf, Some(&model_of), current.as_deref())
        } else {
            next_step(wf, None, None)
        }
    }

    fn estimate(&self, wf: &Workflow) -> Value {
        let Some(ref deps) = self.deps else {
            return json!({});
        };
        let steps = self.order_steps(wf, None);
        if steps.is_empty() {
            return json!({});
        }
        let costs = self.model_costs();
        let Ok(demands) = self.demands(&steps) else {
            return json!({});
        };
        let resident = deps.models.loaded_ids();
        let budget = deps.models.vram_budget_gb();
        let cfg = self.config();
        let router_name = resolve_router(&cfg.router);
        let own: Vec<String> = demands.iter().map(|d| d.preferred.clone()).collect();
        let baseline = match simulate(&costs, &demands, &own, &resident, &LruPolicy, budget) {
            Ok(p) => p,
            Err(_) => return json!({}),
        };
        let chosen = if let Some(planner) =
            build_router(&cfg.router, costs.clone(), budget, cfg.allow_downgrade)
        {
            match planner.plan(&demands, &resident, None) {
                Ok(p) => p,
                Err(_) => return json!({}),
            }
        } else {
            let policy = self.policy.read().unwrap_or_else(|e| e.into_inner());
            match simulate(&costs, &demands, &own, &resident, policy.as_ref(), budget) {
                Ok(p) => p,
                Err(_) => return json!({}),
            }
        };
        let policy_name = self
            .policy
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .name()
            .to_string();
        json!({
            "router": router_name,
            "policy": policy_name,
            "plan": chosen.to_summary(),
            "baseline": baseline.to_summary(),
            "baseline_label": "static routing + LRU",
            "actual": {"switches": 0, "load_s": 0.0, "hidden_load_s": 0.0},
        })
    }

    fn route_step(
        &self,
        wf: &Workflow,
        step: &WorkflowStep,
        agent: &AgentSpec,
    ) -> Result<StepRoute, CoreError> {
        let deps = self
            .deps
            .as_ref()
            .ok_or_else(|| CoreError::Other("Missing deps".into()))?;
        let installed = self.installed_ids();
        let static_dec = route_static(agent, &installed)?;
        let ordered = self.order_steps(wf, Some(step));
        let rest: Vec<WorkflowStep> = ordered.into_iter().skip(1).collect();
        let cfg = self.config();

        let Some(planner) = build_router(
            &cfg.router,
            self.model_costs(),
            deps.models.vram_budget_gb(),
            cfg.allow_downgrade,
        ) else {
            let mut upcoming = Vec::with_capacity(rest.len());
            for s in &rest {
                if let Ok(a) = self.agent_of(s) {
                    if let Ok(m) = self.own_model(&a) {
                        upcoming.push(m);
                    }
                }
            }
            return Ok(StepRoute {
                model_id: static_dec.model_id.clone(),
                reason: static_dec.reason,
                preferred: Some(static_dec.model_id.clone()),
                candidates: vec![RouteCandidate {
                    model_id: static_dec.model_id,
                    score: 1.0,
                    est_s: None,
                    switches: None,
                    own: true,
                }],
                upcoming,
                plan: None,
            });
        };

        let resident = deps.models.loaded_ids();
        if planner.lookahead() {
            let mut seq = Vec::with_capacity(1 + rest.len());
            seq.push(step.clone());
            seq.extend(rest);
            let decision = planner.decide(&self.demands(&seq)?, &resident)?;
            let upcoming = decision.plan.models().into_iter().skip(1).collect();
            Ok(StepRoute {
                model_id: decision.model_id,
                reason: decision.reason,
                preferred: Some(decision.preferred),
                candidates: decision.candidates,
                upcoming,
                plan: Some(decision.plan),
            })
        } else {
            let decision = planner.decide(&self.demands(std::slice::from_ref(step))?, &resident)?;
            let mut upcoming = Vec::with_capacity(rest.len());
            for s in &rest {
                if let Ok(a) = self.agent_of(s) {
                    if let Ok(m) = self.own_model(&a) {
                        upcoming.push(m);
                    }
                }
            }
            Ok(StepRoute {
                model_id: decision.model_id,
                reason: decision.reason,
                preferred: Some(decision.preferred),
                candidates: decision.candidates,
                upcoming,
                plan: Some(decision.plan),
            })
        }
    }

    async fn await_preload(&self, wf: &mut Workflow) -> Option<String> {
        let taken = self
            .preload
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        let state = taken?;
        let model_id = state.model_id;
        match state.handle.await {
            Ok(Ok(seconds)) => {
                self.stats.observe_load(&model_id, seconds);
                if let Some(actual) = wf.estimate.get_mut("actual").and_then(Value::as_object_mut) {
                    let prev = actual
                        .get("hidden_load_s")
                        .and_then(Value::as_f64)
                        .unwrap_or(0.0);
                    actual.insert(
                        "hidden_load_s".to_string(),
                        Value::from(((prev + seconds) * 100.0).round() / 100.0),
                    );
                }
                Some(model_id)
            }
            Ok(Err(e)) => {
                self.log_wf(
                    &wf.id,
                    "warn",
                    "Residency",
                    &format!("Preloading {} failed: {e}", self.model_name(&model_id)),
                );
                None
            }
            Err(_) => None,
        }
    }

    async fn cancel_preload(&self) {
        let taken = self
            .preload
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .take();
        if let Some(state) = taken {
            state.handle.abort();
            let _ = state.handle.await;
        }
    }

    fn maybe_preload(&self, wf: &Workflow, current: &str, upcoming: &[String]) {
        let cfg = self.config();
        if !cfg.preload || upcoming.is_empty() {
            return;
        }
        {
            let guard = self.preload.lock().unwrap_or_else(|e| e.into_inner());
            if guard.is_some() {
                return;
            }
        }
        let Some(ref deps) = self.deps else {
            return;
        };
        let nxt = &upcoming[0];
        if nxt == current || !self.installed_ids().contains(nxt) {
            return;
        }
        if deps.models.loaded_ids().iter().any(|id| id == nxt) {
            return;
        }
        let Ok(rec) = deps.models.get_model(nxt) else {
            return;
        };
        let (need, _) = deps.models.vram_needed(&rec);
        if deps.models.vram_committed(None) + need > deps.models.vram_budget_gb() {
            return;
        }
        self.log_wf(
            &wf.id,
            "info",
            "Residency",
            &format!(
                "Preloading {} for the next step while {} works",
                self.model_name(nxt),
                self.model_name(current)
            ),
        );
        let models = Arc::clone(&deps.models);
        let nxt_id = nxt.clone();
        let handle = tokio::spawn(async move { models.load(&nxt_id).await });
        *self.preload.lock().unwrap_or_else(|e| e.into_inner()) = Some(PreloadState {
            model_id: nxt.clone(),
            handle,
        });
    }

    async fn make_resident(
        &self,
        wf: &mut Workflow,
        model_id: &str,
        upcoming: Option<&[String]>,
    ) -> Result<(f64, Vec<EvictionNotice>, bool), CoreError> {
        let deps = self
            .deps
            .as_ref()
            .ok_or_else(|| CoreError::Other("Missing deps".into()))?
            .clone();
        let preloaded = self.await_preload(wf).await.as_deref() == Some(model_id);
        let rec = deps.models.get_model(model_id)?;
        if rec.state == ModelState::Loaded && deps.models.is_loaded(model_id) {
            return Ok((0.0, Vec::new(), preloaded));
        }

        let costs = self.model_costs();
        let reload_s: HashMap<String, f64> =
            costs.iter().map(|(k, v)| (k.clone(), v.load_s)).collect();
        let last_used = self
            .last_used
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        let loaded = deps.models.loaded_ids();
        let mut vram_cache: HashMap<String, f64> = HashMap::new();
        for id in &loaded {
            if let Ok(r) = deps.models.get_model(id) {
                vram_cache.insert(id.clone(), deps.models.vram_needed(&r).0);
            }
        }
        vram_cache.insert(model_id.to_string(), deps.models.vram_needed(&rec).0);

        let victims = {
            let vram_of = |m: &str| vram_cache.get(m).copied().unwrap_or(0.0);
            let state = ResidencyState {
                loaded,
                vram_of: &vram_of,
                budget_gb: deps.models.vram_budget_gb(),
                last_used,
                upcoming: upcoming.map(|u| u.to_vec()).unwrap_or_default(),
                reload_s,
                plan_known: upcoming.is_some(),
            };
            let policy = self.policy.read().unwrap_or_else(|e| e.into_inner());
            policy.victims(model_id, &state)
        };

        let mut evicted = Vec::new();
        for (victim, why) in victims {
            deps.models.unload(&victim).await?;
            evicted.push(EvictionNotice {
                model_id: victim.clone(),
                why: why.clone(),
            });
            self.log_wf(
                &wf.id,
                "warn",
                "Residency",
                &format!("Unloaded {}: {why}", self.model_name(&victim)),
            );
        }

        let started = Instant::now();
        deps.models.load(model_id).await?;
        let seconds = started.elapsed().as_secs_f64();
        self.stats.observe_load(model_id, seconds);
        if let Some(actual) = wf.estimate.get_mut("actual").and_then(Value::as_object_mut) {
            let prev_sw = actual.get("switches").and_then(Value::as_u64).unwrap_or(0);
            let prev_ld = actual.get("load_s").and_then(Value::as_f64).unwrap_or(0.0);
            actual.insert("switches".to_string(), Value::from(prev_sw + 1));
            actual.insert(
                "load_s".to_string(),
                Value::from(((prev_ld + seconds) * 100.0).round() / 100.0),
            );
        }
        Ok((seconds, evicted, false))
    }

    #[allow(clippy::too_many_arguments)]
    fn publish_route(
        &self,
        wf: &mut Workflow,
        step_id: &str,
        step_label: &str,
        agent: &AgentSpec,
        route: &StepRoute,
        switch_s: f64,
        evicted: Vec<EvictionNotice>,
        preloaded: bool,
    ) {
        let cfg = self.config();
        let policy_name = self
            .policy
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .name()
            .to_string();
        let payload = RouteDecidedPayload {
            run_id: wf.id.clone(),
            id: format!("{}:{}:{:.3}", wf.id, step_id, now_secs()),
            time: chrono::Local::now().format("%H:%M:%S").to_string(),
            step_id: step_id.to_string(),
            step: step_label.to_string(),
            agent: agent.name.clone(),
            model_id: route.model_id.clone(),
            reason: route.reason.clone(),
            preferred: route.preferred.clone(),
            switch_s: if switch_s > 0.05 {
                Some((switch_s * 100.0).round() / 100.0)
            } else {
                None
            },
            preloaded,
            evicted,
            candidates: route.candidates.clone(),
            plan: route.plan.as_ref().map(RoutePlan::to_summary),
            router: resolve_router(&cfg.router),
            policy: policy_name,
        };

        if let Ok(val) = serde_json::to_value(&payload) {
            wf.routes.push(val.clone());
            if wf.routes.len() > 50 {
                let excess = wf.routes.len() - 50;
                wf.routes.drain(0..excess);
            }
            if let Some(ref deps) = self.deps {
                deps.bus.publish("route.decided", val);
            }
        }
        let verb = if preloaded {
            "preloaded during the previous step".to_string()
        } else if switch_s > 0.05 {
            format!("loaded in {switch_s:.1}s")
        } else {
            "already loaded".to_string()
        };
        self.log_wf(
            &wf.id,
            "route",
            "Router",
            &format!(
                "{step_label} \u{2192} {} ({}; {verb})",
                self.model_name(&route.model_id),
                route.reason
            ),
        );
    }

    async fn plan_workflow(&self, wf: &mut Workflow) -> Result<(), CoreError> {
        let deps = self
            .deps
            .as_ref()
            .ok_or_else(|| CoreError::Other("Missing deps".into()))?
            .clone();
        let planner = deps.agents.get("planner")?;
        let installed = self.installed_ids();
        let static_dec = route_static(&planner, &installed)?;
        let route = StepRoute {
            model_id: static_dec.model_id.clone(),
            reason: static_dec.reason,
            preferred: Some(static_dec.model_id.clone()),
            candidates: vec![RouteCandidate {
                model_id: static_dec.model_id.clone(),
                score: 1.0,
                est_s: None,
                switches: None,
                own: true,
            }],
            upcoming: Vec::new(),
            plan: None,
        };
        let model_id = static_dec.model_id;
        let (switch_s, evicted, preloaded) = self.make_resident(wf, &model_id, None).await?;
        self.publish_route(
            wf,
            "plan",
            "Plan the work",
            &planner,
            &route,
            switch_s,
            evicted,
            preloaded,
        );

        let project = match wf.project_id.as_deref() {
            Some(pid) => deps.store.project(pid)?,
            None => None,
        };
        let p_note = project_note(project.as_ref());
        let t_note = deps.tools.system_note();
        let folders = [p_note.as_str(), t_note.as_str()]
            .into_iter()
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n\n");
        let att_names: Vec<String> = wf.attachments.iter().map(|a| a.name.clone()).collect();
        let cfg = self.config();
        let provider = deps.models.provider();
        let (title, steps, stats) = make_plan(
            provider.as_ref(),
            &model_id,
            &wf.prompt,
            &planner,
            &self.plannable_agents(),
            &folders,
            cfg.max_plan_steps,
            &att_names,
            cfg.seed,
        )
        .await?;

        self.last_used
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(model_id.clone(), now_secs());
        *self.current_model.lock().unwrap_or_else(|e| e.into_inner()) = Some(model_id.clone());

        let ct = stats
            .get("completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let pt = stats
            .get("prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let tok_s = stats.get("tok_s").and_then(Value::as_f64).unwrap_or(0.0);
        let ptok_s = stats
            .get("prompt_tok_s")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        if ct > 0 && tok_s > 0.0 {
            let prefill_s = if pt > 0 && ptok_s > 0.0 {
                (pt as f64) / ptok_s
            } else {
                0.0
            };
            self.stats
                .observe_generation(&model_id, pt, ct, prefill_s, (ct as f64) / tok_s);
        }

        wf.title = title;
        wf.steps = steps;
        wf.plan_s = stats.get("plan_s").and_then(Value::as_f64);
        wf.estimate = self.estimate(wf);
        self.save_wf(wf)?;
        deps.bus.publish("run.planned", json!({ "run": wf }));

        let unique_agents: HashSet<&str> = wf.steps.iter().map(|s| s.agent.as_str()).collect();
        self.log_wf(
            &wf.id,
            "info",
            "Planner",
            &format!(
                "Planned {} step{} for {} agent(s) in {}s",
                wf.steps.len(),
                if wf.steps.len() != 1 { "s" } else { "" },
                unique_agents.len(),
                wf.plan_s.unwrap_or(0.0)
            ),
        );

        if let Some(router_id) = wf.estimate.get("router").and_then(Value::as_str) {
            if router_id != STATIC_ROUTER {
                if let (Some(p), Some(b)) = (wf.estimate.get("plan"), wf.estimate.get("baseline")) {
                    let p_sw = p.get("switches").and_then(Value::as_u64).unwrap_or(0);
                    let p_tot = p.get("total_s").and_then(Value::as_f64).unwrap_or(0.0);
                    let b_sw = b.get("switches").and_then(Value::as_u64).unwrap_or(0);
                    let b_tot = b.get("total_s").and_then(Value::as_f64).unwrap_or(0.0);
                    let mut chars = router_id.chars();
                    let label = match chars.next() {
                        Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                        None => "Cost".to_string(),
                    };
                    self.log_wf(
                        &wf.id,
                        "info",
                        "Router",
                        &format!(
                            "{label} plan: {p_sw} model switch{}, ~{p_tot:.0}s expected (static routing: {b_sw} switches, ~{b_tot:.0}s)",
                            if p_sw != 1 { "es" } else { "" }
                        ),
                    );
                }
            }
        }
        Ok(())
    }

    async fn wait_checkpoint(&self, wf: &mut Workflow, step_id: &str) -> Result<bool, CoreError> {
        let deps = self
            .deps
            .as_ref()
            .ok_or_else(|| CoreError::Other("Missing deps".into()))?
            .clone();
        let short = {
            let step = wf
                .steps
                .iter_mut()
                .find(|s| s.id == step_id)
                .ok_or_else(|| CoreError::NotFound("Step not found".into()))?;
            step.status = StepStatus::Awaiting;
            step.short.clone()
        };
        wf.status = RunStatus::Awaiting;
        if let Some(step) = wf.steps.iter().find(|s| s.id == step_id).cloned() {
            self.emit_step_status(wf, &step);
        }
        deps.bus.publish("run.status", json!({ "run": wf }));
        self.log_wf(
            &wf.id,
            "warn",
            "Checkpoint",
            &format!("Waiting for your approval before \u{201c}{short}\u{201d}"),
        );

        let (tx, rx) = oneshot::channel::<bool>();
        let key = format!("{}:{step_id}", wf.id);
        self.checkpoints
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), tx);

        let approved = rx.await.unwrap_or(false);
        self.checkpoints
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);

        if !approved {
            if let Some(step) = wf.steps.iter_mut().find(|s| s.id == step_id) {
                step.status = StepStatus::Skipped;
            }
            if let Some(step) = wf.steps.iter().find(|s| s.id == step_id).cloned() {
                self.emit_step_status(wf, &step);
            }
            self.log_wf(
                &wf.id,
                "warn",
                "You",
                &format!("Rejected \u{201c}{short}\u{201d}"),
            );
            return Ok(false);
        }

        if let Some(step) = wf.steps.iter_mut().find(|s| s.id == step_id) {
            step.status = StepStatus::Pending;
        }
        wf.status = RunStatus::Running;
        deps.bus.publish("run.status", json!({ "run": wf }));
        self.log_wf(
            &wf.id,
            "ok",
            "You",
            &format!("Approved \u{201c}{short}\u{201d}"),
        );
        Ok(true)
    }

    async fn run_step(
        &self,
        wf: &mut Workflow,
        step_id: &str,
        preapproved: Vec<String>,
    ) -> Result<(), CoreError> {
        let deps = self
            .deps
            .as_ref()
            .ok_or_else(|| CoreError::Other("Missing deps".into()))?
            .clone();

        let step_snapshot = wf
            .steps
            .iter()
            .find(|s| s.id == step_id)
            .cloned()
            .ok_or_else(|| CoreError::NotFound("Step not found".into()))?;
        let agent = self.agent_of(&step_snapshot)?;

        {
            let step = wf
                .steps
                .iter_mut()
                .find(|s| s.id == step_id)
                .expect("step exists");
            step.status = StepStatus::Loading;
            step.started_at = Some(now_secs());
        }

        let route = match self.route_step(wf, &step_snapshot, &agent) {
            Ok(r) => r,
            Err(e) => {
                if let Some(step) = wf.steps.iter_mut().find(|s| s.id == step_id) {
                    step.status = StepStatus::Failed;
                    step.error = Some(e.to_string());
                }
                if let Some(step) = wf.steps.iter().find(|s| s.id == step_id).cloned() {
                    self.emit_step_status(wf, &step);
                }
                return Err(CoreError::Provider(format!("{}: {e}", step_snapshot.short)));
            }
        };

        let model_id = route.model_id.clone();
        if let Some(step) = wf.steps.iter_mut().find(|s| s.id == step_id) {
            step.model_id = Some(model_id.clone());
        }
        if let Some(step) = wf.steps.iter().find(|s| s.id == step_id).cloned() {
            self.emit_step_status(wf, &step);
        }

        let (switch_s, evicted, preloaded) = match self
            .make_resident(wf, &model_id, Some(&route.upcoming))
            .await
        {
            Ok(res) => res,
            Err(e) => {
                if let Some(step) = wf.steps.iter_mut().find(|s| s.id == step_id) {
                    step.status = StepStatus::Failed;
                    step.error = Some(e.to_string());
                }
                if let Some(step) = wf.steps.iter().find(|s| s.id == step_id).cloned() {
                    self.emit_step_status(wf, &step);
                }
                return Err(CoreError::Provider(format!("{}: {e}", step_snapshot.short)));
            }
        };

        self.publish_route(
            wf,
            step_id,
            &step_snapshot.short,
            &agent,
            &route,
            switch_s,
            evicted,
            preloaded,
        );
        *self.current_model.lock().unwrap_or_else(|e| e.into_inner()) = Some(model_id.clone());

        if let Some(step) = wf.steps.iter_mut().find(|s| s.id == step_id) {
            step.status = StepStatus::Running;
        }
        if let Some(step) = wf.steps.iter().find(|s| s.id == step_id).cloned() {
            self.emit_step_status(wf, &step);
        }
        self.maybe_preload(wf, &model_id, &route.upcoming);

        let groups: HashSet<String> = agent.tools.iter().cloned().collect();
        let schemas = if groups.is_empty() {
            Vec::new()
        } else {
            deps.tools.schemas(Some(&groups))
        };
        let rec = deps.models.get_model(&model_id)?;
        let cfg = self.config();
        let max_tokens = cfg.step_max_tokens;
        let project = match wf.project_id.as_deref() {
            Some(pid) => deps.store.project(pid)?,
            None => None,
        };
        let p_note = project_note(project.as_ref());
        let tools_note_str = if schemas.is_empty() {
            None
        } else {
            Some(deps.tools.system_note())
        };

        let current_step = wf
            .steps
            .iter()
            .find(|s| s.id == step_id)
            .cloned()
            .expect("step exists");
        let mut messages = step_messages(
            &agent,
            &current_step,
            wf,
            tools_note_str.as_deref(),
            rec.ctx(),
            max_tokens,
            &p_note,
        );
        let has_schemas = !schemas.is_empty();
        let params = ChatParams {
            max_tokens,
            temperature: if has_schemas { 0.4 } else { 0.6 },
            top_p: 0.8,
            thinking: Some(false),
            stop: None,
            tools: if has_schemas { Some(schemas) } else { None },
            json_schema: None,
            seed: cfg.seed,
            extra: Value::Object(Map::new()),
        };

        struct StepRunBuffers {
            pending: String,
            last_flush: Instant,
            output_acc: String,
            tool_calls: Vec<ToolCallEntry>,
        }

        let step_buf = Arc::new(Mutex::new(StepRunBuffers {
            pending: String::new(),
            last_flush: Instant::now(),
            output_acc: String::new(),
            tool_calls: Vec::new(),
        }));

        let bus = deps.bus.clone();
        let run_id_for_cb = wf.id.clone();
        let step_id_for_cb = step_id.to_string();
        let agent_name = agent.name.clone();

        let loop_ctx = AgentLoopContext {
            context: json!({
                "run_id": wf.id,
                "step_id": step_id,
                "conversation_id": wf.conversation_id,
                "message_id": wf.message_id,
                "preapproved": preapproved,
            }),
            max_tool_calls: None,
            assistant: false,
        };

        let provider = deps.models.provider();
        let tool_exec = if has_schemas {
            Some(deps.tools.as_executor())
        } else {
            None
        };

        let loop_res = {
            let buf_text = Arc::clone(&step_buf);
            let bus_text = bus.clone();
            let rid_text = run_id_for_cb.clone();
            let sid_text = step_id_for_cb.clone();
            let on_text = move |text: &str, _thought: &str| {
                let delta_to_send = {
                    let mut b = buf_text.lock().unwrap_or_else(|e| e.into_inner());
                    b.output_acc.push_str(text);
                    b.pending.push_str(text);
                    if b.last_flush.elapsed() >= FLUSH_EVERY {
                        b.last_flush = Instant::now();
                        if b.pending.is_empty() {
                            None
                        } else {
                            Some(std::mem::take(&mut b.pending))
                        }
                    } else {
                        None
                    }
                };
                if let Some(content) = delta_to_send {
                    bus_text.publish(
                        "step.delta",
                        json!({
                            "run_id": rid_text,
                            "step_id": sid_text,
                            "content": content,
                        }),
                    );
                }
            };

            let buf_tool = Arc::clone(&step_buf);
            let bus_tool = bus.clone();
            let rid_tool = run_id_for_cb.clone();
            let sid_tool = step_id_for_cb.clone();
            let aname_tool = agent_name.clone();
            let on_tool = move |entry: &ToolCallEntry| {
                let (delta_to_send, is_update) = {
                    let mut b = buf_tool.lock().unwrap_or_else(|e| e.into_inner());
                    let delta = if b.pending.is_empty() {
                        None
                    } else {
                        b.last_flush = Instant::now();
                        Some(std::mem::take(&mut b.pending))
                    };
                    let updated = if let Some(existing) =
                        b.tool_calls.iter_mut().find(|t| t.id == entry.id)
                    {
                        *existing = entry.clone();
                        true
                    } else {
                        b.tool_calls.push(entry.clone());
                        false
                    };
                    (delta, updated)
                };
                if let Some(content) = delta_to_send {
                    bus_tool.publish(
                        "step.delta",
                        json!({
                            "run_id": rid_tool,
                            "step_id": sid_tool,
                            "content": content,
                        }),
                    );
                }
                if is_update {
                    let level = if entry.status == "ok" { "tool" } else { "warn" };
                    let err_suffix = entry
                        .error
                        .as_deref()
                        .map(|e| format!(": {e}"))
                        .unwrap_or_default();
                    bus_tool.publish(
                        "run.log",
                        json!({
                            "run_id": rid_tool,
                            "time": chrono::Local::now().format("%H:%M:%S").to_string(),
                            "level": level,
                            "source": aname_tool,
                            "msg": format!("{} \u{2192} {}{}", entry.title, entry.status, err_suffix),
                        }),
                    );
                }
                bus_tool.publish(
                    "step.tool",
                    json!({
                        "run_id": rid_tool,
                        "step_id": sid_tool,
                        "call": entry,
                    }),
                );
            };

            run_agent_loop(
                provider.as_ref(),
                &model_id,
                &mut messages,
                &params,
                tool_exec,
                &loop_ctx,
                on_text,
                on_tool,
                cfg.step_tool_rounds,
            )
            .await
        };

        {
            let remaining = {
                let mut b = step_buf.lock().unwrap_or_else(|e| e.into_inner());
                std::mem::take(&mut b.pending)
            };
            if !remaining.is_empty() {
                bus.publish(
                    "step.delta",
                    json!({
                        "run_id": wf.id,
                        "step_id": step_id,
                        "content": remaining,
                    }),
                );
            }
        }

        let mut result = match loop_res {
            Ok(r) => r,
            Err(e) => {
                let (output_acc, tool_calls) = {
                    let mut b = step_buf.lock().unwrap_or_else(|e| e.into_inner());
                    (
                        std::mem::take(&mut b.output_acc),
                        std::mem::take(&mut b.tool_calls),
                    )
                };
                if let Some(step) = wf.steps.iter_mut().find(|s| s.id == step_id) {
                    step.output = output_acc;
                    step.tool_calls = tool_calls;
                    step.status = StepStatus::Failed;
                    step.error = Some(e.to_string());
                    step.finished_at = Some(now_secs());
                }
                if let Some(step) = wf.steps.iter().find(|s| s.id == step_id).cloned() {
                    self.emit_step_status(wf, &step);
                }
                return Err(CoreError::Provider(format!("{}: {e}", step_snapshot.short)));
            }
        };

        let mut step_tool_calls = {
            let mut b = step_buf.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut b.tool_calls)
        };

        // Deliverable check & follow-up
        let mut missing = Vec::new();
        let has_writer_group = groups
            .iter()
            .any(|g| matches!(g.as_str(), "fs.write" | "python" | "image"));
        if has_writer_group {
            missing = self.missing_deliverables(&step_snapshot.instructions);
            let is_sink = sink_steps(wf).iter().any(|s| s.id == step_id);
            if is_sink {
                for f in self.missing_deliverables(&wf.prompt) {
                    if !missing.contains(&f) {
                        missing.push(f);
                    }
                }
            }
        }

        let mut step_warning: Option<String> = None;
        if !missing.is_empty() {
            self.log_wf(
                &wf.id,
                "warn",
                &agent.name,
                &format!(
                    "{} wasn't created; asking {} to create it",
                    missing.join(", "),
                    agent.name
                ),
            );
            messages.push(ChatMessage::assistant(result.content.clone(), None));
            messages.push(ChatMessage::user(format!(
                "Your step asked for {}, which doesn't exist yet. Create it now (write_file for text, \
                 run_python for charts or data files, generate_image for pictures) using the real results above, then confirm in one line.",
                missing.join(", ")
            )));

            let mut follow_on_tool = |entry: &ToolCallEntry| {
                if let Some(existing) = step_tool_calls.iter_mut().find(|t| t.id == entry.id) {
                    *existing = entry.clone();
                    let level = if entry.status == "ok" { "tool" } else { "warn" };
                    let err_suffix = entry
                        .error
                        .as_deref()
                        .map(|e| format!(": {e}"))
                        .unwrap_or_default();
                    bus.publish(
                        "run.log",
                        json!({
                            "run_id": run_id_for_cb,
                            "time": chrono::Local::now().format("%H:%M:%S").to_string(),
                            "level": level,
                            "source": agent_name,
                            "msg": format!("{} \u{2192} {}{}", entry.title, entry.status, err_suffix),
                        }),
                    );
                } else {
                    step_tool_calls.push(entry.clone());
                }
                bus.publish(
                    "step.tool",
                    json!({
                        "run_id": run_id_for_cb,
                        "step_id": step_id_for_cb,
                        "call": entry,
                    }),
                );
            };
            match run_agent_loop(
                provider.as_ref(),
                &model_id,
                &mut messages,
                &params,
                Some(deps.tools.as_executor()),
                &loop_ctx,
                |_, _| {},
                &mut follow_on_tool,
                3,
            )
            .await
            {
                Ok(extra) => {
                    result.tool_calls.extend(extra.tool_calls);
                    if let (Some(base_obj), Some(ext_obj)) =
                        (result.stats.as_object_mut(), extra.stats.as_object())
                    {
                        for k in ["prompt_tokens", "completion_tokens"] {
                            let sum = base_obj.get(k).and_then(Value::as_u64).unwrap_or(0)
                                + ext_obj.get(k).and_then(Value::as_u64).unwrap_or(0);
                            base_obj.insert(k.to_string(), Value::from(sum));
                        }
                        for k in ["gen_s", "prefill_s"] {
                            let sum = base_obj.get(k).and_then(Value::as_f64).unwrap_or(0.0)
                                + ext_obj.get(k).and_then(Value::as_f64).unwrap_or(0.0);
                            base_obj.insert(k.to_string(), Value::from(sum));
                        }
                    }
                }
                Err(e) => {
                    self.log_wf(
                        &wf.id,
                        "warn",
                        &agent.name,
                        &format!("Follow-up failed: {e}"),
                    );
                }
            }

            let combined = format!("{}\n{}", step_snapshot.instructions, wf.prompt);
            let combined_missing = self.missing_deliverables(&combined);
            let mut still: Vec<String> = missing
                .into_iter()
                .filter(|f| combined_missing.contains(f))
                .collect();

            if groups.contains("fs.write") && result.content.chars().count() >= 40 {
                let text_files: Vec<String> = still
                    .iter()
                    .filter(|f| {
                        let low = f.to_lowercase();
                        low.ends_with(".md") || low.ends_with(".txt")
                    })
                    .cloned()
                    .collect();
                for name in text_files {
                    self.log_wf(
                        &wf.id,
                        "info",
                        &agent.name,
                        &format!("Saving {}'s answer as {name}", agent.name),
                    );
                    let entry = self
                        .save_answer(
                            &name,
                            &result.content,
                            &loop_ctx.context,
                            &mut follow_on_tool,
                        )
                        .await;
                    let ok = entry.status == "ok";
                    result.tool_calls.push(entry);
                    if ok {
                        still.retain(|s| s != &name);
                    }
                }
            }

            if !still.is_empty() {
                self.log_wf(
                    &wf.id,
                    "warn",
                    &agent.name,
                    &format!("Still missing after follow-up: {}", still.join(", ")),
                );
                let verb = if still.len() == 1 { "was" } else { "were" };
                step_warning = Some(format!("{} {verb} not created.", still.join(", ")));
            }
        }

        self.last_used
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(model_id.clone(), now_secs());

        let pt = result
            .stats
            .get("prompt_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let ct = result
            .stats
            .get("completion_tokens")
            .and_then(Value::as_u64)
            .unwrap_or(0);
        let prefill_s = result
            .stats
            .get("prefill_s")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let gen_s = result
            .stats
            .get("gen_s")
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        self.stats
            .observe_generation(&model_id, pt, ct, prefill_s, gen_s);
        self.stats.observe_step(&agent.id, pt, ct);

        if agent.role == AgentRole::Reviewer {
            let checks: Vec<&ToolCallEntry> = result
                .tool_calls
                .iter()
                .filter(|c| c.name == "run_python")
                .collect();
            if checks.is_empty() || !checks.iter().any(|c| c.status == "ok") {
                let msg = if checks.is_empty() {
                    "The reviewer didn't run any checks, so the results above are unverified."
                } else {
                    "The reviewer couldn't run a successful check, so the results above are unverified."
                };
                step_warning = Some(msg.to_string());
                self.log_wf(&wf.id, "warn", &agent.name, msg);
            }
        }

        let mut files = Vec::new();
        let mut files_abs = Vec::new();
        for call in &result.tool_calls {
            if call.status == "ok" {
                if let (Some(cf), Some(cfa)) = (&call.files, &call.files_abs) {
                    for (f, fa) in cf.iter().zip(cfa.iter()) {
                        if !files_abs.contains(fa) {
                            files.push(f.clone());
                            files_abs.push(fa.clone());
                        }
                    }
                }
            }
        }

        let finished_at = now_secs();
        let started_at;
        let step_tokens = pt + ct;
        {
            let step = wf
                .steps
                .iter_mut()
                .find(|s| s.id == step_id)
                .expect("step exists");
            step.output = if result.content.is_empty() {
                "(no output)".to_string()
            } else {
                result.content
            };
            step.tool_calls = result.tool_calls;
            step.files = files;
            step.files_abs = files_abs;
            step.warning = step_warning;
            step.tokens = step_tokens;
            step.status = StepStatus::Done;
            step.finished_at = Some(finished_at);
            started_at = step.started_at.unwrap_or(finished_at);
        }
        if let Some(step) = wf.steps.iter().find(|s| s.id == step_id).cloned() {
            self.emit_step_status(wf, &step);
        }
        let took = (finished_at - started_at).max(0.0);
        let tc_len = wf
            .steps
            .iter()
            .find(|s| s.id == step_id)
            .map(|s| s.tool_calls.len())
            .unwrap_or(0);
        self.log_wf(
            &wf.id,
            "ok",
            &agent.name,
            &format!(
                "{} done in {took:.0}s ({tc_len} tool calls, {step_tokens} tokens)",
                step_snapshot.short
            ),
        );
        Ok(())
    }

    async fn save_answer<F>(
        &self,
        name: &str,
        content: &str,
        context: &Value,
        on_tool: &mut F,
    ) -> ToolCallEntry
    where
        F: FnMut(&ToolCallEntry),
    {
        let args = json!({
            "path": name,
            "content": format!("{}\n", content.trim()),
        });
        let title = describe_call("write_file", &args);
        let hex = Uuid::new_v4().simple().to_string();
        let mut entry = ToolCallEntry {
            id: format!("save-{}", &hex[..8]),
            name: "write_file".to_string(),
            title,
            args: args.clone(),
            status: "running".to_string(),
            error: None,
            preview: None,
            duration_ms: None,
            files: None,
            files_abs: None,
            snapshot: None,
            approval: None,
        };
        on_tool(&entry);

        if let Some(ref deps) = self.deps {
            match deps
                .tools
                .execute("write_file", args, Some(context.clone()), false)
                .await
            {
                Ok(res) => {
                    entry.status = res.status;
                    entry.error = res.error;
                    entry.duration_ms = Some(res.duration_ms);
                    entry.preview = Some(res.preview);
                    entry.files = Some(res.files);
                    entry.files_abs = Some(res.files_abs);
                    entry.snapshot = res.snapshot;
                    entry.approval = res.approval;
                }
                Err(e) => {
                    entry.status = "error".to_string();
                    entry.error = Some(e.to_string());
                }
            }
        }
        on_tool(&entry);
        entry
    }

    pub fn missing_deliverables(&self, text: &str) -> Vec<String> {
        static CREATE_GATE: OnceLock<Regex> = OnceLock::new();
        static FILE_RE: OnceLock<Regex> = OnceLock::new();
        let gate = CREATE_GATE.get_or_init(|| {
            Regex::new(r"(?i)\b(save|saved|write|create|generate|produce|export|output)\b")
                .expect("valid create gate regex")
        });
        if !gate.is_match(text) {
            return Vec::new();
        }
        let file_re = FILE_RE.get_or_init(|| {
            Regex::new(
                r"(?i)\b[\w\-]+\.(?:md|txt|csv|tsv|json|png|jpg|jpeg|svg|html|xlsx|pdf|py)\b",
            )
            .expect("valid file regex")
        });

        const CREATE_WORDS: [&str; 10] = [
            "save", "write", "creat", "generat", "produc", "export", "output", " as ", " to ",
            " into ",
        ];
        const READ_WORDS: [&str; 9] = [
            "read", "load", "open", "inspect", "analy", "using", "from ", " in ", "use ",
        ];

        let mut seen = HashSet::new();
        let mut missing = Vec::new();
        for m in file_re.find_iter(text) {
            let name = m.as_str().to_string();
            if !seen.insert(name.clone()) {
                continue;
            }
            let pos = m.start();
            let prefix = &text[..pos];
            let start_byte = prefix
                .char_indices()
                .rev()
                .nth(49)
                .map(|(b, _)| b)
                .unwrap_or(0);
            let before = prefix[start_byte..].to_lowercase();
            let create_at = CREATE_WORDS
                .iter()
                .filter_map(|w| before.rfind(w))
                .max()
                .map(|v| v as isize)
                .unwrap_or(-1);
            let read_at = READ_WORDS
                .iter()
                .filter_map(|w| before.rfind(w))
                .max()
                .map(|v| v as isize)
                .unwrap_or(-1);
            if create_at <= read_at {
                continue;
            }
            let exists = self
                .deps
                .as_ref()
                .is_some_and(|d| d.tools.path_exists(&name));
            if !exists {
                missing.push(name);
            }
        }
        missing
    }

    fn finish_wf(&self, wf: &mut Workflow) -> Result<(), CoreError> {
        let deps = self
            .deps
            .as_ref()
            .ok_or_else(|| CoreError::Other("Missing deps".into()))?;
        let mut sinks: Vec<WorkflowStep> = sink_steps(wf)
            .into_iter()
            .filter(|s| s.status == StepStatus::Done)
            .cloned()
            .collect();
        if sinks.is_empty() {
            if let Some(last_done) = wf
                .steps
                .iter()
                .rev()
                .find(|s| s.status == StepStatus::Done)
                .cloned()
            {
                sinks.push(last_done);
            }
        }
        if sinks.len() == 1 {
            wf.final_output = sinks[0].output.clone();
        } else {
            wf.final_output = sinks
                .iter()
                .map(|s| format!("### {}\n\n{}", s.title, s.output))
                .collect::<Vec<_>>()
                .join("\n\n");
        }
        let mut warnings = Vec::new();
        let mut seen_w = HashSet::new();
        for s in &wf.steps {
            if let Some(ref w) = s.warning {
                if seen_w.insert(w.clone()) {
                    warnings.push(w.clone());
                }
            }
        }
        if !warnings.is_empty() {
            wf.final_output
                .push_str(&format!("\n\n> **Note:** {}", warnings.join(" ")));
        }

        let finished_at = now_secs();
        wf.status = RunStatus::Done;
        wf.finished_at = Some(finished_at);

        let mut files: Vec<String> = wf
            .steps
            .iter()
            .flat_map(|s| s.files.iter().cloned())
            .collect::<HashSet<_>>()
            .into_iter()
            .collect();
        files.sort();
        let total_tokens: u64 = wf.steps.iter().map(|s| s.tokens).sum();
        let total_s = ((finished_at - wf.created_at) * 10.0).round() / 10.0;
        let stats = json!({
            "steps": wf.steps.len(),
            "tokens": total_tokens,
            "files": files,
            "total_s": total_s,
        });

        deps.store.update_message(
            &wf.message_id,
            MessagePatch::default()
                .content(&wf.final_output)
                .status("complete")
                .stats(Some(stats)),
        )?;
        self.log_wf(
            &wf.id,
            "ok",
            "Orchestrator",
            &format!(
                "Run complete: {} steps, {} tokens, {}s",
                wf.steps.len(),
                total_tokens,
                total_s
            ),
        );
        Ok(())
    }

    async fn run_body(&self, wf: &mut Workflow) -> RunOutcome {
        let Some(ref deps) = self.deps else {
            return RunOutcome::Failed("Orchestrator not initialized".to_string());
        };

        if wf.steps.is_empty() {
            wf.status = RunStatus::Planning;
            deps.bus.publish("run.status", json!({ "run": wf }));
            if let Err(e) = self.plan_workflow(wf).await {
                return RunOutcome::Failed(e.to_string());
            }
        } else if wf.estimate.is_null() || wf.estimate.as_object().is_some_and(|m| m.is_empty()) {
            wf.estimate = self.estimate(wf);
        }

        wf.status = RunStatus::Running;
        let _ = self.save_wf(wf);
        deps.bus.publish("run.status", json!({ "run": wf }));

        while let Some(step) = self.next_step(wf) {
            let mut approved = false;
            if step.checkpoint && wf.approvals {
                match self.wait_checkpoint(wf, &step.id).await {
                    Ok(true) => approved = true,
                    Ok(false) => return RunOutcome::Rejected,
                    Err(e) => return RunOutcome::Failed(e.to_string()),
                }
            }
            let preapproved = if approved {
                vec!["fs.write".to_string()]
            } else {
                Vec::new()
            };
            if let Err(e) = self.run_step(wf, &step.id, preapproved).await {
                return RunOutcome::Failed(e.to_string());
            }
        }

        if blocked(wf) {
            return RunOutcome::Failed(
                "Some steps couldn't run because a step they depend on didn't finish".to_string(),
            );
        }

        match self.finish_wf(wf) {
            Ok(()) => RunOutcome::Finished,
            Err(e) => RunOutcome::Failed(e.to_string()),
        }
    }

    async fn execute(&self, mut wf: Workflow, mut cancel_rx: watch::Receiver<bool>) {
        let Some(deps) = self.deps.clone() else {
            return;
        };
        if let Some(ref pid) = wf.project_id {
            if let Ok(Some(proj)) = deps.store.project(pid) {
                deps.tools.set_focus(proj.folder.as_deref());
            }
        }

        let outcome = tokio::select! {
            biased;
            _ = async {
                while !*cancel_rx.borrow() {
                    if cancel_rx.changed().await.is_err() {
                        break;
                    }
                }
            } => RunOutcome::Cancelled,
            res = self.run_body(&mut wf) => res,
        };

        match outcome {
            RunOutcome::Finished => {}
            RunOutcome::Cancelled => {
                for s in &mut wf.steps {
                    if matches!(
                        s.status,
                        StepStatus::Loading | StepStatus::Running | StepStatus::Awaiting
                    ) {
                        s.status = StepStatus::Cancelled;
                    }
                }
                wf.status = RunStatus::Stopped;
                if let Err(e) = deps
                    .store
                    .update_message(&wf.message_id, MessagePatch::default().status("cancelled"))
                {
                    warn!("Failed to update cancelled message: {e}");
                }
                self.log_wf(
                    &wf.id,
                    "warn",
                    "Orchestrator",
                    "Run stopped by you; finished steps are kept",
                );
            }
            RunOutcome::Rejected => {
                wf.status = RunStatus::Stopped;
                if let Err(e) = deps.store.update_message(
                    &wf.message_id,
                    MessagePatch::default()
                        .status("cancelled")
                        .content("Stopped at an approval checkpoint."),
                ) {
                    warn!("Failed to update rejected message: {e}");
                }
            }
            RunOutcome::Failed(err) => {
                wf.status = RunStatus::Failed;
                wf.error = Some(err.clone());
                if let Err(e) = deps.store.update_message(
                    &wf.message_id,
                    MessagePatch::default()
                        .status("error")
                        .error(Some(err.clone())),
                ) {
                    warn!("Failed to update failed message: {e}");
                }
                self.log_wf(
                    &wf.id,
                    "error",
                    "Orchestrator",
                    &format!("Run failed: {err}"),
                );
            }
        }

        self.cancel_preload().await;
        {
            let prefix = format!("{}:", wf.id);
            let mut cp = self.checkpoints.lock().unwrap_or_else(|e| e.into_inner());
            cp.retain(|k, _| !k.starts_with(&prefix));
        }

        if wf.finished_at.is_none() {
            wf.finished_at = Some(now_secs());
        }
        *self.active_run.lock().unwrap_or_else(|e| e.into_inner()) = None;
        deps.tools.set_focus(None);
        if let Err(e) = self.save_wf(&wf) {
            error!("Failed to persist final workflow {}: {e}", wf.id);
        }
        deps.bus.publish("run.done", json!({ "run": wf }));
    }
}
