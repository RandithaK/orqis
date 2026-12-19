use std::collections::{HashMap, HashSet};
use std::time::{SystemTime, UNIX_EPOCH};

use chrono::{DateTime, Local, TimeZone};
use gpui::{App, Context};
use orqis_protocol::{
    AgentSpec, AttachmentInput, CheckpointBody, ConversationDetailResponse, ModelView,
    RouteDecidedPayload, RunCreateBody, RunStartResponse, RunStatus, StepStatus, StopRunResponse,
    ToolCallEntry, Workflow, WorkflowStep,
};
use serde_json::Value;

use super::run::{
    ArtifactKind, EvictionInfo, LiveRun, LiveStep, LogLevel, RouteEstimateView, RoutingCandidate,
    RoutingDecision, RunArtifact, RunStore, RunThreadMessage, StepIcon, WorkspaceMode,
};
use super::AppStores;

pub fn to_step(s: &WorkflowStep, agents: &[AgentSpec], models: &[ModelView]) -> LiveStep {
    let agent_model = agents
        .iter()
        .find(|a| a.id == s.agent)
        .map(|a| a.model.clone());
    let chosen_model_id = s
        .model_id
        .clone()
        .or(agent_model)
        .unwrap_or_else(|| "coding".to_string());
    let token_budget = models
        .iter()
        .find(|m| m.id == chosen_model_id)
        .map(|m| m.ctx)
        .unwrap_or(8192);
    let duration_sec = match (s.started_at, s.finished_at) {
        (Some(start), Some(end)) => Some((end - start).round().max(1.0) as u64),
        _ => None,
    };

    LiveStep {
        id: s.id.clone(),
        title: s.title.clone(),
        short: s.short.clone(),
        agent_id: s.agent.clone(),
        model_id: chosen_model_id,
        icon: StepIcon::for_agent(&s.agent),
        depends_on: s.depends_on.clone(),
        status: s.status,
        progress: if s.status == StepStatus::Done {
            100.0
        } else {
            0.0
        },
        duration_sec,
        tokens: s.tokens,
        token_budget,
        approval: s.checkpoint,
        output: s.output.clone(),
        reasoning: s.reasoning.clone(),
        tool_calls: s.tool_calls.clone(),
        files: s.files.clone(),
        files_abs: s.files_abs.clone(),
        error: s.error.clone(),
        warning: s.warning.clone(),
        started_at: s.started_at,
        finished_at: s.finished_at,
    }
}

pub fn artifacts_of(steps: &[LiveStep]) -> Vec<RunArtifact> {
    let mut out = Vec::new();
    let mut seen = HashSet::new();
    for st in steps {
        for (idx, path) in st.files_abs.iter().enumerate() {
            if !seen.insert(path.clone()) {
                continue;
            }
            let name = st
                .files
                .get(idx)
                .cloned()
                .or_else(|| {
                    path.rsplit(['/', '\\'])
                        .next()
                        .filter(|s| !s.is_empty())
                        .map(str::to_string)
                })
                .unwrap_or_else(|| path.clone());
            out.push(RunArtifact {
                id: path.clone(),
                kind: ArtifactKind::from_filename(&name),
                name,
                size: String::new(),
                path: Some(path.clone()),
            });
        }
    }
    out
}

pub fn to_run(w: &Workflow, agents: &[AgentSpec], models: &[ModelView]) -> LiveRun {
    let steps: Vec<LiveStep> = w.steps.iter().map(|s| to_step(s, agents, models)).collect();
    let artifacts = artifacts_of(&steps);
    let end_ts = w.finished_at.unwrap_or_else(now_secs);
    let elapsed = (end_ts - w.created_at).max(0.0);
    let estimate = serde_json::from_value::<RouteEstimateView>(w.estimate.clone()).ok();

    LiveRun {
        id: w.id.clone(),
        title: w.title.clone(),
        prompt: w.prompt.clone(),
        steps,
        status: w.status,
        elapsed,
        artifacts,
        started_at: format_short_time(w.created_at),
        conversation_id: w.conversation_id.clone(),
        message_id: w.message_id.clone(),
        error: w.error.clone(),
        final_output: w.final_output.clone(),
        created_ts: w.created_at,
        finished_ts: w.finished_at,
        plan_sec: w.plan_s,
        estimate,
    }
}

