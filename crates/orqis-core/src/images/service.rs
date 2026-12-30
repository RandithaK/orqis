use crate::events::EventBus;
use crate::history::{ConversationStore, MessagePatch, NewMessageFields};
use crate::traits::{CoreError, ImageHook};
use async_trait::async_trait;
use futures_util::StreamExt;
use orqis_platform::ChildGuard;
use orqis_protocol::{
    ChatStartResponse, GalleryEntry, ImageCompleteMarker, ImageConfig, ImageDownloadStateView,
    ImageModelSpec, ImageModelView, ImageRuntimeView, ImagesStatusView, ToolCallEntry,
    WorkerCommand, WorkerEvent, WorkerGenerateOptions,
};
use rand::Rng;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::HashMap;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{Child, ChildStdin, Command};
use tokio::sync::{mpsc, Mutex as AsyncMutex, Notify};
use tokio::task::JoinHandle;

pub const COMPLETE_MARKER: &str = ".complete";
const HF_BASE: &str = "https://huggingface.co";

pub fn load_image_config() -> Result<ImageConfig, CoreError> {
    crate::config::load_yaml("images.yaml")
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct ImageRequest {
    pub prompt: String,
    pub model: Option<String>,
    pub negative_prompt: String,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub steps: Option<u32>,
    pub guidance: Option<f64>,
    pub seed: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ResolvedImageParams {
    pub prompt: String,
    pub negative_prompt: String,
    pub width: u32,
    pub height: u32,
    pub steps: u32,
    pub guidance: f64,
    pub seed: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DownloadState {
    pub model_id: String,
    pub received: u64,
    pub total: u64,
    pub bytes_per_s: f64,
    pub file: String,
    pub status: String,
    pub error: Option<String>,
}

impl DownloadState {
    fn running(model_id: &str) -> Self {
        Self {
            model_id: model_id.to_string(),
            received: 0,
            total: 0,
            bytes_per_s: 0.0,
            file: String::new(),
            status: "running".to_string(),
            error: None,
        }
    }

    pub fn to_view(&self) -> ImageDownloadStateView {
        ImageDownloadStateView {
            model_id: self.model_id.clone(),
            received: self.received,
            total: self.total,
            bytes_per_s: self.bytes_per_s,
            file: self.file.clone(),
            status: self.status.clone(),
            error: self.error.clone(),
        }
    }
}

#[derive(Debug, Clone)]
pub struct ChatImageRequest {
    pub text: String,
    pub conversation_id: Option<String>,
    pub project_id: Option<String>,
    pub model: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub steps: Option<u32>,
    pub seed: Option<u64>,
}

/// Optional coordinator allowing `ImageService` to unload resident LLMs before image generation
/// and reload them afterwards when invoked by a tool or agent.
#[async_trait]
pub trait ImageLlmCoordinator: Send + Sync {
    async fn loaded_ids(&self) -> Vec<String>;
    async fn unload(&self, model_id: &str) -> Result<(), CoreError>;
    async fn load(&self, model_id: &str) -> Result<(), CoreError>;
}

pub fn slugify(text: &str, limit: usize) -> String {
    static RE: OnceLock<Regex> = OnceLock::new();
    let re = RE.get_or_init(|| Regex::new(r"[^a-z0-9]+").expect("valid slug regex"));
    let lower = text.to_lowercase();
    let replaced = re.replace_all(&lower, "-");
    let trimmed = replaced.trim_matches('-');
    let clipped: String = trimmed.chars().take(limit).collect();
    let final_str = clipped.trim_end_matches('-');
    if final_str.is_empty() {
        "image".to_string()
    } else {
        final_str.to_string()
    }
}

pub fn unique_path(p: &Path) -> Result<PathBuf, CoreError> {
    if !p.exists() {
        return Ok(p.to_path_buf());
    }
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("image");
    let ext = p.extension().and_then(|s| s.to_str());
    for n in 2..10_000 {
        let name = match ext {
            Some(e) if !e.is_empty() => format!("{stem}-{n}.{e}"),
            _ => format!("{stem}-{n}"),
        };
        let cand = p.with_file_name(name);
        if !cand.exists() {
            return Ok(cand);
        }
    }
    Err(CoreError::Image(format!(
        "No free file name near {}",
        p.file_name().and_then(|s| s.to_str()).unwrap_or("image")
    )))
}

fn now_epoch() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn new_hex_id(len: usize) -> String {
    let raw = uuid::Uuid::new_v4().simple().to_string();
    raw.chars().take(len).collect()
}

fn is_test_fakes_active() -> bool {
    #[cfg(feature = "test-fakes")]
    {
        std::env::var("ORQIS_TEST_FAKES")
            .map(|v| v != "0")
            .unwrap_or(true)
    }
    #[cfg(not(feature = "test-fakes"))]
    {
        false
    }
}

fn worker_binary_name() -> &'static str {
    if cfg!(windows) {
        "orqis-image-worker.exe"
    } else {
        "orqis-image-worker"
    }
}

/// Resolve the bundled `orqis-image-worker` binary from `ORQIS_IMAGE_WORKER_BIN`, adjacent to the
/// current executable, or on `PATH`.
pub fn resolve_worker_binary() -> Option<PathBuf> {
    if let Ok(explicit) = std::env::var("ORQIS_IMAGE_WORKER_BIN") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            let p = PathBuf::from(trimmed);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    let bin = worker_binary_name();
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            let sibling = dir.join(bin);
            if sibling.is_file() {
                return Some(sibling);
            }
            // Also check parent directory (e.g. `target/debug/deps` test runners).
            if let Some(parent) = dir.parent() {
                let parent_sib = parent.join(bin);
                if parent_sib.is_file() {
                    return Some(parent_sib);
                }
            }
        }
    }
    if let Some(path_env) = std::env::var_os("PATH") {
        for dir in std::env::split_paths(&path_env) {
            let cand = dir.join(bin);
            if cand.is_file() {
                return Some(cand);
            }
        }
    }
    None
}

fn write_png_atomic(
    path: &Path,
    width: u32,
    height: u32,
    rgb: &[u8],
    metadata: &Value,
) -> Result<(), CoreError> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    let part = PathBuf::from(format!("{}.part", path.display()));
    {
        let file = std::fs::File::create(&part)?;
        let writer = BufWriter::new(file);
        let mut encoder = png::Encoder::new(writer, width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        let params_json = serde_json::to_string(metadata).unwrap_or_else(|_| "{}".to_string());
        encoder
            .add_text_chunk("parameters".to_string(), params_json)
            .map_err(|e| CoreError::Image(format!("PNG metadata error: {e}")))?;
        encoder
            .add_text_chunk("Software".to_string(), "Orqis".to_string())
            .map_err(|e| CoreError::Image(format!("PNG metadata error: {e}")))?;
        let mut png_writer = encoder
            .write_header()
            .map_err(|e| CoreError::Image(format!("PNG header error: {e}")))?;
        png_writer
            .write_image_data(rgb)
            .map_err(|e| CoreError::Image(format!("PNG encode error: {e}")))?;
    }
    std::fs::rename(&part, path)?;
    Ok(())
}

struct WorkerProcess {
    child: Child,
    stdin: ChildStdin,
    _guard: Box<dyn ChildGuard>,
    pending: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<WorkerEvent>>>>,
    reader_task: JoinHandle<()>,
}

impl WorkerProcess {
    async fn kill_and_cleanup(mut self) {
        self.reader_task.abort();
        let _ = self.child.kill().await;
        let _ = self.child.wait().await;
    }
}

struct DownloadJob {
    state: DownloadState,
    cancel: Arc<AtomicBool>,
    handle: JoinHandle<()>,
}

