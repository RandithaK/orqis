use std::collections::HashSet;
use std::fs;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use orqis_core::engine::Engine;
use orqis_protocol::PUBLISHED_EVENT_TYPES;
use reqwest::{Client, Method, StatusCode};
use rusqlite::Connection;
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::protocol::Message as WsMessage;

static TMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let id = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "orqis_server_test_{prefix}_{}_{}",
            std::process::id(),
            id
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap() {
        let entry = entry.unwrap();
        let src_p = entry.path();
        let dst_p = dst.join(entry.file_name());
        if src_p.is_dir() {
            copy_dir_recursive(&src_p, &dst_p);
        } else {
            fs::copy(&src_p, &dst_p).unwrap();
        }
    }
}

fn seed_models_dir(models_dir: &Path) {
    let fixtures = repo_root().join("tests").join("fixtures").join("models");
    fs::create_dir_all(models_dir).unwrap();
    // Seed `small` and `reasoning` installed, leave `coding` and `assistant` uninstalled
    fs::copy(
        fixtures.join("small.gguf"),
        models_dir.join("Qwen3-1.7B-Q8_0.gguf"),
    )
    .unwrap();
    fs::copy(
        fixtures.join("big.gguf"),
        models_dir.join("Qwen3-8B-Q4_K_M.gguf"),
    )
    .unwrap();
}

struct TestServer {
    _tmp: TempDir,
    cfg_dir: PathBuf,
    data_dir: PathBuf,
    models_dir: PathBuf,
    engine: Arc<Engine>,
    addr: SocketAddr,
    client: Client,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
    server_task: Option<tokio::task::JoinHandle<()>>,
}

impl TestServer {
    async fn start_with_fixture_data(prefix: &str, seed_orqis_data: bool) -> Self {
        let tmp = TempDir::new(prefix);
        let cfg_dir = tmp.path().join("configs");
        copy_dir_recursive(
            &repo_root().join("tests").join("fixtures").join("configs"),
            &cfg_dir,
        );
        let data_dir = tmp.path().join("data");
        if seed_orqis_data {
            copy_dir_recursive(
                &repo_root()
                    .join("tests")
                    .join("fixtures")
                    .join("orqis_data"),
                &data_dir,
            );
        } else {
            fs::create_dir_all(&data_dir).unwrap();
        }
        let models_dir = tmp.path().join("models");
        seed_models_dir(&models_dir);

        let engine = Arc::new(
            Engine::create_with_dirs(cfg_dir.clone(), data_dir.clone(), models_dir.clone())
                .unwrap(),
        );
        engine.start().await;

        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let router = orqis_server::build_router(Arc::clone(&engine));
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let server_task = tokio::spawn(async move {
            let _ = axum::serve(listener, router)
                .with_graceful_shutdown(async move {
                    let _ = rx.await;
                })
                .await;
        });

        let client = Client::builder()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap();

        Self {
            _tmp: tmp,
            cfg_dir,
            data_dir,
            models_dir,
            engine,
            addr,
            client,
            shutdown_tx: Some(tx),
            server_task: Some(server_task),
        }
    }

    fn base(&self) -> String {
        format!("http://{}", self.addr)
    }

    fn ws_url(&self, path: &str) -> String {
        format!("ws://{}{path}", self.addr)
    }

    async fn req(
        &self,
        method: Method,
        path: &str,
        body: Option<Value>,
        with_client_header: bool,
    ) -> (StatusCode, Value, reqwest::header::HeaderMap) {
        let url = format!("{}{}", self.base(), path);
        let mut builder = self.client.request(method, &url);
        if with_client_header {
            builder = builder.header("X-Orqis-Client", "orqis-test");
        }
        if let Some(b) = body {
            builder = builder.json(&b);
        }
        let resp = builder.send().await.unwrap();
        let status = resp.status();
        let headers = resp.headers().clone();
        let bytes = resp.bytes().await.unwrap();
        let val = serde_json::from_slice(&bytes)
            .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()));
        (status, val, headers)
    }

    async fn api(&self, method: Method, path: &str, body: Option<Value>) -> (StatusCode, Value) {
        let (st, val, _) = self.req(method, path, body, true).await;
        (st, val)
    }

    async fn stop(mut self) -> TempDir {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(t) = self.server_task.take() {
            let _ = t.await;
        }
        self.engine.stop().await;
        self._tmp
    }
}

async fn ws_connect_with_origin(
    url: &str,
    origin: Option<&str>,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let mut req = url.into_client_request().unwrap();
    if let Some(orig) = origin {
        req.headers_mut().insert("Origin", orig.parse().unwrap());
    }
    let (ws, _) = tokio_tungstenite::connect_async(req).await.unwrap();
    ws
}