pub fn to_decision(payload: &RouteDecidedPayload) -> RoutingDecision {
    RoutingDecision {
        id: payload.id.clone(),
        run_id: Some(payload.run_id.clone()),
        time: payload.time.clone(),
        step: payload.step.clone(),
        agent: payload.agent.clone(),
        model_id: payload.model_id.clone(),
        reason: payload.reason.clone(),
        candidates: payload
            .candidates
            .iter()
            .map(|c| RoutingCandidate {
                model_id: c.model_id.clone(),
                score: c.score,
                est_sec: c.est_s,
                switches: c.switches,
                own: c.own,
            })
            .collect(),
        preferred: payload.preferred.clone(),
        preloaded: payload.preloaded,
        router: Some(payload.router.clone()),
        switch_sec: payload.switch_s,
        evicted: payload
            .evicted
            .iter()
            .map(|e| EvictionInfo {
                model_id: e.model_id.clone(),
                why: e.why.clone(),
            })
            .collect(),
    }
}

fn final_message_id(run_id: &str) -> String {
    format!("final-{run_id}")
}

fn sync_final(store: &mut RunStore, run: &LiveRun) {
    let fid = final_message_id(&run.id);
    let text = match run.status {
        RunStatus::Done => Some(if run.final_output.is_empty() {
            "(The run finished without a written answer.)".to_string()
        } else {
            run.final_output.clone()
        }),
        RunStatus::Failed => Some(format!(
            "**The run failed.** {}\n\nUse **Retry** to continue from the step that failed.",
            run.error.as_deref().unwrap_or("")
        )),
        RunStatus::Stopped => {
            Some("Stopped. Finished steps are kept; use **Retry** to continue.".to_string())
        }
        _ => None,
    };

    store.messages.retain(|m| m.id != fid);
    if let Some(content) = text {
        let time = run
            .finished_ts
            .map(format_short_time)
            .unwrap_or_else(now_short_time);
        store.messages.push(RunThreadMessage {
            id: fid,
            role: "assistant".to_string(),
            content,
            time,
            run_id: None,
            attachments: Vec::new(),
        });
    }
}

/// Pure reducer operating directly on [`RunStore`]; used by both live EventBus and unit tests.
pub fn reduce_run_event(
    store: &mut RunStore,
    event_type: &str,
    data: &Value,
    agents: &[AgentSpec],
    models: &[ModelView],
    cx: &mut Context<RunStore>,
) {
    let run_id_from_data = data
        .get("run_id")
        .and_then(|v| v.as_str())
        .map(str::to_string)
        .or_else(|| {
            data.get("run")
                .and_then(|r| r.get("id"))
                .and_then(|v| v.as_str())
                .map(str::to_string)
        });

    match event_type {
        "run.created" => {
            let Some(wf) = data
                .get("run")
                .and_then(|v| serde_json::from_value::<Workflow>(v.clone()).ok())
            else {
                return;
            };
            let run = to_run(&wf, agents, models);
            let run_id = run.id.clone();
            let already_has_msg = store
                .messages
                .iter()
                .any(|m| m.run_id.as_deref() == Some(run_id.as_str()));

            if already_has_msg {
                store.runs.insert(run_id, run);
                cx.notify();
                return;
            }

            let time = now_short_time();
            let user_msg_id = data
                .get("user_message_id")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| format!("user-{run_id}"));
            let prompt = run.prompt.clone();
            let msg_id = run.message_id.clone();
            store.runs.insert(run_id.clone(), run);
            store.active_run_id = Some(run_id.clone());
            store.messages.push(RunThreadMessage {
                id: user_msg_id,
                role: "user".to_string(),
                content: prompt,
                time: time.clone(),
                run_id: None,
                attachments: Vec::new(),
            });
            store.messages.push(RunThreadMessage {
                id: msg_id,
                role: "assistant".to_string(),
                content: "Planning how to split this up between the agents…".to_string(),
                time,
                run_id: Some(run_id),
                attachments: Vec::new(),
            });
            cx.notify();
        }
        "run.planned" | "run.status" | "run.done" => {
            let Some(wf) = data
                .get("run")
                .and_then(|v| serde_json::from_value::<Workflow>(v.clone()).ok())
            else {
                return;
            };
            let run = to_run(&wf, agents, models);
            let run_id = run.id.clone();
            if event_type == "run.planned" {
                let step_count = run.steps.len();
                let agent_count = run
                    .steps
                    .iter()
                    .map(|s| s.agent_id.as_str())
                    .collect::<HashSet<_>>()
                    .len();
                let step_word = if step_count == 1 { "step" } else { "steps" };
                let agent_word = if agent_count == 1 { "agent" } else { "agents" };
                let summary = format!(
                    "I'll do this in {step_count} {step_word} with {agent_count} {agent_word}."
                );
                for m in &mut store.messages {
                    if m.run_id.as_deref() == Some(run_id.as_str()) {
                        m.content = summary.clone();
                    }
                }
            }
            store.runs.insert(run_id, run.clone());
            sync_final(store, &run);
            cx.notify();
        }
        "step.status" => {
            let Some(run_id) = run_id_from_data else {
                return;
            };
            let Some(wire_step) = data
                .get("step")
                .and_then(|v| serde_json::from_value::<WorkflowStep>(v.clone()).ok())
            else {
                return;
            };
            let step = to_step(&wire_step, agents, models);
            if let Some(run) = store.runs.get_mut(&run_id) {
                if let Some(slot) = run.steps.iter_mut().find(|s| s.id == step.id) {
                    *slot = step;
                }
                run.artifacts = artifacts_of(&run.steps);
                cx.notify();
            }
        }
        "step.delta" => {
            let Some(run_id) = run_id_from_data else {
                return;
            };
            let step_id = data.get("step_id").and_then(|v| v.as_str()).unwrap_or("");
            let content = data.get("content").and_then(|v| v.as_str()).unwrap_or("");
            let reasoning = data.get("reasoning").and_then(|v| v.as_str()).unwrap_or("");
            if let Some(run) = store.runs.get_mut(&run_id) {
                if let Some(step) = run.steps.iter_mut().find(|s| s.id == step_id) {
                    step.output.push_str(content);
                    step.reasoning.push_str(reasoning);
                    cx.notify();
                }
            }
        }
        "step.tool" => {
            let Some(run_id) = run_id_from_data else {
                return;
            };
            let step_id = data.get("step_id").and_then(|v| v.as_str()).unwrap_or("");
            let Some(call) = data
                .get("call")
                .and_then(|v| serde_json::from_value::<ToolCallEntry>(v.clone()).ok())
            else {
                return;
            };
            if let Some(run) = store.runs.get_mut(&run_id) {
                if let Some(step) = run.steps.iter_mut().find(|s| s.id == step_id) {
                    if let Some(slot) = step.tool_calls.iter_mut().find(|c| c.id == call.id) {
                        *slot = call;
                    } else {
                        step.tool_calls.push(call);
                    }
                    cx.notify();
                }
            }
        }
        "route.decided" => {
            if let Ok(payload) = serde_json::from_value::<RouteDecidedPayload>(data.clone()) {
                store.push_decision(to_decision(&payload));
                cx.notify();
            }
        }
        "run.log" => {
            let time = data
                .get("time")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let level =
                LogLevel::from_wire(data.get("level").and_then(|v| v.as_str()).unwrap_or("info"));
            let source = data
                .get("source")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let msg = data
                .get("msg")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            store.push_log(time, level, source, msg);
            cx.notify();
        }
        _ => {}
    }
}