#[derive(Default)]
struct FakeWorkerState {
    loaded_dir: Option<String>,
}

struct ImageServiceInner {
    worker: AsyncMutex<Option<WorkerProcess>>,
    io_lock: AsyncMutex<()>,
    jobs_lock: AsyncMutex<()>,
    cancelled: AtomicBool,
    cancel_notify: Notify,
    active: Mutex<Option<Value>>,
    resident: Mutex<Option<String>>,
    last_device: Mutex<Option<String>>,
    idle_task: Mutex<Option<JoinHandle<()>>>,
    downloads: Mutex<HashMap<String, DownloadJob>>,
    worker_command: Mutex<Option<Vec<String>>>,
    hf_base_url: Mutex<Option<String>>,
    llm_coordinator: Mutex<Option<Arc<dyn ImageLlmCoordinator>>>,
    gpu_busy_check: Mutex<Option<Arc<dyn Fn() -> bool + Send + Sync>>>,
    fake_worker: AsyncMutex<FakeWorkerState>,
}

impl Default for ImageServiceInner {
    fn default() -> Self {
        Self {
            worker: AsyncMutex::new(None),
            io_lock: AsyncMutex::new(()),
            jobs_lock: AsyncMutex::new(()),
            cancelled: AtomicBool::new(false),
            cancel_notify: Notify::new(),
            active: Mutex::new(None),
            resident: Mutex::new(None),
            last_device: Mutex::new(None),
            idle_task: Mutex::new(None),
            downloads: Mutex::new(HashMap::new()),
            worker_command: Mutex::new(None),
            hf_base_url: Mutex::new(None),
            llm_coordinator: Mutex::new(None),
            gpu_busy_check: Mutex::new(None),
            fake_worker: AsyncMutex::new(FakeWorkerState::default()),
        }
    }
}

#[derive(Clone)]
pub struct ImageService {
    pub data_dir: PathBuf,
    pub models_dir: PathBuf,
    pub config: ImageConfig,
    pub bus: EventBus,
    inner: Arc<ImageServiceInner>,
}

impl std::fmt::Debug for ImageService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ImageService")
            .field("data_dir", &self.data_dir)
            .field("models_dir", &self.models_dir)
            .field("ready", &self.ready())
            .finish()
    }
}

impl ImageService {
    pub fn new(
        data_dir: PathBuf,
        models_root: PathBuf,
        bus: EventBus,
        config: ImageConfig,
    ) -> Self {
        Self {
            data_dir,
            models_dir: models_root.join("images"),
            config,
            bus,
            inner: Arc::new(ImageServiceInner::default()),
        }
    }

    pub fn set_llm_coordinator(&self, coordinator: Arc<dyn ImageLlmCoordinator>) {
        if let Ok(mut guard) = self.inner.llm_coordinator.lock() {
            *guard = Some(coordinator);
        }
    }

    pub fn set_gpu_busy_check<F>(&self, f: F)
    where
        F: Fn() -> bool + Send + Sync + 'static,
    {
        if let Ok(mut guard) = self.inner.gpu_busy_check.lock() {
            *guard = Some(Arc::new(f));
        }
    }

    pub fn set_worker_command(&self, cmd: Vec<String>) {
        if let Ok(mut guard) = self.inner.worker_command.lock() {
            *guard = if cmd.is_empty() { None } else { Some(cmd) };
        }
    }

    pub fn set_hf_base_url(&self, url: impl Into<String>) {
        if let Ok(mut guard) = self.inner.hf_base_url.lock() {
            *guard = Some(url.into());
        }
    }

    pub fn gpu_busy_elsewhere(&self) -> bool {
        self.inner
            .gpu_busy_check
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .map(|f| f())
            .unwrap_or(false)
    }

    fn gallery_path(&self) -> PathBuf {
        self.data_dir.join("images").join("gallery.jsonl")
    }

    pub fn spec(&self, model_id: &str) -> Result<ImageModelSpec, CoreError> {
        self.config
            .models
            .iter()
            .find(|m| m.id == model_id)
            .cloned()
            .ok_or_else(|| CoreError::NotFound(format!("Unknown image model '{model_id}'")))
    }

    pub fn model_dir(&self, model_id: &str) -> PathBuf {
        self.models_dir.join(model_id)
    }

    pub fn installed(&self, model_id: &str) -> bool {
        self.model_dir(model_id).join(COMPLETE_MARKER).is_file()
    }

    fn custom_worker_cmd(&self) -> Option<Vec<String>> {
        self.inner
            .worker_command
            .lock()
            .ok()
            .and_then(|g| g.clone())
    }

    fn use_fake_worker(&self) -> bool {
        self.custom_worker_cmd().is_none() && is_test_fakes_active()
    }

    pub fn runtime_ready(&self) -> bool {
        self.custom_worker_cmd().is_some()
            || resolve_worker_binary().is_some()
            || is_test_fakes_active()
    }

    pub fn ready(&self) -> bool {
        self.runtime_ready() && self.config.models.iter().any(|m| self.installed(&m.id))
    }

    pub fn default_model(&self) -> Option<String> {
        self.config
            .models
            .iter()
            .find(|m| self.installed(&m.id))
            .map(|m| m.id.clone())
    }

    pub fn active(&self) -> Option<Value> {
        self.inner.active.lock().ok().and_then(|g| g.clone())
    }

    pub fn resident(&self) -> Option<String> {
        self.inner.resident.lock().ok().and_then(|g| g.clone())
    }

    pub fn last_device(&self) -> Option<String> {
        self.inner.last_device.lock().ok().and_then(|g| g.clone())
    }

    pub fn view(&self) -> ImagesStatusView {
        let worker_path = self
            .custom_worker_cmd()
            .and_then(|c| c.into_iter().next())
            .or_else(|| resolve_worker_binary().map(|p| p.to_string_lossy().into_owned()))
            .unwrap_or_else(|| {
                if is_test_fakes_active() {
                    "fake-image-worker".to_string()
                } else {
                    worker_binary_name().to_string()
                }
            });

        let running_downloads: HashMap<String, ImageDownloadStateView> = self
            .inner
            .downloads
            .lock()
            .map(|jobs| {
                jobs.iter()
                    .filter(|(_, job)| job.state.status == "running")
                    .map(|(k, job)| (k.clone(), job.state.to_view()))
                    .collect()
            })
            .unwrap_or_default();

        let models = self
            .config
            .models
            .iter()
            .map(|m| ImageModelView {
                id: m.id.clone(),
                name: m.name.clone(),
                publisher: m.publisher.clone(),
                description: m.description.clone(),
                repo: m.repo.clone(),
                revision: m.revision.clone(),
                include: m.include.clone(),
                size_gb: m.size_gb,
                vram_gb: m.vram_gb,
                width: m.width,
                height: m.height,
                steps: m.steps,
                max_steps: m.max_steps,
                guidance: m.guidance,
                architecture: m.architecture.clone(),
                sampler: m.sampler.clone(),
                timestep_spacing: m.timestep_spacing.clone(),
                cpu_text_encoders: m.cpu_text_encoders,
                fp16: m.fp16,
                tags: m.tags.clone(),
                content_note: m.content_note.clone(),
                license: m.license.clone(),
                license_url: m.license_url.clone(),
                installed: self.installed(&m.id),
                optimized: true,
                optimizing: false,
                download: running_downloads.get(&m.id).cloned(),
            })
            .collect();

        ImagesStatusView {
            runtime: ImageRuntimeView {
                ready: self.runtime_ready(),
                setting_up: false,
                error: None,
                log: Vec::new(),
                packages: self.config.runtime_packages.clone(),
                path: worker_path,
            },
            models,
            ready: self.ready(),
            default_model: self.default_model(),
            active: self.active(),
            resident: self.resident(),
            device: self.last_device(),
            output_folder: self.config.output_folder.clone(),
        }
    }

