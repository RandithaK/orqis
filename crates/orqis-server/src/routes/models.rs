use crate::extractors::{ApiJson, AppError, AppResult};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use orqis_core::engine::Engine;
use orqis_core::ModelState;
use orqis_protocol::{
    CancelDownloadResponse, CatalogListResponse, DomainError, DownloadStartResponse,
    ImportModelBody, LoadModelResponse, ModelConfigPatch, ModelView, ModelsListResponse,
    ProfileStartResponse, RuntimeInfo, StorageResponse, UnloadModelResponse,
};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use tracing::warn;

fn require_idle_assistant(eng: &Engine) -> Result<(), AppError> {
    if eng.assistant.active() {
        return Err(AppError(DomainError::conflict(
            "An assistant turn is active; stop it before managing models.",
        )));
    }
    Ok(())
}

pub async fn runtime(State(eng): State<Arc<Engine>>) -> Json<RuntimeInfo> {
    Json(eng.runtime_info())
}

pub async fn list_models(State(eng): State<Arc<Engine>>) -> Json<ModelsListResponse> {
    eng.sync_models();
    let _ = eng.manager.reconcile().await;
    Json(ModelsListResponse {
        models: eng.models_view(),
        runtime: eng.runtime_info(),
        budget_gb: eng.manager.effective_vram_budget_gb(),
        committed_gb: eng.manager.vram_committed(),
    })
}

pub async fn load_model(
    State(eng): State<Arc<Engine>>,
    Path(model_id): Path<String>,
) -> AppResult<Json<LoadModelResponse>> {
    let rec = eng.registry.get(&model_id)?;
    require_idle_assistant(&eng)?;
    eng.manager.upsert_record(rec);
    let load_s = eng.manager.load(&model_id).await?;
    Ok(Json(LoadModelResponse {
        id: model_id,
        load_s,
    }))
}

pub async fn unload_model(
    State(eng): State<Arc<Engine>>,
    Path(model_id): Path<String>,
) -> AppResult<Json<UnloadModelResponse>> {
    let _ = eng.registry.get(&model_id)?;
    require_idle_assistant(&eng)?;
    eng.manager.unload(&model_id).await?;
    Ok(Json(UnloadModelResponse { id: model_id }))
}

pub async fn profile_model(
    State(eng): State<Arc<Engine>>,
    Path(model_id): Path<String>,
) -> AppResult<(StatusCode, Json<ProfileStartResponse>)> {
    require_idle_assistant(&eng)?;
    let rec = eng.registry.get(&model_id)?;
    if !rec.installed() {
        return Err(AppError(DomainError::conflict(format!(
            "{} isn't downloaded yet",
            rec.spec.name
        ))));
    }
    if eng.profiler.busy(&model_id) {
        return Err(AppError(DomainError::conflict(
            "Already profiling this model",
        )));
    }
    eng.manager.upsert_record(rec);
    match eng.profiler.start_background(&model_id) {
        Ok(_handle) => Ok((
            StatusCode::ACCEPTED,
            Json(ProfileStartResponse {
                id: model_id,
                status: "started".to_string(),
            }),
        )),
        Err(e) => {
            warn!("Failed to start profiling {}: {}", model_id, e);
            eng.bus.publish(
                "model.profile",
                json!({ "id": model_id, "error": e.to_string() }),
            );
            Err(e.into())
        }
    }
}

pub async fn configure_model(
    State(eng): State<Arc<Engine>>,
    Path(model_id): Path<String>,
    ApiJson(patch): ApiJson<ModelConfigPatch>,
) -> AppResult<Json<ModelView>> {
    patch.validate()?;
    let _ = eng.registry.get(&model_id)?;
    let updated = eng.registry.set_override(&model_id, patch)?;
    eng.manager.upsert_record(updated);
    Ok(Json(eng.model_view(&model_id)?))
}

pub async fn download_model(
    State(eng): State<Arc<Engine>>,
    Path(model_id): Path<String>,
) -> AppResult<(StatusCode, Json<DownloadStartResponse>)> {
    let rec = eng.registry.get(&model_id)?;
    if rec.installed() {
        return Err(AppError(DomainError::conflict("Already downloaded")));
    }

    if rec.spec.ollama_tag.is_some() && eng.provider.supports_native_pull() {
        let st = eng
            .downloads
            .pull_native(&model_id, &rec, eng.provider.as_ref())
            .await?;
        eng.registry
            .set_state(&model_id, ModelState::Downloading, None)?;
        eng.manager.sync_from_registry(&eng.registry);
        return Ok((
            StatusCode::ACCEPTED,
            Json(DownloadStartResponse {
                key: st.key,
                file: st.file,
            }),
        ));
    }

    let source = rec.spec.source.as_ref().ok_or_else(|| {
        AppError(DomainError::bad_request(
            "This model has no download source",
        ))
    })?;
    let st = eng
        .downloads
        .start(&model_id, &source.url(), &rec.spec.file)?;
    eng.registry
        .set_state(&model_id, ModelState::Downloading, None)?;
    eng.manager.sync_from_registry(&eng.registry);
    Ok((
        StatusCode::ACCEPTED,
        Json(DownloadStartResponse {
            key: st.key,
            file: st.file,
        }),
    ))
}

pub async fn catalog(State(eng): State<Arc<Engine>>) -> Json<CatalogListResponse> {
    Json(CatalogListResponse {
        models: eng.catalog_view(),
    })
}

pub async fn download_catalog(
    State(eng): State<Arc<Engine>>,
    Path(entry_id): Path<String>,
) -> AppResult<(StatusCode, Json<DownloadStartResponse>)> {
    let entry = eng
        .catalog
        .iter()
        .find(|c| c.id == entry_id)
        .ok_or_else(|| {
            AppError(DomainError::not_found(format!(
                "Unknown catalog entry '{entry_id}'"
            )))
        })?;
    if eng.models_dir.join(&entry.file).is_file() {
        return Err(AppError(DomainError::conflict("Already downloaded")));
    }
    let key = format!("catalog:{}", entry.id);
    let url = entry.source().url();
    let st = eng.downloads.start(&key, &url, &entry.file)?;
    Ok((
        StatusCode::ACCEPTED,
        Json(DownloadStartResponse {
            key: st.key,
            file: st.file,
        }),
    ))
}

pub async fn cancel_download(
    State(eng): State<Arc<Engine>>,
    Path(key): Path<String>,
) -> Json<CancelDownloadResponse> {
    eng.downloads.cancel(&key).await;
    eng.sync_models();
    Json(CancelDownloadResponse { key })
}

pub async fn import_model(
    State(eng): State<Arc<Engine>>,
    ApiJson(body): ApiJson<ImportModelBody>,
) -> AppResult<Json<ModelView>> {
    let rec = eng.registry.import_gguf(&PathBuf::from(&body.path)).await?;
    eng.manager.upsert_record(rec.clone());
    Ok(Json(eng.model_view(rec.id())?))
}

pub async fn storage(State(eng): State<Arc<Engine>>) -> AppResult<Json<StorageResponse>> {
    Ok(Json(eng.storage_view()?))
}
