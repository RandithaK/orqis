use crate::extractors::{ApiJson, ApiQuery, AppResult};
use axum::extract::{Path, State};
use axum::http::{header, StatusCode};
use axum::response::IntoResponse;
use axum::Json;
use orqis_core::engine::Engine;
use orqis_protocol::{
    ApprovalResolveBody, ApprovalResolveResponse, ApprovalsListResponse, SandboxSetupResponse,
    SnapshotRestoreBody, SnapshotRestoreResponse, ToolFileQuery, ToolGroupPatch, ToolRootAddBody,
    ToolRootRemoveQuery, ToolRunBody, ToolRunResponse, ToolsActivityResponse, ToolsSettingsPatch,
    ToolsView,
};
use serde_json::{Map, Value};
use std::sync::Arc;

pub async fn get_tools(State(eng): State<Arc<Engine>>) -> Json<ToolsView> {
    Json(eng.tools.view())
}

pub async fn update_tool_group(
    State(eng): State<Arc<Engine>>,
    Path(group_id): Path<String>,
    ApiJson(patch): ApiJson<ToolGroupPatch>,
) -> AppResult<Json<ToolsView>> {
    Ok(Json(eng.tools.update_group(&group_id, patch)?))
}

pub async fn add_tool_root(
    State(eng): State<Arc<Engine>>,
    ApiJson(body): ApiJson<ToolRootAddBody>,
) -> AppResult<Json<ToolsView>> {
    body.validate()?;
    Ok(Json(eng.tools.add_root(&body.path, body.mode)?))
}

pub async fn remove_tool_root(
    State(eng): State<Arc<Engine>>,
    ApiQuery(q): ApiQuery<ToolRootRemoveQuery>,
) -> AppResult<Json<ToolsView>> {
    Ok(Json(eng.tools.remove_root(&q.path)?))
}

pub async fn update_tool_settings(
    State(eng): State<Arc<Engine>>,
    ApiJson(patch): ApiJson<ToolsSettingsPatch>,
) -> AppResult<Json<ToolsView>> {
    Ok(Json(eng.tools.update_settings(patch)?))
}

pub async fn setup_sandbox(
    State(eng): State<Arc<Engine>>,
) -> AppResult<(StatusCode, Json<SandboxSetupResponse>)> {
    let resp = eng.tools.setup_sandbox()?;
    Ok((StatusCode::ACCEPTED, Json(resp)))
}

pub async fn tools_activity(State(eng): State<Arc<Engine>>) -> Json<ToolsActivityResponse> {
    Json(ToolsActivityResponse {
        activity: eng.tools.activity(),
    })
}

pub async fn run_tool(
    State(eng): State<Arc<Engine>>,
    ApiJson(body): ApiJson<ToolRunBody>,
) -> AppResult<Json<ToolRunResponse>> {
    let args = match body.args {
        Value::Null => Value::Object(Map::new()),
        other => other,
    };
    let resp = eng.tools.run_tool(&body.name, args).await?;
    Ok(Json(resp))
}

pub async fn restore_snapshot(
    State(eng): State<Arc<Engine>>,
    ApiJson(body): ApiJson<SnapshotRestoreBody>,
) -> AppResult<Json<SnapshotRestoreResponse>> {
    Ok(Json(eng.tools.restore_snapshot(&body.snapshot)?))
}

pub async fn list_approvals(State(eng): State<Arc<Engine>>) -> Json<ApprovalsListResponse> {
    Json(ApprovalsListResponse {
        approvals: eng.tools.approvals(),
    })
}

pub async fn resolve_approval(
    State(eng): State<Arc<Engine>>,
    Path(approval_id): Path<String>,
    ApiJson(body): ApiJson<ApprovalResolveBody>,
) -> AppResult<Json<ApprovalResolveResponse>> {
    Ok(Json(eng.tools.resolve_approval(
        &approval_id,
        body.approve,
        body.remember,
    )?))
}

pub async fn get_tool_file(
    State(eng): State<Arc<Engine>>,
    ApiQuery(q): ApiQuery<ToolFileQuery>,
) -> AppResult<impl IntoResponse> {
    let (path, media_type) = eng.tools.resolve_file_in_roots(&q.path)?;
    let bytes = tokio::fs::read(&path)
        .await
        .map_err(orqis_core::CoreError::Io)?;
    Ok((
        StatusCode::OK,
        [
            (header::CONTENT_TYPE, media_type),
            (header::CACHE_CONTROL, "no-store"),
        ],
        bytes,
    ))
}