pub fn on_run_event(event_type: &str, data: &Value, stores: &AppStores, cx: &mut App) {
    let agents = stores.agents.read(cx).agents.clone();
    let models = stores.models.read(cx).models.clone();
    stores.run.update(cx, |run_store, cx| {
        reduce_run_event(run_store, event_type, data, &agents, &models, cx);
    });
}

pub fn reset_for_live(stores: &AppStores, cx: &mut App) {
    stores.run.update(cx, |run_store, cx| {
        run_store.reset_for_live(cx);
    });
}

pub fn start_run(
    prompt: String,
    attachments: Vec<AttachmentInput>,
    approvals: Option<bool>,
    stores: &AppStores,
    cx: &mut App,
) {
    let project_id = stores.projects.read(cx).active_id.clone();
    let body = RunCreateBody {
        prompt,
        conversation_id: None,
        approvals,
        attachments,
        project_id,
    };
    let stores_clone = stores.clone();
    cx.spawn(async move |cx| {
        match stores_clone
            .client
            .post::<RunStartResponse, _>("/api/runs", &body)
            .await
        {
            Ok(resp) => {
                let payload = serde_json::json!({
                    "run": resp.run,
                    "user_message_id": resp.user_message_id,
                });
                cx.update(|cx| {
                    on_run_event("run.created", &payload, &stores_clone, cx);
                });
            }
            Err(e) => {
                let msg = e.to_string();
                stores_clone.app.update(cx, |app, cx| {
                    app.toast_error(msg, cx);
                });
            }
        }
    })
    .detach();
}

pub fn stop_run(run_id: String, stores: &AppStores, cx: &mut App) {
    let stores_clone = stores.clone();
    cx.spawn(async move |cx| {
        if let Err(e) = stores_clone
            .client
            .post_empty::<StopRunResponse>(&format!("/api/runs/{run_id}/stop"))
            .await
        {
            let msg = e.to_string();
            stores_clone.app.update(cx, |app, cx| {
                app.toast_error(msg, cx);
            });
        }
    })
    .detach();
}