    // ---- setup (bundled native worker) ---------------------------------------------------------
    pub fn start_setup(&self) {
        self.bus.publish("images.setup", json!({"status": "done"}));
        self.bus.publish("images.changed", json!({}));
    }

    // ---- model downloads -----------------------------------------------------------------------
    pub fn start_download(&self, model_id: &str) -> Result<ImageDownloadStateView, CoreError> {
        let spec = self.spec(model_id)?;
        let mut downloads = self
            .inner
            .downloads
            .lock()
            .unwrap_or_else(|e| e.into_inner());

        if let Some(existing) = downloads.get(model_id) {
            if existing.state.status == "running" {
                return Ok(existing.state.to_view());
            }
        }

        let st = DownloadState::running(model_id);
        let view = st.to_view();
        let cancel = Arc::new(AtomicBool::new(false));
        let svc = self.clone();
        let cancel_clone = Arc::clone(&cancel);
        let handle = tokio::spawn(async move {
            svc.run_download(spec, cancel_clone).await;
        });

        downloads.insert(
            model_id.to_string(),
            DownloadJob {
                state: st,
                cancel,
                handle,
            },
        );
        Ok(view)
    }

    pub async fn cancel_download(&self, model_id: &str) -> Result<bool, CoreError> {
        self.spec(model_id)?;
        let job = {
            let mut downloads = self
                .inner
                .downloads
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            downloads.remove(model_id)
        };
        let Some(job) = job else {
            return Ok(false);
        };
        if job.state.status != "running" {
            return Ok(false);
        }
        job.cancel.store(true, Ordering::SeqCst);
        job.handle.abort();
        let _ = job.handle.await;

        let cancelled_view = {
            let mut st = job.state;
            st.status = "cancelled".to_string();
            st.to_view()
        };
        self.bus.publish(
            "images.download",
            serde_json::to_value(&cancelled_view).unwrap_or_default(),
        );
        self.bus.publish("images.changed", json!({}));
        Ok(true)
    }

    async fn run_download(&self, spec: ImageModelSpec, cancel: Arc<AtomicBool>) {
        let target = self.model_dir(&spec.id);
        let hf_override = self
            .inner
            .hf_base_url
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .or_else(|| {
                std::env::var("ORQIS_HF_BASE_URL")
                    .ok()
                    .filter(|s| !s.trim().is_empty())
            });

        let result = if is_test_fakes_active() && hf_override.is_none() {
            self.run_fake_download(&spec, &target, &cancel).await
        } else {
            let base = hf_override.unwrap_or_else(|| HF_BASE.to_string());
            self.run_hf_download(&spec, &target, &base, &cancel).await
        };

        let final_state = {
            let mut downloads = self
                .inner
                .downloads
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            let mut st = downloads
                .get(&spec.id)
                .map(|j| j.state.clone())
                .unwrap_or_else(|| DownloadState::running(&spec.id));
            match result {
                Ok(()) => {
                    st.received = st.total;
                    st.status = "done".to_string();
                    st.error = None;
                }
                Err(CoreError::Cancelled) => {
                    st.status = "cancelled".to_string();
                }
                Err(err) => {
                    st.status = "error".to_string();
                    st.error = Some(err.to_string());
                    tracing::warn!("Image model download {} failed: {}", spec.id, err);
                }
            }
            if let Some(entry) = downloads.get_mut(&spec.id) {
                entry.state = st.clone();
            }
            st.to_view()
        };

        self.bus.publish(
            "images.download",
            serde_json::to_value(&final_state).unwrap_or_default(),
        );
        self.bus.publish("images.changed", json!({}));
    }

    async fn run_fake_download(
        &self,
        spec: &ImageModelSpec,
        target: &Path,
        cancel: &AtomicBool,
    ) -> Result<(), CoreError> {
        let synthetic_files: Vec<(&str, Vec<u8>)> = vec![
            ("model_index.json", b"{}".to_vec()),
            ("scheduler/scheduler_config.json", b"{}".to_vec()),
            ("tokenizer/vocab.json", b"{}".to_vec()),
            ("text_encoder/model.onnx", b"te".to_vec()),
            ("unet/model.onnx", vec![b'u'; 128]),
            ("vae_decoder/model.onnx", b"vae".to_vec()),
        ];
        let total: u64 = synthetic_files.iter().map(|(_, b)| b.len() as u64).sum();
        for (rel, bytes) in &synthetic_files {
            if cancel.load(Ordering::SeqCst) {
                return Err(CoreError::Cancelled);
            }
            let dest = target.join(rel);
            if let Some(parent) = dest.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            tokio::fs::write(&dest, bytes).await?;
        }
        self.write_complete_marker(spec, target).await?;

        self.update_download_progress(&spec.id, 0, total, 0.0, "");
        let mut received = 0u64;
        for (rel, bytes) in &synthetic_files {
            if cancel.load(Ordering::SeqCst) {
                return Err(CoreError::Cancelled);
            }
            received += bytes.len() as u64;
            self.update_download_progress(&spec.id, received, total, received as f64, rel);
        }
        Ok(())
    }

    async fn run_hf_download(
        &self,
        spec: &ImageModelSpec,
        target: &Path,
        hf_base: &str,
        cancel: &AtomicBool,
    ) -> Result<(), CoreError> {
        let client = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(30))
            .timeout(Duration::from_secs(120))
            .build()?;

        let base = hf_base.trim_end_matches('/');
        let tree_url = format!(
            "{base}/api/models/{}/tree/{}?recursive=true",
            spec.repo, spec.revision
        );
        let resp = client.get(&tree_url).send().await?;
        if !resp.status().is_success() {
            return Err(CoreError::Image(format!(
                "Hugging Face answered {} for {}",
                resp.status().as_u16(),
                spec.repo
            )));
        }
        let entries: Vec<Value> = resp.json().await?;
        let mut files: Vec<(String, u64)> = Vec::new();
        for e in entries {
            if e.get("type").and_then(|v| v.as_str()) != Some("file") {
                continue;
            }
            let Some(path) = e.get("path").and_then(|v| v.as_str()) else {
                continue;
            };
            if !spec.include.is_empty()
                && !spec
                    .include
                    .iter()
                    .any(|inc| path == inc || (inc.ends_with('/') && path.starts_with(inc)))
            {
                continue;
            }
            let size = e
                .get("lfs")
                .and_then(|l| l.get("size"))
                .and_then(|s| s.as_u64())
                .or_else(|| e.get("size").and_then(|s| s.as_u64()))
                .unwrap_or(0);
            files.push((path.to_string(), size));
        }
        if files.is_empty() {
            return Err(CoreError::Image(format!(
                "No model files found in {}",
                spec.repo
            )));
        }

        let total: u64 = files.iter().map(|(_, s)| *s).sum();
        let mut done_bytes = 0u64;
        let mut last_tick = Instant::now();
        let mut last_bytes = 0u64;

