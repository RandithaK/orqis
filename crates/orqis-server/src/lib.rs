use axum::{routing::get, Json, Router};
use orqis_core::engine::Engine;
use orqis_protocol::HealthResponse;
use std::net::SocketAddr;
use std::sync::Arc;

pub fn version() -> String {
    std::env::var("ORQIS_VERSION").unwrap_or_else(|_| env!("CARGO_PKG_VERSION").to_string())
}

pub fn router(_engine: Arc<Engine>) -> Router {
    Router::new().route("/api/health", get(health))
}

async fn health() -> Json<HealthResponse> {
    Json(HealthResponse {
        status: "ok".to_string(),
        version: version(),
    })
}

pub async fn serve(addr: SocketAddr, engine: Arc<Engine>) -> anyhow::Result<()> {
    let listener = tokio::net::TcpListener::bind(addr).await?;
    axum::serve(listener, router(engine)).await?;
    Ok(())
}
