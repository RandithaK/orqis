use crate::inference::llama_cpp::{parse_arguments, MpscChatStream, ThinkTagParser};
use crate::traits::{
    ChatChunk, ChatMessage, ChatParams, ChatStream, ChatToolCall, CoreError, InferenceProvider,
    LoadOptions, ModelRecord, NativePullProgressCb,
};
use async_trait::async_trait;
use futures_util::StreamExt;
use orqis_platform::ChildGuard;
use orqis_protocol::{ModelMeta, RuntimeConfig};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::OpenOptions;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex as StdMutex, RwLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::sync::{mpsc, Mutex as AsyncMutex};

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn find_ollama(configured: Option<&str>) -> Option<PathBuf> {
    if let Some(cfg) = configured {
        if !cfg.trim().is_empty() {
            let p = PathBuf::from(cfg);
            return if p.is_file() { Some(p) } else { None };
        }
    }

    if let Some(path_var) = std::env::var_os("PATH") {
        let exe_names: &[&str] = if cfg!(windows) {
            &["ollama.exe", "ollama"]
        } else {
            &["ollama"]
        };
        for dir in std::env::split_paths(&path_var) {
            for name in exe_names {
                let cand = dir.join(name);
                if cand.is_file() {
                    return Some(cand);
                }
            }
        }
    }

    #[cfg(windows)]
    {
        if let Some(local) = std::env::var_os("LOCALAPPDATA") {
            let cand = PathBuf::from(local)
                .join("Programs")
                .join("Ollama")
                .join("ollama.exe");
            if cand.is_file() {
                return Some(cand);
            }
        }
    }

    #[cfg(not(windows))]
    {
        for fallback in [
            "/usr/local/bin/ollama",
            "/opt/homebrew/bin/ollama",
            "/usr/bin/ollama",
            "/Applications/Ollama.app/Contents/Resources/ollama",
        ] {
            let cand = PathBuf::from(fallback);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }

    None
}

fn tag_for(model_id: &str) -> String {
    format!("orqis-{model_id}")
}

fn parse_semver_triple(ver: &str) -> (u64, u64, u64) {
    let nums: Vec<u64> = ver
        .split(|c: char| !c.is_ascii_digit())
        .filter(|s| !s.is_empty())
        .take(3)
        .filter_map(|s| s.parse::<u64>().ok())
        .collect();
    (
        nums.first().copied().unwrap_or(0),
        nums.get(1).copied().unwrap_or(0),
        nums.get(2).copied().unwrap_or(0),
    )
}

pub struct OllamaProvider {
    pub config: RuntimeConfig,
    pub data_dir: PathBuf,
    runtime: Arc<RwLock<RuntimeConfig>>,
    binary: Option<PathBuf>,
    store: PathBuf,
    log_path: PathBuf,
    digests_path: PathBuf,
    base_url: String,
    proc_handle: Arc<StdMutex<Option<Child>>>,
    job: Box<dyn ChildGuard>,
    http: reqwest::Client,
    loaded: Arc<StdMutex<HashMap<String, LoadOptions>>>,
    caps: Arc<StdMutex<HashMap<String, Vec<String>>>>,
    server_lock: Arc<AsyncMutex<()>>,
    cached_version: Arc<StdMutex<Option<String>>>,
}

impl std::fmt::Debug for OllamaProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OllamaProvider")
            .field("config", &self.config)
            .field("data_dir", &self.data_dir)
            .field("base_url", &self.base_url)
            .finish()
    }
}

impl OllamaProvider {
    pub fn new(config: RuntimeConfig, data_dir: PathBuf) -> Self {
        let binary = find_ollama(config.ollama_binary.as_deref());
        let store = data_dir.join("ollama");
        let log_path = data_dir.join("logs").join("ollama-serve.log");
        let digests_path = store.join("digests.json");
        let base_url = format!("http://{}:{}", config.host, config.ollama_port);
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());