        for (rel, expected_size) in files {
            if cancel.load(Ordering::SeqCst) {
                return Err(CoreError::Cancelled);
            }
            let dest = target.join(&rel);
            if dest.is_file() {
                if let Ok(meta) = tokio::fs::metadata(&dest).await {
                    if expected_size == 0 || meta.len() == expected_size {
                        done_bytes += meta.len();
                        continue;
                    }
                }
            }
            if let Some(parent) = dest.parent() {
                tokio::fs::create_dir_all(parent).await?;
            }
            let file_url = format!("{base}/{}/resolve/{}/{}", spec.repo, spec.revision, rel);
            let dl_resp = client.get(&file_url).send().await?;
            if !dl_resp.status().is_success() {
                return Err(CoreError::Image(format!(
                    "{rel}: HTTP {}",
                    dl_resp.status().as_u16()
                )));
            }
            let part = PathBuf::from(format!("{}.part", dest.display()));
            let mut file = tokio::fs::File::create(&part).await?;
            let mut stream = dl_resp.bytes_stream();
            let mut file_received = 0u64;

            while let Some(chunk) = stream.next().await {
                if cancel.load(Ordering::SeqCst) {
                    drop(file);
                    let _ = tokio::fs::remove_file(&part).await;
                    return Err(CoreError::Cancelled);
                }
                let bytes = chunk?;
                file.write_all(&bytes).await?;
                file_received += bytes.len() as u64;

                let elapsed = last_tick.elapsed().as_secs_f64();
                if elapsed >= 0.5 {
                    let cur_total = done_bytes + file_received;
                    let bps = (cur_total.saturating_sub(last_bytes)) as f64 / elapsed;
                    self.update_download_progress(&spec.id, cur_total, total, bps, &rel);
                    if elapsed >= 1.0 {
                        last_bytes = cur_total;
                        last_tick = Instant::now();
                    }
                }
            }
            file.flush().await?;
            drop(file);
            tokio::fs::rename(&part, &dest).await?;
            done_bytes += if expected_size > 0 {
                expected_size
            } else {
                file_received
            };
        }

