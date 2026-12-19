use crate::traits::{
    ChatChunk, ChatMessage, ChatParams, ChatStream, ChatToolCall, CoreError, InferenceProvider,
    LoadOptions, ModelRecord,
};
use async_trait::async_trait;
use futures_util::{Stream, StreamExt};
use orqis_platform::ChildGuard;
use orqis_protocol::RuntimeConfig;
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, HashMap, HashSet};
use std::fs::File;
use std::net::TcpListener;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex, RwLock};
use std::task::{Context, Poll};
use std::time::{Duration, Instant};
use tokio::sync::mpsc;

#[cfg(windows)]
use std::os::windows::process::CommandExt;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub(crate) struct MpscChatStream {
    rx: mpsc::Receiver<Result<ChatChunk, CoreError>>,
}

impl MpscChatStream {
    pub fn into_stream(rx: mpsc::Receiver<Result<ChatChunk, CoreError>>) -> ChatStream {
        Box::pin(Self { rx })
    }
}

impl Stream for MpscChatStream {
    type Item = Result<ChatChunk, CoreError>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.rx.poll_recv(cx)
    }
}

#[derive(Debug, Default)]
pub struct ThinkTagParser {
    in_think: bool,
    pending: String,
}

impl ThinkTagParser {
    pub fn new() -> Self {
        Self::default()
    }

    fn trailing_partial_len(text: &str, tag: &str) -> usize {
        let max_check = (tag.len() - 1).min(text.len());
        for len in (1..=max_check).rev() {
            let start = text.len() - len;
            if text.is_char_boundary(start) && tag.starts_with(&text[start..]) {
                return len;
            }
        }
        0
    }

    pub fn push(&mut self, chunk: &str) -> (String, String) {
        if chunk.is_empty() && self.pending.is_empty() {
            return (String::new(), String::new());
        }
        if !self.in_think && self.pending.is_empty() && !chunk.contains('<') {
            return (chunk.to_string(), String::new());
        }
        self.pending.push_str(chunk);
        let mut content = String::new();
        let mut reasoning = String::new();
        loop {
            if !self.in_think {
                if let Some(idx) = self.pending.find("<think>") {
                    content.push_str(&self.pending[..idx]);
                    self.pending.drain(..idx + "<think>".len());
                    self.in_think = true;
                } else {
                    let keep = Self::trailing_partial_len(&self.pending, "<think>");
                    let emit_end = self.pending.len() - keep;
                    if emit_end > 0 {
                        content.push_str(&self.pending[..emit_end]);
                        self.pending.drain(..emit_end);
                    }
                    break;
                }
            } else if let Some(idx) = self.pending.find("</think>") {
                reasoning.push_str(&self.pending[..idx]);
                self.pending.drain(..idx + "</think>".len());
                self.in_think = false;
            } else {
                let keep = Self::trailing_partial_len(&self.pending, "</think>");
                let emit_end = self.pending.len() - keep;
                if emit_end > 0 {
                    reasoning.push_str(&self.pending[..emit_end]);
                    self.pending.drain(..emit_end);
                }
                break;
            }
        }
        (content, reasoning)
    }

    pub fn finish(&mut self) -> (String, String) {
        if self.pending.is_empty() {
            return (String::new(), String::new());
        }
        let rem = std::mem::take(&mut self.pending);
        if self.in_think {
            self.in_think = false;
            (String::new(), rem)
        } else {
            (rem, String::new())
        }
    }
}

/// Tool-call arguments arrive as an object (Ollama) or a JSON string (OpenAI-style).
pub fn parse_arguments(raw: &Value) -> Value {
    match raw {
        Value::Object(_) => raw.clone(),
        Value::String(s) => {
            let trimmed = s.trim();
            if trimmed.is_empty() {
                return json!({});
            }
            match serde_json::from_str::<Value>(trimmed) {
                Ok(v @ Value::Object(_)) => v,
                Ok(other) => json!({ "value": other }),
                Err(_) => json!({ "_raw": s }),
            }
        }
        _ => json!({}),
    }
}

pub(crate) fn resolve_base_dir() -> PathBuf {
    if let Some(cfg_dir) = std::env::var_os("ORQIS_CONFIG_DIR") {
        let p = PathBuf::from(cfg_dir);
        if let Some(parent) = p.parent() {
            if !parent.as_os_str().is_empty() {
                return parent.to_path_buf();
            }
        }
    }
    std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."))
}

