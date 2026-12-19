use crate::extractors::{ApiJson, AppError, AppResult};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use orqis_core::engine::Engine;
use orqis_core::history::ProjectDbPatch;
use orqis_core::tools::filesystem::normalize_resolve;
use orqis_protocol::{
    DeleteProjectResponse, DomainError, FolderMode, Project, ProjectArtifactsResponse,
    ProjectCreateBody, ProjectFilesResponse, ProjectUpdateBody, ProjectView, ProjectsListResponse,
    ToolRootEntry,
};
use std::path::PathBuf;
use std::sync::Arc;

fn connected_roots(eng: &Engine) -> Vec<ToolRootEntry> {
    eng.tools
        .view()
        .roots
        .into_iter()
        .map(|r| ToolRootEntry {
            path: r.path,
            mode: r.mode,
        })
        .collect()
}

fn project_view(eng: &Engine, p: Project) -> ProjectView {
    let roots = connected_roots(eng);
    eng.history.project_view(p, &roots)
}

fn connect_folder(eng: &Engine, raw: &str, mode: FolderMode) -> Result<String, AppError> {
    let trimmed = raw.trim();
    let p = PathBuf::from(trimmed);
    if !p.is_absolute() || !p.is_dir() {
        return Err(AppError(DomainError::bad_request(
            "Choose an existing folder (a full path such as C:\\Users\\me\\Documents\\study)",
        )));
    }
    let resolved = normalize_resolve(&p);
    let resolved_str = resolved.to_string_lossy().into_owned();
    let already = eng
        .tools
        .view()
        .roots
        .iter()
        .any(|r| normalize_resolve(std::path::Path::new(&r.path)) == resolved);
    if !already {
        eng.tools.add_root(&resolved_str, mode)?;
    }
    Ok(resolved_str)
}

pub async fn list_projects(
    State(eng): State<Arc<Engine>>,
) -> AppResult<Json<ProjectsListResponse>> {
    let roots = connected_roots(&eng);
    let projects = eng
        .history
        .projects()?
        .into_iter()
        .map(|p| eng.history.project_view(p, &roots))
        .collect();
    Ok(Json(ProjectsListResponse { projects }))
}

pub async fn create_project(
    State(eng): State<Arc<Engine>>,
    ApiJson(body): ApiJson<ProjectCreateBody>,
) -> AppResult<(StatusCode, Json<ProjectView>)> {
    body.validate()?;
    let folder = match body.folder.as_deref() {
        Some(f) if !f.trim().is_empty() => Some(connect_folder(&eng, f, body.mode)?),
        _ => None,
    };
    let p = eng.history.create_project(
        &body.name,
        folder.as_deref(),
        &body.description,
        &body.instructions,
    )?;
    eng.bus.publish("projects.changed", serde_json::json!({}));
    Ok((StatusCode::CREATED, Json(project_view(&eng, p))))
}

pub async fn get_project(
    State(eng): State<Arc<Engine>>,
    Path(project_id): Path<String>,
) -> AppResult<Json<ProjectView>> {
    let p = eng
        .history
        .project(&project_id)?
        .ok_or_else(|| AppError(DomainError::not_found("Project not found")))?;
    Ok(Json(project_view(&eng, p)))
}

pub async fn update_project(
    State(eng): State<Arc<Engine>>,
    Path(project_id): Path<String>,
    ApiJson(body): ApiJson<ProjectUpdateBody>,
) -> AppResult<Json<ProjectView>> {
    body.validate()?;
    if eng.history.project(&project_id)?.is_none() {
        return Err(AppError(DomainError::not_found("Project not found")));
    }

    let folder_patch = match body.folder {
        Some(f) => {
            if f.trim().is_empty() {
                Some(None)
            } else {
                Some(Some(connect_folder(&eng, &f, body.mode)?))
            }
        }
        None => None,
    };

    let memory_patch = body.memory.map(|items| {
        items
            .into_iter()
            .filter_map(|m| {
                let t = m.trim();
                if t.is_empty() {
                    None
                } else {
                    Some(t.chars().take(500).collect())
                }
            })
            .collect::<Vec<String>>()
    });

    let updated = eng
        .history
        .update_project(
            &project_id,
            ProjectDbPatch {
                name: body.name,
                folder: folder_patch,
                description: body.description,
                instructions: body.instructions,
                memory: memory_patch,
            },
        )?
        .ok_or_else(|| AppError(DomainError::not_found("Project not found")))?;

    eng.bus.publish("projects.changed", serde_json::json!({}));
    Ok(Json(project_view(&eng, updated)))
}

pub async fn delete_project(
    State(eng): State<Arc<Engine>>,
    Path(project_id): Path<String>,
) -> AppResult<Json<DeleteProjectResponse>> {
    if !eng.history.delete_project(&project_id)? {
        return Err(AppError(DomainError::not_found("Project not found")));
    }
    eng.bus.publish("projects.changed", serde_json::json!({}));
    Ok(Json(DeleteProjectResponse {
        deleted: project_id,
    }))
}

pub async fn project_files(
    State(eng): State<Arc<Engine>>,
    Path(project_id): Path<String>,
) -> AppResult<Json<ProjectFilesResponse>> {
    let files = eng
        .history
        .project_files(&project_id)?
        .ok_or_else(|| AppError(DomainError::not_found("Project not found")))?;
    Ok(Json(files))
}

pub async fn project_artifacts(
    State(eng): State<Arc<Engine>>,
    Path(project_id): Path<String>,
) -> AppResult<Json<ProjectArtifactsResponse>> {
    let artifacts = eng
        .history
        .project_artifacts(&project_id)?
        .ok_or_else(|| AppError(DomainError::not_found("Project not found")))?;
    Ok(Json(artifacts))
}