        self.write_complete_marker(spec, target).await?;
        Ok(())
    }

    async fn write_complete_marker(
        &self,
        spec: &ImageModelSpec,
        target: &Path,
    ) -> Result<(), CoreError> {
        tokio::fs::create_dir_all(target).await?;
        let marker = ImageCompleteMarker {
            repo: spec.repo.clone(),
            revision: spec.revision.clone(),
            fp16: Some(true),
        };
        let json = serde_json::to_string(&marker)?;
        tokio::fs::write(target.join(COMPLETE_MARKER), json).await?;
        Ok(())
    }

    fn update_download_progress(
        &self,
        model_id: &str,
        received: u64,
        total: u64,
        bytes_per_s: f64,
        file: &str,
    ) {
        let view = {
            let mut downloads = self
                .inner
                .downloads
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            if let Some(job) = downloads.get_mut(model_id) {
                job.state.received = received;
                job.state.total = total;
                job.state.bytes_per_s = bytes_per_s;
                if !file.is_empty() {
                    job.state.file = file.to_string();
                }
                Some(job.state.to_view())
            } else {
                None
            }
        };
        if let Some(v) = view {
            self.bus.publish(
                "images.download",
                serde_json::to_value(&v).unwrap_or_default(),
            );
        }
    }

    pub async fn delete_model(&self, model_id: &str) -> Result<(), CoreError> {
        self.spec(model_id)?;
        if let Some(active) = self.active() {
            if active.get("model").and_then(|v| v.as_str()) == Some(model_id) {
                return Err(CoreError::ImageBusy(
                    "That model is generating an image right now".to_string(),
                ));
            }
        }
        let _ = self.cancel_download(model_id).await;
        if self.resident().as_deref() == Some(model_id) {
            self.release().await;
        }
        let dir = self.model_dir(model_id);
        if dir.exists() {
            tokio::fs::remove_dir_all(&dir).await?;
        }
        self.bus.publish("images.changed", json!({}));
        Ok(())
    }

    // ---- worker process management -------------------------------------------------------------
    async fn ensure_worker(&self) -> Result<(), CoreError> {
        let mut guard = self.inner.worker.lock().await;
        if let Some(proc) = guard.as_mut() {
            match proc.child.try_wait() {
                Ok(None) => return Ok(()),
                _ => {
                    let old = guard.take().unwrap();
                    old.kill_and_cleanup().await;
                    *self
                        .inner
                        .resident
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = None;
                }
            }
        }

        let cmd_parts = if let Some(custom) = self.custom_worker_cmd() {
            custom
        } else if let Some(bin) = resolve_worker_binary() {
            vec![bin.to_string_lossy().into_owned()]
        } else {
            return Err(CoreError::Image(
                "Bundled orqis-image-worker binary was not found".to_string(),
            ));
        };

        let logs_dir = self.data_dir.join("logs");
        tokio::fs::create_dir_all(&logs_dir).await?;
        let log_file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(logs_dir.join("image-worker.log"))?;

        let mut command = Command::new(&cmd_parts[0]);
        if cmd_parts.len() > 1 {
            command.args(&cmd_parts[1..]);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::from(log_file))
            .kill_on_drop(true);

        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            command.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = command
            .spawn()
            .map_err(|e| CoreError::Image(format!("Failed to start orqis-image-worker: {e}")))?;
        let child_guard = orqis_platform::create_child_guard(false);
        if let Some(pid) = child.id() {
            let _ = child_guard.assign(pid);
        }

        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| CoreError::Image("Worker stdin unavailable".to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| CoreError::Image("Worker stdout unavailable".to_string()))?;

        *self
            .inner
            .resident
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;

        let pending: Arc<Mutex<HashMap<String, mpsc::UnboundedSender<WorkerEvent>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let (ready_tx, mut ready_rx) = mpsc::unbounded_channel();
        pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .insert("__ready__".to_string(), ready_tx);

        let pending_reader = Arc::clone(&pending);
        let reader_task = tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            while let Ok(Some(line)) = lines.next_line().await {
                if line.trim().is_empty() {
                    continue;
                }
                if let Ok(ev) = serde_json::from_str::<WorkerEvent>(&line) {
                    let key = match &ev {
                        WorkerEvent::Ready { .. } => Some("__ready__".to_string()),
                        WorkerEvent::Pong { id, .. }
                        | WorkerEvent::Released { id }
                        | WorkerEvent::Bye { id }
                        | WorkerEvent::Loading { id }
                        | WorkerEvent::Progress { id, .. }
                        | WorkerEvent::Done { id, .. } => Some(id.clone()),
                        WorkerEvent::Error { id, .. } => id.clone(),
                    };
                    if let Some(k) = key {
                        let tx = pending_reader
                            .lock()
                            .unwrap_or_else(|e| e.into_inner())
                            .get(&k)
                            .cloned();
                        if let Some(tx) = tx {
                            let _ = tx.send(ev);
                        }
                    }
                }
            }
            // EOF: worker exited; notify all pending receivers by dropping senders.
            pending_reader
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        });

        let proc = WorkerProcess {
            child,
            stdin,
            _guard: child_guard,
            pending: Arc::clone(&pending),
            reader_task,
        };
        *guard = Some(proc);
        drop(guard);

        let ready_res = tokio::time::timeout(Duration::from_secs(120), ready_rx.recv()).await;
        pending
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove("__ready__");

        match ready_res {
            Ok(Some(WorkerEvent::Ready { .. })) => Ok(()),
            _ => {
                self.kill_worker().await;
                Err(CoreError::Image(
                    "The image worker didn't start; see .orqis/logs/image-worker.log".to_string(),
                ))
            }
        }
    }

    async fn kill_worker(&self) {
        let proc = self.inner.worker.lock().await.take();
        if let Some(p) = proc {
            p.kill_and_cleanup().await;
        }
        *self
            .inner
            .resident
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
    }

    async fn send_command<F>(
        &self,
        cmd: WorkerCommand,
        mut on_event: F,
        timeout_dur: Duration,
    ) -> Result<WorkerEvent, CoreError>
    where
        F: FnMut(&WorkerEvent),
    {
        if self.use_fake_worker() {
            return self.run_fake_command(cmd, on_event).await;
        }

        let _io = self.inner.io_lock.lock().await;
        self.ensure_worker().await?;

        let rid = match &cmd {
            WorkerCommand::Ping { id }
            | WorkerCommand::Release { id }
            | WorkerCommand::Quit { id }
            | WorkerCommand::Generate { id, .. } => id.clone(),
        };

        let (tx, mut rx) = mpsc::unbounded_channel();
        {
            let mut guard = self.inner.worker.lock().await;
            let proc = guard
                .as_mut()
                .ok_or_else(|| CoreError::Image("The image worker isn't running".to_string()))?;
            proc.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .insert(rid.clone(), tx);

            let line = format!("{}\n", serde_json::to_string(&cmd)?);
            if let Err(e) = proc.stdin.write_all(line.as_bytes()).await {
                proc.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&rid);
                return Err(CoreError::Image(format!(
                    "The image worker isn't responding: {e}"
                )));
            }
            if let Err(e) = proc.stdin.flush().await {
                proc.pending
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&rid);
                return Err(CoreError::Image(format!(
                    "The image worker isn't responding: {e}"
                )));
            }
        }

        let deadline = tokio::time::Instant::now() + timeout_dur;
        loop {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                self.cleanup_pending(&rid).await;
                return Err(CoreError::Image(
                    "Timed out waiting for image worker".to_string(),
                ));
            }
            match tokio::time::timeout(remaining, rx.recv()).await {
                Err(_) => {
                    self.cleanup_pending(&rid).await;
                    return Err(CoreError::Image(
                        "Timed out waiting for image worker".to_string(),
                    ));
                }
                Ok(None) => {
                    self.cleanup_pending(&rid).await;
                    self.kill_worker().await;
                    if self.inner.cancelled.load(Ordering::SeqCst) {
                        return Err(CoreError::Image("Cancelled".to_string()));
                    }
                    return Err(CoreError::Image(
                        "The image worker stopped unexpectedly; see .orqis/logs/image-worker.log"
                            .to_string(),
                    ));
                }
                Ok(Some(ev)) => match &ev {
                    WorkerEvent::Done { .. }
                    | WorkerEvent::Released { .. }
                    | WorkerEvent::Pong { .. }
                    | WorkerEvent::Bye { .. } => {
                        self.cleanup_pending(&rid).await;
                        return Ok(ev);
                    }
                    WorkerEvent::Error { message, .. } => {
                        self.cleanup_pending(&rid).await;
                        return Err(CoreError::Image(if message.is_empty() {
                            "Image generation failed".to_string()
                        } else {
                            message.clone()
                        }));
                    }
                    _ => on_event(&ev),
                },
            }
        }
    }

    async fn cleanup_pending(&self, rid: &str) {
        let guard = self.inner.worker.lock().await;
        if let Some(proc) = guard.as_ref() {
            proc.pending
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .remove(rid);
        }
    }

    async fn run_fake_command<F>(
        &self,
        cmd: WorkerCommand,
        mut on_event: F,
    ) -> Result<WorkerEvent, CoreError>
    where
        F: FnMut(&WorkerEvent),
    {
        match cmd {
            WorkerCommand::Ping { id } => {
                let loaded = self.inner.fake_worker.lock().await.loaded_dir.clone();
                Ok(WorkerEvent::Pong { id, loaded })
            }
            WorkerCommand::Release { id } => {
                self.inner.fake_worker.lock().await.loaded_dir = None;
                Ok(WorkerEvent::Released { id })
            }
            WorkerCommand::Quit { id } => {
                self.inner.fake_worker.lock().await.loaded_dir = None;
                Ok(WorkerEvent::Bye { id })
            }
            WorkerCommand::Generate {
                id,
                model_dir,
                prompt,
                steps,
                seed,
                out,
                metadata,
                ..
            } => {
                if prompt.trim().eq_ignore_ascii_case("crash") {
                    self.inner.fake_worker.lock().await.loaded_dir = None;
                    return Err(CoreError::Image(
                        "The image worker stopped unexpectedly; see .orqis/logs/image-worker.log"
                            .to_string(),
                    ));
                }
                if !Path::new(&model_dir).is_dir() {
                    return Err(CoreError::Image(format!("no model at {model_dir}")));
                }
                let load_s = {
                    let mut st = self.inner.fake_worker.lock().await;
                    if st.loaded_dir.as_deref() != Some(model_dir.as_str()) {
                        on_event(&WorkerEvent::Loading { id: id.clone() });
                        st.loaded_dir = Some(model_dir);
                        0.01
                    } else {
                        0.0
                    }
                };

                let delay_s = std::env::var("FAKE_IMAGE_DELAY")
                    .ok()
                    .and_then(|s| s.parse::<f64>().ok())
                    .unwrap_or(0.0)
                    .max(0.0);

                for step in 1..=steps.max(1) {
                    if self.inner.cancelled.load(Ordering::SeqCst) {
                        return Err(CoreError::Image("Cancelled".to_string()));
                    }
                    if delay_s > 0.0 {
                        tokio::select! {
                            _ = tokio::time::sleep(Duration::from_secs_f64(delay_s)) => {},
                            _ = self.inner.cancel_notify.notified() => {
                                return Err(CoreError::Image("Cancelled".to_string()));
                            }
                        }
                    }
                    if self.inner.cancelled.load(Ordering::SeqCst) {
                        return Err(CoreError::Image("Cancelled".to_string()));
                    }
                    on_event(&WorkerEvent::Progress {
                        id: id.clone(),
                        step,
                        steps: steps.max(1),
                    });
                }

                let r = ((seed.wrapping_mul(37)) % 256) as u8;
                let g = ((seed.wrapping_mul(91)) % 256) as u8;
                let b = ((seed.wrapping_mul(53)) % 256) as u8;
                let mut pixels = Vec::with_capacity(8 * 8 * 3);
                for _ in 0..(8 * 8) {
                    pixels.extend_from_slice(&[r, g, b]);
                }
                write_png_atomic(Path::new(&out), 8, 8, &pixels, &metadata)?;
                Ok(WorkerEvent::Done {
                    id,
                    path: out,
                    load_s,
                    generate_s: 0.01,
                    device: "Fake".to_string(),
                })
            }
        }
    }

    pub async fn release(&self) {
        if let Ok(mut idle) = self.inner.idle_task.lock() {
            if let Some(handle) = idle.take() {
                handle.abort();
            }
        }
        let has_resident = self.resident().is_some();
        if !has_resident {
            return;
        }
        let worker_alive = if self.use_fake_worker() {
            true
        } else {
            let mut guard = self.inner.worker.lock().await;
            match guard.as_mut() {
                Some(p) => matches!(p.child.try_wait(), Ok(None)),
                None => false,
            }
        };
        if worker_alive {
            let id = new_hex_id(12);
            let _ = self
                .send_command(
                    WorkerCommand::Release { id },
                    |_| {},
                    Duration::from_secs(60),
                )
                .await;
        }
        *self
            .inner
            .resident
            .lock()
            .unwrap_or_else(|e| e.into_inner()) = None;
        self.bus.publish("images.changed", json!({}));
    }

    fn schedule_idle_release(&self) {
        if let Ok(mut idle) = self.inner.idle_task.lock() {
            if let Some(handle) = idle.take() {
                handle.abort();
            }
            let delay = self.config.idle_release_s.max(0.1);
            let svc = self.clone();
            let handle = tokio::spawn(async move {
                tokio::time::sleep(Duration::from_secs_f64(delay)).await;
                if svc.inner.jobs_lock.try_lock().is_ok() {
                    svc.release().await;
                }
            });
            *idle = Some(handle);
        }
    }

    pub async fn cancel(&self) -> bool {
        if self.active().is_none() {
            return false;
        }
        self.inner.cancelled.store(true, Ordering::SeqCst);
        self.inner.cancel_notify.notify_waiters();
        if !self.use_fake_worker() {
            let guard = self.inner.worker.lock().await;
            if guard.is_none() {
                return false;
            }
            drop(guard);
            self.kill_worker().await;
        }
        true
    }

    pub async fn shutdown(&self) {
        if let Ok(mut idle) = self.inner.idle_task.lock() {
            if let Some(handle) = idle.take() {
                handle.abort();
            }
        }
        let dl_ids: Vec<String> = self
            .inner
            .downloads
            .lock()
            .map(|d| d.keys().cloned().collect())
            .unwrap_or_default();
        for id in dl_ids {
            let _ = self.cancel_download(&id).await;
        }
        self.kill_worker().await;
    }

    // ---- generation ----------------------------------------------------------------------------
    pub fn resolve_request(
        &self,
        req: &ImageRequest,
    ) -> Result<(ImageModelSpec, ResolvedImageParams), CoreError> {
        let model_id = req
            .model
            .clone()
            .or_else(|| self.default_model())
            .ok_or_else(|| {
                CoreError::Image(
                    "No image model is downloaded yet. Download one on the Images page."
                        .to_string(),
                )
            })?;
        let spec = self.spec(&model_id)?;
        if !self.installed(&model_id) {
            return Err(CoreError::Image(format!(
                "{} isn't downloaded yet",
                spec.name
            )));
        }
        let prompt = req.prompt.trim().to_string();
        if prompt.is_empty() {
            return Err(CoreError::BadRequest("The prompt is empty".to_string()));
        }

        let round_dim = |v: Option<u32>, def: u32| -> u32 {
            let raw = v.unwrap_or(def) as f64;
            (((raw / 64.0).round() as u32) * 64).clamp(256, 1536)
        };

        let max_steps = spec.max_steps.max(1);
        let steps = req.steps.unwrap_or(spec.steps).clamp(1, max_steps);
        let seed = req
            .seed
            .unwrap_or_else(|| rand::thread_rng().gen_range(0..=(i32::MAX as u64)));

        let params = ResolvedImageParams {
            prompt: prompt.chars().take(1000).collect(),
            negative_prompt: req.negative_prompt.chars().take(1000).collect(),
            width: round_dim(req.width, spec.width),
            height: round_dim(req.height, spec.height),
            steps,
            guidance: req.guidance.unwrap_or(spec.guidance),
            seed,
        };
        Ok((spec, params))
    }

    pub async fn generate(
        &self,
        req: ImageRequest,
        outputs: Vec<PathBuf>,
        owner: &str,
        extra: Option<Value>,
    ) -> Result<Vec<GalleryEntry>, CoreError> {
        if owner == "page" && self.gpu_busy_elsewhere() {
            return Err(CoreError::ImageBusy(
                "A chat reply, agent task or assistant turn is using the GPU. Wait for it to finish or stop it first.".to_string(),
            ));
        }
        let _job_guard =
            self.inner.jobs_lock.try_lock().map_err(|_| {
                CoreError::ImageBusy("Another image is being generated".to_string())
            })?;

        let (spec, params) = self.resolve_request(&req)?;
        let job_id = new_hex_id(12);
        self.inner.cancelled.store(false, Ordering::SeqCst);

        let initial_active = json!({
            "id": job_id,
            "model": spec.id,
            "owner": owner,
            "count": outputs.len(),
            "index": 0,
            "step": 0,
            "steps": params.steps,
            "prompt": params.prompt,
            "started_at": now_epoch(),
        });
        *self.inner.active.lock().unwrap_or_else(|e| e.into_inner()) = Some(initial_active.clone());
        self.bus.publish("image.started", initial_active);

        if let Ok(mut idle) = self.inner.idle_task.lock() {
            if let Some(h) = idle.take() {
                h.abort();
            }
        }

        let coordinator = self
            .inner
            .llm_coordinator
            .lock()
            .ok()
            .and_then(|g| g.clone());
        let restore = if let Some(coord) = coordinator.as_ref() {
            let loaded = coord.loaded_ids().await;
            for m in &loaded {
                let _ = coord.unload(m).await;
            }
            loaded
        } else {
            Vec::new()
        };

        let mut results: Vec<GalleryEntry> = Vec::new();
        let mut run_error: Option<String> = None;

        for (i, out) in outputs.iter().enumerate() {
            let seed = params.seed + i as u64;
            if let Ok(mut act) = self.inner.active.lock() {
                if let Some(obj) = act.as_mut().and_then(|v| v.as_object_mut()) {
                    obj.insert("index".to_string(), json!(i));
                    obj.insert("step".to_string(), json!(0));
                }
            }

            let meta = json!({
                "prompt": params.prompt,
                "negative_prompt": params.negative_prompt,
                "width": params.width,
                "height": params.height,
                "steps": params.steps,
                "guidance": params.guidance,
                "seed": seed,
                "model": spec.id,
                "model_name": spec.name,
                "software": "Orqis",
            });
            let cmd = WorkerCommand::Generate {
                id: new_hex_id(12),
                model_dir: self.model_dir(&spec.id).to_string_lossy().into_owned(),
                prompt: params.prompt.clone(),
                negative_prompt: params.negative_prompt.clone(),
                width: params.width,
                height: params.height,
                steps: params.steps,
                guidance: params.guidance as f32,
                seed,
                out: out.to_string_lossy().into_owned(),
                metadata: meta,
                options: WorkerGenerateOptions {
                    sampler: spec.sampler.clone(),
                    timestep_spacing: spec.timestep_spacing.clone(),
                    cpu_text_encoders: spec.cpu_text_encoders,
                    cfg_split: None,
                    vae_tiling: None,
                },
            };

            let res = self
                .send_command(
                    cmd,
                    |ev| match ev {
                        WorkerEvent::Loading { .. } => {
                            if let Some(mut act) = self.active() {
                                if let Some(obj) = act.as_object_mut() {
                                    obj.insert("phase".to_string(), json!("loading"));
                                }
                                self.bus.publish("image.progress", act);
                            }
                        }
                        WorkerEvent::Progress { step, steps, .. } => {
                            let payload = {
                                let mut guard =
                                    self.inner.active.lock().unwrap_or_else(|e| e.into_inner());
                                if let Some(obj) = guard.as_mut().and_then(|v| v.as_object_mut()) {
                                    obj.insert("step".to_string(), json!(*step));
                                    obj.insert("steps".to_string(), json!(*steps));
                                    let mut clone = obj.clone();
                                    clone.insert("phase".to_string(), json!("generating"));
                                    Some(Value::Object(clone))
                                } else {
                                    None
                                }
                            };
                            if let Some(p) = payload {
                                self.bus.publish("image.progress", p);
                            }
                        }
                        _ => {}
                    },
                    Duration::from_secs(900),
                )
                .await;

            match res {
                Ok(WorkerEvent::Done {
                    load_s,
                    generate_s,
                    device,
                    ..
                }) => {
                    *self
                        .inner
                        .resident
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = Some(spec.id.clone());
                    *self
                        .inner
                        .last_device
                        .lock()
                        .unwrap_or_else(|e| e.into_inner()) = Some(device.clone());

                    let extra_obj = extra.as_ref().and_then(|v| v.as_object());
                    let entry = GalleryEntry {
                        id: new_hex_id(12),
                        path: out.to_string_lossy().into_owned(),
                        prompt: params.prompt.clone(),
                        negative_prompt: params.negative_prompt.clone(),
                        width: params.width,
                        height: params.height,
                        steps: params.steps,
                        guidance: params.guidance,
                        seed,
                        model: spec.id.clone(),
                        model_name: spec.name.clone(),
                        load_s: Some(load_s),
                        generate_s: Some(generate_s),
                        device: Some(device),
                        source: owner.to_string(),
                        created_at: now_epoch(),
                        project_id: extra_obj
                            .and_then(|o| o.get("project_id"))
                            .and_then(|v| v.as_str())
                            .map(str::to_string),
                        folder: extra_obj
                            .and_then(|o| o.get("folder"))
                            .and_then(|v| v.as_str())
                            .map(str::to_string),
                        conversation_id: extra_obj
                            .and_then(|o| o.get("conversation_id"))
                            .and_then(|v| v.as_str())
                            .map(str::to_string),
                    };
                    if let Err(e) = self.append_gallery(&entry) {
                        tracing::warn!("Failed to append gallery entry: {e}");
                    }
                    self.bus.publish(
                        "image.created",
                        serde_json::to_value(&entry).unwrap_or_default(),
                    );
                    results.push(entry);
                }
                Ok(_) => {}
                Err(err) => {
                    run_error = Some(err.to_string());
                    break;
                }
            }
        }

        if owner == "page" && run_error.is_none() {
            self.schedule_idle_release();
        } else {
            self.release().await;
        }

        if owner != "page" {
            if let Some(coord) = coordinator {
                for m in restore {
                    if let Err(e) = coord.load(&m).await {
                        tracing::warn!("Couldn't reload {m} after generating an image: {e}");
                    }
                }
            }
        }

        *self.inner.active.lock().unwrap_or_else(|e| e.into_inner()) = None;
        self.bus.publish(
            "image.done",
            json!({
                "id": job_id,
                "status": if run_error.is_some() { "error" } else { "done" },
                "error": run_error,
                "images": results,
            }),
        );

        if let Some(err) = run_error {
            Err(CoreError::Image(err))
        } else {
            Ok(results)
        }
    }

    /// Workspace Image mode (`POST /api/images/chat`).
    pub async fn chat_generate(
        &self,
        store: Arc<ConversationStore>,
        req_body: ChatImageRequest,
        out_dir: PathBuf,
        folder: Option<String>,
    ) -> Result<ChatStartResponse, CoreError> {
        if !self.ready() {
            return Err(CoreError::Busy(
                "Image generation isn't set up yet. Set it up on the Images page.".to_string(),
            ));
        }
        if self.gpu_busy_elsewhere() {
            return Err(CoreError::Busy(
                "A chat reply, agent task or assistant turn is using the GPU. Wait for it to finish or stop it first.".to_string(),
            ));
        }
        if self.active().is_some() {
            return Err(CoreError::Busy(
                "Another image is being generated".to_string(),
            ));
        }

        let mut img_req = ImageRequest {
            prompt: req_body.text.clone(),
            model: req_body.model.clone(),
            negative_prompt: String::new(),
            width: req_body.width,
            height: req_body.height,
            steps: req_body.steps,
            guidance: None,
            seed: req_body.seed,
        };
        let (spec, params) = self.resolve_request(&img_req)?;
        img_req.model = Some(spec.id.clone());
        img_req.seed = Some(params.seed);

        let conv = if let Some(cid) = req_body.conversation_id.as_deref() {
            store
                .conversation(cid)?
                .ok_or_else(|| CoreError::NotFound("Conversation not found".to_string()))?
        } else {
            if let Some(pid) = req_body.project_id.as_deref() {
                if store.project(pid)?.is_none() {
                    return Err(CoreError::NotFound("Project not found".to_string()));
                }
            }
            let title: String = req_body
                .text
                .lines()
                .next()
                .unwrap_or("Image")
                .chars()
                .take(80)
                .collect();
            store.create_conversation(&title, "chat", req_body.project_id.as_deref())?
        };

        tokio::fs::create_dir_all(&out_dir).await?;
        let target = out_dir.join(format!(
            "{}-{}.png",
            slugify(&params.prompt, 40),
            params.seed
        ));
        let path = unique_path(&target)?;
        // Reserve the unique path; worker overwrites atomically.
        tokio::fs::write(&path, b"").await?;

        let user = store.add_message(
            &conv.id,
            "user",
            &req_body.text,
            NewMessageFields::default(),
        )?;
        let reason = format!("Image · {}", spec.name);
        let reply = store.add_message(
            &conv.id,
            "assistant",
            "",
            NewMessageFields {
                route_reason: Some(reason.clone()),
                status: Some("streaming".to_string()),
                ..Default::default()
            },
        )?;

        let info = ChatStartResponse {
            conversation_id: conv.id.clone(),
            conversation_title: conv.title.clone(),
            user_message_id: user.id.clone(),
            user_text: req_body.text.clone(),
            attachments: Vec::new(),
            message_id: reply.id.clone(),
            model_id: None,
            reason,
            preferred: None,
            avoided_switch: false,
            thinking: false,
            tools: false,
            project_id: conv.project.clone(),
            image: Some(true),
        };
        self.bus.publish(
            "chat.started",
            serde_json::to_value(&info).unwrap_or_default(),
        );

        let suffix = &reply.id[reply.id.len().saturating_sub(8)..];
        let prompt_preview: String = params.prompt.chars().take(80).collect();
        let mut call = ToolCallEntry {
            id: format!("img_{suffix}"),
            name: "generate_image".to_string(),
            title: format!("Generate image: {prompt_preview}"),
            args: json!({
                "prompt": params.prompt,
                "width": params.width,
                "height": params.height,
                "steps": params.steps,
                "seed": params.seed,
            }),
            status: "running".to_string(),
            error: None,
            preview: None,
            duration_ms: None,
            files: None,
            files_abs: None,
            snapshot: None,
            approval: None,
        };
        self.bus.publish(
            "chat.tool",
            json!({
                "conversation_id": conv.id,
                "message_id": reply.id,
                "call": call,
            }),
        );

        let svc = self.clone();
        let conv_id = conv.id.clone();
        let project_id = conv.project.clone();
        let reply_id = reply.id.clone();
        tokio::spawn(async move {
            let started = Instant::now();
            let extra = json!({
                "project_id": project_id,
                "folder": folder,
                "conversation_id": conv_id,
            });
            let mut status = "complete".to_string();
            let mut error: Option<String> = None;
            let mut content = String::new();
            let mut stats: Option<Value> = None;

            match svc
                .generate(img_req, vec![path.clone()], "page", Some(extra))
                .await
            {
                Ok(mut entries) => {
                    let secs = started.elapsed().as_secs_f64();
                    if let Some(img) = entries.pop() {
                        let fname = path
                            .file_name()
                            .and_then(|s| s.to_str())
                            .unwrap_or("image.png")
                            .to_string();
                        call.status = "ok".to_string();
                        call.files = Some(vec![fname.clone()]);
                        call.files_abs = Some(vec![path.to_string_lossy().into_owned()]);
                        call.duration_ms = Some((secs * 1000.0) as u64);
                        call.preview =
                            Some(format!("{}×{}, seed {}", img.width, img.height, img.seed));
                        let step_word = if img.steps == 1 { "step" } else { "steps" };
                        content = format!(
                            "Created with {} · {}×{} · {} {} · seed {} · saved as `{}`",
                            spec.name, img.width, img.height, img.steps, step_word, img.seed, fname
                        );
                        stats = Some(json!({
                            "total_s": (secs * 100.0).round() / 100.0,
                            "generate_s": img.generate_s,
                            "load_s": img.load_s,
                        }));
                    }
                }
                Err(e) => {
                    let msg = e.to_string();
                    if msg == "Cancelled" {
                        status = "cancelled".to_string();
                        error = None;
                    } else {
                        status = "error".to_string();
                        error = Some(msg.clone());
                    }
                    call.status = "error".to_string();
                    call.error = Some(msg);
                }
            }

            if let Ok(meta) = tokio::fs::metadata(&path).await {
                if meta.len() == 0 {
                    let _ = tokio::fs::remove_file(&path).await;
                }
            }

            let patch = MessagePatch {
                content: Some(content),
                status: Some(status.clone()),
                error: Some(error.clone()),
                tool_calls: Some(Some(vec![call.clone()])),
                stats: Some(stats.clone()),
                ..Default::default()
            };
            let _ = store.update_message(&reply_id, patch);

            svc.bus.publish(
                "chat.tool",
                json!({
                    "conversation_id": conv_id,
                    "message_id": reply_id,
                    "call": call,
                }),
            );
            svc.bus.publish(
                "chat.done",
                json!({
                    "conversation_id": conv_id,
                    "message_id": reply_id,
                    "status": status,
                    "error": error,
                    "stats": stats.unwrap_or_else(|| json!({})),
                    "model_id": Value::Null,
                }),
            );
        });

        Ok(info)
    }

    // ---- gallery -------------------------------------------------------------------------------
    fn append_gallery(&self, entry: &GalleryEntry) -> Result<(), CoreError> {
        let gp = self.gallery_path();
        if let Some(parent) = gp.parent() {
            std::fs::create_dir_all(parent)?;
        }
        use std::io::Write;
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&gp)?;
        let line = serde_json::to_string(entry)?;
        writeln!(f, "{line}")?;
        Ok(())
    }

    /// Remove one gallery entry and its picture file. Returns `false` when no entry has this id.
    pub fn delete_image(&self, image_id: &str) -> bool {
        let gp = self.gallery_path();
        let Ok(raw) = std::fs::read_to_string(&gp) else {
            return false;
        };
        let mut kept: Vec<&str> = Vec::new();
        let mut found_path: Option<String> = None;
        for line in raw.lines() {
            if found_path.is_none() {
                if let Ok(val) = serde_json::from_str::<serde_json::Value>(line) {
                    if val.get("id").and_then(|v| v.as_str()) == Some(image_id) {
                        found_path = Some(
                            val.get("path")
                                .and_then(|v| v.as_str())
                                .unwrap_or("")
                                .to_string(),
                        );
                        continue;
                    }
                }
            }
            kept.push(line);
        }
        let Some(img_path) = found_path else {
            return false;
        };
        let tmp = gp.with_extension("jsonl.tmp");
        let mut new_body = String::new();
        for line in kept {
            new_body.push_str(line);
            new_body.push('\n');
        }
        if std::fs::write(&tmp, new_body).is_ok() {
            let _ = std::fs::rename(&tmp, &gp);
        }
        if !img_path.is_empty() {
            let _ = std::fs::remove_file(&img_path);
        }
        true
    }

    pub fn gallery(&self, folder: Option<&Path>, limit: usize) -> Vec<GalleryEntry> {
        let gp = self.gallery_path();
        let Ok(raw) = std::fs::read_to_string(&gp) else {
            return Vec::new();
        };
        let within = folder.and_then(|f| {
            std::fs::canonicalize(f)
                .ok()
                .or_else(|| Some(f.to_path_buf()))
        });
        let capped = limit.clamp(1, 500);
        let mut out = Vec::new();
        for line in raw.lines().rev() {
            if line.trim().is_empty() {
                continue;
            }
            let Ok(entry) = serde_json::from_str::<GalleryEntry>(line) else {
                continue;
            };
            let p = Path::new(&entry.path);
            if !p.is_file() {
                continue;
            }
            if let Some(ref w) = within {
                let resolved = std::fs::canonicalize(p).unwrap_or_else(|_| p.to_path_buf());
                if !resolved.starts_with(w) || resolved == *w {
                    continue;
                }
            }
            out.push(entry);
            if out.len() >= capped {
                break;
            }
        }
        out
    }

    pub fn gallery_for_project(
        &self,
        store: &ConversationStore,
        project: Option<&str>,
        limit: usize,
    ) -> Result<Vec<GalleryEntry>, CoreError> {
        let capped = limit.clamp(1, 500);
        if let Some(pid) = project {
            let proj = store
                .project(pid)?
                .ok_or_else(|| CoreError::NotFound("Project not found".to_string()))?;
            if let Some(folder) = proj.folder {
                return Ok(self.gallery(Some(Path::new(&folder)), capped));
            }
            let filtered = self
                .gallery(None, 500)
                .into_iter()
                .filter(|e| e.project_id.as_deref() == Some(pid))
                .take(capped)
                .collect();
            return Ok(filtered);
        }
        Ok(self.gallery(None, capped))
    }
}

