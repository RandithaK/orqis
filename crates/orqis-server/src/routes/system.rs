use crate::extractors::{ApiJson, AppResult};
use axum::extract::State;
use axum::Json;
use orqis_core::engine::Engine;
use orqis_protocol::{
    HealthResponse, ResourcesResponse, SettingsPatch, SettingsView, SystemResponse,
};
use std::sync::Arc;

pub async fn health(State(eng): State<Arc<Engine>>) -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok".to_string(),
        version: eng.version.clone(),
    })
}

pub async fn system(State(eng): State<Arc<Engine>>) -> Json<SystemResponse> {
    Json(eng.monitor.system_info())
}

pub async fn resources(State(eng): State<Arc<Engine>>) -> Json<ResourcesResponse> {
    let latest = eng
        .monitor
        .latest()
        .unwrap_or_else(|| eng.monitor.sample());
    let history = eng.monitor.history();
    Json(ResourcesResponse { latest, history })
}

pub async fn get_settings(State(eng): State<Arc<Engine>>) -> Json<SettingsView> {
    Json(eng.settings.view())
}

pub async fn update_settings(
    State(eng): State<Arc<Engine>>,
    ApiJson(patch): ApiJson<SettingsPatch>,
) -> AppResult<Json<SettingsView>> {
    patch.validate()?;
    let view = eng.update_settings(patch)?;
    Ok(Json(view))
}
