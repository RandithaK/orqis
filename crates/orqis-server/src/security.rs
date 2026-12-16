use axum::extract::Request;
use axum::http::{header, HeaderMap, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use orqis_core::engine::Engine;
use orqis_protocol::ApiErrorBody;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::watch;

pub const ALLOWED_ORIGINS: &[&str] = &[
    "http://localhost:5173",
    "http://127.0.0.1:5173",
    "null",
    "file://",
];

pub fn origin_allowed(origin: Option<&str>) -> bool {
    match origin {
        None => true,
        Some(o) => ALLOWED_ORIGINS.contains(&o),
    }
}

pub fn header_str<'a>(headers: &'a HeaderMap, name: &str) -> Option<&'a str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// Starlette-parity CORS middleware:
/// - `OPTIONS` preflight with `Origin` + `Access-Control-Request-Method`:
///   - allowed origin -> 200 with CORS headers
///   - disallowed origin -> 400 without `Access-Control-Allow-Origin`
/// - Normal requests: echoes `Access-Control-Allow-Origin` only when `Origin` is allowed.
pub async fn cors_middleware(req: Request, next: Next) -> Response {
    let origin_owned = header_str(req.headers(), "origin").map(str::to_string);
    let is_preflight = req.method() == Method::OPTIONS
        && origin_owned.is_some()
        && req.headers().contains_key("access-control-request-method");

    if is_preflight {
        let origin = origin_owned.as_deref().unwrap_or("");
        if ALLOWED_ORIGINS.contains(&origin) {
            let mut resp = StatusCode::OK.into_response();
            let h = resp.headers_mut();
            if let Ok(v) = HeaderValue::from_str(origin) {
                h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, v);
            }
            h.insert(
                header::ACCESS_CONTROL_ALLOW_METHODS,
                HeaderValue::from_static("DELETE, GET, HEAD, OPTIONS, PATCH, POST, PUT"),
            );
            h.insert(
                header::ACCESS_CONTROL_ALLOW_HEADERS,
                HeaderValue::from_static("Content-Type, X-Orqis-Client"),
            );
            h.insert(header::VARY, HeaderValue::from_static("Origin"));
            return resp;
        }
        return (StatusCode::BAD_REQUEST, "Disallowed CORS origin").into_response();
    }

    let mut resp = next.run(req).await;
    if let Some(ref origin) = origin_owned {
        if ALLOWED_ORIGINS.contains(&origin.as_str()) {
            let h = resp.headers_mut();
            if let Ok(v) = HeaderValue::from_str(origin) {
                h.insert(header::ACCESS_CONTROL_ALLOW_ORIGIN, v);
            }
            h.insert(header::VARY, HeaderValue::from_static("Origin"));
        }
    }
    resp
}

/// Require non-empty `X-Orqis-Client` on mutating HTTP requests (`POST`, `PUT`, `PATCH`, `DELETE`).
pub async fn require_client_header(req: Request, next: Next) -> Response {
    if matches!(
        *req.method(),
        Method::POST | Method::PUT | Method::PATCH | Method::DELETE
    ) {
        let ok = req
            .headers()
            .get("x-orqis-client")
            .and_then(|v| v.to_str().ok())
            .is_some_and(|s| !s.trim().is_empty());
        if !ok {
            return (
                StatusCode::FORBIDDEN,
                Json(ApiErrorBody {
                    detail: "Missing X-Orqis-Client header".to_string(),
                }),
            )
                .into_response();
        }
    }
    next.run(req).await
}

/// Spawn a background watchdog that triggers synchronous child kill and server shutdown
/// when the parent process exits.
pub fn spawn_parent_watchdog(
    parent_pid: u32,
    engine: Arc<Engine>,
    shutdown_tx: watch::Sender<bool>,
) -> tokio::task::JoinHandle<()> {
    tokio::spawn(async move {
        let mut interval = tokio::time::interval(Duration::from_millis(500));
        loop {
            interval.tick().await;
            if !orqis_platform::pid_exists(parent_pid) {
                tracing::info!("Parent PID {} exited; triggering shutdown", parent_pid);
                engine.kill_sync();
                let _ = shutdown_tx.send(true);
                break;
            }
        }
    })
}
