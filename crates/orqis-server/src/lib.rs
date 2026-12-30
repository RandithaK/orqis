pub mod extractors;
pub mod routes;
pub mod security;
pub mod ws;

use axum::extract::DefaultBodyLimit;
use axum::middleware;
use axum::routing::{delete, get, post, put};
use axum::Router;
use orqis_core::engine::Engine;
use std::future::Future;
use std::net::SocketAddr;
use std::sync::Arc;
use tokio::net::TcpListener;

pub use security::spawn_parent_watchdog;

pub fn build_router(engine: Arc<Engine>) -> Router {
    let app = Router::new()
        // ---- System (3) ------------------------------------------------------------------------
        .route("/api/health", get(routes::system::health))
        .route("/api/system", get(routes::system::system))
        .route("/api/resources", get(routes::system::resources))
        // ---- Settings (2) ----------------------------------------------------------------------
        .route(
            "/api/settings",
            get(routes::system::get_settings).put(routes::system::update_settings),
        )
        // ---- Models, Catalog, Downloads & Storage (12) -----------------------------------------
        .route("/api/runtime", get(routes::models::runtime))
        .route("/api/models", get(routes::models::list_models))
        .route(
            "/api/models/{model_id}/load",
            post(routes::models::load_model),
        )
        .route(
            "/api/models/{model_id}/unload",
            post(routes::models::unload_model),
        )
        .route(
            "/api/models/{model_id}/profile",
            post(routes::models::profile_model),
        )
        .route(
            "/api/models/{model_id}/config",
            put(routes::models::configure_model),
        )
        .route(
            "/api/models/{model_id}/download",
            post(routes::models::download_model),
        )
        .route("/api/catalog", get(routes::models::catalog))
        .route(
            "/api/catalog/{entry_id}/download",
            post(routes::models::download_catalog),
        )
        .route(
            "/api/downloads/{key}",
            delete(routes::models::cancel_download),
        )
        .route("/api/models/import", post(routes::models::import_model))
        .route("/api/storage", get(routes::models::storage))
        // ---- Chat & Conversations (8) ----------------------------------------------------------
        .route("/api/chat", post(routes::chat::start_chat))
        .route("/api/chat/cancel", post(routes::chat::cancel_chat))
        .route("/api/chat/route", get(routes::chat::route_chat))
        .route(
            "/api/conversations",
            get(routes::chat::list_conversations).delete(routes::chat::delete_all_conversations),
        )
        .route(
            "/api/conversations/{conv_id}",
            get(routes::chat::get_conversation)
                .patch(routes::chat::rename_conversation)
                .delete(routes::chat::delete_conversation),
        )
        // ---- Projects (7) ----------------------------------------------------------------------
        .route(
            "/api/projects",
            get(routes::projects::list_projects).post(routes::projects::create_project),
        )
        .route(
            "/api/projects/{project_id}",
            get(routes::projects::get_project)
                .put(routes::projects::update_project)
                .delete(routes::projects::delete_project),
        )
        .route(
            "/api/projects/{project_id}/files",
            get(routes::projects::project_files),
        )
        .route(
            "/api/projects/{project_id}/artifacts",
            get(routes::projects::project_artifacts),
        )
        // ---- Workflow Runs, Agents, Orchestration & Routing (14) -------------------------------
        .route("/api/runs", post(routes::runs::start_run))
        .route("/api/runs/active", get(routes::runs::active_run))
        .route("/api/runs/{run_id}", get(routes::runs::get_run))
        .route("/api/runs/{run_id}/stop", post(routes::runs::stop_run))
        .route("/api/runs/{run_id}/retry", post(routes::runs::retry_run))
        .route(
            "/api/runs/{run_id}/steps/{step_id}/checkpoint",
            post(routes::runs::checkpoint_run_step),
        )
        .route(
            "/api/agents",
            get(routes::runs::list_agents).post(routes::runs::create_agent),
        )
        .route(
            "/api/agents/{agent_id}",
            put(routes::runs::update_agent).delete(routes::runs::delete_agent),
        )
        .route(
            "/api/orchestration",
            get(routes::runs::get_orchestration).put(routes::runs::update_orchestration),
        )
        .route(
            "/api/routing/stats",
            get(routes::runs::get_routing_stats).delete(routes::runs::reset_routing_stats),
        )
        // ---- Tools & Approvals (12) ------------------------------------------------------------
        .route("/api/tools", get(routes::tools::get_tools))
        .route(
            "/api/tools/groups/{group_id}",
            put(routes::tools::update_tool_group),
        )
        .route(
            "/api/tools/roots",
            post(routes::tools::add_tool_root).delete(routes::tools::remove_tool_root),
        )
        .route(
            "/api/tools/settings",
            put(routes::tools::update_tool_settings),
        )
        .route(
            "/api/tools/sandbox/setup",
            post(routes::tools::setup_sandbox),
        )
        .route("/api/tools/activity", get(routes::tools::tools_activity))
        .route("/api/tools/run", post(routes::tools::run_tool))
        .route(
            "/api/tools/snapshots/restore",
            post(routes::tools::restore_snapshot),
        )
        .route("/api/approvals", get(routes::tools::list_approvals))
        .route(
            "/api/approvals/{approval_id}",
            post(routes::tools::resolve_approval),
        )
        .route("/api/tools/file", get(routes::tools::get_tool_file))
        // ---- Images (10) -----------------------------------------------------------------------
        .route("/api/images", get(routes::images::get_images))
        .route("/api/images/setup", post(routes::images::setup_images))
        .route(
            "/api/images/models/{model_id}/download",
            post(routes::images::download_image_model)
                .delete(routes::images::cancel_image_download),
        )
        .route(
            "/api/images/models/{model_id}",
            delete(routes::images::delete_image_model),
        )
        .route("/api/images/generate", post(routes::images::generate_image))
        .route("/api/images/chat", post(routes::images::chat_image))
        .route("/api/images/cancel", post(routes::images::cancel_image))
        .route("/api/images/gallery", get(routes::images::image_gallery))
        .route(
            "/api/images/gallery/{image_id}",
            delete(routes::images::delete_gallery_image),
        )
        // ---- Assistant (17) --------------------------------------------------------------------
        .route("/api/assistant/status", get(routes::assistant::status))
        .route(
            "/api/assistant/settings",
            get(routes::assistant::get_settings).put(routes::assistant::update_settings),
        )
        .route("/api/assistant/setup", post(routes::assistant::setup))
        .route(
            "/api/assistant/setup/cancel",
            post(routes::assistant::cancel_setup),
        )
        .route("/api/assistant/start", post(routes::assistant::start))
        .route("/api/assistant/stop", post(routes::assistant::stop))
        .route(
            "/api/assistant/interrupt",
            post(routes::assistant::interrupt),
        )
        .route("/api/assistant/listen", post(routes::assistant::listen))
        .route("/api/assistant/turn", post(routes::assistant::turn))
        .route(
            "/api/assistant/voice/preview",
            post(routes::assistant::voice_preview),
        )
        .route(
            "/api/assistant/browser/pair",
            post(routes::assistant::browser_pair),
        )
        .route(
            "/api/assistant/browser",
            delete(routes::assistant::browser_revoke),
        )
        .route(
            "/api/assistant/memories",
            get(routes::assistant::list_memories).delete(routes::assistant::delete_all_memories),
        )
        .route(
            "/api/assistant/memories/{key}",
            delete(routes::assistant::delete_memory).put(routes::assistant::update_memory),
        )
        // ---- WebSockets (3) --------------------------------------------------------------------
        .route("/ws", get(ws::ws_events))
        .route("/ws/assistant/audio", get(ws::ws_assistant_audio))
        .route("/ws/assistant/browser", get(ws::ws_assistant_browser))
        .with_state(engine);

    app.layer(DefaultBodyLimit::max(32 * 1024 * 1024))
        .layer(middleware::from_fn(security::require_client_header))
        .layer(middleware::from_fn(security::cors_middleware))
}

pub async fn serve(addr: SocketAddr, engine: Arc<Engine>) -> anyhow::Result<()> {
    let listener = TcpListener::bind(addr).await?;
    let router = build_router(engine);
    axum::serve(listener, router).await?;
    Ok(())
}

pub async fn serve_with_shutdown<F>(
    addr: SocketAddr,
    engine: Arc<Engine>,
    shutdown: F,
) -> anyhow::Result<()>
where
    F: Future<Output = ()> + Send + 'static,
{
    let listener = TcpListener::bind(addr).await?;
    let router = build_router(engine);
    axum::serve(listener, router)
        .with_graceful_shutdown(shutdown)
        .await?;
    Ok(())
}