        Self {
            runtime: Arc::new(RwLock::new(config.clone())),
            config,
            data_dir,
            binary,
            store,
            log_path,
            digests_path,
            base_url,
            proc_handle: Arc::new(StdMutex::new(None)),
            job: orqis_platform::create_child_guard(false),
            http,
            loaded: Arc::new(StdMutex::new(HashMap::new())),
            caps: Arc::new(StdMutex::new(HashMap::new())),
            server_lock: Arc::new(AsyncMutex::new(())),
            cached_version: Arc::new(StdMutex::new(None)),
        }
    }

    pub fn update_runtime(&self, config: RuntimeConfig) {
        if let Ok(mut rt) = self.runtime.write() {
            *rt = config;
        }
    }

    fn current_runtime(&self) -> RuntimeConfig {
        self.runtime
            .read()
            .map(|g| g.clone())
            .unwrap_or_else(|_| self.config.clone())
    }

    pub fn capabilities(&self, model_id: &str) -> Vec<String> {
        self.caps
            .lock()
            .ok()
            .and_then(|g| g.get(model_id).cloned())
            .unwrap_or_default()
    }

    async fn ensure_server(&self) -> Result<(), CoreError> {
        let _guard = self.server_lock.lock().await;
        {
            let mut proc_guard = self
                .proc_handle
                .lock()
                .map_err(|_| CoreError::Provider("Ollama process lock poisoned".to_string()))?;
            if let Some(child) = proc_guard.as_mut() {
                if child.try_wait().ok().flatten().is_none() {
                    return Ok(());
                }
            }
            *proc_guard = None;
        }

        let (ok, detail) = self.availability();
        if !ok {
            return Err(CoreError::Provider(detail));
        }
        let binary = self
            .binary
            .clone()
            .ok_or_else(|| CoreError::Provider(detail.clone()))?;

        let rt = self.current_runtime();
        let version_url = format!("{}/api/version", self.base_url);
        if let Ok(resp) = self
            .http
            .get(&version_url)
            .timeout(Duration::from_secs(1))
            .send()
            .await
        {
            if resp.status().is_success() {
                return Err(CoreError::Provider(format!(
                    "Port {} is already used by another Ollama server. Change runtime.ollama_port in configs/models.yaml.",
                    rt.ollama_port
                )));
            }
        }

        std::fs::create_dir_all(self.store.join("blobs"))?;
        if let Some(parent) = self.log_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let log_out = OpenOptions::new()
            .create(true)
            .append(true)
            .open(&self.log_path)?;
        let log_err = log_out.try_clone()?;

        let kv_type = if rt.flash_attn {
            rt.kv_cache_type.clone()
        } else {
            "f16".to_string()
        };

        let mut cmd = Command::new(&binary);
        cmd.arg("serve")
            .env("OLLAMA_HOST", format!("{}:{}", rt.host, rt.ollama_port))
            .env("OLLAMA_MODELS", &self.store)
            .env(
                "OLLAMA_FLASH_ATTENTION",
                if rt.flash_attn { "1" } else { "0" },
            )
            .env("OLLAMA_KV_CACHE_TYPE", kv_type)
            .env("OLLAMA_MAX_LOADED_MODELS", "4")
            .env("OLLAMA_NUM_PARALLEL", "1")
            .env("OLLAMA_KEEP_ALIVE", "-1")
            .env("OLLAMA_NOPRUNE", "1")
            .env("OLLAMA_NO_CLOUD", "1")
            .stdin(Stdio::null())
            .stdout(Stdio::from(log_out))
            .stderr(Stdio::from(log_err));
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let child = cmd
            .spawn()
            .map_err(|e| CoreError::Provider(format!("Failed to start ollama serve ({e})")))?;
        let pid = child.id();
        if let Err(e) = self.job.assign(pid) {
            tracing::warn!("ChildGuard assign failed for ollama serve pid {pid}: {e}");
        }
        {
            let mut proc_guard = self
                .proc_handle
                .lock()
                .map_err(|_| CoreError::Provider("Ollama process lock poisoned".to_string()))?;
            *proc_guard = Some(child);
        }

        let timeout_s = rt.startup_timeout_s.max(30.0);
        let deadline = Instant::now() + Duration::from_secs_f64(timeout_s);
        while Instant::now() < deadline {
            {
                let mut proc_guard = self
                    .proc_handle
                    .lock()
                    .map_err(|_| CoreError::Provider("Ollama process lock poisoned".to_string()))?;
                if let Some(child) = proc_guard.as_mut() {
                    if let Ok(Some(status)) = child.try_wait() {
                        let code = status
                            .code()
                            .map(|c| c.to_string())
                            .unwrap_or_else(|| "signal".to_string());
                        return Err(CoreError::Provider(format!(
                            "ollama serve exited with code {code}. See {}",
                            self.log_path.display()
                        )));
                    }
                }
            }

            if let Ok(resp) = self
                .http
                .get(&version_url)
                .timeout(Duration::from_secs(1))
                .send()
                .await
            {
                if resp.status().is_success() {
                    if let Ok(val) = resp.json::<Value>().await {
                        let ver = val
                            .get("version")
                            .and_then(Value::as_str)
                            .map(str::to_string);
                        if let Ok(mut v_guard) = self.cached_version.lock() {
                            *v_guard = ver.clone();
                        }
                        tracing::info!(
                            "Ollama {:?} serving on {} (store {})",
                            ver,
                            self.base_url,
                            self.store.display()
                        );
                    }
                    return Ok(());
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }

        Err(CoreError::Provider(format!(
            "ollama serve did not start within {timeout_s:.0}s"
        )))
    }

    fn compute_digest(path: &Path, digests_path: &Path) -> Result<String, CoreError> {
        let meta = std::fs::metadata(path)?;
        let size = meta.len();
        let mtime_ns = meta
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let key = format!("{}|{}|{}", path.display(), size, mtime_ns);

        let mut cache: BTreeMap<String, String> = std::fs::read_to_string(digests_path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default();
        if let Some(existing) = cache.get(&key) {
            return Ok(existing.clone());
        }

        let mut file = std::fs::File::open(path)?;
        let mut hasher = Sha256::new();
        let mut buf = vec![0u8; 8 * 1024 * 1024];
        loop {
            let n = file.read(&mut buf)?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
        let hex_digest = hex::encode(hasher.finalize());
        cache.insert(key, hex_digest.clone());
        if let Some(parent) = digests_path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let part = digests_path.with_extension("part");
        std::fs::write(&part, serde_json::to_string_pretty(&cache)?)?;
        std::fs::rename(&part, digests_path)?;
        Ok(hex_digest)
    }

    fn link_blob(path: &Path, store: &Path, digest: &str) -> Result<(), CoreError> {
        let blob = store.join("blobs").join(format!("sha256-{digest}"));
        if blob.exists() {
            return Ok(());
        }
        if let Some(parent) = blob.parent() {
            std::fs::create_dir_all(parent)?;
        }
        if std::fs::hard_link(path, &blob).is_err() {
            std::fs::copy(path, &blob)?;
        }
        Ok(())
    }

    async fn ensure_created(&self, model: &ModelRecord) -> Result<(), CoreError> {
        let tag = tag_for(model.id());
        let show_url = format!("{}/api/show", self.base_url);
        let show_resp = self
            .http
            .post(&show_url)
            .json(&json!({ "model": tag }))
            .send()
            .await
            .map_err(|e| CoreError::Provider(format!("Ollama /api/show failed: {e}")))?;

        if show_resp.status().is_success() {
            if let Ok(val) = show_resp.json::<Value>().await {
                let caps = val
                    .get("capabilities")
                    .and_then(Value::as_array)
                    .map(|arr| {
                        arr.iter()
                            .filter_map(Value::as_str)
                            .map(str::to_string)
                            .collect::<Vec<_>>()
                    })
                    .unwrap_or_default();
                if let Ok(mut g) = self.caps.lock() {
                    g.insert(model.id().to_string(), caps);
                }
            }
            return Ok(());
        }

        if model.spec.ollama_tag.is_some() {
            return Err(CoreError::Provider(
                "The assistant model is missing from Orqis's private Ollama store. Run Assistant setup."
                    .to_string(),
            ));
        }

        let model_path = model.path.clone();
        let digests_path = self.digests_path.clone();
        let store = self.store.clone();
        let digest = tokio::task::spawn_blocking(move || {
            let d = Self::compute_digest(&model_path, &digests_path)?;
            Self::link_blob(&model_path, &store, &d)?;
            Ok::<String, CoreError>(d)
        })
        .await
        .map_err(|e| CoreError::Provider(format!("Digest task failed: {e}")))??;

        let file_name = model
            .path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or(&model.spec.file);
        let create_resp = self
            .http
            .post(format!("{}/api/create", self.base_url))
            .timeout(Duration::from_secs(600))
            .json(&json!({
                "model": tag,
                "files": { file_name: format!("sha256:{digest}") },
                "stream": false,
            }))
            .send()
            .await
            .map_err(|e| CoreError::Provider(format!("Ollama /api/create failed: {e}")))?;

        if !create_resp.status().is_success() {
            let text = create_resp.text().await.unwrap_or_default();
            let snippet: String = text.chars().take(400).collect();
            return Err(CoreError::Provider(format!(
                "Ollama could not register {file_name}: {snippet}"
            )));
        }

        if let Ok(resp) = self
            .http
            .post(&show_url)
            .json(&json!({ "model": tag }))
            .send()
            .await
        {
            if resp.status().is_success() {
                if let Ok(val) = resp.json::<Value>().await {
                    let caps = val
                        .get("capabilities")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .map(str::to_string)
                                .collect::<Vec<_>>()
                        })
                        .unwrap_or_default();
                    if let Ok(mut g) = self.caps.lock() {
                        g.insert(model.id().to_string(), caps);
                    }
                }
            }
        }
        Ok(())
    }

    fn options_json(&self, opts: LoadOptions) -> Value {
        let rt = self.current_runtime();
        json!({
            "num_ctx": opts.ctx,
            "num_gpu": opts.gpu_layers,
            "num_thread": rt.threads,
            "num_batch": rt.batch_size,
        })
    }

    pub fn wire_message(m: &ChatMessage) -> Value {
        if m.role == "tool" {
            return json!({
                "role": "tool",
                "content": m.content,
                "tool_name": m.name.clone().unwrap_or_default(),
            });
        }
        if let Some(calls) = &m.tool_calls {
            if !calls.is_empty() {
                let wire_calls: Vec<Value> = calls
                    .iter()
                    .map(|c| {
                        json!({
                            "function": {
                                "name": c.name,
                                "arguments": c.arguments,
                            }
                        })
                    })
                    .collect();
                return json!({
                    "role": "assistant",
                    "content": m.content,
                    "tool_calls": wire_calls,
                });
            }
        }
        let mut out = json!({
            "role": m.role,
            "content": m.content,
        });
        if let Some(images) = &m.images {
            if !images.is_empty() {
                out["images"] = json!(images);
            }
        }
        out
    }

    async fn ps(&self) -> Result<Vec<Value>, reqwest::Error> {
        let resp = self
            .http
            .get(format!("{}/api/ps", self.base_url))
            .timeout(Duration::from_secs(5))
            .send()
            .await?;
        if !resp.status().is_success() {
            return Ok(Vec::new());
        }
        let val: Value = resp.json().await.unwrap_or(Value::Null);
        Ok(val
            .get("models")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default())
    }

    async fn resident_names(&self) -> Result<HashSet<String>, reqwest::Error> {
        let models = self.ps().await?;
        Ok(models
            .into_iter()
            .filter_map(|m| {
                m.get("name")
                    .and_then(Value::as_str)
                    .map(|n| n.split(':').next().unwrap_or(n).to_string())
            })
            .collect())
    }
}

#[async_trait]
impl InferenceProvider for OllamaProvider {
    fn name(&self) -> &str {
        "Ollama"
    }

    fn availability(&self) -> (bool, String) {
        match &self.binary {
            Some(path) if path.is_file() => (true, path.display().to_string()),
            _ => (
                false,
                "Ollama is not installed (install it from ollama.com, or set runtime.ollama_binary)"
                    .to_string(),
            ),
        }
    }

    async fn version(&self) -> Option<String> {
        if self.ensure_server().await.is_err() {
            return None;
        }
        self.cached_version.lock().ok().and_then(|g| g.clone())
    }

    async fn load(&self, model: &ModelRecord, opts: LoadOptions) -> Result<(), CoreError> {
        self.ensure_server().await?;
        self.ensure_created(model).await?;
        let rt = self.current_runtime();
        let resp = self
            .http
            .post(format!("{}/api/generate", self.base_url))
            .timeout(Duration::from_secs_f64(rt.startup_timeout_s.max(15.0)))
            .json(&json!({
                "model": tag_for(model.id()),
                "keep_alive": -1,
                "options": self.options_json(opts),
            }))
            .send()
            .await
            .map_err(|e| CoreError::Provider(format!("Ollama load failed: {e}")))?;

        if !resp.status().is_success() {
            let text = resp.text().await.unwrap_or_default();
            let snippet: String = text.chars().take(500).collect();
            return Err(CoreError::Provider(format!(
                "Ollama failed to load {}: {snippet}",
                model.spec.name
            )));
        }

        if let Ok(mut g) = self.loaded.lock() {
            g.insert(model.id().to_string(), opts);
        }
        Ok(())
    }

    async fn unload(&self, model_id: &str) -> Result<(), CoreError> {
        let was_loaded = self
            .loaded
            .lock()
            .map(|g| g.contains_key(model_id))
            .unwrap_or(false);
        if !was_loaded {
            return Ok(());
        }

        if self
            .http
            .post(format!("{}/api/generate", self.base_url))
            .json(&json!({
                "model": tag_for(model_id),
                "keep_alive": 0,
            }))
            .send()
            .await
            .is_ok()
        {
            let tag = tag_for(model_id);
            let deadline = Instant::now() + Duration::from_secs(15);
            while Instant::now() < deadline {
                match self.resident_names().await {
                    Ok(names) if !names.contains(&tag) => break,
                    Err(_) => break,
                    _ => tokio::time::sleep(Duration::from_millis(200)).await,
                }
            }
        }

        if let Ok(mut g) = self.loaded.lock() {
            g.remove(model_id);
        }
        Ok(())
    }

    fn is_loaded(&self, model_id: &str) -> bool {
        self.loaded
            .lock()
            .map(|g| g.contains_key(model_id))
            .unwrap_or(false)
    }

    async fn resident_ids(&self) -> Option<HashSet<String>> {
        let names = self.resident_names().await.ok()?;
        let ids: HashSet<String> = names
            .into_iter()
            .filter_map(|n| n.strip_prefix("orqis-").map(str::to_string))
            .collect();
        if let Ok(mut g) = self.loaded.lock() {
            g.retain(|k, _| ids.contains(k));
        }
        Some(ids)
    }

    async fn resident_vram_gb(&self, model_id: &str) -> Option<f64> {
        let tag = tag_for(model_id);
        let models = self.ps().await.ok()?;
        for m in models {
            let name = m
                .get("name")
                .and_then(Value::as_str)
                .map(|n| n.split(':').next().unwrap_or(n));
            if name == Some(tag.as_str()) {
                let bytes = m.get("size_vram").and_then(Value::as_u64).unwrap_or(0);
                return Some(bytes as f64 / (1024.0 * 1024.0 * 1024.0));
            }
        }
        None
    }

    fn supports_native_pull(&self) -> bool {
        true
    }

    async fn pull_native(
        &self,
        model: &ModelRecord,
        on_progress: Option<NativePullProgressCb>,
    ) -> Result<(), CoreError> {
        self.ensure_server().await?;
        let ver_str = self
            .cached_version
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .unwrap_or_default();
        if parse_semver_triple(&ver_str) < (0, 12, 7) {
            return Err(CoreError::Provider(
                "Assistant vision needs Ollama 0.12.7 or newer.".to_string(),
            ));
        }

        let ollama_tag =
            model.spec.ollama_tag.clone().ok_or_else(|| {
                CoreError::Provider("Model has no ollama_tag configured".to_string())
            })?;

        let resp = self
            .http
            .post(format!("{}/api/pull", self.base_url))
            .json(&json!({ "model": ollama_tag, "stream": true }))
            .send()
            .await
            .map_err(|e| CoreError::Provider(format!("Ollama pull failed: {e}")))?;

        if !resp.status().is_success() {
            let code = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            return Err(CoreError::Provider(format!(
                "Ollama pull returned {code}: {text}"
            )));
        }

        let mut buf = Vec::<u8>::new();
        let mut stream = resp.bytes_stream();
        while let Some(item) = stream.next().await {
            let bytes =
                item.map_err(|e| CoreError::Provider(format!("Ollama pull stream failed: {e}")))?;
            buf.extend_from_slice(&bytes);
            while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
                let line = String::from_utf8_lossy(&line_bytes);
                let trimmed = line.trim();
                if trimmed.is_empty() {
                    continue;
                }
                let item_val: Value = serde_json::from_str(trimmed)
                    .map_err(|e| CoreError::Provider(format!("Invalid Ollama pull NDJSON: {e}")))?;
                if let Some(err) = item_val.get("error").and_then(Value::as_str) {
                    return Err(CoreError::Provider(err.to_string()));
                }
                if let Some(cb) = &on_progress {
                    let completed = item_val
                        .get("completed")
                        .and_then(Value::as_u64)
                        .unwrap_or(0);
                    let total = item_val.get("total").and_then(Value::as_u64).unwrap_or(0);
                    let status = item_val
                        .get("status")
                        .and_then(Value::as_str)
                        .unwrap_or("Downloading model");
                    cb(completed, total, status);
                }
            }
        }

        let dest_tag = tag_for(model.id());
        let copy_resp = self
            .http
            .post(format!("{}/api/copy", self.base_url))
            .json(&json!({ "source": ollama_tag, "destination": dest_tag }))
            .send()
            .await
            .map_err(|e| CoreError::Provider(format!("Ollama /api/copy failed: {e}")))?;
        if !copy_resp.status().is_success() {
            return Err(CoreError::Provider(format!(
                "Ollama /api/copy failed with {}",
                copy_resp.status()
            )));
        }

        let show_resp = self
            .http
            .post(format!("{}/api/show", self.base_url))
            .json(&json!({ "model": dest_tag }))
            .send()
            .await
            .map_err(|e| CoreError::Provider(format!("Ollama /api/show failed: {e}")))?;
        if !show_resp.status().is_success() {
            return Err(CoreError::Provider(format!(
                "Ollama /api/show failed with {}",
                show_resp.status()
            )));
        }
        let detail: Value = show_resp.json().await?;
        let caps: Vec<String> = detail
            .get("capabilities")
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            })
            .unwrap_or_default();
        if !caps.iter().any(|c| c == "vision") || !caps.iter().any(|c| c == "tools") {
            return Err(CoreError::Provider(
                "The assistant model must support both vision and tool calls.".to_string(),
            ));
        }

        let tags_resp = self
            .http
            .get(format!("{}/api/tags", self.base_url))
            .send()
            .await?;
        let tags_json: Value = tags_resp.json().await.unwrap_or(Value::Null);
        let entry = tags_json
            .get("models")
            .and_then(Value::as_array)
            .and_then(|arr| {
                arr.iter().find(|x| {
                    x.get("name")
                        .and_then(Value::as_str)
                        .map(|n| n.split(':').next().unwrap_or(n) == dest_tag)
                        .unwrap_or(false)
                })
            })
            .cloned()
            .ok_or_else(|| {
                CoreError::Provider("Pulled model missing from /api/tags".to_string())
            })?;

        let info = detail.get("model_info").unwrap_or(&Value::Null);
        let arch = info
            .get("general.architecture")
            .and_then(Value::as_str)
            .unwrap_or("qwen3vl")
            .to_string();
        let heads = info
            .get(format!("{arch}.attention.head_count"))
            .and_then(Value::as_u64)
            .unwrap_or(32)
            .max(1) as u32;
        let key_length = info
            .get(format!("{arch}.attention.key_length"))
            .and_then(Value::as_u64)
            .map(|v| v as u32);
        let emb_len = info
            .get(format!("{arch}.embedding_length"))
            .and_then(Value::as_u64)
            .unwrap_or(2560) as u32;

        let meta = ModelMeta {
            architecture: Some(arch.clone()),
            size_label: detail
                .get("details")
                .and_then(|d| d.get("parameter_size"))
                .and_then(Value::as_str)
                .map(str::to_string),
            quantization: detail
                .get("details")
                .and_then(|d| d.get("quantization_level"))
                .and_then(Value::as_str)
                .map(str::to_string),
            ctx_train: info
                .get(format!("{arch}.context_length"))
                .and_then(Value::as_u64)
                .map(|v| v as u32),
            layers: Some(
                info.get(format!("{arch}.block_count"))
                    .and_then(Value::as_u64)
                    .unwrap_or(36) as u32,
            ),
            kv_heads: Some(
                info.get(format!("{arch}.attention.head_count_kv"))
                    .and_then(Value::as_u64)
                    .unwrap_or(8) as u32,
            ),
            head_dim: Some(key_length.unwrap_or(emb_len / heads)),
        };

        if let Some(parent) = model.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let part = model.path.with_extension("part");
        let cached_payload = json!({
            "size_bytes": entry.get("size").and_then(Value::as_u64).unwrap_or(0),
            "digest": entry.get("digest").cloned().unwrap_or(Value::Null),
            "meta": meta,
            "capabilities": caps,
        });
        std::fs::write(&part, serde_json::to_string(&cached_payload)?)?;
        std::fs::rename(&part, &model.path)?;

        if let Ok(mut g) = self.caps.lock() {
            g.insert(model.id().to_string(), caps);
        }
        Ok(())
    }

    async fn chat_stream(
        &self,
        model_id: &str,
        messages: &[ChatMessage],
        params: &ChatParams,
    ) -> Result<ChatStream, CoreError> {
        let opts = self
            .loaded
            .lock()
            .ok()
            .and_then(|g| g.get(model_id).copied())
            .ok_or_else(|| CoreError::Provider(format!("Model '{model_id}' is not loaded")))?;

        let mut options = match self.options_json(opts) {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        options.insert("temperature".to_string(), json!(params.temperature));
        options.insert("top_p".to_string(), json!(params.top_p));
        options.insert("num_predict".to_string(), json!(params.max_tokens));
        if let Some(stop) = &params.stop {
            if !stop.is_empty() {
                options.insert("stop".to_string(), json!(stop));
            }
        }
        if let Some(seed) = params.seed {
            options.insert("seed".to_string(), json!(seed));
        }

        let mut body = Map::new();
        body.insert("model".to_string(), json!(tag_for(model_id)));
        body.insert(
            "messages".to_string(),
            Value::Array(messages.iter().map(Self::wire_message).collect()),
        );
        body.insert("stream".to_string(), json!(true));
        body.insert("keep_alive".to_string(), json!(-1));
        body.insert("options".to_string(), Value::Object(options));
        if let Value::Object(extra_map) = &params.extra {
            for (k, v) in extra_map {
                body.insert(k.clone(), v.clone());
            }
        }
        if let Some(thinking) = params.thinking {
            if self.capabilities(model_id).iter().any(|c| c == "thinking") {
                body.insert("think".to_string(), json!(thinking));
            }
        }
        if let Some(tools) = &params.tools {
            if !tools.is_empty() {
                body.insert("tools".to_string(), json!(tools));
            }
        }
        if let Some(schema) = &params.json_schema {
            body.insert("format".to_string(), schema.clone());
        }

        let started = Instant::now();
        let resp = self
            .http
            .post(format!("{}/api/chat", self.base_url))
            .json(&Value::Object(body))
            .send()
            .await
            .map_err(|e| CoreError::Provider(format!("Ollama chat failed: {e}")))?;

        if !resp.status().is_success() {
            let code = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            let snippet: String = text.chars().take(500).collect();
            return Err(CoreError::Provider(format!(
                "Ollama returned {code}: {snippet}"
            )));
        }

        let (tx, rx) = mpsc::channel::<Result<ChatChunk, CoreError>>(64);
        tokio::spawn(async move {
            let mut first: Option<Instant> = None;
            let mut think_parser = ThinkTagParser::new();
            let mut final_data: Value = Value::Null;
            let mut buf = Vec::<u8>::new();
            let mut stream = resp.bytes_stream();

            while let Some(item) = stream.next().await {
                let bytes = match item {
                    Ok(b) => b,
                    Err(e) => {
                        let _ = tx
                            .send(Err(CoreError::Provider(format!(
                                "Ollama stream failed: {e}"
                            ))))
                            .await;
                        return;
                    }
                };
                buf.extend_from_slice(&bytes);
                while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                    let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
                    let line = String::from_utf8_lossy(&line_bytes);
                    let trimmed = line.trim();
                    if trimmed.is_empty() {
                        continue;
                    }
                    let data: Value = match serde_json::from_str(trimmed) {
                        Ok(v) => v,
                        Err(e) => {
                            let _ = tx
                                .send(Err(CoreError::Provider(format!(
                                    "Invalid Ollama NDJSON: {e}"
                                ))))
                                .await;
                            return;
                        }
                    };
                    if let Some(err) = data.get("error").and_then(Value::as_str) {
                        let _ = tx.send(Err(CoreError::Provider(err.to_string()))).await;
                        return;
                    }

                    let msg = data.get("message").unwrap_or(&Value::Null);
                    let raw_content = msg
                        .get("content")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let raw_reasoning = msg
                        .get("thinking")
                        .and_then(Value::as_str)
                        .unwrap_or_default();
                    let (content, parsed_reasoning) = if raw_reasoning.is_empty() {
                        think_parser.push(raw_content)
                    } else {
                        (raw_content.to_string(), String::new())
                    };
                    let mut reasoning = raw_reasoning.to_string();
                    if !parsed_reasoning.is_empty() {
                        reasoning.push_str(&parsed_reasoning);
                    }
                    let now_ms = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_millis())
                        .unwrap_or(0);
                    let tool_calls: Vec<ChatToolCall> = msg
                        .get("tool_calls")
                        .and_then(Value::as_array)
                        .map(|arr| {
                            arr.iter()
                                .enumerate()
                                .filter_map(|(i, tc)| {
                                    let fn_obj = tc.get("function")?;
                                    let name = fn_obj.get("name")?.as_str()?.to_string();
                                    let id = tc
                                        .get("id")
                                        .and_then(Value::as_str)
                                        .filter(|s| !s.is_empty())
                                        .map(str::to_string)
                                        .unwrap_or_else(|| format!("call_{i}_{now_ms}"));
                                    let args = fn_obj
                                        .get("arguments")
                                        .map(parse_arguments)
                                        .unwrap_or_else(|| json!({}));
                                    Some(ChatToolCall {
                                        id,
                                        name,
                                        arguments: args,
                                    })
                                })
                                .collect()
                        })
                        .unwrap_or_default();

                    if !content.is_empty() || !reasoning.is_empty() || !tool_calls.is_empty() {
                        if first.is_none() {
                            first = Some(Instant::now());
                        }
                        if tx
                            .send(Ok(ChatChunk {
                                content,
                                reasoning,
                                tool_calls,
                                ..Default::default()
                            }))
                            .await
                            .is_err()
                        {
                            return;
                        }
                    }

                    if data.get("done").and_then(Value::as_bool) == Some(true) {
                        final_data = data;
                    }
                }
            }

            let (rem_content, rem_reasoning) = think_parser.finish();
            if !rem_content.is_empty() || !rem_reasoning.is_empty() {
                if first.is_none() {
                    first = Some(Instant::now());
                }
                if tx
                    .send(Ok(ChatChunk {
                        content: rem_content,
                        reasoning: rem_reasoning,
                        ..Default::default()
                    }))
                    .await
                    .is_err()
                {
                    return;
                }
            }

            let eval_n = final_data.get("eval_count").and_then(Value::as_u64);
            let eval_d = final_data.get("eval_duration").and_then(Value::as_u64);
            let p_n = final_data.get("prompt_eval_count").and_then(Value::as_u64);
            let p_d = final_data
                .get("prompt_eval_duration")
                .and_then(Value::as_u64);
            let load_d = final_data.get("load_duration").and_then(Value::as_u64);

            let prompt_tok_s = match (p_n, p_d) {
                (Some(n), Some(d)) if n > 0 && d > 0 => json!(n as f64 / (d as f64 / 1e9)),
                _ => Value::Null,
            };
            let tok_s = match (eval_n, eval_d) {
                (Some(n), Some(d)) if n > 0 && d > 0 => json!(n as f64 / (d as f64 / 1e9)),
                _ => Value::Null,
            };
            let reload_ms = load_d
                .filter(|&d| d > 0)
                .map(|d| json!(d as f64 / 1e6))
                .unwrap_or(Value::Null);

            let ttft_ms = first
                .map(|t| json!(t.duration_since(started).as_secs_f64() * 1000.0))
                .unwrap_or(Value::Null);
            let total_ms = started.elapsed().as_secs_f64() * 1000.0;

            let _ = tx
                .send(Ok(ChatChunk {
                    done: true,
                    finish_reason: final_data
                        .get("done_reason")
                        .and_then(Value::as_str)
                        .map(str::to_string),
                    stats: json!({
                        "ttft_ms": ttft_ms,
                        "total_ms": total_ms,
                        "prompt_tokens": p_n,
                        "completion_tokens": eval_n,
                        "prompt_tok_s": prompt_tok_s,
                        "tok_s": tok_s,
                        "reload_ms": reload_ms,
                    }),
                    ..Default::default()
                }))
                .await;
        });

        Ok(MpscChatStream::into_stream(rx))
    }

    async fn shutdown(&self) -> Result<(), CoreError> {
        let loaded_ids: Vec<String> = self
            .loaded
            .lock()
            .map(|g| g.keys().cloned().collect())
            .unwrap_or_default();
        for mid in loaded_ids {
            let _ = self.unload(&mid).await;
        }
        let child_opt = self.proc_handle.lock().ok().and_then(|mut g| g.take());
        if let Some(mut child) = child_opt {
            let _ = tokio::task::spawn_blocking(move || {
                if child.try_wait().ok().flatten().is_none() {
                    #[cfg(unix)]
                    {
                        let pid = child.id().to_string();
                        let _ = Command::new("kill")
                            .args(["-TERM", &pid])
                            .stdin(Stdio::null())
                            .stdout(Stdio::null())
                            .stderr(Stdio::null())
                            .status();
                    }
                    #[cfg(not(unix))]
                    {
                        let _ = child.kill();
                    }
                    let deadline = Instant::now() + Duration::from_secs(10);
                    loop {
                        match child.try_wait() {
                            Ok(Some(_)) => break,
                            Ok(None) if Instant::now() < deadline => {
                                std::thread::sleep(Duration::from_millis(50));
                            }
                            _ => {
                                let _ = child.kill();
                                let _ = child.wait();
                                break;
                            }
                        }
                    }
                }
            })
            .await;
        }
        self.job.close();
        Ok(())
    }

    fn kill_all_sync(&self) {
        if let Ok(mut g) = self.proc_handle.lock() {
            if let Some(child) = g.as_mut() {
                let _ = child.kill();
            }
        }
        self.job.close();
    }
}