pub(crate) fn resolve_server_binary(rt: &RuntimeConfig) -> PathBuf {
    let base = resolve_base_dir();
    let cand = rt.server_path(&base);
    if cand.exists() {
        return cand;
    }
    if let Ok(cwd) = std::env::current_dir() {
        let cwd_cand = rt.server_path(&cwd);
        if cwd_cand.exists() {
            return cwd_cand;
        }
    }
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let exe_cand = rt.server_path(dir);
            if exe_cand.exists() {
                return exe_cand;
            }
        }
    }
    cand
}

fn port_free(host: &str, port: u16) -> bool {
    TcpListener::bind((host, port)).is_ok()
}

fn tail_file(path: &Path, lines: usize) -> String {
    match std::fs::read_to_string(path) {
        Ok(text) => {
            let all: Vec<&str> = text.lines().collect();
            let start = all.len().saturating_sub(lines);
            all[start..].join("\n")
        }
        Err(_) => String::new(),
    }
}

#[derive(Debug)]
struct ServerProcess {
    port: u16,
    child: Child,
    #[allow(dead_code)]
    log_path: PathBuf,
    url: String,
}

pub struct LlamaCppProvider {
    pub config: RuntimeConfig,
    pub logs_dir: PathBuf,
    runtime: Arc<RwLock<RuntimeConfig>>,
    servers: Arc<Mutex<HashMap<String, ServerProcess>>>,
    job: Box<dyn ChildGuard>,
    http: reqwest::Client,
}

impl std::fmt::Debug for LlamaCppProvider {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("LlamaCppProvider")
            .field("config", &self.config)
            .field("logs_dir", &self.logs_dir)
            .finish()
    }
}

