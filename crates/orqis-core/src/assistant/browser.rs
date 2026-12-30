use crate::traits::CoreError;
use base64::Engine as _;
use orqis_protocol::{
    BrowserClientHello, BrowserPairResponse, BrowserPairingFile, BrowserRpcResponse, BrowserStatus,
};
use rand::Rng;
use regex::Regex;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use subtle::ConstantTimeEq;
use tokio::sync::{mpsc, oneshot};

pub type BrowserEmitCb = Arc<dyn Fn(&str, Value) + Send + Sync>;
pub type BrowserRpcOverride = Arc<
    dyn Fn(String, Value) -> Pin<Box<dyn Future<Output = Result<Value, CoreError>> + Send>>
        + Send
        + Sync,
>;

#[derive(Debug, Clone)]
pub enum BrowserSocketFrame {
    Text(String),
    Close(u16, String),
}

pub struct BrowserConnection {
    pub id: u64,
    pub token: String,
    pub rx: mpsc::UnboundedReceiver<BrowserSocketFrame>,
    bridge: BrowserBridge,
}

impl Drop for BrowserConnection {
    fn drop(&mut self) {
        self.bridge.disconnect_if_matching(self.id);
    }
}

pub fn is_valid_extension_origin(origin: Option<&str>) -> bool {
    static RE: OnceLock<Regex> = OnceLock::new();
    let Some(origin) = origin else {
        return false;
    };
    let re = RE.get_or_init(|| {
        Regex::new(r"^chrome-extension://[a-p]{32}$").expect("valid extension origin regex")
    });
    re.is_match(origin)
}

pub fn sha256_hex(input: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(input.as_bytes());
    hex::encode(hasher.finalize())
}

pub fn constant_time_eq_str(a: &str, b: &str) -> bool {
    let ab = a.as_bytes();
    let bb = b.as_bytes();
    if ab.len() != bb.len() {
        return false;
    }
    ab.ct_eq(bb).into()
}

struct PairingCodeState {
    code: String,
    expires_at: Instant,
    attempts: u32,
}

impl Default for PairingCodeState {
    fn default() -> Self {
        Self {
            code: String::new(),
            expires_at: Instant::now(),
            attempts: 0,
        }
    }
}

struct ActiveSocket {
    id: u64,
    tx: mpsc::UnboundedSender<BrowserSocketFrame>,
}

struct BrowserBridgeInner {
    path: PathBuf,
    emit: BrowserEmitCb,
    next_conn_id: AtomicU64,
    socket: Mutex<Option<ActiveSocket>>,
    pending: Mutex<HashMap<String, oneshot::Sender<Result<Value, CoreError>>>>,
    pairing: Mutex<PairingCodeState>,
    paired: Mutex<Option<BrowserPairingFile>>,
    rpc_override: Mutex<Option<BrowserRpcOverride>>,
}

#[derive(Clone)]
pub struct BrowserBridge {
    inner: Arc<BrowserBridgeInner>,
}

impl std::fmt::Debug for BrowserBridge {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrowserBridge")
            .field("path", &self.inner.path)
            .field("status", &self.status())
            .finish()
    }
}

impl BrowserBridge {
    pub fn new(data_dir: PathBuf, emit: BrowserEmitCb) -> Self {
        let path = data_dir.join("assistant-browser.json");
        let paired = std::fs::read_to_string(&path)
            .ok()
            .and_then(|raw| serde_json::from_str::<BrowserPairingFile>(&raw).ok());

        Self {
            inner: Arc::new(BrowserBridgeInner {
                path,
                emit,
                next_conn_id: AtomicU64::new(1),
                socket: Mutex::new(None),
                pending: Mutex::new(HashMap::new()),
                pairing: Mutex::new(PairingCodeState::default()),
                paired: Mutex::new(paired),
                rpc_override: Mutex::new(None),
            }),
        }
    }

    pub fn set_rpc_override(&self, handler: Option<BrowserRpcOverride>) {
        if let Ok(mut g) = self.inner.rpc_override.lock() {
            *g = handler;
        }
    }