pub fn retry_run(run_id: String, stores: &AppStores, cx: &mut App) {
    let stores_clone = stores.clone();
    cx.spawn(async move |cx| {
        if let Err(e) = stores_clone
            .client
            .post_empty::<Workflow>(&format!("/api/runs/{run_id}/retry"))
            .await
        {
            let msg = e.to_string();
            stores_clone.app.update(cx, |app, cx| {
                app.toast_error(msg, cx);
            });
        }
    })
    .detach();
}

pub fn answer_checkpoint(
    run_id: String,
    step_id: String,
    approve: bool,
    stores: &AppStores,
    cx: &mut App,
) {
    let stores_clone = stores.clone();
    cx.spawn(async move |cx| {
        if let Err(e) = stores_clone
            .client
            .post::<Value, _>(
                &format!("/api/runs/{run_id}/steps/{step_id}/checkpoint"),
                &CheckpointBody { approve },
            )
            .await
        {
            let msg = e.to_string();
            stores_clone.app.update(cx, |app, cx| {
                app.toast_error(msg, cx);
            });
        }
    })
    .detach();
}

pub fn open_task(conversation_id: String, stores: &AppStores, cx: &mut App) {
    let stores_clone = stores.clone();
    cx.spawn(async move |cx| {
        match stores_clone
            .client
            .get::<ConversationDetailResponse>(&format!("/api/conversations/{conversation_id}"))
            .await
        {
            Ok(conv) => {
                let project = conv.project.clone();
                stores_clone.projects.update(cx, |p, cx| {
                    p.set_active(project, cx);
                });
                cx.update(|cx| {
                    let agents = stores_clone.agents.read(cx).agents.clone();
                    let models = stores_clone.models.read(cx).models.clone();
                    let runs: Vec<LiveRun> = conv
                        .runs
                        .iter()
                        .map(|w| to_run(w, &agents, &models))
                        .collect();
                    let by_msg: HashMap<String, &LiveRun> =
                        runs.iter().map(|r| (r.message_id.clone(), r)).collect();
                    let messages: Vec<RunThreadMessage> = conv
                        .messages
                        .iter()
                        .map(|m| {
                            let time = format_short_time(m.created_at);
                            if let Some(run) = by_msg.get(&m.id) {
                                RunThreadMessage {
                                    id: m.id.clone(),
                                    role: m.role.clone(),
                                    content: format!("I did this in {} steps.", run.steps.len()),
                                    time,
                                    run_id: Some(run.id.clone()),
                                    attachments: Vec::new(),
                                }
                            } else {
                                RunThreadMessage {
                                    id: m.id.clone(),
                                    role: m.role.clone(),
                                    content: m.content.clone(),
                                    time,
                                    run_id: None,
                                    attachments: Vec::new(),
                                }
                            }
                        })
                        .collect();
                    let decisions: Vec<RoutingDecision> = conv
                        .runs
                        .iter()
                        .flat_map(|w| w.routes.iter())
                        .filter_map(|v| {
                            serde_json::from_value::<RouteDecidedPayload>(v.clone()).ok()
                        })
                        .map(|p| to_decision(&p))
                        .collect();
                    let active_run_id = runs.last().map(|r| r.id.clone());

                    stores_clone.run.update(cx, |store, cx| {
                        store.messages = messages;
                        store.runs = runs.iter().map(|r| (r.id.clone(), r.clone())).collect();
                        store.active_run_id = active_run_id;
                        store.decisions = decisions;
                        if store.decisions.len() > super::run::RUN_DECISIONS_CAP {
                            let drop_n = store.decisions.len() - super::run::RUN_DECISIONS_CAP;
                            store.decisions.drain(0..drop_n);
                        }
                        for run in &runs {
                            sync_final(store, run);
                        }
                        store.set_mode(WorkspaceMode::Autonomous, cx);
                    });
                });
            }
            Err(e) => {
                let msg = e.to_string();
                stores_clone.app.update(cx, |app, cx| {
                    app.toast_error(msg, cx);
                });
            }
        }
    })
    .detach();
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn now_short_time() -> String {
    format_short_time(now_secs())
}

pub fn format_short_time(ts_secs: f64) -> String {
    let secs = ts_secs.floor() as i64;
    let nanos = ((ts_secs - (secs as f64)).clamp(0.0, 0.999999) * 1_000_000_000.0) as u32;
    let dt: DateTime<Local> = match Local.timestamp_opt(secs, nanos).single() {
        Some(dt) => dt,
        None => Local::now(),
    };
    dt.format("%H:%M").to_string()
}
