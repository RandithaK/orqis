use crate::extractors::{ApiJson, ApiQuery, AppError, AppResult};
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use orqis_core::engine::Engine;
use orqis_core::images::{slugify, unique_path, ChatImageRequest, ImageRequest};
use orqis_protocol::{
    CancelImageDownloadResponse, CancelImageResponse, ChatStartResponse, DeleteImageResponse,
    DomainError, GalleryQuery, GalleryResponse, ImageChatBody, ImageGenerateBody,
    ImageGenerateResponse, ImagesStatusView,
};
use serde_json::json;
use std::path::{Path as StdPath, PathBuf};
use std::sync::Arc;
use tracing::info;

fn output_dir_for_project(
    eng: &Engine,
    project_id: Option<&str>,
) -> Result<(PathBuf, Option<String>), AppError> {
    let sub = &eng.images.config.output_folder;
    if let Some(pid) = project_id {
        let proj = eng
            .history
            .project(pid)?
            .ok_or_else(|| AppError(DomainError::not_found("Project not found")))?;
        if let Some(ref folder) = proj.folder {
            let folder_path = StdPath::new(folder);
            if folder_path.is_dir() {
                let target = folder_path.join(sub);
                if let Ok(resolved) = eng.tools.guard().resolve(&target.to_string_lossy(), true) {
                    return Ok((resolved, Some(folder.clone())));
                }
            }
        }
    }
    Ok((eng.tools.scratch.join(sub), None))
}

pub async fn get_images(State(eng): State<Arc<Engine>>) -> Json<ImagesStatusView> {
    Json(eng.images.view())
}

pub async fn setup_images(State(eng): State<Arc<Engine>>) -> (StatusCode, Json<ImagesStatusView>) {
    eng.images.start_setup();
    (StatusCode::ACCEPTED, Json(eng.images.view()))
}

pub async fn download_image_model(
    State(eng): State<Arc<Engine>>,
    Path(model_id): Path<String>,
) -> AppResult<(StatusCode, Json<ImagesStatusView>)> {
    let _ = eng.images.spec(&model_id)?;
    let _ = eng.images.start_download(&model_id)?;
    Ok((StatusCode::ACCEPTED, Json(eng.images.view())))
}

pub async fn cancel_image_download(
    State(eng): State<Arc<Engine>>,
    Path(model_id): Path<String>,
) -> AppResult<Json<CancelImageDownloadResponse>> {
    let _ = eng.images.spec(&model_id)?;
    let cancelled = eng.images.cancel_download(&model_id).await?;
    Ok(Json(CancelImageDownloadResponse { cancelled }))
}

pub async fn delete_image_model(
    State(eng): State<Arc<Engine>>,
    Path(model_id): Path<String>,
) -> AppResult<Json<ImagesStatusView>> {
    let _ = eng.images.spec(&model_id)?;
    eng.images.delete_model(&model_id).await?;
    Ok(Json(eng.images.view()))
}

pub async fn generate_image(
    State(eng): State<Arc<Engine>>,
    ApiJson(body): ApiJson<ImageGenerateBody>,
) -> AppResult<(StatusCode, Json<ImageGenerateResponse>)> {
    body.validate()?;
    let svc = &eng.images;
    if !svc.runtime_ready() {
        return Err(AppError(DomainError::conflict(
            "Image generation isn't set up yet",
        )));
    }
    if svc.gpu_busy_elsewhere() {
        return Err(AppError(DomainError::conflict(
            "A chat reply, agent task or assistant turn is using the GPU. Wait for it to finish or stop it first.",
        )));
    }
    if svc.active().is_some() {
        return Err(AppError(DomainError::conflict(
            "Another image is being generated",
        )));
    }

    let mut req = ImageRequest {
        prompt: body.prompt,
        model: body.model,
        negative_prompt: body.negative_prompt,
        width: body.width,
        height: body.height,
        steps: body.steps,
        guidance: body.guidance,
        seed: body.seed.map(|s| s as u64),
    };
    let (spec, params) = svc.resolve_request(&req)?;
    req.model = Some(spec.id.clone());
    req.seed = Some(params.seed);

    let (out_dir, folder) = output_dir_for_project(&eng, body.project_id.as_deref())?;
    std::fs::create_dir_all(&out_dir).map_err(orqis_core::CoreError::Io)?;

    let stem = slugify(&params.prompt, 40);
    let mut outputs = Vec::with_capacity(body.count as usize);
    for i in 0..body.count {
        let p = unique_path(&out_dir.join(format!("{}-{}.png", stem, params.seed + i as u64)))?;
        std::fs::write(&p, b"").map_err(orqis_core::CoreError::Io)?;
        outputs.push(p);
    }

    let output_strings: Vec<String> = outputs
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    let extra = json!({
        "project_id": body.project_id,
        "folder": folder,
    });

    let svc_bg = eng.images.clone();
    let outputs_bg = outputs;
    tokio::spawn(async move {
        if let Err(e) = svc_bg
            .generate(req, outputs_bg.clone(), "page", Some(extra))
            .await
        {
            info!("Image generation stopped: {}", e);
        }
        for p in outputs_bg {
            if let Ok(meta) = std::fs::metadata(&p) {
                if meta.is_file() && meta.len() == 0 {
                    let _ = std::fs::remove_file(&p);
                }
            }
        }
    });

    Ok((
        StatusCode::ACCEPTED,
        Json(ImageGenerateResponse {
            model: spec.id,
            seed: params.seed,
            count: body.count,
            outputs: output_strings,
            steps: params.steps,
            width: params.width,
            height: params.height,
        }),
    ))
}

pub async fn chat_image(
    State(eng): State<Arc<Engine>>,
    ApiJson(body): ApiJson<ImageChatBody>,
) -> AppResult<(StatusCode, Json<ChatStartResponse>)> {
    body.validate()?;
    let resolved_project = if let Some(ref cid) = body.conversation_id {
        let conv = eng
            .history
            .conversation(cid)?
            .ok_or_else(|| AppError(DomainError::not_found("Conversation not found")))?;
        conv.project
    } else {
        body.project_id.clone()
    };

    let (out_dir, folder) = output_dir_for_project(&eng, resolved_project.as_deref())?;
    let req = ChatImageRequest {
        text: body.text,
        conversation_id: body.conversation_id,
        project_id: body.project_id,
        model: body.model,
        width: body.width,
        height: body.height,
        steps: body.steps,
        seed: body.seed.map(|s| s as u64),
    };
    let resp = eng
        .images
        .chat_generate(eng.history.clone(), req, out_dir, folder)
        .await?;
    Ok((StatusCode::ACCEPTED, Json(resp)))
}

pub async fn cancel_image(State(eng): State<Arc<Engine>>) -> Json<CancelImageResponse> {
    let cancelled = eng.images.cancel().await;
    Json(CancelImageResponse { cancelled })
}

pub async fn image_gallery(
    State(eng): State<Arc<Engine>>,
    ApiQuery(q): ApiQuery<GalleryQuery>,
) -> AppResult<Json<GalleryResponse>> {
    let images = eng
        .images
        .gallery_for_project(&eng.history, q.project.as_deref(), q.limit)?;
    Ok(Json(GalleryResponse { images }))
}

pub async fn delete_gallery_image(
    State(eng): State<Arc<Engine>>,
    Path(image_id): Path<String>,
) -> AppResult<Json<DeleteImageResponse>> {
    if !eng.images.delete_image(&image_id) {
        return Err(AppError(DomainError::not_found("Image not found")));
    }
    Ok(Json(DeleteImageResponse { deleted: image_id }))
}