    pub fn status(&self) -> BrowserStatus {
        let connected = self
            .inner
            .socket
            .lock()
            .map(|g| g.is_some())
            .unwrap_or(false);
        let paired_guard = self.inner.paired.lock().unwrap_or_else(|e| e.into_inner());
        let paired = paired_guard.is_some();
        let name = paired_guard
            .as_ref()
            .map(|p| {
                if p.name.is_empty() {
                    "Chrome / Edge".to_string()
                } else {
                    p.name.clone()
                }
            })
            .unwrap_or_else(|| "Chrome / Edge".to_string());
        BrowserStatus {
            connected,
            paired,
            name,
        }
    }

    pub fn pair(&self) -> BrowserPairResponse {
        let code_num: u32 = rand::thread_rng().gen_range(0..1_000_000);
        let code = format!("{code_num:06}");
        {
            let mut st = self.inner.pairing.lock().unwrap_or_else(|e| e.into_inner());
            st.code = code.clone();
            st.expires_at = Instant::now() + Duration::from_secs(120);
            st.attempts = 0;
        }
        BrowserPairResponse {
            code,
            expires_in: 120,
        }
    }

    /// Authenticate an incoming `/ws/assistant/browser` client hello frame and register it as the
    /// active browser socket.
    pub fn authenticate(
        &self,
        origin: Option<&str>,
        hello: BrowserClientHello,
    ) -> Result<BrowserConnection, String> {
        if !is_valid_extension_origin(origin) {
            return Err("Invalid extension origin".to_string());
        }
        let origin_str = origin.unwrap_or_default().to_string();

        let mut authenticated = false;
        let mut issued_token = hello.token.clone().unwrap_or_default();

        // Auth path A: reconnect using previously issued token.
        if !issued_token.is_empty() {
            let token_digest = sha256_hex(&issued_token);
            let paired_guard = self.inner.paired.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(ref p) = *paired_guard {
                if p.origin == origin_str && constant_time_eq_str(&token_digest, &p.digest) {
                    authenticated = true;
                }
            }
        }

        // Auth path B: 6-digit pairing code (120s TTL, max 10 attempts).
        if !authenticated {
            let mut pairing = self.inner.pairing.lock().unwrap_or_else(|e| e.into_inner());
            if !pairing.code.is_empty()
                && Instant::now() < pairing.expires_at
                && pairing.attempts < 10
            {
                pairing.attempts += 1;
                let supplied_code = hello.code.as_deref().unwrap_or("");
                if constant_time_eq_str(supplied_code, &pairing.code) {
                    let mut random_bytes = [0u8; 32];
                    rand::thread_rng().fill(&mut random_bytes);
                    let token =
                        base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(random_bytes);
                    let digest = sha256_hex(&token);
                    let name: String = hello
                        .name
                        .as_deref()
                        .unwrap_or("Chrome / Edge")
                        .chars()
                        .take(60)
                        .collect();
                    let record = BrowserPairingFile {
                        origin: origin_str,
                        digest,
                        name,
                    };
                    if let Some(parent) = self.inner.path.parent() {
                        let _ = std::fs::create_dir_all(parent);
                    }
                    if let Ok(json) = serde_json::to_string(&record) {
                        let _ = std::fs::write(&self.inner.path, json);
                    }
                    *self.inner.paired.lock().unwrap_or_else(|e| e.into_inner()) = Some(record);
                    pairing.code.clear();
                    issued_token = token;
                    authenticated = true;
                }
            }
        }

        if !authenticated {
            return Err("Pairing expired or invalid".to_string());
        }

        let conn_id = self.inner.next_conn_id.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = mpsc::unbounded_channel();

        // Close any previous socket cleanly before replacing it.
        let prev = {
            let mut sock_guard = self.inner.socket.lock().unwrap_or_else(|e| e.into_inner());
            sock_guard.replace(ActiveSocket { id: conn_id, tx })
        };
        if let Some(old) = prev {
            let _ = old
                .tx
                .send(BrowserSocketFrame::Close(1000, "Replaced".to_string()));
            self.fail_pending();
        }

        let st = self.status();
        (self.inner.emit)("browser", serde_json::to_value(&st).unwrap_or_default());

        Ok(BrowserConnection {
            id: conn_id,
            token: issued_token,
            rx,
            bridge: self.clone(),
        })
    }