#[async_trait]
impl ImageHook for ImageService {
    fn is_ready(&self) -> bool {
        self.ready()
    }

    fn resident_vram_gb(&self) -> f64 {
        let Some(resident_id) = self.resident() else {
            return 0.0;
        };
        self.spec(&resident_id).map(|s| s.vram_gb).unwrap_or(0.0)
    }

    async fn before_llm_load(&self, _model_id: &str) -> Result<(), CoreError> {
        if self.resident().is_some() {
            self.release().await;
        }
        Ok(())
    }

    async fn generate_for_tool(
        &self,
        prompt: &str,
        negative_prompt: &str,
        width: Option<u32>,
        height: Option<u32>,
        steps: Option<u32>,
        seed: Option<u64>,
        out_path: &Path,
        folder: Option<&str>,
    ) -> Result<Value, CoreError> {
        if !self.ready() {
            return Err(CoreError::Image(
                "Image generation isn't set up. The user can set it up on the Images page."
                    .to_string(),
            ));
        }
        let actual_path = unique_path(out_path)?;
        let req = ImageRequest {
            prompt: prompt.to_string(),
            model: None,
            negative_prompt: negative_prompt.to_string(),
            width,
            height,
            steps,
            guidance: None,
            seed,
        };
        let extra = folder.map(|f| json!({ "folder": f }));
        let mut entries = self
            .generate(req, vec![actual_path.clone()], "tool", extra)
            .await?;
        let img = entries
            .pop()
            .ok_or_else(|| CoreError::Image("Image worker produced no output".to_string()))?;

        let display = if let Some(f) = folder {
            actual_path
                .strip_prefix(f)
                .map(|p| p.to_string_lossy().replace('\\', "/"))
                .unwrap_or_else(|_| {
                    actual_path
                        .file_name()
                        .and_then(|s| s.to_str())
                        .unwrap_or("image.png")
                        .to_string()
                })
        } else {
            actual_path
                .file_name()
                .and_then(|s| s.to_str())
                .unwrap_or("image.png")
                .to_string()
        };
        let wanted_display = out_path
            .file_name()
            .and_then(|s| s.to_str())
            .unwrap_or("image.png");
        let note = if actual_path != out_path {
            format!(" ({wanted_display} already existed, so a new name was used)")
        } else {
            String::new()
        };

        Ok(json!({
            "file": display,
            "path": actual_path.to_string_lossy(),
            "width": img.width,
            "height": img.height,
            "seed": img.seed,
            "model": img.model_name,
            "seconds": img.generate_s,
            "message": format!("Saved {display}{note}."),
        }))
    }
}
