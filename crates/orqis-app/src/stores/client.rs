use std::fmt;
use std::future::Future;
use std::sync::OnceLock;

use orqis_protocol::ApiErrorBody;
use reqwest::header::{HeaderMap, HeaderValue, CONTENT_TYPE};
use reqwest::Method;
use serde::de::DeserializeOwned;
use serde::Serialize;
use serde_json::Value;
use url::Url;

/// Shared Tokio runtime used when GPUI executes async tasks on its own executor.
pub fn tokio_handle() -> tokio::runtime::Handle {
    static RT: OnceLock<tokio::runtime::Runtime> = OnceLock::new();
    if let Ok(handle) = tokio::runtime::Handle::try_current() {
        return handle;
    }
    RT.get_or_init(|| {
        tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .thread_name("orqis-app-tokio")
            .build()
            .expect("failed to start Tokio runtime for orqis-app")
    })
    .handle()
    .clone()
}

/// Run a Tokio-dependent future from any async executor (including GPUI `cx.spawn`).
pub async fn on_tokio<F, T>(fut: F) -> T
where
    F: Future<Output = T> + Send + 'static,
    T: Send + 'static,
{
    if tokio::runtime::Handle::try_current().is_ok() {
        fut.await
    } else {
        tokio_handle()
            .spawn(fut)
            .await
            .expect("Tokio task panicked")
    }
}

#[derive(Debug, Clone)]
pub struct ApiError {
    pub status: Option<u16>,
    pub detail: String,
}

impl ApiError {
    pub fn transport(msg: impl Into<String>) -> Self {
        Self {
            status: None,
            detail: msg.into(),
        }
    }

    pub fn http(status: u16, detail: impl Into<String>) -> Self {
        Self {
            status: Some(status),
            detail: detail.into(),
        }
    }
}

impl fmt::Display for ApiError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.detail)
    }
}

impl std::error::Error for ApiError {}

/// HTTP & WebSocket client for the local Orqis engine.
#[derive(Clone, Debug)]
pub struct EngineClient {
    base_url: String,
    http: reqwest::Client,
}

impl EngineClient {
    /// Construct a client targeting `base_url` if given, else `ORQIS_BACKEND_URL`,
    /// else `http://127.0.0.1:<ORQIS_BACKEND_PORT>` (default port `8765`).
    pub fn new(base_url: Option<String>) -> Self {
        let resolved = base_url
            .or_else(|| {
                std::env::var("ORQIS_BACKEND_URL")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            })
            .unwrap_or_else(|| {
                let port = std::env::var("ORQIS_BACKEND_PORT")
                    .ok()
                    .and_then(|p| p.trim().parse::<u16>().ok())
                    .unwrap_or(8765);
                format!("http://127.0.0.1:{port}")
            });
        let base_url = resolved.trim().trim_end_matches('/').to_string();
        let http = reqwest::Client::builder()
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self { base_url, http }
    }

    pub fn base_url(&self) -> &str {
        &self.base_url
    }

    /// Convert `http(s)://...` base URL to `ws(s)://...` (no trailing slash).
    pub fn ws_base_url(&self) -> String {
        if let Some(rest) = self.base_url.strip_prefix("https://") {
            format!("wss://{rest}")
        } else if let Some(rest) = self.base_url.strip_prefix("http://") {
            format!("ws://{rest}")
        } else {
            self.base_url.clone()
        }
    }

    pub fn ws_events_url(&self) -> String {
        format!("{}/ws", self.ws_base_url())
    }

    pub fn ws_audio_url(&self) -> String {
        format!("{}/ws/assistant/audio", self.ws_base_url())
    }

    /// Preview URL for an image in a connected folder (`GET /api/tools/file?path=...`).
    pub fn file_preview_url(&self, abs_path: &str) -> String {
        let mut url = Url::parse(&format!("{}/api/tools/file", self.base_url))
            .unwrap_or_else(|_| Url::parse("http://127.0.0.1:8765/api/tools/file").unwrap());
        url.query_pairs_mut().append_pair("path", abs_path);
        url.to_string()
    }

    pub fn url_for(&self, path: &str) -> String {
        if path.starts_with('/') {
            format!("{}{}", self.base_url, path)
        } else {
            format!("{}/{}", self.base_url, path)
        }
    }

