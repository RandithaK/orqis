use crate::events::EventBus;
use crate::traits::{CoreError, InferenceProvider, ModelRecord, NativePullProgressCb};
use futures_util::StreamExt;
use reqwest::{Client, StatusCode};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncSeekExt, AsyncWriteExt, SeekFrom};
use tokio::sync::watch;
use tracing::{info, warn};

const CHUNK_SIZE: usize = 1 << 20;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct DownloadStatus {
    pub key: String,
    pub file: String,
    pub received: u64,
    pub total: Option<u64>,
    pub bytes_per_s: f64,
    pub status: String, // running | done | error | cancelled
    pub error: Option<String>,
}

impl From<DownloadStatus> for orqis_protocol::DownloadStatusView {
    fn from(s: DownloadStatus) -> Self {
        Self {
            key: s.key,
            file: s.file,
            received: s.received,
            total: s.total,
            bytes_per_s: s.bytes_per_s,
            status: s.status,
            error: s.error,
        }
    }
}

pub type FinishCallback = Arc<dyn Fn(&DownloadStatus) + Send + Sync>;

#[derive(Debug, Clone)]
struct ActiveTask {
    id: u64,
    cancel_tx: watch::Sender<bool>,
    done_rx: watch::Receiver<bool>,
}

struct DoneGuard(watch::Sender<bool>);

impl Drop for DoneGuard {
    fn drop(&mut self) {
        let _ = self.0.send(true);
    }
}

#[derive(Clone)]
pub struct DownloadManager {
    pub directory: PathBuf,
    bus: Option<EventBus>,
    client: Client,
    on_finish: Arc<RwLock<Option<FinishCallback>>>,
    statuses: Arc<RwLock<HashMap<String, DownloadStatus>>>,
    tasks: Arc<Mutex<HashMap<String, ActiveTask>>>,
    next_id: Arc<AtomicU64>,
}

impl std::fmt::Debug for DownloadManager {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DownloadManager")
            .field("directory", &self.directory)
            .finish()
    }
}

impl DownloadManager {
    pub fn new(directory: PathBuf, bus: Option<EventBus>) -> Self {
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .read_timeout(Duration::from_secs(60))
            .build()
            .unwrap_or_else(|_| Client::new());
        Self {
            directory,
            bus,
            client,
            on_finish: Arc::new(RwLock::new(None)),
            statuses: Arc::new(RwLock::new(HashMap::new())),
            tasks: Arc::new(Mutex::new(HashMap::new())),
            next_id: Arc::new(AtomicU64::new(1)),
        }
    }

    pub fn with_on_finish(self, cb: FinishCallback) -> Self {
        self.set_on_finish(cb);
        self
    }

    pub fn set_on_finish(&self, cb: FinishCallback) {
        let mut guard = self.on_finish.write().unwrap_or_else(|e| e.into_inner());
        *guard = Some(cb);
    }

    pub fn active(&self) -> Vec<DownloadStatus> {
        let guard = self.statuses.read().unwrap_or_else(|e| e.into_inner());
        guard
            .values()
            .filter(|s| s.status == "running")
            .cloned()
            .collect()
    }

    pub fn status(&self, key: &str) -> Option<DownloadStatus> {
        let guard = self.statuses.read().unwrap_or_else(|e| e.into_inner());
        guard.get(key).cloned()
    }

    pub fn is_running(&self, key: &str) -> bool {
        let guard = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
        guard.get(key).is_some_and(|t| !*t.done_rx.borrow())
    }

