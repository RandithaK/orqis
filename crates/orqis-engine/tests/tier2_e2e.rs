use futures_util::StreamExt;
use rusqlite::Connection;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{BufRead, BufReader, Write};
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio_tungstenite::connect_async;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::HeaderValue;
use tokio_tungstenite::tungstenite::Message;

const EXT_ORIGIN: &str = "chrome-extension://abcdefghijklmnopabcdefghijklmnop";
const CLIENT_HEADER: &str = "tier2-e2e";

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);
static USED_PORTS: OnceLock<Mutex<HashSet<u16>>> = OnceLock::new();

struct TempTestDir {
    path: PathBuf,
}

impl TempTestDir {
    fn new(label: &str) -> Self {
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!(
            "orqis_tier2_{label}_{}_{}",
            std::process::id(),
            seq
        ));
        fs::create_dir_all(&dir).expect("create temp test dir");
        Self { path: dir }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempTestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

struct EngineProcess {
    child: Child,
    base_url: String,
    ws_base_url: String,
    log_path: PathBuf,
}

impl EngineProcess {
    async fn spawn(
        workdir: &Path,
        data_dir: PathBuf,
        models_dir: PathBuf,
        config_dir: PathBuf,
        extra_args: &[String],
        extra_env: &[(&str, &str)],
    ) -> Self {
        fs::create_dir_all(&data_dir).expect("create data_dir");
        fs::create_dir_all(&models_dir).expect("create models_dir");
        fs::create_dir_all(&config_dir).expect("create config_dir");

        let client = reqwest::Client::builder()
            .timeout(Duration::from_secs(2))
            .build()
            .expect("build reqwest client");

        'attempt: for attempt in 1..=5 {
            let port = free_port();
            let log_path = workdir.join(format!("orqis-engine-{port}.log"));
            let stdout_file = File::create(&log_path).expect("create engine log file");
            let stderr_file = stdout_file.try_clone().expect("clone engine log file");

            let mut cmd = Command::new(engine_bin_path());
            cmd.arg("--host")
                .arg("127.0.0.1")
                .arg("--port")
                .arg(port.to_string())
                .args(extra_args)
                .env("ORQIS_DATA_DIR", &data_dir)
                .env("ORQIS_MODELS_DIR", &models_dir)
                .env("ORQIS_CONFIG_DIR", &config_dir)
                .env("ORQIS_BACKEND_PORT", port.to_string())
                .env("ORQIS_TEST_FAKES", "1")
                .stdin(Stdio::null())
                .stdout(Stdio::from(stdout_file))
                .stderr(Stdio::from(stderr_file));

            for (k, v) in extra_env {
                cmd.env(k, v);
            }

            let mut child = cmd.spawn().expect("spawn orqis-engine subprocess");
            let base_url = format!("http://127.0.0.1:{port}");
            let ws_base_url = format!("ws://127.0.0.1:{port}");

            let deadline = Instant::now() + Duration::from_secs(25);
            #[allow(unused_assignments)]
            let mut last_err = String::new();
            loop {
                if let Some(status) = child.try_wait().expect("poll engine child") {
                    let log = fs::read_to_string(&log_path).unwrap_or_default();
                    if attempt < 5 && is_addr_in_use(&log) {
                        continue 'attempt;
                    }
                    panic!(
                        "orqis-engine exited early with {status} before /api/health ready.\nLog:\n{log}"
                    );
                }
                match client.get(format!("{base_url}/api/health")).send().await {
                    Ok(resp) if resp.status().is_success() => {
                        let body: Value = resp.json().await.expect("parse /api/health JSON");
                        assert_eq!(body["status"], "ok");
                        assert!(
                            body["version"].as_str().is_some_and(|v| !v.is_empty()),
                            "expected non-empty version in /api/health: {body}"
                        );
                        return Self {
                            child,
                            base_url,
                            ws_base_url,
                            log_path,
                        };
                    }
                    Ok(resp) => {
                        last_err = format!("HTTP {}", resp.status());
                    }
                    Err(err) => {
                        last_err = err.to_string();
                    }
                }
                if Instant::now() >= deadline {
                    let _ = child.kill();
                    let _ = child.wait();
                    let log = fs::read_to_string(&log_path).unwrap_or_default();
                    panic!(
                        "Timed out waiting for {base_url}/api/health ({last_err}).\nLog:\n{log}"
                    );
                }
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
        }

        unreachable!("exhausted port retry attempts")
    }

    fn ws_url(&self, path: &str) -> String {
        format!("{}{path}", self.ws_base_url)
    }

    fn url(&self, path: &str) -> String {
        format!("{}{path}", self.base_url)
    }

