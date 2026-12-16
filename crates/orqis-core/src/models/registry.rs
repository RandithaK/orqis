use crate::events::EventBus;
use crate::models::gguf::read_gguf_meta;
use crate::traits::{CoreError, ModelRecord, ModelState, GIB};
use orqis_protocol::{
    ModelConfigPatch, ModelMeta, ModelOverridesFile, ModelSpec, ModelsConfig, OllamaModelCache,
    StorageFileEntry, StorageResponse,
};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};
use sysinfo::Disks;

pub fn slugify(stem: &str) -> String {
    let mut out = String::with_capacity(stem.len());
    let mut prev_dash = true;
    for ch in stem.chars() {
        let lower = ch.to_ascii_lowercase();
        if lower.is_ascii_alphanumeric() {
            out.push(lower);
            prev_dash = false;
        } else if !prev_dash {
            out.push('-');
            prev_dash = true;
        }
    }
    if out.ends_with('-') {
        out.pop();
    }
    if out.is_empty() {
        "model".to_string()
    } else {
        out
    }
}

pub fn record_to_summary_value(rec: &ModelRecord) -> Value {
    let kv_values_per_token = rec.meta.kv_values_per_token();
    let size_gb = rec
        .size_bytes
        .filter(|&b| b > 0)
        .map(|b| b as f64 / GIB as f64);
    let source_kind = if rec.spec.ollama_tag.is_some() {
        "ollama"
    } else {
        "gguf"
    };
    json!({
        "id": rec.id(),
        "name": rec.spec.name,
        "file": rec.spec.file,
        "configured": rec.configured,
        "installed": rec.installed(),
        "state": rec.state.as_str(),
        "error": rec.error,
        "size_gb": size_gb,
        "ctx": rec.ctx(),
        "caps": rec.spec.caps,
        "params": rec.meta.size_label,
        "quant": rec.meta.quantization,
        "architecture": rec.meta.architecture,
        "ctx_train": rec.meta.ctx_train,
        "layers": rec.meta.layers,
        "kv_values_per_token": kv_values_per_token,
        "overrides": rec.overrides,
        "source": rec.spec.source,
        "source_kind": source_kind,
        "ollama_tag": rec.spec.ollama_tag,
    })
}

#[derive(Debug, Default)]
struct RegistryState {
    records: BTreeMap<String, ModelRecord>,
    order: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct ModelRegistry {
    pub config: ModelsConfig,
    pub directory: PathBuf,
    overrides_path: PathBuf,
    bus: Option<EventBus>,
    inner: Arc<RwLock<RegistryState>>,
}

impl ModelRegistry {
    pub fn new(
        config: ModelsConfig,
        directory: PathBuf,
        bus: Option<EventBus>,
        overrides_path: Option<PathBuf>,
    ) -> Self {
        let resolved_overrides = overrides_path.unwrap_or_else(|| {
            crate::config::data_dir()
                .map(|d| d.join("model_overrides.json"))
                .unwrap_or_else(|_| PathBuf::from(".orqis/model_overrides.json"))
        });
        let reg = Self {
            config,
            directory,
            overrides_path: resolved_overrides,
            bus,
            inner: Arc::new(RwLock::new(RegistryState::default())),
        };
        reg.refresh();
        reg
    }

    fn load_overrides(&self) -> ModelOverridesFile {
        let Ok(text) = std::fs::read_to_string(&self.overrides_path) else {
            return BTreeMap::new();
        };
        serde_json::from_str(&text).unwrap_or_default()
    }

    pub fn refresh(&self) {
        let overrides = self.load_overrides();
        let mut specs: Vec<(ModelSpec, bool)> = self
            .config
            .models
            .iter()
            .cloned()
            .map(|s| (s, true))
            .collect();

        let known_files: HashSet<String> = specs
            .iter()
            .map(|(s, _)| s.file.to_ascii_lowercase())
            .collect();
        let mut taken: HashSet<String> = specs.iter().map(|(s, _)| s.id.clone()).collect();

        if let Ok(entries) = std::fs::read_dir(&self.directory) {
            let mut gguf_paths: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.is_file()
                        && p.extension()
                            .and_then(|ext| ext.to_str())
                            .is_some_and(|ext| ext.eq_ignore_ascii_case("gguf"))
                })
                .collect();
            gguf_paths.sort();