    pub fn start(&self, key: &str, url: &str, file: &str) -> Result<DownloadStatus, CoreError> {
        if file.is_empty() || file.contains('/') || file.contains('\\') || file.starts_with('.') {
            return Err(CoreError::BadRequest(format!("Invalid file name: {file}")));
        }

        if self.is_running(key) {
            if let Some(existing) = self.status(key) {
                return Ok(existing);
            }
        }

        let st = DownloadStatus {
            key: key.to_string(),
            file: file.to_string(),
            received: 0,
            total: None,
            bytes_per_s: 0.0,
            status: "running".to_string(),
            error: None,
        };

        let task_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (cancel_tx, mut cancel_rx) = watch::channel(false);
        let (done_tx, done_rx) = watch::channel(false);

        {
            let mut s_guard = self.statuses.write().unwrap_or_else(|e| e.into_inner());
            s_guard.insert(key.to_string(), st.clone());
        }
        {
            let mut t_guard = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            t_guard.insert(
                key.to_string(),
                ActiveTask {
                    id: task_id,
                    cancel_tx,
                    done_rx,
                },
            );
        }

        let mgr = self.clone();
        let key_owned = key.to_string();
        let url_owned = url.to_string();
        let mut st_local = st.clone();

        tokio::spawn(async move {
            let _done_guard = DoneGuard(done_tx);
            let outcome = tokio::select! {
                biased;
                _ = wait_cancelled(&mut cancel_rx) => Err(CoreError::Cancelled),
                res = mgr.run_download(&mut st_local, &url_owned) => res,
            };

            match outcome {
                Ok(()) => {
                    st_local.status = "done".to_string();
                    st_local.error = None;
                    info!("Downloaded {} ({} bytes)", st_local.file, st_local.received);
                }
                Err(CoreError::Cancelled) => {
                    st_local.status = "cancelled".to_string();
                }
                Err(e) => {
                    st_local.status = "error".to_string();
                    st_local.error = Some(e.to_string());
                    warn!("Download of {} failed: {}", st_local.file, e);
                }
            }

            mgr.finish_task(&key_owned, task_id, st_local);
        });

        Ok(st)
    }

    pub async fn pull_native(
        &self,
        key: &str,
        model: &ModelRecord,
        provider: &dyn InferenceProvider,
    ) -> Result<DownloadStatus, CoreError> {
        if !provider.supports_native_pull() {
            return Err(CoreError::Provider(
                "Native model pull is not supported by this provider".to_string(),
            ));
        }

        let file_name = model.spec.file.clone();
        let st = DownloadStatus {
            key: key.to_string(),
            file: file_name,
            received: 0,
            total: None,
            bytes_per_s: 0.0,
            status: "running".to_string(),
            error: None,
        };

        let task_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (done_tx, done_rx) = watch::channel(false);

        {
            let mut s_guard = self.statuses.write().unwrap_or_else(|e| e.into_inner());
            s_guard.insert(key.to_string(), st.clone());
        }
        {
            let mut t_guard = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            t_guard.insert(
                key.to_string(),
                ActiveTask {
                    id: task_id,
                    cancel_tx,
                    done_rx,
                },
            );
        }

        self.run_native_pull_with_task(key, task_id, cancel_rx, done_tx, st, model, provider)
            .await
    }