impl LlamaCppProvider {
    pub fn new(config: RuntimeConfig, logs_dir: PathBuf) -> Self {
        let _ = std::fs::create_dir_all(&logs_dir);
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(10))
            .build()
            .unwrap_or_else(|_| reqwest::Client::new());
        Self {
            runtime: Arc::new(RwLock::new(config.clone())),
            config,
            logs_dir,
            servers: Arc::new(Mutex::new(HashMap::new())),
            job: orqis_platform::create_child_guard(false),
            http,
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

    pub fn binary_path(&self) -> PathBuf {
        let rt = self.current_runtime();
        resolve_server_binary(&rt)
    }

    pub fn server_pid(&self, model_id: &str) -> Option<u32> {
        let guard = self.servers.lock().ok()?;
        guard.get(model_id).map(|s| s.child.id())
    }

    fn pick_port(&self, rt: &RuntimeConfig) -> u16 {
        let used: HashSet<u16> = self
            .servers
            .lock()
            .map(|g| g.values().map(|s| s.port).collect())
            .unwrap_or_default();
        let mut port = rt.base_port;
        while used.contains(&port) || !port_free(&rt.host, port) {
            port = port.saturating_add(1);
            if port == u16::MAX {
                break;
            }
        }
        port
    }

    pub fn build_args(&self, model: &ModelRecord, opts: LoadOptions, port: u16) -> Vec<String> {
        let rt = self.current_runtime();
        let binary = resolve_server_binary(&rt);
        let mut args = vec![
            binary.to_string_lossy().into_owned(),
            "--model".to_string(),
            model.path.to_string_lossy().into_owned(),
            "--alias".to_string(),
            model.id().to_string(),
            "--host".to_string(),
            rt.host.clone(),
            "--port".to_string(),
            port.to_string(),
            "--ctx-size".to_string(),
            opts.ctx.to_string(),
            "--n-gpu-layers".to_string(),
            opts.gpu_layers.to_string(),
            "--threads".to_string(),
            rt.threads.to_string(),
            "--batch-size".to_string(),
            rt.batch_size.to_string(),
            "--parallel".to_string(),
            "1".to_string(),
            "--jinja".to_string(),
            "--no-webui".to_string(),
            "--flash-attn".to_string(),
            if rt.flash_attn {
                "on".to_string()
            } else {
                "off".to_string()
            },
        ];
        if !rt.kv_cache_type.is_empty() && rt.flash_attn {
            args.push("--cache-type-k".to_string());
            args.push(rt.kv_cache_type.clone());
            args.push("--cache-type-v".to_string());
            args.push(rt.kv_cache_type);
        }
        args
    }

    pub fn wire_message(m: &ChatMessage) -> Value {
        if m.role == "tool" {
            return json!({
                "role": "tool",
                "tool_call_id": m.tool_call_id.clone().unwrap_or_default(),
                "content": m.content,
            });
        }
        if let Some(calls) = &m.tool_calls {
            if !calls.is_empty() {
                let wire_calls: Vec<Value> = calls
                    .iter()
                    .map(|c| {
                        let args_str = serde_json::to_string(&c.arguments)
                            .unwrap_or_else(|_| "{}".to_string());
                        json!({
                            "id": c.id,
                            "type": "function",
                            "function": {
                                "name": c.name,
                                "arguments": args_str,
                            }
                        })
                    })
                    .collect();
                let content_val = if m.content.is_empty() {
                    Value::Null
                } else {
                    Value::String(m.content.clone())
                };
                return json!({
                    "role": "assistant",
                    "content": content_val,
                    "tool_calls": wire_calls,
                });
            }
        }
        json!({
            "role": m.role,
            "content": m.content,
        })
    }

    async fn stop_process(mut proc_handle: ServerProcess) {
        let _ = tokio::task::spawn_blocking(move || {
            if proc_handle.child.try_wait().ok().flatten().is_none() {
                #[cfg(unix)]
                {
                    let pid = proc_handle.child.id().to_string();
                    let _ = Command::new("kill")
                        .args(["-TERM", &pid])
                        .stdin(Stdio::null())
                        .stdout(Stdio::null())
                        .stderr(Stdio::null())
                        .status();
                }
                #[cfg(not(unix))]
                {
                    let _ = proc_handle.child.kill();
                }

                let deadline = Instant::now() + Duration::from_secs(10);
                loop {
                    match proc_handle.child.try_wait() {
                        Ok(Some(_)) => break,
                        Ok(None) if Instant::now() < deadline => {
                            std::thread::sleep(Duration::from_millis(50));
                        }
                        _ => {
                            let _ = proc_handle.child.kill();
                            let _ = proc_handle.child.wait();
                            break;
                        }
                    }
                }
            }
        })
        .await;
    }

    async fn wait_healthy(
        &self,
        model_id: &str,
        url: &str,
        log_path: &Path,
        timeout_s: f64,
    ) -> Result<(), CoreError> {
        let deadline = Instant::now() + Duration::from_secs_f64(timeout_s.max(1.0));
        let health_url = format!("{url}/health");
        while Instant::now() < deadline {
            {
                let mut guard = self
                    .servers
                    .lock()
                    .map_err(|_| CoreError::Provider("Server lock poisoned".to_string()))?;
                if let Some(srv) = guard.get_mut(model_id) {
                    if let Ok(Some(status)) = srv.child.try_wait() {
                        let code = status
                            .code()
                            .map(|c| c.to_string())
                            .unwrap_or_else(|| "signal".to_string());
                        return Err(CoreError::Provider(format!(
                            "llama-server exited with code {code}.\n{}",
                            tail_file(log_path, 12)
                        )));
                    }
                } else {
                    return Err(CoreError::Provider(
                        "llama-server stopped during startup".to_string(),
                    ));
                }
            }

            if let Ok(resp) = self
                .http
                .get(&health_url)
                .timeout(Duration::from_secs(2))
                .send()
                .await
            {
                if resp.status().is_success() {
                    return Ok(());
                }
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
        Err(CoreError::Provider(format!(
            "llama-server did not become ready within {:.0}s.\n{}",
            timeout_s,
            tail_file(log_path, 12)
        )))
    }
}

#[async_trait]
impl InferenceProvider for LlamaCppProvider {
    fn name(&self) -> &str {
        "llama.cpp"
    }

    fn availability(&self) -> (bool, String) {
        let binary = self.binary_path();
        if !binary.is_file() {
            return (
                false,
                format!("llama-server not found at {}", binary.display()),
            );
        }
        (true, binary.display().to_string())
    }

    async fn version(&self) -> Option<String> {
        let binary = self.binary_path();
        if !binary.is_file() {
            return None;
        }
        let out = tokio::task::spawn_blocking(move || {
            let mut cmd = Command::new(&binary);
            cmd.arg("--version");
            #[cfg(windows)]
            cmd.creation_flags(CREATE_NO_WINDOW);
            cmd.output()
        })
        .await
        .ok()?
        .ok()?;
        let mut combined = String::from_utf8_lossy(&out.stdout).into_owned();
        combined.push_str(&String::from_utf8_lossy(&out.stderr));
        if let Some(line) = combined.lines().find(|ln| ln.starts_with("version")) {
            return line.split_once(':').map(|(_, v)| v.trim().to_string());
        }
        combined
            .lines()
            .rev()
            .map(str::trim)
            .find(|l| !l.is_empty())
            .map(str::to_string)
    }

    async fn load(&self, model: &ModelRecord, opts: LoadOptions) -> Result<(), CoreError> {
        if self.is_loaded(model.id()) {
            return Ok(());
        }
        let (ok, detail) = self.availability();
        if !ok {
            return Err(CoreError::Provider(detail));
        }
        let rt = self.current_runtime();
        let port = self.pick_port(&rt);
        let _ = std::fs::create_dir_all(&self.logs_dir);
        let log_path = self
            .logs_dir
            .join(format!("llama-server-{}.log", model.id()));
        let args = self.build_args(model, opts, port);
        tracing::info!("Starting {}", args.join(" "));

        let log_stdout = File::create(&log_path)?;
        let log_stderr = log_stdout.try_clone()?;

        let mut cmd = Command::new(&args[0]);
        cmd.args(&args[1..])
            .stdin(Stdio::null())
            .stdout(Stdio::from(log_stdout))
            .stderr(Stdio::from(log_stderr));
        #[cfg(windows)]
        cmd.creation_flags(CREATE_NO_WINDOW);

        let child = cmd
            .spawn()
            .map_err(|e| CoreError::Provider(format!("Failed to start llama-server ({e}).")))?;
        let pid = child.id();
        if let Err(e) = self.job.assign(pid) {
            tracing::warn!("ChildGuard assign failed for llama-server pid {pid}: {e}");
        }
        let url = format!("http://{}:{}", rt.host, port);
        let proc_handle = ServerProcess {
            port,
            child,
            log_path: log_path.clone(),
            url: url.clone(),
        };
        {
            let mut guard = self
                .servers
                .lock()
                .map_err(|_| CoreError::Provider("Server lock poisoned".to_string()))?;
            guard.insert(model.id().to_string(), proc_handle);
        }

        if let Err(err) = self
            .wait_healthy(model.id(), &url, &log_path, rt.startup_timeout_s)
            .await
        {
            let removed = self
                .servers
                .lock()
                .ok()
                .and_then(|mut g| g.remove(model.id()));
            if let Some(s) = removed {
                Self::stop_process(s).await;
            }
            return Err(err);
        }
        Ok(())
    }

    async fn unload(&self, model_id: &str) -> Result<(), CoreError> {
        let removed = self
            .servers
            .lock()
            .map_err(|_| CoreError::Provider("Server lock poisoned".to_string()))?
            .remove(model_id);
        if let Some(srv) = removed {
            Self::stop_process(srv).await;
        }
        Ok(())
    }

    fn is_loaded(&self, model_id: &str) -> bool {
        let Ok(mut guard) = self.servers.lock() else {
            return false;
        };
        match guard.get_mut(model_id) {
            Some(srv) => srv.child.try_wait().ok().flatten().is_none(),
            None => false,
        }
    }

    async fn chat_stream(
        &self,
        model_id: &str,
        messages: &[ChatMessage],
        params: &ChatParams,
    ) -> Result<ChatStream, CoreError> {
        let url = {
            let mut guard = self
                .servers
                .lock()
                .map_err(|_| CoreError::Provider("Server lock poisoned".to_string()))?;
            if let Some(srv) = guard.get_mut(model_id) {
                if srv.child.try_wait().ok().flatten().is_none() {
                    srv.url.clone()
                } else {
                    return Err(CoreError::Provider(format!(
                        "Model '{model_id}' is not loaded"
                    )));
                }
            } else {
                return Err(CoreError::Provider(format!(
                    "Model '{model_id}' is not loaded"
                )));
            }
        };

        let wire_msgs: Vec<Value> = messages.iter().map(Self::wire_message).collect();
        let mut body = Map::new();
        body.insert("model".to_string(), json!(model_id));
        body.insert("messages".to_string(), Value::Array(wire_msgs));
        body.insert("stream".to_string(), json!(true));
        body.insert("max_tokens".to_string(), json!(params.max_tokens));
        body.insert("temperature".to_string(), json!(params.temperature));
        body.insert("top_p".to_string(), json!(params.top_p));
        if let Some(seed) = params.seed {
            body.insert("seed".to_string(), json!(seed));
        }
        if let Value::Object(extra_map) = &params.extra {
            for (k, v) in extra_map {
                body.insert(k.clone(), v.clone());
            }
        }
        if let Some(stop) = &params.stop {
            if !stop.is_empty() {
                body.insert("stop".to_string(), json!(stop));
            }
        }
        if let Some(thinking) = params.thinking {
            body.insert(
                "chat_template_kwargs".to_string(),
                json!({ "enable_thinking": thinking }),
            );
        }
        if let Some(tools) = &params.tools {
            if !tools.is_empty() {
                body.insert("tools".to_string(), json!(tools));
            }
        }
        if let Some(schema) = &params.json_schema {
            body.insert(
                "response_format".to_string(),
                json!({
                    "type": "json_schema",
                    "json_schema": {
                        "name": "output",
                        "schema": schema,
                    }
                }),
            );
        }

        let started = Instant::now();
        let resp = self
            .http
            .post(format!("{url}/v1/chat/completions"))
            .json(&Value::Object(body))
            .send()
            .await
            .map_err(|e| CoreError::Provider(format!("llama-server request failed: {e}")))?;

        if !resp.status().is_success() {
            let code = resp.status().as_u16();
            let text = resp.text().await.unwrap_or_default();
            let snippet: String = text.chars().take(500).collect();
            return Err(CoreError::Provider(format!(
                "llama-server returned {code}: {snippet}"
            )));
        }

        let (tx, rx) = mpsc::channel::<Result<ChatChunk, CoreError>>(64);
        tokio::spawn(async move {
            #[derive(Default)]
            struct PartialTool {
                id: Option<String>,
                name: String,
                arguments: String,
            }

            let mut partial_calls: BTreeMap<usize, PartialTool> = BTreeMap::new();
            let mut think_parser = ThinkTagParser::new();
            let mut first_token_at: Option<Instant> = None;
            let mut finish_reason: Option<String> = None;
            let mut timings: Value = Value::Null;
            let mut usage: Value = Value::Null;
            let mut buf = Vec::<u8>::new();
            let mut stream = resp.bytes_stream();
            let mut done_sse = false;

            while let Some(item) = stream.next().await {
                let bytes = match item {
                    Ok(b) => b,
                    Err(e) => {
                        let _ = tx
                            .send(Err(CoreError::Provider(format!(
                                "llama-server stream failed: {e}"
                            ))))
                            .await;
                        return;
                    }
                };
                buf.extend_from_slice(&bytes);
                while let Some(pos) = buf.iter().position(|&b| b == b'\n') {
                    let line_bytes: Vec<u8> = buf.drain(..=pos).collect();
                    let line = String::from_utf8_lossy(&line_bytes);
                    let line = line.trim_end_matches(&['\r', '\n'][..]);
                    if !line.starts_with("data:") {
                        continue;
                    }
                    let payload = line[5..].trim();
                    if payload == "[DONE]" {
                        done_sse = true;
                        break;
                    }
                    let Ok(data) = serde_json::from_str::<Value>(payload) else {
                        continue;
                    };
                    if let Some(t) = data.get("timings").filter(|v| !v.is_null()) {
                        timings = t.clone();
                    }
                    if let Some(u) = data.get("usage").filter(|v| !v.is_null()) {
                        usage = u.clone();
                    }
                    if let Some(choices) = data.get("choices").and_then(Value::as_array) {
                        for choice in choices {
                            if let Some(fr) = choice.get("finish_reason").and_then(Value::as_str) {
                                finish_reason = Some(fr.to_string());
                            }
                            let delta = choice.get("delta").unwrap_or(&Value::Null);
                            if let Some(tcs) = delta.get("tool_calls").and_then(Value::as_array) {
                                for tc in tcs {
                                    let idx = tc.get("index").and_then(Value::as_u64).unwrap_or(0)
                                        as usize;
                                    let slot = partial_calls.entry(idx).or_default();
                                    if let Some(id) = tc.get("id").and_then(Value::as_str) {
                                        if !id.is_empty() {
                                            slot.id = Some(id.to_string());
                                        }
                                    }
                                    if let Some(fn_obj) = tc.get("function") {
                                        if let Some(n) = fn_obj.get("name").and_then(Value::as_str)
                                        {
                                            slot.name.push_str(n);
                                        }
                                        if let Some(a) =
                                            fn_obj.get("arguments").and_then(Value::as_str)
                                        {
                                            slot.arguments.push_str(a);
                                        }
                                    }
                                }
                            }
                            let raw_content = delta
                                .get("content")
                                .and_then(Value::as_str)
                                .unwrap_or_default();
                            let raw_reasoning = delta
                                .get("reasoning_content")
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
                            if !content.is_empty() || !reasoning.is_empty() {
                                if first_token_at.is_none() {
                                    first_token_at = Some(Instant::now());
                                }
                                if tx
                                    .send(Ok(ChatChunk {
                                        content,
                                        reasoning,
                                        ..Default::default()
                                    }))
                                    .await
                                    .is_err()
                                {
                                    return;
                                }
                            }
                        }
                    }
                }
                if done_sse {
                    break;
                }
            }

            let (rem_content, rem_reasoning) = think_parser.finish();
            if !rem_content.is_empty() || !rem_reasoning.is_empty() {
                if first_token_at.is_none() {
                    first_token_at = Some(Instant::now());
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

            if !partial_calls.is_empty() {
                let tool_calls: Vec<ChatToolCall> = partial_calls
                    .into_iter()
                    .map(|(i, c)| ChatToolCall {
                        id: c.id.unwrap_or_else(|| format!("call_{i}")),
                        name: c.name,
                        arguments: parse_arguments(&Value::String(c.arguments)),
                    })
                    .collect();
                if tx
                    .send(Ok(ChatChunk {
                        tool_calls,
                        ..Default::default()
                    }))
                    .await
                    .is_err()
                {
                    return;
                }
            }

            let prompt_tokens = timings
                .get("prompt_n")
                .or_else(|| usage.get("prompt_tokens"))
                .cloned()
                .unwrap_or(Value::Null);
            let completion_tokens = timings
                .get("predicted_n")
                .or_else(|| usage.get("completion_tokens"))
                .cloned()
                .unwrap_or(Value::Null);
            let prompt_tok_s = timings
                .get("prompt_per_second")
                .cloned()
                .unwrap_or(Value::Null);
            let tok_s = timings
                .get("predicted_per_second")
                .cloned()
                .unwrap_or(Value::Null);

            let ttft_ms = first_token_at
                .map(|t| json!(t.duration_since(started).as_secs_f64() * 1000.0))
                .unwrap_or(Value::Null);
            let total_ms = started.elapsed().as_secs_f64() * 1000.0;

            let _ = tx
                .send(Ok(ChatChunk {
                    done: true,
                    finish_reason,
                    stats: json!({
                        "ttft_ms": ttft_ms,
                        "total_ms": total_ms,
                        "prompt_tokens": prompt_tokens,
                        "completion_tokens": completion_tokens,
                        "prompt_tok_s": prompt_tok_s,
                        "tok_s": tok_s,
                    }),
                    ..Default::default()
                }))
                .await;
        });

        Ok(MpscChatStream::into_stream(rx))
    }

    async fn shutdown(&self) -> Result<(), CoreError> {
        let drained: Vec<(String, ServerProcess)> = {
            let mut guard = self
                .servers
                .lock()
                .map_err(|_| CoreError::Provider("Server lock poisoned".to_string()))?;
            guard.drain().collect()
        };
        for (_, srv) in drained {
            Self::stop_process(srv).await;
        }
        self.job.close();
        Ok(())
    }

    fn kill_all_sync(&self) {
        if let Ok(mut guard) = self.servers.lock() {
            for srv in guard.values_mut() {
                let _ = srv.child.kill();
            }
        }
        self.job.close();
    }
}