            for path in gguf_paths {
                let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
                    continue;
                };
                if known_files.contains(&fname.to_ascii_lowercase()) {
                    continue;
                }
                let stem = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .unwrap_or("model");
                let mut mid = slugify(stem);
                while taken.contains(&mid) {
                    mid.push_str("-x");
                }
                taken.insert(mid.clone());
                specs.push((
                    ModelSpec {
                        id: mid,
                        name: stem.to_string(),
                        file: fname.to_string(),
                        source: None,
                        ctx: 8192,
                        caps: Vec::new(),
                        ollama_tag: None,
                    },
                    false,
                ));
            }
        }

        let prev_records: BTreeMap<String, ModelRecord> = {
            let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
            guard.records.clone()
        };

        let mut next_records = BTreeMap::new();
        let mut next_order = Vec::with_capacity(specs.len());

        for (spec, configured) in specs {
            let path = self.directory.join(&spec.file);
            let prev = prev_records.get(&spec.id);
            let model_overrides = overrides.get(&spec.id).cloned().unwrap_or_default();
            let mut rec = ModelRecord {
                spec: spec.clone(),
                path: path.clone(),
                configured,
                state: ModelState::NotInstalled,
                error: None,
                meta: ModelMeta::default(),
                size_bytes: None,
                overrides: model_overrides,
            };

            if path.is_file() {
                if spec.ollama_tag.is_some() {
                    match std::fs::read_to_string(&path)
                        .map_err(CoreError::from)
                        .and_then(|txt| serde_json::from_str::<OllamaModelCache>(&txt).map_err(CoreError::from))
                    {
                        Ok(cached) => {
                            rec.size_bytes = Some(cached.size_bytes);
                            rec.meta = cached.meta;
                            rec.state = keep_runtime_state(prev);
                        }
                        Err(_) => {
                            rec.state = ModelState::Error;
                            rec.error = Some(
                                "Native model metadata is incomplete; rerun Assistant setup."
                                    .to_string(),
                            );
                        }
                    }
                } else {
                    rec.size_bytes = std::fs::metadata(&path).ok().map(|m| m.len());
                    match read_gguf_meta(&path) {
                        Ok(meta) => {
                            rec.meta = meta;
                            rec.state = keep_runtime_state(prev);
                        }
                        Err(e) => {
                            rec.state = ModelState::Error;
                            rec.error = Some(format!("Unreadable GGUF: {e}"));
                        }
                    }
                }
            } else if prev.is_some_and(|p| p.state == ModelState::Downloading) {
                rec.state = ModelState::Downloading;
            }

            next_order.push(spec.id.clone());
            next_records.insert(spec.id, rec);
        }

        let summary: Vec<Value> = next_order
            .iter()
            .filter_map(|id| next_records.get(id))
            .map(record_to_summary_value)
            .collect();

        {
            let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
            guard.records = next_records;
            guard.order = next_order;
        }

        self.emit("models.changed", json!({ "models": summary }));
    }

    pub fn get(&self, model_id: &str) -> Result<ModelRecord, CoreError> {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        guard
            .records
            .get(model_id)
            .cloned()
            .ok_or_else(|| CoreError::NotFound(format!("Unknown model '{model_id}'")))
    }

    pub fn list(&self) -> Vec<ModelRecord> {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        guard
            .order
            .iter()
            .filter_map(|id| guard.records.get(id).cloned())
            .collect()
    }

    pub fn list_summaries(&self) -> Vec<Value> {
        self.list()
            .iter()
            .map(record_to_summary_value)
            .collect()
    }

    pub fn find_by_file(&self, file: &str) -> Option<ModelRecord> {
        let guard = self.inner.read().unwrap_or_else(|e| e.into_inner());
        guard
            .order
            .iter()
            .filter_map(|id| guard.records.get(id))
            .find(|r| r.spec.file.eq_ignore_ascii_case(file))
            .cloned()
    }

    pub fn set_state(
        &self,
        model_id: &str,
        state: ModelState,
        error: Option<String>,
    ) -> Result<(), CoreError> {
        {
            let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
            let rec = guard
                .records
                .get_mut(model_id)
                .ok_or_else(|| CoreError::NotFound(format!("Unknown model '{model_id}'")))?;
            rec.state = state;
            rec.error = error.clone();
        }
        self.emit(
            "model.state",
            json!({
                "id": model_id,
                "state": state.as_str(),
                "error": error,
            }),
        );
        Ok(())
    }

    pub fn set_override(
        &self,
        model_id: &str,
        patch: ModelConfigPatch,
    ) -> Result<ModelRecord, CoreError> {
        patch
            .validate()
            .map_err(|e| CoreError::Validation(e.detail))?;

        let updated_rec = {
            let mut guard = self.inner.write().unwrap_or_else(|e| e.into_inner());
            let rec = guard
                .records
                .get_mut(model_id)
                .ok_or_else(|| CoreError::NotFound(format!("Unknown model '{model_id}'")))?;
            if let Some(c) = patch.ctx {
                rec.overrides.ctx = Some(c);
            }
            if let Some(g) = patch.gpu_layers {
                rec.overrides.gpu_layers = Some(g as u32);
            }
            rec.clone()
        };

        let mut all_overrides = self.load_overrides();
        all_overrides.insert(model_id.to_string(), updated_rec.overrides.clone());
        if let Some(parent) = self.overrides_path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let json = serde_json::to_string_pretty(&all_overrides)?;
        std::fs::write(&self.overrides_path, json)?;

        self.emit("models.changed", json!({ "models": self.list_summaries() }));
        Ok(updated_rec)
    }

    pub async fn import_gguf(&self, src: &Path) -> Result<ModelRecord, CoreError> {
        let is_gguf = src
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| e.eq_ignore_ascii_case("gguf"));
        if !is_gguf || !src.is_file() {
            return Err(CoreError::BadRequest(
                "Choose an existing .gguf file".to_string(),
            ));
        }

        let file_name = src
            .file_name()
            .and_then(|n| n.to_str())
            .ok_or_else(|| CoreError::BadRequest("Invalid GGUF file name".to_string()))?
            .to_string();

        let dest = self.directory.join(&file_name);
        if dest.exists() {
            return Err(CoreError::Busy(format!(
                "{file_name} is already in the models folder"
            )));
        }

        self.emit(
            "model.import",
            json!({ "file": file_name, "status": "copying" }),
        );

        tokio::fs::create_dir_all(&self.directory).await?;
        let tmp_dest = self.directory.join(format!("{file_name}.importing"));
        if let Err(e) = tokio::fs::copy(src, &tmp_dest).await {
            let _ = tokio::fs::remove_file(&tmp_dest).await;
            return Err(CoreError::Io(e));
        }
        if let Err(e) = tokio::fs::rename(&tmp_dest, &dest).await {
            let _ = tokio::fs::remove_file(&tmp_dest).await;
            return Err(CoreError::Io(e));
        }

        self.refresh();
        let rec = self
            .find_by_file(&file_name)
            .ok_or_else(|| CoreError::Other("Imported model was not discovered".to_string()))?;

        self.emit(
            "model.import",
            json!({
                "file": file_name,
                "status": "done",
                "id": rec.id(),
            }),
        );
        Ok(rec)
    }

    pub fn storage_summary(&self) -> Result<StorageResponse, CoreError> {
        let mut paths: Vec<PathBuf> = Vec::new();
        if let Ok(entries) = std::fs::read_dir(&self.directory) {
            for entry in entries.flatten() {
                let path = entry.path();
                if path.is_file() {
                    let is_model_or_part = path
                        .extension()
                        .and_then(|e| e.to_str())
                        .is_some_and(|ext| {
                            ext.eq_ignore_ascii_case("gguf") || ext.eq_ignore_ascii_case("part")
                        });
                    if is_model_or_part {
                        paths.push(path);
                    }
                }
            }
        }
        paths.sort();

        let mut files = Vec::with_capacity(paths.len());
        let mut used_gb = 0.0_f64;
        for path in paths {
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            let size_bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
            let size_gb = size_bytes as f64 / GIB as f64;
            used_gb += size_gb;
            let partial = path
                .extension()
                .and_then(|e| e.to_str())
                .is_some_and(|e| e.eq_ignore_ascii_case("part"));
            let rec = self.find_by_file(name);
            files.push(StorageFileEntry {
                file: name.to_string(),
                size_gb,
                model_id: rec.map(|r| r.id().to_string()),
                partial,
            });
        }

        let (disk_free_gb, disk_total_gb) = disk_space_gb(&self.directory);

        Ok(StorageResponse {
            directory: self.directory.to_string_lossy().to_string(),
            files,
            used_gb,
            disk_free_gb,
            disk_total_gb,
        })
    }

    pub fn notify(&self, event_type: &str, data: Value) {
        self.emit(event_type, data);
    }

    fn emit(&self, event_type: &str, data: Value) {
        if let Some(bus) = &self.bus {
            bus.publish(event_type, data);
        }
    }
}

fn keep_runtime_state(prev: Option<&ModelRecord>) -> ModelState {
    match prev.map(|p| p.state) {
        Some(s @ (ModelState::Loading | ModelState::Loaded | ModelState::Unloading)) => s,
        _ => ModelState::OnDemand,
    }
}

fn disk_space_gb(dir: &Path) -> (f64, f64) {
    let target = std::fs::canonicalize(dir).unwrap_or_else(|_| {
        if dir.is_absolute() {
            dir.to_path_buf()
        } else {
            std::env::current_dir()
                .map(|cwd| cwd.join(dir))
                .unwrap_or_else(|_| dir.to_path_buf())
        }
    });

    let disks = Disks::new_with_refreshed_list();
    let best = disks
        .list()
        .iter()
        .filter(|d| target.starts_with(d.mount_point()))
        .max_by_key(|d| d.mount_point().as_os_str().len())
        .or_else(|| disks.list().first());

    match best {
        Some(disk) => (
            disk.available_space() as f64 / GIB as f64,
            disk.total_space() as f64 / GIB as f64,
        ),
        None => (0.0, 0.0),
    }
}