    pub fn handle_response(&self, resp: BrowserRpcResponse) {
        let sender = self
            .inner
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&resp.id);
        let Some(tx) = sender else {
            return;
        };
        if let Some(err) = resp.error.filter(|s| !s.is_empty()) {
            let clipped: String = err.chars().take(1000).collect();
            let _ = tx.send(Err(CoreError::Other(clipped)));
        } else {
            let _ = tx.send(Ok(resp.result.unwrap_or_else(|| json!({}))));
        }
    }

    pub fn disconnect_if_matching(&self, conn_id: u64) {
        let removed = {
            let mut sock_guard = self.inner.socket.lock().unwrap_or_else(|e| e.into_inner());
            if sock_guard.as_ref().map(|s| s.id) == Some(conn_id) {
                sock_guard.take();
                true
            } else {
                false
            }
        };
        if removed {
            self.fail_pending();
            let st = self.status();
            (self.inner.emit)("browser", serde_json::to_value(&st).unwrap_or_default());
        }
    }

    fn fail_pending(&self) {
        let mut pending = self.inner.pending.lock().unwrap_or_else(|e| e.into_inner());
        for (_, tx) in pending.drain() {
            let _ = tx.send(Err(CoreError::Other(
                "Browser disconnected; reconnect the extension".to_string(),
            )));
        }
    }

    pub async fn call(&self, op: &str, args: Value) -> Result<Value, CoreError> {
        if let Some(override_fn) = self.inner.rpc_override.lock().ok().and_then(|g| g.clone()) {
            return override_fn(op.to_string(), args).await;
        }

        let tx = {
            let sock_guard = self.inner.socket.lock().unwrap_or_else(|e| e.into_inner());
            sock_guard.as_ref().map(|s| s.tx.clone())
        }
        .ok_or_else(|| {
            CoreError::Other(
                "The Orqis browser extension is not connected. Do it with the desktop tools instead: desktop_launch app chrome (or edge) with url to open a page, then desktop_wait and desktop_inspect to confirm it"
                    .to_string(),
            )
        })?;

        let mut rand_bytes = [0u8; 12];
        rand::thread_rng().fill(&mut rand_bytes);
        let key = hex::encode(rand_bytes);

        let (resp_tx, resp_rx) = oneshot::channel();
        self.inner
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert(key.clone(), resp_tx);

        let mut payload = serde_json::Map::new();
        if let Value::Object(map) = args {
            for (k, v) in map {
                payload.insert(k, v);
            }
        }
        payload.insert("id".to_string(), json!(key));
        payload.insert("op".to_string(), json!(op));
        let text = serde_json::to_string(&Value::Object(payload))?;

        if tx.send(BrowserSocketFrame::Text(text)).is_err() {
            self.inner
                .pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(&key);
            return Err(CoreError::Other(
                "Browser disconnected; reconnect the extension".to_string(),
            ));
        }

        let result = tokio::time::timeout(Duration::from_secs(30), resp_rx).await;
        self.inner
            .pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);

        match result {
            Ok(Ok(inner)) => inner,
            Ok(Err(_)) => Err(CoreError::Other(
                "Browser disconnected; reconnect the extension".to_string(),
            )),
            Err(_) => Err(CoreError::Other("Browser RPC timed out".to_string())),
        }
    }

    pub async fn revoke(&self) {
        *self.inner.paired.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.inner
            .pairing
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .code
            .clear();
        let _ = std::fs::remove_file(&self.inner.path);
        self.close().await;
    }

    pub async fn close(&self) {
        let old = {
            let mut sock_guard = self.inner.socket.lock().unwrap_or_else(|e| e.into_inner());
            sock_guard.take()
        };
        if let Some(s) = old {
            let _ = s.tx.send(BrowserSocketFrame::Close(1000, String::new()));
        }
        self.fail_pending();
        let st = self.status();
        (self.inner.emit)("browser", serde_json::to_value(&st).unwrap_or_default());
    }
}