    pub async fn get<T>(&self, path: &str) -> Result<T, ApiError>
    where
        T: DeserializeOwned + Send + 'static,
    {
        self.request_json(Method::GET, path, None::<&Value>).await
    }

    pub async fn post<T, B>(&self, path: &str, body: &B) -> Result<T, ApiError>
    where
        T: DeserializeOwned + Send + 'static,
        B: Serialize + ?Sized,
    {
        let val = serde_json::to_value(body)
            .map_err(|e| ApiError::transport(format!("Failed to serialize request: {e}")))?;
        self.request_json(Method::POST, path, Some(&val)).await
    }

    pub async fn post_empty<T>(&self, path: &str) -> Result<T, ApiError>
    where
        T: DeserializeOwned + Send + 'static,
    {
        self.request_json(Method::POST, path, None::<&Value>).await
    }

    pub async fn put<T, B>(&self, path: &str, body: &B) -> Result<T, ApiError>
    where
        T: DeserializeOwned + Send + 'static,
        B: Serialize + ?Sized,
    {
        let val = serde_json::to_value(body)
            .map_err(|e| ApiError::transport(format!("Failed to serialize request: {e}")))?;
        self.request_json(Method::PUT, path, Some(&val)).await
    }

    pub async fn patch<T, B>(&self, path: &str, body: &B) -> Result<T, ApiError>
    where
        T: DeserializeOwned + Send + 'static,
        B: Serialize + ?Sized,
    {
        let val = serde_json::to_value(body)
            .map_err(|e| ApiError::transport(format!("Failed to serialize request: {e}")))?;
        self.request_json(Method::PATCH, path, Some(&val)).await
    }

    pub async fn delete<T>(&self, path: &str) -> Result<T, ApiError>
    where
        T: DeserializeOwned + Send + 'static,
    {
        self.request_json(Method::DELETE, path, None::<&Value>)
            .await
    }

    pub async fn request_json<T, B>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
    ) -> Result<T, ApiError>
    where
        T: DeserializeOwned + Send + 'static,
        B: Serialize + ?Sized,
    {
        let url = self.url_for(path);
        let payload = body
            .map(serde_json::to_vec)
            .transpose()
            .map_err(|e| ApiError::transport(format!("Failed to serialize request: {e}")))?;
        let client = self.http.clone();

        on_tokio(async move {
            let mut headers = HeaderMap::new();
            if !matches!(method, Method::GET | Method::HEAD | Method::OPTIONS) {
                headers.insert("X-Orqis-Client", HeaderValue::from_static("studio"));
            }
            if payload.is_some() {
                headers.insert(CONTENT_TYPE, HeaderValue::from_static("application/json"));
            }

            let mut req = client.request(method.clone(), &url).headers(headers);
            if let Some(bytes) = payload {
                req = req.body(bytes);
            }

            let resp = req
                .send()
                .await
                .map_err(|e| ApiError::transport(e.to_string()))?;
            let status = resp.status();
            let bytes = resp
                .bytes()
                .await
                .map_err(|e| ApiError::transport(e.to_string()))?;

            if !status.is_success() {
                let detail = parse_error_detail(&bytes, status.as_u16(), &method, &url);
                return Err(ApiError::http(status.as_u16(), detail));
            }

            serde_json::from_slice::<T>(&bytes)
                .map_err(|e| ApiError::transport(format!("Invalid JSON response from {url}: {e}")))
        })
        .await
    }
}

pub fn parse_error_detail(bytes: &[u8], status: u16, method: &Method, url: &str) -> String {
    if let Ok(parsed) = serde_json::from_slice::<ApiErrorBody>(bytes) {
        if !parsed.detail.is_empty() {
            return parsed.detail;
        }
    }
    if let Ok(val) = serde_json::from_slice::<Value>(bytes) {
        if let Some(detail) = val.get("detail").and_then(|v| v.as_str()) {
            return detail.to_string();
        }
    }
    let text = String::from_utf8_lossy(bytes).trim().to_string();
    if text.is_empty() {
        format!("{method} {url} failed with HTTP {status}")
    } else {
        text
    }
}