// ===============================================================================================
// 1. Security Headers, CORS & All 3 WebSockets (`test_security_and_ws.py`)
// ===============================================================================================

#[tokio::test]
async fn security_client_header_cors_and_all_three_websockets() {
    let srv = TestServer::start_with_fixture_data("sec_ws", false).await;

    // 1. RequireClientHeader rejects mutating verbs without X-Orqis-Client (403)
    for (method, path, body) in [
        (Method::POST, "/api/chat", Some(json!({"text": "hi"}))),
        (Method::PUT, "/api/settings", Some(json!({"threads": 4}))),
        (
            Method::PATCH,
            "/api/conversations/missing",
            Some(json!({"title": "x"})),
        ),
        (Method::DELETE, "/api/conversations/missing", None),
    ] {
        let (st, val, _) = srv.req(method.clone(), path, body.clone(), false).await;
        assert_eq!(
            st,
            StatusCode::FORBIDDEN,
            "expected 403 for {method} {path}"
        );
        assert_eq!(val["detail"], "Missing X-Orqis-Client header");

        // Blank header also rejected
        let url = format!("{}{}", srv.base(), path);
        let mut b = srv
            .client
            .request(method, &url)
            .header("X-Orqis-Client", "   ");
        if let Some(payload) = body {
            b = b.json(&payload);
        }
        let r = b.send().await.unwrap();
        assert_eq!(r.status(), StatusCode::FORBIDDEN);
    }

    // GET succeeds without X-Orqis-Client
    let (st_h, val_h, _) = srv.req(Method::GET, "/api/health", None, false).await;
    assert_eq!(st_h, StatusCode::OK);
    assert_eq!(val_h["status"], "ok");

    // 2. CORS preflight & normal header echoing
    for allowed in [
        "http://localhost:5173",
        "http://127.0.0.1:5173",
        "null",
        "file://",
    ] {
        let pre = srv
            .client
            .request(Method::OPTIONS, format!("{}/api/health", srv.base()))
            .header("Origin", allowed)
            .header("Access-Control-Request-Method", "POST")
            .send()
            .await
            .unwrap();
        assert_eq!(pre.status(), StatusCode::OK);
        assert_eq!(
            pre.headers()
                .get("access-control-allow-origin")
                .unwrap()
                .to_str()
                .unwrap(),
            allowed
        );

        let get_res = srv
            .client
            .get(format!("{}/api/health", srv.base()))
            .header("Origin", allowed)
            .send()
            .await
            .unwrap();
        assert_eq!(
            get_res
                .headers()
                .get("access-control-allow-origin")
                .unwrap()
                .to_str()
                .unwrap(),
            allowed
        );
    }

    let bad_pre = srv
        .client
        .request(Method::OPTIONS, format!("{}/api/health", srv.base()))
        .header("Origin", "https://evil.example")
        .header("Access-Control-Request-Method", "POST")
        .send()
        .await
        .unwrap();
    assert_eq!(bad_pre.status(), StatusCode::BAD_REQUEST);
    assert!(bad_pre
        .headers()
        .get("access-control-allow-origin")
        .is_none());

    // 3. WebSocket `/ws`: disallowed origin -> 1008; allowed origin -> `hello` + live events
    let mut bad_ws = ws_connect_with_origin(&srv.ws_url("/ws"), Some("https://evil.example")).await;
    match bad_ws.next().await {
        Some(Ok(WsMessage::Close(Some(cf)))) => assert_eq!(u16::from(cf.code), 1008),
        other => panic!("expected Close(1008) on disallowed origin, got {other:?}"),
    }

    let mut ws = ws_connect_with_origin(&srv.ws_url("/ws"), Some("http://localhost:5173")).await;
    let first = match ws.next().await {
        Some(Ok(WsMessage::Text(txt))) => serde_json::from_str::<Value>(&txt).unwrap(),
        other => panic!("expected hello text frame, got {other:?}"),
    };
    assert_eq!(first["type"], "hello");
    assert!(first["data"]["version"].is_string());

    // Trigger chat via HTTP and verify live EventBus events stream over `/ws`
    let (chat_st, _) = srv
        .api(
            Method::POST,
            "/api/chat",
            Some(json!({"text": "Hello WS", "model": "small"})),
        )
        .await;
    assert_eq!(chat_st, StatusCode::ACCEPTED);

    let mut seen = HashSet::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !seen.contains("chat.done") && tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(WsMessage::Text(txt)))) =
            tokio::time::timeout(Duration::from_millis(500), ws.next()).await
        {
            let ev: Value = serde_json::from_str(&txt).unwrap();
            if let Some(t) = ev["type"].as_str() {
                seen.insert(t.to_string());
            }
        }
    }
    assert!(seen.contains("chat.started"));
    assert!(seen.contains("chat.done"));
    let _ = ws.close(None).await;

    // 4. WebSocket `/ws/assistant/audio`: invalid origin / bad token -> 1008; valid token + binary PCM16 rules
    let mut audio_bad_tok = ws_connect_with_origin(&srv.ws_url("/ws/assistant/audio"), None).await;
    audio_bad_tok
        .send(WsMessage::Text(
            json!({"token": "wrong"}).to_string().into(),
        ))
        .await
        .unwrap();
    match audio_bad_tok.next().await {
        Some(Ok(WsMessage::Close(Some(cf)))) => assert_eq!(u16::from(cf.code), 1008),
        other => panic!("expected Close(1008) for bad audio token, got {other:?}"),
    }

    let (st_start, start_val) = srv
        .api(
            Method::POST,
            "/api/assistant/start",
            Some(json!({"voice": true, "test_only": true})),
        )
        .await;
    assert_eq!(st_start, StatusCode::OK);
    let audio_token = start_val["audio_token"].as_str().unwrap().to_string();

    let mut audio_ws = ws_connect_with_origin(&srv.ws_url("/ws/assistant/audio"), None).await;
    audio_ws
        .send(WsMessage::Text(
            json!({"token": audio_token, "input_label": "TestMic"})
                .to_string()
                .into(),
        ))
        .await
        .unwrap();
    let ready_msg: Value = match audio_ws.next().await {
        Some(Ok(WsMessage::Text(txt))) => serde_json::from_str(&txt).unwrap(),
        other => panic!("expected audio ready frame, got {other:?}"),
    };
    assert_eq!(ready_msg["type"], "ready");

    // Valid even-length <=6400 PCM16 passes; odd-length closes with 1008
    audio_ws
        .send(WsMessage::Binary(vec![0u8; 640].into()))
        .await
        .unwrap();
    audio_ws
        .send(WsMessage::Binary(vec![0u8; 3].into()))
        .await
        .unwrap();
    let mut got_close_1008 = false;
    while let Ok(Some(Ok(msg))) =
        tokio::time::timeout(Duration::from_secs(2), audio_ws.next()).await
    {
        if let WsMessage::Close(Some(cf)) = msg {
            if u16::from(cf.code) == 1008 {
                got_close_1008 = true;
                break;
            }
        }
    }
    assert!(
        got_close_1008,
        "expected Close(1008) on invalid PCM16 length"
    );
    let _ = srv.api(Method::POST, "/api/assistant/stop", None).await;

    // 5. WebSocket `/ws/assistant/browser`: extension origin validation + 6-digit pairing + token reconnect + revoke
    let mut bad_ext = ws_connect_with_origin(
        &srv.ws_url("/ws/assistant/browser"),
        Some("https://evil.example"),
    )
    .await;
    match bad_ext.next().await {
        Some(Ok(WsMessage::Close(Some(cf)))) => assert_eq!(u16::from(cf.code), 1008),
        other => panic!("expected Close(1008) for non-extension origin, got {other:?}"),
    }

    let (_, pair_val) = srv
        .api(Method::POST, "/api/assistant/browser/pair", None)
        .await;
    let code = pair_val["code"].as_str().unwrap().to_string();
    assert_eq!(code.len(), 6);

    let ext_orig = Some("chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    let mut ext_ws = ws_connect_with_origin(&srv.ws_url("/ws/assistant/browser"), ext_orig).await;
    ext_ws
        .send(WsMessage::Text(
            json!({"code": code, "name": "OrqisExt"}).to_string().into(),
        ))
        .await
        .unwrap();
    let conn_frame: Value = match ext_ws.next().await {
        Some(Ok(WsMessage::Text(txt))) => serde_json::from_str(&txt).unwrap(),
        other => panic!("expected connected frame, got {other:?}"),
    };
    assert_eq!(conn_frame["type"], "connected");
    let tok = conn_frame["token"].as_str().unwrap().to_string();
    let _ = ext_ws.close(None).await;

    // Reconnect using issued token
    let mut ext_ws2 = ws_connect_with_origin(&srv.ws_url("/ws/assistant/browser"), ext_orig).await;
    ext_ws2
        .send(WsMessage::Text(
            json!({"token": tok, "name": "OrqisExt"}).to_string().into(),
        ))
        .await
        .unwrap();
    let conn_frame2: Value = match ext_ws2.next().await {
        Some(Ok(WsMessage::Text(txt))) => serde_json::from_str(&txt).unwrap(),
        other => panic!("expected reconnect connected frame, got {other:?}"),
    };
    assert_eq!(conn_frame2["token"], tok);

    let (rev_st, rev_val) = srv
        .api(Method::DELETE, "/api/assistant/browser", None)
        .await;
    assert_eq!(rev_st, StatusCode::OK);
    assert_eq!(rev_val["revoked"], true);

    srv.stop().await;
}

