use crate::extractors::{ApiJson, AppResult};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use orqis_core::engine::Engine;
use orqis_protocol::{
    AssistantInterruptResponse, AssistantListenResponse, AssistantSettings, AssistantSetupStatus,
    AssistantStartBody, AssistantStartResponse, AssistantStatusView, AssistantStopResponse,
    AssistantTurnBody, AssistantTurnResponse, BrowserPairResponse, BrowserRevokeResponse,
    DeleteMemoriesResponse, MemoriesResponse, MemoryUpdateBody, VoicePreviewResponse,
};
use serde_json::Value;
use std::sync::Arc;

pub async fn status(State(eng): State<Arc<Engine>>) -> Json<AssistantStatusView> {
    Json(eng.assistant.status())
}

pub async fn get_settings(State(eng): State<Arc<Engine>>) -> Json<AssistantSettings> {
    Json(eng.assistant.settings())
}

pub async fn update_settings(
    State(eng): State<Arc<Engine>>,
    ApiJson(patch): ApiJson<Value>,
) -> AppResult<Json<AssistantSettings>> {
    let updated = eng.assistant.update_settings(patch).await?;
    Ok(Json(updated))
}

pub async fn setup(
    State(eng): State<Arc<Engine>>,
) -> AppResult<(StatusCode, Json<AssistantSetupStatus>)> {
    let st = eng.assistant.setup()?;
    Ok((StatusCode::ACCEPTED, Json(st)))
}

pub async fn cancel_setup(State(eng): State<Arc<Engine>>) -> Json<AssistantSetupStatus> {
    Json(eng.assistant.cancel_setup().await)
}

pub async fn start(
    State(eng): State<Arc<Engine>>,
    ApiJson(body): ApiJson<AssistantStartBody>,
) -> AppResult<Json<AssistantStartResponse>> {
    let resp = eng.assistant.start(body).await?;
    Ok(Json(resp))
}

pub async fn stop(State(eng): State<Arc<Engine>>) -> Json<AssistantStopResponse> {
    eng.assistant.stop().await;
    Json(AssistantStopResponse { stopped: true })
}

pub async fn interrupt(State(eng): State<Arc<Engine>>) -> Json<AssistantInterruptResponse> {
    eng.assistant.interrupt().await;
    Json(AssistantInterruptResponse { interrupted: true })
}

pub async fn listen(
    State(eng): State<Arc<Engine>>,
) -> AppResult<Json<AssistantListenResponse>> {
    eng.assistant.listen_now().await?;
    Ok(Json(AssistantListenResponse { listening: true }))
}

pub async fn turn(
    State(eng): State<Arc<Engine>>,
    ApiJson(body): ApiJson<AssistantTurnBody>,
) -> AppResult<(StatusCode, Json<AssistantTurnResponse>)> {
    body.validate()?;
    let resp = eng.assistant.turn(&body.text).await?;
    Ok((StatusCode::ACCEPTED, Json(resp)))
}

pub async fn voice_preview(
    State(eng): State<Arc<Engine>>,
) -> AppResult<Json<VoicePreviewResponse>> {
    Ok(Json(eng.assistant.voice_preview().await?))
}

pub async fn browser_pair(State(eng): State<Arc<Engine>>) -> Json<BrowserPairResponse> {
    Json(eng.assistant.browser.pair())
}

pub async fn browser_revoke(State(eng): State<Arc<Engine>>) -> Json<BrowserRevokeResponse> {
    eng.assistant.browser.revoke().await;
    Json(BrowserRevokeResponse { revoked: true })
}

pub async fn list_memories(State(eng): State<Arc<Engine>>) -> AppResult<Json<MemoriesResponse>> {
    let memories = eng.assistant.memories()?;
    Ok(Json(MemoriesResponse { memories }))
}

pub async fn delete_all_memories(
    State(eng): State<Arc<Engine>>,
) -> AppResult<Json<DeleteMemoriesResponse>> {
    eng.assistant.forget(None)?;
    Ok(Json(DeleteMemoriesResponse { deleted: true }))
}

pub async fn delete_memory(
    State(eng): State<Arc<Engine>>,
    Path(key): Path<String>,
) -> AppResult<Json<DeleteMemoriesResponse>> {
    eng.assistant.forget(Some(&key))?;
    Ok(Json(DeleteMemoriesResponse { deleted: true }))
}

pub async fn update_memory(
    State(eng): State<Arc<Engine>>,
    Path(key): Path<String>,
    ApiJson(body): ApiJson<MemoryUpdateBody>,
) -> AppResult<Json<MemoriesResponse>> {
    body.validate()?;
    let memories = eng.assistant.correct_memory(&key, &body.text)?;
    Ok(Json(MemoriesResponse { memories }))
}
