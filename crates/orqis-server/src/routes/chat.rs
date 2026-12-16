use crate::extractors::{ApiJson, ApiQuery, AppError, AppResult};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use orqis_core::chat::ChatRequest;
use orqis_core::engine::Engine;
use orqis_protocol::{
    ChatCancelQuery, ChatCancelResponse, ChatRequestBody, ChatRouteQuery, ChatRouteResponse,
    ChatStartResponse, Conversation, ConversationDetailResponse, ConversationsListResponse,
    ConversationsQuery, DeleteAllConversationsResponse, DeleteConversationResponse, DomainError,
    RenameConversationBody,
};
use std::sync::Arc;

pub async fn start_chat(
    State(eng): State<Arc<Engine>>,
    ApiJson(body): ApiJson<ChatRequestBody>,
) -> AppResult<(StatusCode, Json<ChatStartResponse>)> {
    body.validate()?;
    let resp = eng.chat.start(ChatRequest::from(body)).await?;
    Ok((StatusCode::ACCEPTED, Json(resp)))
}

pub async fn cancel_chat(
    State(eng): State<Arc<Engine>>,
    ApiQuery(q): ApiQuery<ChatCancelQuery>,
) -> Json<ChatCancelResponse> {
    let cancelled = eng.chat.cancel(q.message_id.as_deref()).await;
    Json(ChatCancelResponse { cancelled })
}

pub async fn route_chat(
    State(eng): State<Arc<Engine>>,
    ApiQuery(q): ApiQuery<ChatRouteQuery>,
) -> AppResult<Json<ChatRouteResponse>> {
    let decision = eng.chat.route(&q.text, true)?;
    Ok(Json(ChatRouteResponse {
        model_id: decision.model_id,
        reason: decision.reason,
        preferred: decision.preferred,
        avoided_switch: decision.avoided_switch,
    }))
}

pub async fn list_conversations(
    State(eng): State<Arc<Engine>>,
    ApiQuery(q): ApiQuery<ConversationsQuery>,
) -> AppResult<Json<ConversationsListResponse>> {
    let kind_str = q.kind.map(|k| k.as_str());
    let conversations =
        eng.history
            .list_conversations(kind_str, q.q.as_deref(), 200, q.project.as_deref())?;
    Ok(Json(ConversationsListResponse {
        conversations,
        active: eng.chat.active(),
    }))
}

pub async fn delete_all_conversations(
    State(eng): State<Arc<Engine>>,
) -> AppResult<Json<DeleteAllConversationsResponse>> {
    if eng.chat.active().is_some() || eng.orchestrator.active().is_some() || eng.assistant.active()
    {
        return Err(AppError(DomainError::conflict(
            "Stop the active generation or assistant session before clearing history",
        )));
    }
    eng.assistant.stop().await;
    let deleted = eng.history.delete_all()?;
    Ok(Json(DeleteAllConversationsResponse { deleted }))
}

pub async fn get_conversation(
    State(eng): State<Arc<Engine>>,
    Path(conv_id): Path<String>,
) -> AppResult<Json<ConversationDetailResponse>> {
    let conv = eng
        .history
        .conversation(&conv_id)?
        .ok_or_else(|| AppError(DomainError::not_found("Conversation not found")))?;
    let messages = eng.history.messages(&conv_id)?;
    let runs = eng.history.runs_for(&conv_id)?;
    Ok(Json(ConversationDetailResponse {
        id: conv.id,
        title: conv.title,
        kind: conv.kind,
        project: conv.project,
        created_at: conv.created_at,
        updated_at: conv.updated_at,
        messages,
        runs,
    }))
}

pub async fn rename_conversation(
    State(eng): State<Arc<Engine>>,
    Path(conv_id): Path<String>,
    ApiJson(body): ApiJson<RenameConversationBody>,
) -> AppResult<Json<Conversation>> {
    body.validate()?;
    if eng.history.conversation(&conv_id)?.is_none() {
        return Err(AppError(DomainError::not_found("Conversation not found")));
    }
    eng.history.rename(&conv_id, &body.title)?;
    let conv = eng
        .history
        .conversation(&conv_id)?
        .ok_or_else(|| AppError(DomainError::not_found("Conversation not found")))?;
    Ok(Json(conv))
}

pub async fn delete_conversation(
    State(eng): State<Arc<Engine>>,
    Path(conv_id): Path<String>,
) -> AppResult<Json<DeleteConversationResponse>> {
    if let Some(active) = eng.chat.active() {
        if active.conversation_id == conv_id {
            eng.chat.cancel(None).await;
        }
    }
    if eng.assistant.status().conversation_id.as_deref() == Some(conv_id.as_str()) {
        eng.assistant.stop().await;
    }
    if !eng.history.delete(&conv_id)? {
        return Err(AppError(DomainError::not_found("Conversation not found")));
    }
    Ok(Json(DeleteConversationResponse { deleted: conv_id }))
}