// ===============================================================================================
// 2. All 84 HTTP Routes Parity (`test_routes_parity.py`)
// ===============================================================================================

#[tokio::test]
async fn routes_parity_exercises_all_84_http_routes() {
    let srv = TestServer::start_with_fixture_data("routes_parity", false).await;
    let ws_root = srv._tmp.path().join("workspace");
    fs::create_dir_all(&ws_root).unwrap();
    fs::write(ws_root.join("sample.txt"), "hello parity\n").unwrap();
    // Write a tiny valid PNG inside workspace for `/api/tools/file`
    let png_path = ws_root.join("tiny.png");
    fs::write(&png_path, b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR").unwrap();

    // ---- System (3) + Settings (2) ----
    assert_eq!(
        srv.api(Method::GET, "/api/health", None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::GET, "/api/system", None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::GET, "/api/resources", None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::GET, "/api/settings", None).await.0,
        StatusCode::OK
    );
    let (st_set, val_set) = srv
        .api(Method::PUT, "/api/settings", Some(json!({"threads": 6})))
        .await;
    assert_eq!(st_set, StatusCode::OK);
    assert_eq!(val_set["threads"], 6);

    // ---- Models, Catalog, Downloads & Storage (12) ----
    assert_eq!(
        srv.api(Method::GET, "/api/runtime", None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::GET, "/api/models", None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::POST, "/api/models/small/load", None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::POST, "/api/models/unknown/load", None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        srv.api(Method::POST, "/api/models/small/unload", None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::POST, "/api/models/small/profile", None)
            .await
            .0,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        srv.api(Method::POST, "/api/models/coding/profile", None)
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        srv.api(
            Method::PUT,
            "/api/models/small/config",
            Some(json!({"ctx": 4096}))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(
            Method::PUT,
            "/api/models/small/config",
            Some(json!({"ctx": 1}))
        )
        .await
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        srv.api(Method::POST, "/api/models/small/download", None)
            .await
            .0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        srv.api(Method::POST, "/api/models/coding/download", None)
            .await
            .0,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        srv.api(Method::GET, "/api/catalog", None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::POST, "/api/catalog/qwen3-0.6b/download", None)
            .await
            .0,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        srv.api(Method::DELETE, "/api/downloads/coding", None)
            .await
            .0,
        StatusCode::OK
    );
    let _ = srv
        .api(Method::DELETE, "/api/downloads/catalog:qwen3-0.6b", None)
        .await;

    let import_src = srv._tmp.path().join("imported-custom.gguf");
    fs::copy(srv.models_dir.join("Qwen3-1.7B-Q8_0.gguf"), &import_src).unwrap();
    assert_eq!(
        srv.api(
            Method::POST,
            "/api/models/import",
            Some(json!({"path": import_src.to_string_lossy()}))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(
            Method::POST,
            "/api/models/import",
            Some(json!({"path": "/nonexistent/nope.gguf"}))
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        srv.api(Method::GET, "/api/storage", None).await.0,
        StatusCode::OK
    );

    // ---- Chat & Conversations (8) ----
    assert_eq!(
        srv.api(Method::POST, "/api/chat", Some(json!({"text": ""})))
            .await
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (st_chat, chat_val) = srv
        .api(
            Method::POST,
            "/api/chat",
            Some(json!({"text": "Hello routes!", "model": "small"})),
        )
        .await;
    assert_eq!(st_chat, StatusCode::ACCEPTED);
    let conv_id = chat_val["conversation_id"].as_str().unwrap().to_string();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while srv.engine.chat.active().is_some() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    assert_eq!(
        srv.api(Method::POST, "/api/chat/cancel", None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::GET, "/api/chat/route?text=hello", None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::GET, "/api/chat/route", None).await.0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        srv.api(Method::GET, "/api/conversations", None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::GET, &format!("/api/conversations/{conv_id}"), None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::GET, "/api/conversations/missing-conv", None)
            .await
            .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        srv.api(
            Method::PATCH,
            &format!("/api/conversations/{conv_id}"),
            Some(json!({"title": "Renamed Title"}))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(
            Method::PATCH,
            &format!("/api/conversations/{conv_id}"),
            Some(json!({"title": ""}))
        )
        .await
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    assert_eq!(
        srv.api(
            Method::DELETE,
            &format!("/api/conversations/{conv_id}"),
            None
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::DELETE, "/api/conversations", None).await.0,
        StatusCode::OK
    );

    // ---- Projects (7) ----
    assert_eq!(
        srv.api(Method::POST, "/api/projects", Some(json!({"name": ""})))
            .await
            .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    let (st_proj, proj_val) = srv
        .api(
            Method::POST,
            "/api/projects",
            Some(json!({
                "name": "Route Project",
                "folder": ws_root.to_string_lossy(),
                "mode": "readwrite",
                "description": "desc",
                "instructions": "instr"
            })),
        )
        .await;
    assert_eq!(st_proj, StatusCode::CREATED);
    let proj_id = proj_val["id"].as_str().unwrap().to_string();
    assert_eq!(
        srv.api(Method::GET, "/api/projects", None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::GET, &format!("/api/projects/{proj_id}"), None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(
            Method::PUT,
            &format!("/api/projects/{proj_id}"),
            Some(json!({"description": "updated"}))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::GET, &format!("/api/projects/{proj_id}/files"), None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(
            Method::GET,
            &format!("/api/projects/{proj_id}/artifacts"),
            None
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::DELETE, &format!("/api/projects/{proj_id}"), None)
            .await
            .0,
        StatusCode::OK
    );

    // ---- Runs, Agents, Orchestration & Routing (14) ----
    let (st_run, run_val) = srv
        .api(
            Method::POST,
            "/api/runs",
            Some(json!({"prompt": "Summarize files", "approvals": false})),
        )
        .await;
    assert_eq!(st_run, StatusCode::ACCEPTED);
    let run_id = run_val["run"]["id"].as_str().unwrap().to_string();
    assert_eq!(
        srv.api(Method::GET, "/api/runs/active", None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::GET, &format!("/api/runs/{run_id}"), None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::POST, &format!("/api/runs/{run_id}/stop"), None)
            .await
            .0,
        StatusCode::OK
    );
    while srv.engine.orchestrator.active().is_some() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        srv.api(Method::POST, &format!("/api/runs/{run_id}/retry"), None)
            .await
            .0,
        StatusCode::ACCEPTED
    );
    while srv.engine.orchestrator.active().is_some() {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert_eq!(
        srv.api(
            Method::POST,
            &format!("/api/runs/{run_id}/steps/s1/checkpoint"),
            Some(json!({"approve": true}))
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );

    assert_eq!(
        srv.api(Method::GET, "/api/agents", None).await.0,
        StatusCode::OK
    );
    let (st_ag, ag_val) = srv
        .api(
            Method::POST,
            "/api/agents",
            Some(json!({"name": "Route Agent", "role": "Executor", "model": "small"})),
        )
        .await;
    assert_eq!(st_ag, StatusCode::CREATED);
    let ag_id = ag_val["id"].as_str().unwrap().to_string();
    assert_eq!(
        srv.api(
            Method::PUT,
            &format!("/api/agents/{ag_id}"),
            Some(json!({"name": "Route Agent 2"}))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::DELETE, &format!("/api/agents/{ag_id}"), None)
            .await
            .0,
        StatusCode::OK
    );

    let (orch_status, orch_body) = srv.api(Method::GET, "/api/orchestration", None).await;
    assert_eq!(orch_status, StatusCode::OK);
    assert!(orch_body["router_info"]
        .as_array()
        .is_some_and(|a| a.iter().any(|r| r["id"] == "greedy")));
    assert!(orch_body["policy_info"]
        .as_array()
        .is_some_and(|a| a.iter().any(|p| p["id"] == "lru")));
    assert_eq!(
        srv.api(
            Method::PUT,
            "/api/orchestration",
            Some(json!({"router": "static"}))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::GET, "/api/routing/stats", None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::DELETE, "/api/routing/stats", None).await.0,
        StatusCode::OK
    );

    // ---- Tools & Approvals (12) ----
    assert_eq!(
        srv.api(Method::GET, "/api/tools", None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(
            Method::PUT,
            "/api/tools/groups/fs.write",
            Some(json!({"permission": "allow", "enabled": true}))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(
            Method::POST,
            "/api/tools/roots",
            Some(json!({"path": ws_root.to_string_lossy(), "mode": "readwrite"}))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(
            Method::PUT,
            "/api/tools/settings",
            Some(json!({"snapshot": true}))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::POST, "/api/tools/sandbox/setup", None)
            .await
            .0,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        srv.api(Method::GET, "/api/tools/activity", None).await.0,
        StatusCode::OK
    );
    let (st_run_t, run_t_val) = srv
        .api(
            Method::POST,
            "/api/tools/run",
            Some(json!({"name": "write_file", "args": {"path": "sample.txt", "content": "v2\n"}})),
        )
        .await;
    assert_eq!(st_run_t, StatusCode::OK);
    let snap_id = run_t_val["snapshot"].as_str().unwrap().to_string();
    assert_eq!(
        srv.api(
            Method::POST,
            "/api/tools/snapshots/restore",
            Some(json!({"snapshot": snap_id}))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::GET, "/api/approvals", None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(
            Method::POST,
            "/api/approvals/unknown-id",
            Some(json!({"approve": true, "remember": false}))
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    let file_q = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("path", &png_path.to_string_lossy())
        .finish();
    assert_eq!(
        srv.api(Method::GET, &format!("/api/tools/file?{file_q}"), None)
            .await
            .0,
        StatusCode::OK
    );
    let root_q = url::form_urlencoded::Serializer::new(String::new())
        .append_pair("path", &ws_root.to_string_lossy())
        .finish();
    assert_eq!(
        srv.api(Method::DELETE, &format!("/api/tools/roots?{root_q}"), None)
            .await
            .0,
        StatusCode::OK
    );

    // ---- Images (9) ----
    assert_eq!(
        srv.api(Method::GET, "/api/images", None).await.0,
        StatusCode::OK
    );
    // Before image model is downloaded, generate returns 400 BadRequest
    assert_eq!(
        srv.api(
            Method::POST,
            "/api/images/generate",
            Some(json!({"prompt": "fox"}))
        )
        .await
        .0,
        StatusCode::BAD_REQUEST
    );
    assert_eq!(
        srv.api(Method::POST, "/api/images/setup", None).await.0,
        StatusCode::ACCEPTED
    );
    let img_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while !srv.engine.images.runtime_ready() && tokio::time::Instant::now() < img_deadline {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(
        srv.api(Method::POST, "/api/images/models/sd-turbo/download", None)
            .await
            .0,
        StatusCode::ACCEPTED
    );
    while !srv.engine.images.installed("sd-turbo") && tokio::time::Instant::now() < img_deadline {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(
        srv.api(Method::DELETE, "/api/images/models/sd-turbo/download", None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(
            Method::POST,
            "/api/images/generate",
            Some(json!({"prompt": "minimalist fox", "model": "sd-turbo", "steps": 1}))
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    while srv.engine.images.active().is_some() && tokio::time::Instant::now() < img_deadline {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(
        srv.api(
            Method::POST,
            "/api/images/chat",
            Some(json!({"text": "draw a tree", "model": "sd-turbo"}))
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    while srv.engine.images.active().is_some() && tokio::time::Instant::now() < img_deadline {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(
        srv.api(Method::POST, "/api/images/cancel", None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::GET, "/api/images/gallery", None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(
            Method::DELETE,
            "/api/images/gallery/nonexistent-image-id",
            None
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        srv.api(Method::DELETE, "/api/images/models/sd-turbo", None)
            .await
            .0,
        StatusCode::OK
    );

    // ---- Assistant (17) ----
    assert_eq!(
        srv.api(Method::GET, "/api/assistant/status", None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::GET, "/api/assistant/settings", None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(
            Method::PUT,
            "/api/assistant/settings",
            Some(json!({"wake_phrase": "Hey Orqis"}))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::POST, "/api/assistant/setup", None).await.0,
        StatusCode::ACCEPTED
    );
    assert_eq!(
        srv.api(Method::POST, "/api/assistant/setup/cancel", None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(
            Method::POST,
            "/api/assistant/start",
            Some(json!({"voice": false, "test_only": true}))
        )
        .await
        .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::POST, "/api/assistant/listen", None).await.0,
        StatusCode::CONFLICT
    );
    assert_eq!(
        srv.api(Method::POST, "/api/assistant/interrupt", None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::POST, "/api/assistant/stop", None).await.0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(
            Method::POST,
            "/api/assistant/turn",
            Some(json!({"text": ""}))
        )
        .await
        .0,
        StatusCode::UNPROCESSABLE_ENTITY
    );
    // Point assistant to installed `small` model so turn succeeds
    srv.engine.assistant.set_model_id("small");
    assert_eq!(
        srv.api(
            Method::POST,
            "/api/assistant/turn",
            Some(json!({"text": "Hello assistant"}))
        )
        .await
        .0,
        StatusCode::ACCEPTED
    );
    while srv.engine.assistant.active() {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let _ = srv.api(Method::POST, "/api/assistant/stop", None).await;
    assert_eq!(
        srv.api(Method::POST, "/api/assistant/voice/preview", None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::POST, "/api/assistant/browser/pair", None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::DELETE, "/api/assistant/browser", None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::GET, "/api/assistant/memories", None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(
            Method::PUT,
            "/api/assistant/memories/nope",
            Some(json!({"text": "x"}))
        )
        .await
        .0,
        StatusCode::NOT_FOUND
    );
    assert_eq!(
        srv.api(Method::DELETE, "/api/assistant/memories/nope", None)
            .await
            .0,
        StatusCode::OK
    );
    assert_eq!(
        srv.api(Method::DELETE, "/api/assistant/memories", None)
            .await
            .0,
        StatusCode::OK
    );

    srv.stop().await;
}

// ===============================================================================================
// 3. End-to-End API Flows (`test_api.py`)
// ===============================================================================================

#[tokio::test]
async fn api_end_to_end_chat_projects_runs_and_gallery() {
    let srv = TestServer::start_with_fixture_data("api_e2e", false).await;
    let folder = srv._tmp.path().join("proj_ws");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("metrics.csv"), "q,rev\nQ1,100\n").unwrap();

    // 1. Create project & verify files + artifacts
    let (st_p, p_val) = srv
        .api(
            Method::POST,
            "/api/projects",
            Some(json!({
                "name": "Q1 Revenue",
                "folder": folder.to_string_lossy(),
                "mode": "readwrite"
            })),
        )
        .await;
    assert_eq!(st_p, StatusCode::CREATED);
    let pid = p_val["id"].as_str().unwrap().to_string();

    let (st_files, files_val) = srv
        .api(Method::GET, &format!("/api/projects/{pid}/files"), None)
        .await;
    assert_eq!(st_files, StatusCode::OK);
    assert!(!files_val["tree"].as_array().unwrap().is_empty());

    // 2. Chat inside project -> completes and attaches to project
    let (st_c, c_val) = srv
        .api(
            Method::POST,
            "/api/chat",
            Some(json!({"text": "Hi!", "model": "auto", "project_id": pid})),
        )
        .await;
    assert_eq!(st_c, StatusCode::ACCEPTED);
    let cid = c_val["conversation_id"].as_str().unwrap().to_string();
    while srv.engine.chat.active().is_some() {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    let (st_detail, detail) = srv
        .api(Method::GET, &format!("/api/conversations/{cid}"), None)
        .await;
    assert_eq!(st_detail, StatusCode::OK);
    assert_eq!(detail["project"], pid);
    assert_eq!(detail["messages"].as_array().unwrap().len(), 2);

    // 3. Setup + download + generate image inside project -> appears in project gallery
    srv.api(Method::POST, "/api/images/setup", None).await;
    while !srv.engine.images.runtime_ready() {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    srv.api(Method::POST, "/api/images/models/sd-turbo/download", None)
        .await;
    while !srv.engine.images.installed("sd-turbo") {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let (st_gen, _) = srv
        .api(
            Method::POST,
            "/api/images/generate",
            Some(json!({
                "prompt": "clean chart icon",
                "model": "sd-turbo",
                "project_id": pid
            })),
        )
        .await;
    assert_eq!(st_gen, StatusCode::ACCEPTED);
    while srv.engine.images.active().is_some() {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let (st_gal, gal) = srv
        .api(
            Method::GET,
            &format!("/api/images/gallery?project={pid}"),
            None,
        )
        .await;
    assert_eq!(st_gal, StatusCode::OK);
    let gallery_items = gal["images"].as_array().unwrap();
    assert_eq!(gallery_items.len(), 1);
    let img_id = gallery_items[0]["id"].as_str().unwrap().to_string();
    let img_path = gallery_items[0]["path"].as_str().unwrap().to_string();
    assert!(std::path::Path::new(&img_path).exists());

    let (st_del, del_body) = srv
        .api(
            Method::DELETE,
            &format!("/api/images/gallery/{img_id}"),
            None,
        )
        .await;
    assert_eq!(st_del, StatusCode::OK);
    assert_eq!(del_body["deleted"], img_id);
    assert!(!std::path::Path::new(&img_path).exists());

    let (st_del2, _) = srv
        .api(
            Method::DELETE,
            &format!("/api/images/gallery/{img_id}"),
            None,
        )
        .await;
    assert_eq!(st_del2, StatusCode::NOT_FOUND);

    let (st_gal2, gal2) = srv
        .api(
            Method::GET,
            &format!("/api/images/gallery?project={pid}"),
            None,
        )
        .await;
    assert_eq!(st_gal2, StatusCode::OK);
    assert!(gal2["images"].as_array().unwrap().is_empty());

    srv.stop().await;
}

// ===============================================================================================
// 4. Events Contract & Golden `.orqis/` Storage Roundtrip (`test_events_and_storage.py`)
// ===============================================================================================

#[tokio::test]
async fn events_and_golden_orqis_data_storage_roundtrip() {
    assert_eq!(PUBLISHED_EVENT_TYPES.len(), 50);

    // Copy tests/fixtures/orqis_data/ (which includes orqis.db + JSON files) into isolated server
    let srv = TestServer::start_with_fixture_data("golden_storage", true).await;

    // 1. Pre-existing SQLite fixture conversations load cleanly through HTTP API
    let (st_convs, convs_val) = srv.api(Method::GET, "/api/conversations", None).await;
    assert_eq!(st_convs, StatusCode::OK);
    assert!(!convs_val["conversations"].as_array().unwrap().is_empty());

    // 2. Also verify pre-M4 fixture DB migration (`orqis_pre_m4.db`) inside Engine::create_with_dirs
    let mig_tmp = TempDir::new("pre_m4_srv");
    let mig_cfg = mig_tmp.path().join("configs");
    copy_dir_recursive(&srv.cfg_dir, &mig_cfg);
    let mig_data = mig_tmp.path().join("data");
    fs::create_dir_all(&mig_data).unwrap();
    fs::copy(
        repo_root()
            .join("tests")
            .join("fixtures")
            .join("orqis_data")
            .join("orqis_pre_m4.db"),
        mig_data.join("orqis.db"),
    )
    .unwrap();
    let mig_models = mig_tmp.path().join("models");
    seed_models_dir(&mig_models);
    let mig_eng = Engine::create_with_dirs(mig_cfg, mig_data.clone(), mig_models).unwrap();
    assert!(!mig_eng
        .history
        .list_conversations(None, None, 50, None)
        .unwrap()
        .is_empty());
    drop(mig_eng);
    {
        let conn = Connection::open(mig_data.join("orqis.db")).unwrap();
        let mut cols = Vec::new();
        let mut stmt = conn.prepare("PRAGMA table_info(messages)").unwrap();
        for r in stmt.query_map([], |row| row.get::<_, String>(1)).unwrap() {
            cols.push(r.unwrap());
        }
        assert!(cols.contains(&"tool_calls".to_string()));
    }

    // 3. Connect `/ws` and verify mutations persist to `.orqis/*.json` AND emit EventBus events
    let mut ws = ws_connect_with_origin(&srv.ws_url("/ws"), None).await;
    let _ = ws.next().await; // consume hello

    srv.api(Method::PUT, "/api/settings", Some(json!({"threads": 12})))
        .await;
    srv.api(
        Method::PUT,
        "/api/orchestration",
        Some(json!({"router": "static", "preload": false})),
    )
    .await;
    srv.api(
        Method::PUT,
        "/api/tools/settings",
        Some(json!({"snapshot": false})),
    )
    .await;

    let mut ev_names = HashSet::new();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while ev_names.len() < 2 && tokio::time::Instant::now() < deadline {
        if let Ok(Some(Ok(WsMessage::Text(txt)))) =
            tokio::time::timeout(Duration::from_millis(250), ws.next()).await
        {
            let v: Value = serde_json::from_str(&txt).unwrap();
            if let Some(t) = v["type"].as_str() {
                ev_names.insert(t.to_string());
            }
        }
    }
    assert!(ev_names.contains("settings.changed"));

    let data_dir = srv.data_dir.clone();
    let cfg_dir = srv.cfg_dir.clone();
    let models_dir = srv.models_dir.clone();
    let _tmp_keep = srv.stop().await;

    // Inspect persisted `.orqis/` JSON files on disk & restart Engine to verify roundtrip
    let settings_disk: Value =
        serde_json::from_str(&fs::read_to_string(data_dir.join("settings.json")).unwrap()).unwrap();
    assert_eq!(settings_disk["threads"], 12);
    let orch_disk: Value =
        serde_json::from_str(&fs::read_to_string(data_dir.join("orchestration.json")).unwrap())
            .unwrap();
    assert_eq!(orch_disk["router"], "static");
    assert_eq!(orch_disk["preload"], false);

    let eng2 = Engine::create_with_dirs(cfg_dir, data_dir, models_dir).unwrap();
    assert_eq!(eng2.settings.view().threads, 12);
    assert_eq!(eng2.orchestrator.config_view().router, "static");
    assert!(!eng2.orchestrator.config_view().preload);
    assert!(!eng2.tools.view().snapshot);
}