    fn terminate_gracefully(&mut self) {
        if self
            .child
            .try_wait()
            .expect("check child before stop")
            .is_some()
        {
            return;
        }

        #[cfg(unix)]
        {
            let pid = self.child.id().to_string();
            let status = Command::new("kill")
                .args(["-TERM", &pid])
                .status()
                .expect("send SIGTERM to orqis-engine");
            assert!(status.success(), "kill -TERM failed: {status}");
            let deadline = Instant::now() + Duration::from_secs(10);
            loop {
                if let Some(exit) = self.child.try_wait().expect("wait for orqis-engine exit") {
                    assert!(
                        exit.success(),
                        "expected clean exit after SIGTERM, got {exit}.\nLog:\n{}",
                        fs::read_to_string(&self.log_path).unwrap_or_default()
                    );
                    return;
                }
                if Instant::now() >= deadline {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    panic!(
                        "Timed out waiting for orqis-engine to exit after SIGTERM.\nLog:\n{}",
                        fs::read_to_string(&self.log_path).unwrap_or_default()
                    );
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        }

        #[cfg(not(unix))]
        {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

impl Drop for EngineProcess {
    fn drop(&mut self) {
        if matches!(self.child.try_wait(), Ok(None)) {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
    }
}

fn workspace_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .expect("crates dir")
        .parent()
        .expect("workspace root")
        .to_path_buf()
}

fn engine_bin_path() -> PathBuf {
    if let Ok(override_bin) = std::env::var("ORQIS_ENGINE_BIN") {
        let trimmed = override_bin.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    PathBuf::from(env!("CARGO_BIN_EXE_orqis-engine"))
}

fn is_node_executable(candidate: &Path) -> bool {
    Command::new(candidate)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|s| s.success())
}

fn find_node_bin() -> PathBuf {
    if let Ok(override_bin) = std::env::var("ORQIS_NODE_BIN") {
        let p = PathBuf::from(override_bin.trim());
        if !p.as_os_str().is_empty() && is_node_executable(&p) {
            return p;
        }
    }
    let direct = Path::new("node");
    if is_node_executable(direct) {
        return direct.to_path_buf();
    }

    #[cfg(unix)]
    {
        if let Ok(home) = std::env::var("HOME") {
            let nvm_versions = Path::new(&home).join(".nvm/versions/node");
            if let Ok(entries) = fs::read_dir(&nvm_versions) {
                let mut candidates: Vec<PathBuf> = entries
                    .filter_map(|e| e.ok())
                    .map(|e| e.path().join("bin/node"))
                    .filter(|p| p.is_file())
                    .collect();
                candidates.sort();
                candidates.reverse();
                for cand in candidates {
                    if is_node_executable(&cand) {
                        return cand;
                    }
                }
            }
        }
        for fixed in [
            "/usr/local/bin/node",
            "/opt/homebrew/bin/node",
            "/usr/bin/node",
        ] {
            let p = Path::new(fixed);
            if p.is_file() && is_node_executable(p) {
                return p.to_path_buf();
            }
        }
    }

    #[cfg(windows)]
    {
        let p = Path::new(r"C:\Program Files\nodejs\node.exe");
        if p.is_file() && is_node_executable(p) {
            return p.to_path_buf();
        }
    }

    panic!(
        "Node.js binary not found on PATH (or NVM/standard locations); \
         Node.js is required for Tier 2 browser-extension E2E tests"
    );
}

fn is_addr_in_use(log: &str) -> bool {
    let lower = log.to_ascii_lowercase();
    lower.contains("address already in use")
        || lower.contains("os error 98")
        || lower.contains("os error 10048")
        || lower.contains("os error 48")
}

fn free_port() -> u16 {
    let used = USED_PORTS.get_or_init(|| Mutex::new(HashSet::new()));
    for _ in 0..64 {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
        let port = listener.local_addr().expect("read local addr").port();
        drop(listener);
        let mut guard = used.lock().unwrap_or_else(|e| e.into_inner());
        if guard.insert(port) {
            return port;
        }
    }
    panic!("Failed to allocate a unique ephemeral port after 64 attempts");
}

fn seed_configs_dir(target: &Path) {
    fs::create_dir_all(target).expect("create target configs dir");
    let root = workspace_root();
    let fixture_cfg = root.join("tests/fixtures/configs");
    let src = if fixture_cfg.join("models.yaml").is_file() {
        fixture_cfg
    } else {
        root.join("configs")
    };
    for entry in fs::read_dir(&src).expect("read configs dir") {
        let entry = entry.expect("config entry");
        let path = entry.path();
        if path.extension().and_then(|s| s.to_str()) == Some("yaml") {
            let name = path.file_name().expect("yaml filename");
            fs::copy(&path, target.join(name)).expect("copy config yaml");
        }
    }
    fs::write(
        target.join("hardware.yaml"),
        "gpu_index: 0\nvram_budget_gb: 8.0\nram_budget_gb: 32.0\nsample_interval_s: 0.15\nhistory_len: 90\n",
    )
    .expect("write fast hardware.yaml");
}

fn seed_models_dir(target: &Path) {
    fs::create_dir_all(target).expect("create target models dir");
    let fixtures_models = workspace_root().join("tests/fixtures/models");
    fs::copy(
        fixtures_models.join("small.gguf"),
        target.join("Qwen3-1.7B-Q8_0.gguf"),
    )
    .expect("copy small.gguf fixture");
    fs::copy(
        fixtures_models.join("big.gguf"),
        target.join("Qwen3-4B-Q4_K_M.gguf"),
    )
    .expect("copy big.gguf fixture");
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("create dst dir");
    for entry in fs::read_dir(src).expect("read src dir") {
        let entry = entry.expect("dir entry");
        let ty = entry.file_type().expect("file type");
        let from = entry.path();
        let to = dst.join(entry.file_name());
        if ty.is_dir() {
            copy_dir_recursive(&from, &to);
        } else if ty.is_file() {
            fs::copy(&from, &to).expect("copy file");
        }
    }
}

fn api_client() -> reqwest::Client {
    let mut headers = reqwest::header::HeaderMap::new();
    headers.insert(
        "X-Orqis-Client",
        reqwest::header::HeaderValue::from_static(CLIENT_HEADER),
    );
    reqwest::Client::builder()
        .default_headers(headers)
        .timeout(Duration::from_secs(10))
        .build()
        .expect("build api reqwest client")
}

async fn poll_until<F, Fut, T>(desc: &str, timeout: Duration, mut f: F) -> T
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = Option<T>>,
{
    let deadline = Instant::now() + timeout;
    loop {
        if let Some(val) = f().await {
            return val;
        }
        if Instant::now() >= deadline {
            panic!("Timed out waiting for {desc}");
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

// ---- Test 1: Engine boot, HTTP/WS security, /ws hello & live EventBus updates --------------------

#[tokio::test]
async fn engine_boot_ws_hello_and_eventbus_updates() {
    let tmp = TempTestDir::new("ws_hello");
    let data_dir = tmp.path().join("data");
    let models_dir = tmp.path().join("models");
    let config_dir = tmp.path().join("configs");
    seed_configs_dir(&config_dir);
    seed_models_dir(&models_dir);

    let mut engine =
        EngineProcess::spawn(tmp.path(), data_dir, models_dir, config_dir, &[], &[]).await;

    let raw_client = reqwest::Client::new();
    let forbidden = raw_client
        .put(engine.url("/api/settings"))
        .json(&json!({ "threads": 4 }))
        .send()
        .await
        .expect("send unauthenticated PUT /api/settings");
    assert_eq!(forbidden.status(), reqwest::StatusCode::FORBIDDEN);

    let mut bad_ws_req = engine
        .ws_url("/ws")
        .into_client_request()
        .expect("build bad origin ws request");
    bad_ws_req
        .headers_mut()
        .insert("Origin", HeaderValue::from_static("https://evil.example"));
    if let Ok((mut bad_ws, _)) = connect_async(bad_ws_req).await {
        let first = tokio::time::timeout(Duration::from_secs(5), bad_ws.next())
            .await
            .expect("close timeout");
        match first {
            Some(Ok(Message::Close(Some(frame)))) => {
                assert_eq!(u16::from(frame.code), 1008);
            }
            other => panic!("expected WS close 1008 for foreign origin, got {other:?}"),
        }
    }

    let (mut ws, _) = connect_async(engine.ws_url("/ws"))
        .await
        .expect("connect to /ws");

    let hello_msg = tokio::time::timeout(Duration::from_secs(5), ws.next())
        .await
        .expect("hello timeout")
        .expect("hello stream item")
        .expect("hello ws frame");
    let hello: Value =
        serde_json::from_str(hello_msg.to_text().expect("hello text")).expect("parse hello JSON");
    assert_eq!(hello["type"], "hello");
    assert!(hello["data"]["version"]
        .as_str()
        .is_some_and(|v| !v.is_empty()));
    assert_eq!(hello["data"]["system"]["gpu"]["name"], "Fake RTX");
    assert!(hello["data"]["history"].is_array());

    let client = api_client();
    let put_settings = client
        .put(engine.url("/api/settings"))
        .json(&json!({ "threads": 4 }))
        .send()
        .await
        .expect("PUT /api/settings");
    assert_eq!(put_settings.status(), reqwest::StatusCode::OK);

    let create_proj = client
        .post(engine.url("/api/projects"))
        .json(&json!({ "name": "Tier2 WS Project" }))
        .send()
        .await
        .expect("POST /api/projects");
    assert_eq!(create_proj.status(), reqwest::StatusCode::CREATED);

    let start_chat = client
        .post(engine.url("/api/chat"))
        .json(&json!({ "text": "Say hi", "model": "small" }))
        .send()
        .await
        .expect("POST /api/chat");
    assert_eq!(start_chat.status(), reqwest::StatusCode::ACCEPTED);

    let wanted: HashSet<&str> = [
        "resources.sample",
        "settings.changed",
        "projects.changed",
        "chat.started",
        "chat.delta",
        "chat.done",
    ]
    .into_iter()
    .collect();
    let mut seen: HashSet<String> = HashSet::new();
    let deadline = Instant::now() + Duration::from_secs(12);
    while seen.len() < wanted.len() {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(
            !remaining.is_zero(),
            "Timed out waiting for WS events; saw {seen:?}"
        );
        let next_msg = tokio::time::timeout(remaining, ws.next())
            .await
            .expect("WS event recv timeout")
            .expect("WS stream open")
            .expect("WS frame ok");
        let Message::Text(txt) = next_msg else {
            continue;
        };
        let ev: Value = serde_json::from_str(txt.as_str()).expect("parse EventBus JSON");
        let ev_type = ev["type"].as_str().expect("event type").to_string();
        assert!(ev["ts"].as_f64().is_some(), "missing ts on {ev}");
        assert!(ev.get("data").is_some(), "missing data on {ev}");
        if ev_type == "resources.sample" {
            assert_eq!(ev["data"]["gpu_util_percent"], 42.0);
        }
        if wanted.contains(ev_type.as_str()) {
            seen.insert(ev_type);
        }
    }

    let _ = ws.close(None).await;
    engine.terminate_gracefully();
}

// ---- Test 2: Real Node + apps/browser-extension/background.js over /ws/assistant/browser -------

const NODE_BROWSER_HARNESS: &str = r#"
'use strict';
const crypto = require('node:crypto');
const fs = require('node:fs');
const http = require('node:http');
const readline = require('node:readline');
const vm = require('node:vm');

const EXT_ORIGIN = 'chrome-extension://abcdefghijklmnopabcdefghijklmnop';
const WS_GUID = '258EAFA5-E914-47DA-95CA-C5AB0DC85B11';

class ExtensionWebSocket {
  static CONNECTING = 0;
  static OPEN = 1;
  static CLOSING = 2;
  static CLOSED = 3;

  constructor(rawUrl) {
    this.url = rawUrl;
    this.readyState = ExtensionWebSocket.CONNECTING;
    this.onopen = null;
    this.onmessage = null;
    this.onclose = null;
    this.onerror = null;
    this._socket = null;
    this._buf = Buffer.alloc(0);
    this._fragChunks = [];
    this._fragOpcode = 0;
    this._closeEmitted = false;
    this._closeCode = 1006;

    const parsed = new URL(rawUrl);
    const key = crypto.randomBytes(16).toString('base64');
    const expectedAccept = crypto.createHash('sha1').update(key + WS_GUID).digest('base64');

    const req = http.request({
      host: parsed.hostname,
      port: Number(parsed.port),
      path: parsed.pathname + parsed.search,
      method: 'GET',
      headers: {
        Connection: 'Upgrade',
        Upgrade: 'websocket',
        'Sec-WebSocket-Version': '13',
        'Sec-WebSocket-Key': key,
        Origin: EXT_ORIGIN,
      },
    });

    req.on('upgrade', (res, socket, head) => {
      const accept = res.headers['sec-websocket-accept'];
      if (accept !== expectedAccept) {
        socket.destroy();
        this._fail(new Error('Invalid Sec-WebSocket-Accept'));
        return;
      }
      this._socket = socket;
      this.readyState = ExtensionWebSocket.OPEN;
      if (head && head.length > 0) {
        this._buf = Buffer.from(head);
      }
      socket.on('data', chunk => {
        this._buf = Buffer.concat([this._buf, chunk]);
        this._drainFrames();
      });
      socket.on('close', () => {
        this._emitClose(this._closeCode);
      });
      socket.on('error', err => {
        this.onerror?.(err);
      });
      this.onopen?.();
      this._drainFrames();
    });

    req.on('response', res => {
      res.resume();
      this._fail(new Error(`WebSocket HTTP rejection: ${res.statusCode}`));
    });

    req.on('error', err => {
      this._fail(err);
    });

    req.end();
  }

  _fail(err) {
    this.onerror?.(err);
    this._emitClose(1006);
  }

  _emitClose(code) {
    if (this._closeEmitted) return;
    this._closeEmitted = true;
    this.readyState = ExtensionWebSocket.CLOSED;
    this.onclose?.({ code });
  }

  _sendFrame(opcode, payloadBuf) {
    if (!this._socket || this._socket.destroyed) return;
    const len = payloadBuf.length;
    let header;
    if (len < 126) {
      header = Buffer.alloc(2);
      header[0] = 0x80 | opcode;
      header[1] = 0x80 | len;
    } else if (len < 65536) {
      header = Buffer.alloc(4);
      header[0] = 0x80 | opcode;
      header[1] = 0x80 | 126;
      header.writeUInt16BE(len, 2);
    } else {
      header = Buffer.alloc(10);
      header[0] = 0x80 | opcode;
      header[1] = 0x80 | 127;
      header.writeBigUInt64BE(BigInt(len), 2);
    }
    const mask = crypto.randomBytes(4);
    const masked = Buffer.allocUnsafe(len);
    for (let i = 0; i < len; i++) {
      masked[i] = payloadBuf[i] ^ mask[i & 3];
    }
    this._socket.write(Buffer.concat([header, mask, masked]));
  }

  send(data) {
    if (this.readyState !== ExtensionWebSocket.OPEN) return;
    this._sendFrame(0x1, Buffer.from(String(data), 'utf8'));
  }

  close(code = 1000) {
    if (this.readyState >= ExtensionWebSocket.CLOSING) return;
    this.readyState = ExtensionWebSocket.CLOSING;
    this._closeCode = code;
    if (this._socket && !this._socket.destroyed) {
      const payload = Buffer.alloc(2);
      payload.writeUInt16BE(code, 0);
      this._sendFrame(0x8, payload);
      this._socket.end();
    }
    this._emitClose(code);
  }

  _drainFrames() {
    while (this._buf.length >= 2) {
      const b0 = this._buf[0];
      const b1 = this._buf[1];
      const fin = (b0 & 0x80) !== 0;
      const opcode = b0 & 0x0f;
      const masked = (b1 & 0x80) !== 0;
      let len = b1 & 0x7f;
      let offset = 2;

      if (len === 126) {
        if (this._buf.length < offset + 2) return;
        len = this._buf.readUInt16BE(offset);
        offset += 2;
      } else if (len === 127) {
        if (this._buf.length < offset + 8) return;
        len = Number(this._buf.readBigUInt64BE(offset));
        offset += 8;
      }

      let maskKey = null;
      if (masked) {
        if (this._buf.length < offset + 4) return;
        maskKey = this._buf.subarray(offset, offset + 4);
        offset += 4;
      }
      if (this._buf.length < offset + len) return;

      let payload = Buffer.from(this._buf.subarray(offset, offset + len));
      this._buf = this._buf.subarray(offset + len);
      if (maskKey) {
        for (let i = 0; i < payload.length; i++) payload[i] ^= maskKey[i & 3];
      }

      if (opcode === 0x8) {
        const code = payload.length >= 2 ? payload.readUInt16BE(0) : 1000;
        this._closeCode = code;
        if (this.readyState === ExtensionWebSocket.OPEN) {
          this.readyState = ExtensionWebSocket.CLOSING;
          this._sendFrame(0x8, payload.subarray(0, 2));
        }
        this._socket?.end();
        this._emitClose(code);
        return;
      }
      if (opcode === 0x9) {
        this._sendFrame(0xA, payload);
        continue;
      }
      if (opcode === 0xA) {
        continue;
      }

      if (opcode === 0x0) {
        this._fragChunks.push(payload);
        if (fin) {
          const full = Buffer.concat(this._fragChunks);
          const origOp = this._fragOpcode;
          this._fragChunks = [];
          this._fragOpcode = 0;
          if (origOp === 0x1) {
            Promise.resolve(this.onmessage?.({ data: full.toString('utf8') })).catch(e => console.error(e));
          }
        }
      } else if (!fin) {
        this._fragOpcode = opcode;
        this._fragChunks = [payload];
      } else if (opcode === 0x1) {
        Promise.resolve(this.onmessage?.({ data: payload.toString('utf8') })).catch(e => console.error(e));
      }
    }
  }
}

function loadBackground(bgPath, initialStorage) {
  const source = fs.readFileSync(bgPath, 'utf8');
  const storage = new Map(Object.entries(initialStorage || {}));
  const tabs = new Map([
    [1, { id: 1, windowId: 7, title: 'Start Tab', url: 'https://example.com/start', active: true, incognito: false }],
  ]);
  let nextTabId = 100;
  const attachedTabs = new Set();
  const createdTabs = [];
  const updatedTabs = [];
  const debuggerCalls = [];
  const messageListeners = [];

  const chrome = {
    runtime: {
      onMessage: { addListener: fn => messageListeners.push(fn) },
      onStartup: { addListener: () => {} },
    },
    storage: {
      local: {
        get: async keys => {
          if (keys == null) return Object.fromEntries(storage.entries());
          if (Array.isArray(keys)) {
            const out = {};
            for (const k of keys) if (storage.has(k)) out[k] = storage.get(k);
            return out;
          }
          if (typeof keys === 'string') return storage.has(keys) ? { [keys]: storage.get(keys) } : {};
          const out = { ...keys };
          for (const k of Object.keys(keys)) if (storage.has(k)) out[k] = storage.get(k);
          return out;
        },
        set: async items => {
          for (const [k, v] of Object.entries(items)) storage.set(k, structuredClone(v));
        },
        remove: async keys => {
          for (const k of Array.isArray(keys) ? keys : [keys]) storage.delete(k);
        },
      },
    },
    tabs: {
      get: async tabId => {
        const t = tabs.get(tabId);
        if (!t) throw new Error(`No tab with id: ${tabId}`);
        return { ...t };
      },
      create: async props => {
        const tab = {
          id: ++nextTabId,
          windowId: 7,
          title: props.url,
          url: props.url,
          active: Boolean(props.active),
          incognito: false,
        };
        tabs.set(tab.id, tab);
        createdTabs.push(structuredClone(props));
        return { ...tab };
      },
      query: async () => [...tabs.values()].map(t => ({ ...t })),
      update: async (tabId, props) => {
        const t = tabs.get(tabId);
        if (!t) throw new Error(`No tab with id: ${tabId}`);
        Object.assign(t, structuredClone(props));
        updatedTabs.push({ tabId, props: structuredClone(props) });
        return { ...t };
      },
    },
    windows: {
      update: async (windowId, props) => ({ id: windowId, ...props }),
    },
    alarms: {
      create: () => {},
      onAlarm: { addListener: () => {} },
    },
    debugger: {
      attach: async ({ tabId }, version) => {
        if (version !== '1.3') throw new Error('Unexpected debugger version');
        attachedTabs.add(tabId);
      },
      detach: async ({ tabId }) => {
        attachedTabs.delete(tabId);
      },
      sendCommand: async ({ tabId }, method, params = {}) => {
        debuggerCalls.push({ tabId, method, params: structuredClone(params) });
        return {};
      },
      onDetach: { addListener: () => {} },
      onEvent: { addListener: () => {} },
    },
  };

  const context = {
    chrome,
    WebSocket: ExtensionWebSocket,
    URL,
    atob,
    crypto,
    navigator: { userAgent: 'Mozilla/5.0 Chrome/130.0.0.0 Safari/537.36' },
    Date,
    setTimeout,
    clearTimeout,
    setInterval,
    clearInterval,
    console,
  };

  vm.runInNewContext(source, context);

  async function sendRuntimeMessage(message) {
    return await new Promise((resolve, reject) => {
      for (const listener of messageListeners) {
        let done = false;
        const ret = listener(message, {}, resp => {
          done = true;
          resolve(structuredClone(resp));
        });
        if (ret === true || done) return;
      }
      reject(new Error('No runtime listener handled message'));
    });
  }

  return {
    storage,
    tabs,
    attachedTabs,
    createdTabs,
    updatedTabs,
    debuggerCalls,
    sendRuntimeMessage,
  };
}

async function main() {
  const [, , mode, bgPath, storagePath, baseUrl, code] = process.argv;
  if (mode === 'pair') {
    const ext = loadBackground(bgPath, {});
    const res = await ext.sendRuntimeMessage({ type: 'pair', address: baseUrl, code });
    if (!res || !res.connected) {
      throw new Error(`Pairing failed: ${JSON.stringify(res)}`);
    }
    const persisted = {
      address: ext.storage.get('address'),
      token: ext.storage.get('token'),
    };
    fs.writeFileSync(storagePath, JSON.stringify(persisted, null, 2), 'utf8');
    console.log(JSON.stringify({ event: 'paired', token: persisted.token }));
    process.exit(0);
  }

  if (mode === 'reconnect') {
    const initial = JSON.parse(fs.readFileSync(storagePath, 'utf8'));
    const ext = loadBackground(bgPath, initial);
    const deadline = Date.now() + 10000;
    while (Date.now() < deadline) {
      const st = await ext.sendRuntimeMessage({ type: 'status' });
      if (st.connected) break;
      await new Promise(r => setTimeout(r, 25));
    }
    const finalStatus = await ext.sendRuntimeMessage({ type: 'status' });
    if (!finalStatus.connected) {
      throw new Error(`Reconnect failed: ${JSON.stringify(finalStatus)}`);
    }
    console.log(JSON.stringify({ event: 'ready' }));

    const rl = readline.createInterface({ input: process.stdin, crlfDelay: Infinity });
    const finish = () => {
      const report = {
        tabs: [...ext.tabs.values()],
        createdTabs: ext.createdTabs,
        updatedTabs: ext.updatedTabs,
        attachedTabs: [...ext.attachedTabs],
        debuggerCalls: ext.debuggerCalls,
      };
      fs.writeFileSync(`${storagePath}.report.json`, JSON.stringify(report, null, 2), 'utf8');
      process.exit(0);
    };
    rl.on('line', line => {
      if (line.trim() === 'quit') finish();
    });
    rl.on('close', finish);
    return;
  }

  throw new Error(`Unknown mode: ${mode}`);
}

main().catch(err => {
  console.error(err && err.stack ? err.stack : String(err));
  process.exit(1);
});
"#;

#[tokio::test]
async fn browser_extension_pair_reconnect_and_rpc_roundtrip() {
    let node_bin = find_node_bin();
    let tmp = TempTestDir::new("browser_ext");
    let data_dir = tmp.path().join("data");
    let models_dir = tmp.path().join("models");
    let config_dir = tmp.path().join("configs");
    seed_configs_dir(&config_dir);
    seed_models_dir(&models_dir);

    let script_path = tmp.path().join("fake_script.json");
    let scripted = json!([
        [{ "tool_calls": [{ "id": "call_tabs", "name": "browser_tabs", "arguments": {} }] }],
        [{ "tool_calls": [{ "id": "call_open", "name": "browser_open", "arguments": { "url": "https://example.org/tier2" } }] }],
        [{ "tool_calls": [{ "id": "call_nav", "name": "browser_navigate", "arguments": { "tab_id": 101, "url": "https://example.org/tier2-navigated" } }] }],
        [{ "content": "Browser tabs inspected, opened, and navigated." }]
    ]);
    fs::write(
        &script_path,
        serde_json::to_string_pretty(&scripted).expect("serialize fake script"),
    )
    .expect("write fake script");

    let script_env = script_path.to_string_lossy().into_owned();
    let mut engine = EngineProcess::spawn(
        tmp.path(),
        data_dir.clone(),
        models_dir,
        config_dir,
        &[],
        &[("ORQIS_FAKE_SCRIPT", &script_env)],
    )
    .await;

    let harness_path = tmp.path().join("browser_harness.cjs");
    fs::write(&harness_path, NODE_BROWSER_HARNESS).expect("write node harness");
    let bg_js_path = workspace_root().join("apps/browser-extension/background.js");
    let storage_path = tmp.path().join("chrome_storage.json");

    let client = api_client();

    // 1. Request 6-digit pairing code from engine.
    let pair_resp = client
        .post(engine.url("/api/assistant/browser/pair"))
        .send()
        .await
        .expect("POST /api/assistant/browser/pair");
    assert_eq!(pair_resp.status(), reqwest::StatusCode::OK);
    let pair_json: Value = pair_resp.json().await.expect("parse pair json");
    let code = pair_json["code"].as_str().expect("6-digit code");
    assert_eq!(code.len(), 6);
    assert!(code.chars().all(|c| c.is_ascii_digit()));

    // 2. Run Node harness executing real background.js to pair with orqis-engine.
    let pair_out = Command::new(&node_bin)
        .arg(&harness_path)
        .arg("pair")
        .arg(&bg_js_path)
        .arg(&storage_path)
        .arg(&engine.base_url)
        .arg(code)
        .output()
        .expect("run node pair harness");
    assert!(
        pair_out.status.success(),
        "Node pair harness failed: stdout={}, stderr={}",
        String::from_utf8_lossy(&pair_out.stdout),
        String::from_utf8_lossy(&pair_out.stderr)
    );
    let pair_stdout = String::from_utf8_lossy(&pair_out.stdout);
    let paired_line: Value = serde_json::from_str(pair_stdout.lines().last().expect("pair line"))
        .expect("parse pair stdout JSON");
    assert_eq!(paired_line["event"], "paired");
    let token = paired_line["token"].as_str().expect("issued browser token");
    assert!(token.len() >= 16);

    // 3. Verify .orqis/assistant-browser.json persistence and SHA-256 token digest.
    let browser_file = data_dir.join("assistant-browser.json");
    assert!(
        browser_file.is_file(),
        "expected assistant-browser.json at {}",
        browser_file.display()
    );
    let persisted: Value =
        serde_json::from_str(&fs::read_to_string(&browser_file).expect("read browser file"))
            .expect("parse assistant-browser.json");
    assert_eq!(persisted["origin"], EXT_ORIGIN);
    assert_eq!(persisted["name"], "Google Chrome");
    let expected_digest = hex::encode(Sha256::digest(token.as_bytes()));
    assert_eq!(persisted["digest"], expected_digest);

    // 4. Launch reconnect Node harness loading saved token via background.js startup reconnect().
    let mut reconn_child = Command::new(&node_bin)
        .arg(&harness_path)
        .arg("reconnect")
        .arg(&bg_js_path)
        .arg(&storage_path)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn node reconnect harness");

    let mut stdout_reader =
        BufReader::new(reconn_child.stdout.take().expect("node reconnect stdout"));
    let mut ready_line = String::new();
    stdout_reader
        .read_line(&mut ready_line)
        .expect("read node ready line");
    let ready_json: Value = serde_json::from_str(ready_line.trim()).expect("parse node ready JSON");
    assert_eq!(ready_json["event"], "ready");

    poll_until(
        "browser.connected == true",
        Duration::from_secs(5),
        || async {
            let st: Value = client
                .get(engine.url("/api/assistant/status"))
                .send()
                .await
                .ok()?
                .json()
                .await
                .ok()?;
            (st["browser"]["connected"] == true && st["browser"]["paired"] == true).then_some(st)
        },
    )
    .await;

    // 5. Run assistant setup + assistant turn to dispatch browser_tabs -> browser_open -> browser_navigate over WS.
    let setup_resp = client
        .post(engine.url("/api/assistant/setup"))
        .send()
        .await
        .expect("POST /api/assistant/setup");
    assert_eq!(setup_resp.status(), reqwest::StatusCode::ACCEPTED);
    poll_until("assistant setup done", Duration::from_secs(10), || async {
        let st: Value = client
            .get(engine.url("/api/assistant/status"))
            .send()
            .await
            .ok()?
            .json()
            .await
            .ok()?;
        (st["setup"]["state"] == "done").then_some(st)
    })
    .await;

    let turn_resp = client
        .post(engine.url("/api/assistant/turn"))
        .json(&json!({ "text": "Open https://example.org/tier2 and navigate it." }))
        .send()
        .await
        .expect("POST /api/assistant/turn");
    assert_eq!(turn_resp.status(), reqwest::StatusCode::ACCEPTED);
    let turn_json: Value = turn_resp.json().await.expect("parse turn JSON");
    let conv_id = turn_json["conversation_id"]
        .as_str()
        .expect("conversation_id");

    let completed_conv = poll_until(
        "assistant turn complete",
        Duration::from_secs(12),
        || async {
            let conv: Value = client
                .get(engine.url(&format!("/api/conversations/{conv_id}")))
                .send()
                .await
                .ok()?
                .json()
                .await
                .ok()?;
            let msgs = conv["messages"].as_array()?;
            let last = msgs.last()?;
            (last["status"] == "complete").then_some(conv)
        },
    )
    .await;

    let assistant_msg = completed_conv["messages"]
        .as_array()
        .expect("messages array")
        .last()
        .expect("assistant reply");
    assert_eq!(
        assistant_msg["content"],
        "Browser tabs inspected, opened, and navigated."
    );
    let tool_calls = assistant_msg["tool_calls"]
        .as_array()
        .expect("tool_calls array");
    let call_names: Vec<&str> = tool_calls
        .iter()
        .filter_map(|tc| tc["name"].as_str())
        .collect();
    assert_eq!(
        call_names,
        vec!["browser_tabs", "browser_open", "browser_navigate"]
    );
    for tc in tool_calls {
        assert_eq!(tc["status"], "ok", "expected ok tool call: {tc}");
    }

    // 6. Stop Node harness cleanly and inspect mocked Chrome tabs & debugger state.
    if let Some(mut stdin) = reconn_child.stdin.take() {
        let _ = writeln!(stdin, "quit");
        let _ = stdin.flush();
    }
    let reconn_status = reconn_child.wait().expect("wait for node reconnect exit");
    assert!(
        reconn_status.success(),
        "Node reconnect exited with {reconn_status}"
    );

    let report_path = PathBuf::from(format!("{}.report.json", storage_path.display()));
    let report: Value =
        serde_json::from_str(&fs::read_to_string(&report_path).expect("read node report"))
            .expect("parse node report JSON");
    assert_eq!(
        report["createdTabs"],
        json!([{ "url": "https://example.org/tier2", "active": true }])
    );
    assert_eq!(
        report["updatedTabs"],
        json!([{ "tabId": 101, "props": { "url": "https://example.org/tier2-navigated", "active": true } }])
    );
    assert!(
        report["attachedTabs"]
            .as_array()
            .expect("attachedTabs")
            .contains(&json!(101)),
        "expected chrome.debugger attached to tab 101: {report}"
    );

    // 7. Revoke browser pairing and verify cleanup.
    let revoke = client
        .delete(engine.url("/api/assistant/browser"))
        .send()
        .await
        .expect("DELETE /api/assistant/browser");
    assert_eq!(revoke.status(), reqwest::StatusCode::OK);
    assert!(!browser_file.exists());

    engine.terminate_gracefully();
}

// ---- Test 3: Real SQLite .orqis/orqis.db persistence across restart & crash recovery -----------

#[tokio::test]
async fn sqlite_persistence_across_engine_restart() {
    let tmp = TempTestDir::new("sqlite_restart");
    let data_dir = tmp.path().join("data");
    let models_dir = tmp.path().join("models");
    let config_dir = tmp.path().join("configs");
    seed_configs_dir(&config_dir);
    seed_models_dir(&models_dir);

    let script_path = tmp.path().join("memory_script.json");
    let memory_payload = json!({
        "preferences": [{
            "key": "ui_theme",
            "text": "User prefers dark mode",
            "evidence": "prefer dark mode",
            "confidence": 0.95
        }]
    })
    .to_string();
    let scripted = json!([
        [{ "content": "Chat persisted reply." }],
        [{ "content": "Noted, I will remember that." }],
        [{ "content": memory_payload }]
    ]);
    fs::write(
        &script_path,
        serde_json::to_string_pretty(&scripted).expect("serialize memory script"),
    )
    .expect("write memory script");

    let script_env = script_path.to_string_lossy().into_owned();
    let client = api_client();

    let (project_id, chat_conv_id, asst_conv_id);
    {
        let mut engine1 = EngineProcess::spawn(
            tmp.path(),
            data_dir.clone(),
            models_dir.clone(),
            config_dir.clone(),
            &[],
            &[("ORQIS_FAKE_SCRIPT", &script_env)],
        )
        .await;

        // Create a project via HTTP API.
        let proj_resp = client
            .post(engine1.url("/api/projects"))
            .json(&json!({
                "name": "Persistent SQLite Project",
                "description": "Survives engine restart",
                "instructions": "Keep outputs concise."
            }))
            .send()
            .await
            .expect("POST /api/projects");
        assert_eq!(proj_resp.status(), reqwest::StatusCode::CREATED);
        let proj_json: Value = proj_resp.json().await.expect("parse project JSON");
        project_id = proj_json["id"].as_str().expect("project id").to_string();

        // Create a chat conversation linked to the project and wait for completion.
        let chat_resp = client
            .post(engine1.url("/api/chat"))
            .json(&json!({
                "text": "Hello SQLite persistence",
                "model": "small",
                "project_id": project_id
            }))
            .send()
            .await
            .expect("POST /api/chat");
        assert_eq!(chat_resp.status(), reqwest::StatusCode::ACCEPTED);
        let chat_json: Value = chat_resp.json().await.expect("parse chat JSON");
        chat_conv_id = chat_json["conversation_id"]
            .as_str()
            .expect("chat conversation_id")
            .to_string();

        poll_until("chat reply complete", Duration::from_secs(10), || async {
            let conv: Value = client
                .get(engine1.url(&format!("/api/conversations/{chat_conv_id}")))
                .send()
                .await
                .ok()?
                .json()
                .await
                .ok()?;
            let last = conv["messages"].as_array()?.last()?;
            (last["status"] == "complete").then_some(conv)
        })
        .await;

        // Run assistant setup + turn so learn_memories writes an assistant_memories row via HTTP.
        let setup_resp = client
            .post(engine1.url("/api/assistant/setup"))
            .send()
            .await
            .expect("POST /api/assistant/setup");
        assert_eq!(setup_resp.status(), reqwest::StatusCode::ACCEPTED);
        poll_until("assistant setup done", Duration::from_secs(10), || async {
            let st: Value = client
                .get(engine1.url("/api/assistant/status"))
                .send()
                .await
                .ok()?
                .json()
                .await
                .ok()?;
            (st["setup"]["state"] == "done").then_some(st)
        })
        .await;

        let turn_resp = client
            .post(engine1.url("/api/assistant/turn"))
            .json(&json!({ "text": "Please remember that I always prefer dark mode." }))
            .send()
            .await
            .expect("POST /api/assistant/turn");
        assert_eq!(turn_resp.status(), reqwest::StatusCode::ACCEPTED);
        let turn_json: Value = turn_resp.json().await.expect("parse turn JSON");
        asst_conv_id = turn_json["conversation_id"]
            .as_str()
            .expect("asst conversation_id")
            .to_string();

        poll_until(
            "assistant memory learned",
            Duration::from_secs(10),
            || async {
                let mems: Value = client
                    .get(engine1.url("/api/assistant/memories"))
                    .send()
                    .await
                    .ok()?
                    .json()
                    .await
                    .ok()?;
                let arr = mems["memories"].as_array()?;
                arr.iter().find(|m| m["key"] == "ui_theme").cloned()
            },
        )
        .await;

        engine1.terminate_gracefully();
    }

    // Inspect .orqis/orqis.db directly using rusqlite while engine is stopped.
    let db_path = data_dir.join("orqis.db");
    assert!(
        db_path.is_file(),
        "expected orqis.db at {}",
        db_path.display()
    );
    {
        let conn = Connection::open(&db_path).expect("open orqis.db");
        let journal_mode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .expect("query journal_mode");
        assert_eq!(journal_mode.to_ascii_lowercase(), "wal");

        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type='table'")
            .expect("prepare tables query");
        let tables: HashSet<String> = stmt
            .query_map([], |r| r.get::<_, String>(0))
            .expect("query tables")
            .map(|r| r.expect("table name"))
            .collect();
        for expected in [
            "conversations",
            "messages",
            "runs",
            "projects",
            "assistant_memories",
        ] {
            assert!(
                tables.contains(expected),
                "missing table {expected}: {tables:?}"
            );
        }

        let proj_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM projects WHERE id = ?1",
                [&project_id],
                |r| r.get(0),
            )
            .expect("count projects");
        assert_eq!(proj_count, 1);

        let msg_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM messages WHERE conversation_id = ?1",
                [&chat_conv_id],
                |r| r.get(0),
            )
            .expect("count chat messages");
        assert_eq!(msg_count, 2);

        let mem_text: String = conn
            .query_row(
                "SELECT text FROM assistant_memories WHERE key = 'ui_theme'",
                [],
                |r| r.get(0),
            )
            .expect("query assistant memory");
        assert_eq!(mem_text, "User prefers dark mode");
    }

    // Restart engine on the same ORQIS_DATA_DIR and verify persisted records via HTTP API.
    let mut engine2 =
        EngineProcess::spawn(tmp.path(), data_dir, models_dir, config_dir, &[], &[]).await;

    let proj_after: Value = client
        .get(engine2.url(&format!("/api/projects/{project_id}")))
        .send()
        .await
        .expect("GET persisted project")
        .json()
        .await
        .expect("parse persisted project");
    assert_eq!(proj_after["name"], "Persistent SQLite Project");
    assert_eq!(proj_after["instructions"], "Keep outputs concise.");

    let chat_after: Value = client
        .get(engine2.url(&format!("/api/conversations/{chat_conv_id}")))
        .send()
        .await
        .expect("GET persisted chat conversation")
        .json()
        .await
        .expect("parse persisted chat");
    assert_eq!(chat_after["project"], project_id);
    assert_eq!(
        chat_after["messages"].as_array().expect("messages").len(),
        2
    );

    let asst_after = client
        .get(engine2.url(&format!("/api/conversations/{asst_conv_id}")))
        .send()
        .await
        .expect("GET persisted assistant conversation");
    assert_eq!(asst_after.status(), reqwest::StatusCode::OK);

    let mems_after: Value = client
        .get(engine2.url("/api/assistant/memories"))
        .send()
        .await
        .expect("GET persisted memories")
        .json()
        .await
        .expect("parse persisted memories");
    let mems = mems_after["memories"].as_array().expect("memories array");
    assert!(
        mems.iter()
            .any(|m| m["key"] == "ui_theme" && m["text"] == "User prefers dark mode"),
        "expected persisted ui_theme memory: {mems:?}"
    );

    engine2.terminate_gracefully();
}

// ---- Test 4: Golden .orqis/ fixture roundtrip & pre-M4 migration / crash recovery -------------

#[tokio::test]
async fn golden_orqis_fixture_roundtrip_and_crash_recovery() {
    let tmp = TempTestDir::new("golden_roundtrip");
    let models_dir = tmp.path().join("models");
    let config_dir = tmp.path().join("configs");
    seed_configs_dir(&config_dir);
    seed_models_dir(&models_dir);

    let fixtures_data = workspace_root().join("tests/fixtures/orqis_data");
    assert!(
        fixtures_data.join("orqis.db").is_file(),
        "missing golden fixture orqis.db"
    );
    assert!(
        fixtures_data.join("orqis_pre_m4.db").is_file(),
        "missing golden fixture orqis_pre_m4.db"
    );

    // Part A: Boot on a copy of tests/fixtures/orqis_data/ (11 JSON/JSONL files + golden orqis.db).
    let golden_copy = tmp.path().join("golden_data");
    copy_dir_recursive(&fixtures_data, &golden_copy);
    // Ensure a real PNG exists for a gallery entry to verify /api/images/gallery read parity.
    let seeded_png = golden_copy.join("scratch/golden-check.png");
    fs::create_dir_all(seeded_png.parent().expect("scratch parent")).expect("create scratch dir");
    fs::write(
        &seeded_png,
        b"\x89PNG\r\n\x1a\n\x00\x00\x00\rIHDR\x00\x00\x00\x01\x00\x00\x00\x01\x08\x02\x00\x00\x00\x90wS\xde",
    )
    .expect("write minimal png");
    let mut gallery_raw =
        fs::read_to_string(golden_copy.join("images/gallery.jsonl")).expect("read gallery.jsonl");
    gallery_raw.push_str(&format!(
        "{}\n",
        json!({
            "id": "img_golden_local",
            "path": seeded_png.to_string_lossy(),
            "prompt": "golden check",
            "negative_prompt": "",
            "width": 512,
            "height": 512,
            "steps": 1,
            "guidance": 0.0,
            "seed": 7,
            "model": "sd-turbo",
            "model_name": "SD-Turbo",
            "load_s": 0.1,
            "generate_s": 0.1,
            "device": "Fake",
            "source": "page",
            "created_at": 1765800300.0
        })
    ));
    fs::write(golden_copy.join("images/gallery.jsonl"), gallery_raw).expect("update gallery.jsonl");

    let client = api_client();
    {
        let mut engine_g = EngineProcess::spawn(
            tmp.path(),
            golden_copy.clone(),
            models_dir.clone(),
            config_dir.clone(),
            &[],
            &[],
        )
        .await;

        let settings: Value = client
            .get(engine_g.url("/api/settings"))
            .send()
            .await
            .expect("GET /api/settings")
            .json()
            .await
            .expect("parse settings");
        assert_eq!(settings["threads"], 6);
        assert_eq!(settings["ram_budget_gb"], 24.0);
        assert_eq!(settings["batch_size"], 512);
        assert_eq!(settings["gpu_layers"], 99);
        assert_eq!(settings["flash_attn"], true);
        assert!(
            settings["vram_budget_gb"]
                .as_f64()
                .is_some_and(|v| v > 0.0 && v <= 7.5),
            "unexpected vram_budget_gb: {settings}"
        );

        let agents: Value = client
            .get(engine_g.url("/api/agents"))
            .send()
            .await
            .expect("GET /api/agents")
            .json()
            .await
            .expect("parse agents");
        assert!(agents["agents"]
            .as_array()
            .expect("agents")
            .iter()
            .any(|a| a["id"] == "custom-analyst"));

        let orch: Value = client
            .get(engine_g.url("/api/orchestration"))
            .send()
            .await
            .expect("GET /api/orchestration")
            .json()
            .await
            .expect("parse orchestration");
        // Legacy saved router "adaptive" resolves cleanly to built-in default "greedy".
        assert_eq!(orch["router"], "greedy");
        assert_eq!(orch["residency_policy"], "lru");
        assert!(orch["router_info"].as_array().is_some_and(|a| a.len() >= 2));
        assert!(orch["policy_info"].as_array().is_some_and(|a| a.len() >= 2));

        let stats: Value = client
            .get(engine_g.url("/api/routing/stats"))
            .send()
            .await
            .expect("GET /api/routing/stats")
            .json()
            .await
            .expect("parse routing stats");
        assert_eq!(stats["models"]["small"]["gen_tps"], 152.4);

        let models: Value = client
            .get(engine_g.url("/api/models"))
            .send()
            .await
            .expect("GET /api/models")
            .json()
            .await
            .expect("parse models");
        let small = models["models"]
            .as_array()
            .expect("models")
            .iter()
            .find(|m| m["id"] == "small")
            .expect("small model");
        assert_eq!(small["ctx"], 8192);
        assert_eq!(small["profile"]["tok_s"], 152.4);

        let tools: Value = client
            .get(engine_g.url("/api/tools"))
            .send()
            .await
            .expect("GET /api/tools")
            .json()
            .await
            .expect("parse tools");
        assert_eq!(tools["snapshot"], true);

        let asst_status: Value = client
            .get(engine_g.url("/api/assistant/status"))
            .send()
            .await
            .expect("GET /api/assistant/status")
            .json()
            .await
            .expect("parse assistant status");
        assert_eq!(asst_status["settings"]["wake_phrase"], "Hey Orquis");
        assert_eq!(asst_status["browser"]["paired"], true);
        assert_eq!(asst_status["browser"]["name"], "Chrome Test Profile");

        let gallery: Value = client
            .get(engine_g.url("/api/images/gallery"))
            .send()
            .await
            .expect("GET /api/images/gallery")
            .json()
            .await
            .expect("parse gallery");
        assert_eq!(gallery["images"][0]["id"], "img_golden_local");

        let proj: Value = client
            .get(engine_g.url("/api/projects/proj_sales00000001"))
            .send()
            .await
            .expect("GET golden project")
            .json()
            .await
            .expect("parse golden project");
        assert_eq!(proj["name"], "Sales Analysis");

        let conv: Value = client
            .get(engine_g.url("/api/conversations/conv_chat00000001"))
            .send()
            .await
            .expect("GET golden conversation")
            .json()
            .await
            .expect("parse golden conversation");
        assert_eq!(
            conv["messages"][1]["tool_calls"][0]["name"],
            "inspect_table"
        );

        let run: Value = client
            .get(engine_g.url("/api/runs/run_000000000001"))
            .send()
            .await
            .expect("GET golden run")
            .json()
            .await
            .expect("parse golden run");
        assert_eq!(run["status"], "done");

        // Mutate state and verify persistence on disk + across restart.
        assert_eq!(
            client
                .put(engine_g.url("/api/settings"))
                .json(&json!({ "threads": 8 }))
                .send()
                .await
                .expect("mutate settings")
                .status(),
            reqwest::StatusCode::OK
        );
        assert_eq!(
            client
                .put(engine_g.url("/api/assistant/memories/concise_replies"))
                .json(&json!({ "text": "Keep answers concise (updated)." }))
                .send()
                .await
                .expect("mutate memory")
                .status(),
            reqwest::StatusCode::OK
        );

        engine_g.terminate_gracefully();
    }

    let settings_disk: Value = serde_json::from_str(
        &fs::read_to_string(golden_copy.join("settings.json")).expect("read settings.json"),
    )
    .expect("parse settings.json");
    assert_eq!(settings_disk["threads"], 8);

    // Part B: Pre-M4 migration & crash recovery on a copy of tests/fixtures/orqis_data/orqis_pre_m4.db.
    let pre_m4_dir = tmp.path().join("pre_m4_data");
    fs::create_dir_all(&pre_m4_dir).expect("create pre_m4_dir");
    let pre_m4_db = pre_m4_dir.join("orqis.db");
    fs::copy(fixtures_data.join("orqis_pre_m4.db"), &pre_m4_db).expect("copy orqis_pre_m4.db");

    {
        let conn = Connection::open(&pre_m4_db).expect("open pre-m4 db");
        let mut stmt = conn
            .prepare("PRAGMA table_info(messages)")
            .expect("table_info before");
        let cols: HashSet<String> = stmt
            .query_map([], |r| r.get::<_, String>(1))
            .expect("query cols")
            .map(|r| r.expect("col name"))
            .collect();
        assert!(
            !cols.contains("tool_calls"),
            "expected pre-M4 schema without tool_calls"
        );
    }

    let mut engine_m4 =
        EngineProcess::spawn(tmp.path(), pre_m4_dir, models_dir, config_dir, &[], &[]).await;

    let crashed_chat: Value = client
        .get(engine_m4.url("/api/conversations/conv_pre_chat001"))
        .send()
        .await
        .expect("GET conv_pre_chat001")
        .json()
        .await
        .expect("parse conv_pre_chat001");
    assert_eq!(crashed_chat["messages"][1]["status"], "cancelled");

    let run_planning: Value = client
        .get(engine_m4.url("/api/runs/run_pre_planning"))
        .send()
        .await
        .expect("GET run_pre_planning")
        .json()
        .await
        .expect("parse run_pre_planning");
    assert_eq!(run_planning["status"], "stopped");

    let run_running: Value = client
        .get(engine_m4.url("/api/runs/run_pre_running"))
        .send()
        .await
        .expect("GET run_pre_running")
        .json()
        .await
        .expect("parse run_pre_running");
    assert_eq!(run_running["status"], "stopped");
    let running_steps: Vec<&str> = run_running["steps"]
        .as_array()
        .expect("running steps")
        .iter()
        .filter_map(|s| s["status"].as_str())
        .collect();
    assert_eq!(
        running_steps,
        vec!["done", "cancelled", "cancelled", "pending"]
    );

    let run_awaiting: Value = client
        .get(engine_m4.url("/api/runs/run_pre_awaiting"))
        .send()
        .await
        .expect("GET run_pre_awaiting")
        .json()
        .await
        .expect("parse run_pre_awaiting");
    assert_eq!(run_awaiting["status"], "stopped");
    let awaiting_steps: Vec<&str> = run_awaiting["steps"]
        .as_array()
        .expect("awaiting steps")
        .iter()
        .filter_map(|s| s["status"].as_str())
        .collect();
    assert_eq!(awaiting_steps, vec!["done", "cancelled"]);

    let pre_mems: Value = client
        .get(engine_m4.url("/api/assistant/memories"))
        .send()
        .await
        .expect("GET pre-m4 memories")
        .json()
        .await
        .expect("parse pre-m4 memories");
    assert_eq!(pre_mems["memories"][0]["key"], "pre_m4_pref");

    engine_m4.terminate_gracefully();

    let conn_after = Connection::open(&pre_m4_db).expect("reopen migrated db");
    let mut stmt = conn_after
        .prepare("PRAGMA table_info(messages)")
        .expect("table_info after");
    let cols_after: HashSet<String> = stmt
        .query_map([], |r| r.get::<_, String>(1))
        .expect("query cols after")
        .map(|r| r.expect("col name"))
        .collect();
    assert!(
        cols_after.contains("tool_calls"),
        "expected tool_calls column migrated onto messages"
    );
}

// ---- Test 5: Parent PID watchdog shutdown -------------------------------------------------------

#[tokio::test]
async fn parent_pid_watchdog_shuts_down_engine_on_parent_exit() {
    let tmp = TempTestDir::new("watchdog");
    let data_dir = tmp.path().join("data");
    let models_dir = tmp.path().join("models");
    let config_dir = tmp.path().join("configs");
    seed_configs_dir(&config_dir);
    seed_models_dir(&models_dir);

    let mut dummy = {
        #[cfg(unix)]
        {
            Command::new("sleep")
                .arg("30")
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn dummy sleep parent process")
        }
        #[cfg(not(unix))]
        {
            Command::new(find_node_bin())
                .args(["-e", "setTimeout(() => {}, 30000)"])
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .expect("spawn dummy node parent process")
        }
    };
    let dummy_pid = dummy.id().to_string();

    let mut engine = EngineProcess::spawn(
        tmp.path(),
        data_dir,
        models_dir,
        config_dir,
        &["--parent-pid".to_string(), dummy_pid],
        &[],
    )
    .await;

    // Confirm engine stays alive while the watched parent PID still exists.
    tokio::time::sleep(Duration::from_millis(750)).await;
    assert!(
        engine
            .child
            .try_wait()
            .expect("poll engine while parent alive")
            .is_none(),
        "orqis-engine exited before parent PID terminated"
    );

    // Kill and reap the watched parent process, then verify bounded clean shutdown.
    let _ = dummy.kill();
    let _ = dummy.wait();

    let deadline = Instant::now() + Duration::from_secs(8);
    let mut exit_status = None;
    while Instant::now() < deadline {
        if let Some(status) = engine
            .child
            .try_wait()
            .expect("poll engine after parent exit")
        {
            exit_status = Some(status);
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }

    let status = exit_status.unwrap_or_else(|| {
        let log = fs::read_to_string(&engine.log_path).unwrap_or_default();
        panic!("Timed out waiting for parent watchdog shutdown.\nLog:\n{log}");
    });
    assert!(
        status.success(),
        "expected clean exit (code 0) from watchdog shutdown, got {status}"
    );
}
