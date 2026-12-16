use crate::extractors::{ApiJson, AppError, AppResult};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use orqis_core::engine::Engine;
use orqis_protocol::{
    ActiveRunResponse, AgentBody, AgentSpec, AgentsListResponse, CheckpointBody,
    CheckpointResponse, DeleteAgentResponse, DomainError, OrchestrationPatch, OrchestrationView,
    RoutingStatsResponse, RunCreateBody, RunStartResponse, StopRunResponse, Workflow,
};
use std::sync::Arc;

pub async fn start_run(
    State(eng): State<Arc<Engine>>,
    ApiJson(body): ApiJson<RunCreateBody>,
) -> AppResult<(StatusCode, Json<RunStartResponse>)> {
    body.validate()?;
    let resp = eng.orchestrator.start(body).await?;
    Ok((StatusCode::ACCEPTED, Json(resp)))
}

pub async fn active_run(State(eng): State<Arc<Engine>>) -> Json<ActiveRunResponse> {
    let run = eng
        .orchestrator
        .active()
        .and_then(|id| eng.orchestrator.get(&id).ok());
    Json(ActiveRunResponse { run })
}

pub async fn get_run(
    State(eng): State<Arc<Engine>>,
    Path(run_id): Path<String>,
) -> AppResult<Json<Workflow>> {
    match eng.orchestrator.get(&run_id) {
        Ok(wf) => Ok(Json(wf)),
        Err(_) => match eng.history.run(&run_id)? {
            Some(wf) => Ok(Json(wf)),
            None => Err(AppError(DomainError::not_found("Run not found"))),
        },
    }
}

pub async fn stop_run(
    State(eng): State<Arc<Engine>>,
    Path(run_id): Path<String>,
) -> Json<StopRunResponse> {
    let stopped = eng.orchestrator.stop(&run_id).await;
    Json(StopRunResponse { stopped })
}

pub async fn retry_run(
    State(eng): State<Arc<Engine>>,
    Path(run_id): Path<String>,
) -> AppResult<(StatusCode, Json<Workflow>)> {
    let wf = eng.orchestrator.retry(&run_id).await?;
    Ok((StatusCode::ACCEPTED, Json(wf)))
}

pub async fn checkpoint_run_step(
    State(eng): State<Arc<Engine>>,
    Path((run_id, step_id)): Path<(String, String)>,
    ApiJson(body): ApiJson<CheckpointBody>,
) -> AppResult<Json<CheckpointResponse>> {
    if !eng
        .orchestrator
        .resolve_checkpoint(&run_id, &step_id, body.approve)
    {
        return Err(AppError(DomainError::not_found(
            "No pending checkpoint for that step",
        )));
    }
    Ok(Json(CheckpointResponse {
        approved: body.approve,
    }))
}

pub async fn list_agents(State(eng): State<Arc<Engine>>) -> Json<AgentsListResponse> {
    Json(AgentsListResponse {
        agents: eng.agents.list(),
    })
}

pub async fn update_agent(
    State(eng): State<Arc<Engine>>,
    Path(agent_id): Path<String>,
    ApiJson(body): ApiJson<AgentBody>,
) -> AppResult<Json<AgentSpec>> {
    body.validate()?;
    let spec = eng.agents.update(&agent_id, body)?;
    Ok(Json(spec))
}

pub async fn create_agent(
    State(eng): State<Arc<Engine>>,
    ApiJson(body): ApiJson<AgentBody>,
) -> AppResult<(StatusCode, Json<AgentSpec>)> {
    body.validate()?;
    let spec = eng.agents.create(body)?;
    Ok((StatusCode::CREATED, Json(spec)))
}

pub async fn delete_agent(
    State(eng): State<Arc<Engine>>,
    Path(agent_id): Path<String>,
) -> AppResult<Json<DeleteAgentResponse>> {
    eng.agents.delete(&agent_id)?;
    Ok(Json(DeleteAgentResponse { deleted: agent_id }))
}

pub async fn get_orchestration(State(eng): State<Arc<Engine>>) -> Json<OrchestrationView> {
    Json(eng.orchestrator.config_view())
}

pub async fn update_orchestration(
    State(eng): State<Arc<Engine>>,
    ApiJson(patch): ApiJson<OrchestrationPatch>,
) -> AppResult<Json<OrchestrationView>> {
    let view = eng.orchestrator.update_config(patch)?;
    Ok(Json(view))
}

pub async fn get_routing_stats(State(eng): State<Arc<Engine>>) -> Json<RoutingStatsResponse> {
    Json(eng.orchestrator.routing_stats_view())
}

pub async fn reset_routing_stats(State(eng): State<Arc<Engine>>) -> Json<RoutingStatsResponse> {
    Json(eng.orchestrator.reset_routing_stats())
}