    pub fn start_native_pull(
        &self,
        key: &str,
        model: ModelRecord,
        provider: Arc<dyn InferenceProvider>,
    ) -> Result<DownloadStatus, CoreError> {
        if !provider.supports_native_pull() {
            return Err(CoreError::Provider(
                "Native model pull is not supported by this provider".to_string(),
            ));
        }
        if self.is_running(key) {
            if let Some(existing) = self.status(key) {
                return Ok(existing);
            }
        }

        let initial = DownloadStatus {
            key: key.to_string(),
            file: model.spec.file.clone(),
            received: 0,
            total: None,
            bytes_per_s: 0.0,
            status: "running".to_string(),
            error: None,
        };

        let task_id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let (cancel_tx, cancel_rx) = watch::channel(false);
        let (done_tx, done_rx) = watch::channel(false);

        {
            let mut s_guard = self.statuses.write().unwrap_or_else(|e| e.into_inner());
            s_guard.insert(key.to_string(), initial.clone());
        }
        {
            let mut t_guard = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            t_guard.insert(
                key.to_string(),
                ActiveTask {
                    id: task_id,
                    cancel_tx,
                    done_rx,
                },
            );
        }

        let mgr = self.clone();
        let key_owned = key.to_string();
        let st_owned = initial.clone();
        tokio::spawn(async move {
            let _ = mgr
                .run_native_pull_with_task(
                    &key_owned,
                    task_id,
                    cancel_rx,
                    done_tx,
                    st_owned,
                    &model,
                    provider.as_ref(),
                )
                .await;
        });
        Ok(initial)
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_native_pull_with_task(
        &self,
        key: &str,
        task_id: u64,
        mut cancel_rx: watch::Receiver<bool>,
        done_tx: watch::Sender<bool>,
        st: DownloadStatus,
        model: &ModelRecord,
        provider: &dyn InferenceProvider,
    ) -> Result<DownloadStatus, CoreError> {
        let _done_guard = DoneGuard(done_tx);
        let progress_state = Arc::new(Mutex::new((
            st,
            Instant::now(),
            0_u64,
            Instant::now() - Duration::from_secs(1),
        )));
        let mgr_cb = self.clone();
        let ps_cb = Arc::clone(&progress_state);
        let key_cb = key.to_string();

        let cb: NativePullProgressCb =
            Arc::new(move |completed: u64, total: u64, _status: &str| {
                let emit_snap = {
                    let mut guard = ps_cb.lock().unwrap_or_else(|e| e.into_inner());
                    let (ref mut cur, ref mut win_start, ref mut win_bytes, ref mut last_emit) =
                        *guard;
                    let delta = completed.saturating_sub(cur.received);
                    cur.received = completed;
                    cur.total = if total > 0 { Some(total) } else { cur.total };
                    *win_bytes += delta;
                    let now = Instant::now();
                    let elapsed = now.duration_since(*win_start).as_secs_f64();
                    if elapsed >= 1.0 {
                        cur.bytes_per_s = *win_bytes as f64 / elapsed;
                        *win_start = now;
                        *win_bytes = 0;
                    }
                    if now.duration_since(*last_emit).as_secs_f64() >= 0.5 {
                        *last_emit = now;
                        Some(cur.clone())
                    } else {
                        None
                    }
                };
                if let Some(snap) = emit_snap {
                    mgr_cb.update_and_emit(&key_cb, snap);
                }
            });

        let outcome = tokio::select! {
            biased;
            _ = wait_cancelled(&mut cancel_rx) => Err(CoreError::Cancelled),
            res = provider.pull_native(model, Some(cb)) => res,
        };

        let mut final_st = {
            let guard = progress_state.lock().unwrap_or_else(|e| e.into_inner());
            guard.0.clone()
        };

        match outcome {
            Ok(()) => {
                final_st.status = "done".to_string();
                final_st.error = None;
            }
            Err(CoreError::Cancelled) => {
                final_st.status = "cancelled".to_string();
            }
            Err(e) => {
                final_st.status = "error".to_string();
                final_st.error = Some(e.to_string());
            }
        }

        self.finish_task(key, task_id, final_st.clone());
        Ok(final_st)
    }

    pub async fn wait(&self, key: &str) -> Option<DownloadStatus> {
        let done_rx = {
            let guard = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            guard.get(key).map(|t| t.done_rx.clone())
        };
        if let Some(mut rx) = done_rx {
            let _ = rx.wait_for(|&done| done).await;
        }
        self.status(key)
    }

    pub async fn cancel(&self, key: &str) {
        let task = {
            let guard = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            guard.get(key).cloned()
        };
        if let Some(mut t) = task {
            let _ = t.cancel_tx.send(true);
            let _ = t.done_rx.wait_for(|&done| done).await;
        }
    }

    pub async fn shutdown(&self) {
        let all: Vec<ActiveTask> = {
            let guard = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            guard.values().cloned().collect()
        };
        for t in &all {
            let _ = t.cancel_tx.send(true);
        }
        for mut t in all {
            let _ = t.done_rx.wait_for(|&done| done).await;
        }
    }

    async fn run_download(&self, st: &mut DownloadStatus, url: &str) -> Result<(), CoreError> {
        tokio::fs::create_dir_all(&self.directory).await?;
        let final_path = self.directory.join(&st.file);
        let part_path = self.directory.join(format!("{}.part", st.file));
        let offset = tokio::fs::metadata(&part_path)
            .await
            .map(|m| m.len())
            .unwrap_or(0);

        if let Some(fake_dir) = fake_download_dir() {
            self.run_fake_dir_download(st, &fake_dir, &part_path, offset, url)
                .await?;
        } else if cfg!(feature = "test-fakes") && is_test_fakes_env() {
            self.run_synthetic_fake_download(st, &part_path, offset)
                .await?;
        } else {
            self.run_http_download(st, url, &part_path, offset).await?;
        }

        if let Some(total) = st.total {
            if st.received < total {
                return Err(CoreError::Provider(
                    "Connection closed before the download finished".to_string(),
                ));
            }
        }

        tokio::fs::rename(&part_path, &final_path).await?;
        Ok(())
    }

    async fn run_http_download(
        &self,
        st: &mut DownloadStatus,
        url: &str,
        part_path: &Path,
        mut offset: u64,
    ) -> Result<(), CoreError> {
        let mut req = self.client.get(url);
        if offset > 0 {
            req = req.header(reqwest::header::RANGE, format!("bytes={offset}-"));
        }
        let resp = req.send().await?;
        let status = resp.status();

        if status == StatusCode::RANGE_NOT_SATISFIABLE && offset > 0 {
            st.received = offset;
            st.total = Some(offset);
            return Ok(());
        }
        if status != StatusCode::OK && status != StatusCode::PARTIAL_CONTENT {
            return Err(CoreError::Provider(format!(
                "HTTP {} from {url}",
                status.as_u16()
            )));
        }
        if status == StatusCode::OK {
            offset = 0;
        }

        let content_len = resp.content_length();
        st.total = content_len.map(|len| offset + len);
        st.received = offset;

        let mut file = open_part_file(part_path, offset > 0).await?;
        let mut stream = resp.bytes_stream();
        let mut win_start = Instant::now();
        let mut win_bytes = 0_u64;
        let mut last_emit = Instant::now() - Duration::from_secs(1);

        while let Some(chunk_res) = stream.next().await {
            let chunk = chunk_res?;
            file.write_all(&chunk).await?;
            let n = chunk.len() as u64;
            st.received += n;
            win_bytes += n;

            let now = Instant::now();
            let elapsed = now.duration_since(win_start).as_secs_f64();
            if elapsed >= 1.0 {
                st.bytes_per_s = win_bytes as f64 / elapsed;
                win_start = now;
                win_bytes = 0;
            }
            if now.duration_since(last_emit).as_secs_f64() >= 0.5 {
                last_emit = now;
                self.update_and_emit(&st.key, st.clone());
            }
        }
        file.flush().await?;
        Ok(())
    }

    async fn run_fake_dir_download(
        &self,
        st: &mut DownloadStatus,
        fake_dir: &Path,
        part_path: &Path,
        offset: u64,
        url: &str,
    ) -> Result<(), CoreError> {
        let src = fake_dir.join(&st.file);
        if !src.is_file() {
            return Err(CoreError::Provider(format!("HTTP 404 from {url}")));
        }

        let mut src_file = tokio::fs::File::open(&src).await?;
        let total_len = src_file.metadata().await?.len();
        if offset > total_len {
            return Err(CoreError::Provider(format!("HTTP 416 from {url}")));
        }
        if offset == total_len && offset > 0 {
            st.received = offset;
            st.total = Some(offset);
            return Ok(());
        }

        src_file.seek(SeekFrom::Start(offset)).await?;
        st.total = Some(total_len);
        st.received = offset;

        let mut out_file = open_part_file(part_path, offset > 0).await?;
        let mut buf = vec![0u8; CHUNK_SIZE];
        let mut win_start = Instant::now();
        let mut win_bytes = 0_u64;
        let mut last_emit = Instant::now() - Duration::from_secs(1);

        loop {
            let n = src_file.read(&mut buf).await?;
            if n == 0 {
                break;
            }
            out_file.write_all(&buf[..n]).await?;
            st.received += n as u64;
            win_bytes += n as u64;

            let now = Instant::now();
            let elapsed = now.duration_since(win_start).as_secs_f64();
            if elapsed >= 1.0 {
                st.bytes_per_s = win_bytes as f64 / elapsed;
                win_start = now;
                win_bytes = 0;
            }
            if now.duration_since(last_emit).as_secs_f64() >= 0.5 {
                last_emit = now;
                self.update_and_emit(&st.key, st.clone());
            }
        }
        out_file.flush().await?;
        Ok(())
    }

    async fn run_synthetic_fake_download(
        &self,
        st: &mut DownloadStatus,
        part_path: &Path,
        offset: u64,
    ) -> Result<(), CoreError> {
        let payload = synthetic_gguf_bytes();
        let total_len = payload.len() as u64;
        if offset >= total_len && offset > 0 {
            st.received = offset;
            st.total = Some(offset);
            return Ok(());
        }
        st.total = Some(total_len);
        st.received = offset;
        let mut out_file = open_part_file(part_path, offset > 0).await?;
        let slice = &payload[offset as usize..];
        out_file.write_all(slice).await?;
        out_file.flush().await?;
        st.received = total_len;
        Ok(())
    }

    fn update_and_emit(&self, key: &str, st: DownloadStatus) {
        {
            let mut guard = self.statuses.write().unwrap_or_else(|e| e.into_inner());
            guard.insert(key.to_string(), st.clone());
        }
        self.emit_status(&st);
    }

    fn finish_task(&self, key: &str, task_id: u64, st: DownloadStatus) {
        {
            let mut s_guard = self.statuses.write().unwrap_or_else(|e| e.into_inner());
            s_guard.insert(key.to_string(), st.clone());
        }
        {
            let mut t_guard = self.tasks.lock().unwrap_or_else(|e| e.into_inner());
            if t_guard.get(key).is_some_and(|t| t.id == task_id) {
                t_guard.remove(key);
            }
        }
        self.emit_status(&st);
        let cb = self
            .on_finish
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        if let Some(callback) = cb {
            callback(&st);
        }
    }

    fn emit_status(&self, st: &DownloadStatus) {
        if let Some(bus) = &self.bus {
            if let Ok(val) = serde_json::to_value(st) {
                bus.publish("model.download", val);
            }
        }
    }
}

async fn wait_cancelled(rx: &mut watch::Receiver<bool>) {
    if *rx.borrow() {
        return;
    }
    let _ = rx.wait_for(|&c| c).await;
}

async fn open_part_file(path: &Path, append: bool) -> Result<tokio::fs::File, std::io::Error> {
    let mut opts = tokio::fs::OpenOptions::new();
    opts.create(true);
    if append {
        opts.append(true);
    } else {
        opts.write(true).truncate(true);
    }
    opts.open(path).await
}

fn fake_download_dir() -> Option<PathBuf> {
    std::env::var_os("ORQIS_FAKE_DOWNLOAD_DIR")
        .filter(|v| !v.is_empty())
        .map(PathBuf::from)
}

fn is_test_fakes_env() -> bool {
    std::env::var("ORQIS_TEST_FAKES")
        .map(|v| v == "1" || v.eq_ignore_ascii_case("true"))
        .unwrap_or(false)
}

fn synthetic_gguf_bytes() -> Vec<u8> {
    fn push_str(buf: &mut Vec<u8>, s: &str) {
        let bytes = s.as_bytes();
        buf.extend_from_slice(&(bytes.len() as u64).to_le_bytes());
        buf.extend_from_slice(bytes);
    }
    fn push_kv_str(buf: &mut Vec<u8>, k: &str, v: &str) {
        push_str(buf, k);
        buf.extend_from_slice(&8_u32.to_le_bytes());
        push_str(buf, v);
    }
    fn push_kv_u32(buf: &mut Vec<u8>, k: &str, v: u32) {
        push_str(buf, k);
        buf.extend_from_slice(&4_u32.to_le_bytes());
        buf.extend_from_slice(&v.to_le_bytes());
    }

    let mut out = Vec::with_capacity(1024);
    out.extend_from_slice(b"GGUF");
    out.extend_from_slice(&3_u32.to_le_bytes());
    out.extend_from_slice(&0_u64.to_le_bytes());
    out.extend_from_slice(&9_u64.to_le_bytes());
    push_kv_str(&mut out, "general.architecture", "qwen3");
    push_kv_str(&mut out, "general.name", "Fake Downloaded Model");
    push_kv_str(&mut out, "general.size_label", "0.6B");
    push_kv_u32(&mut out, "general.file_type", 7);
    push_kv_u32(&mut out, "qwen3.context_length", 32768);
    push_kv_u32(&mut out, "qwen3.block_count", 24);
    push_kv_u32(&mut out, "qwen3.attention.head_count", 16);
    push_kv_u32(&mut out, "qwen3.attention.head_count_kv", 8);
    push_kv_u32(&mut out, "qwen3.embedding_length", 1024);
    out.resize(out.len() + 512, 0);
    out
}
