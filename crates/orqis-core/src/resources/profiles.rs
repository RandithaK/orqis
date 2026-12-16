use crate::traits::CoreError;
use orqis_protocol::{ModelProfile, ProfilesFile};
use std::path::{Path, PathBuf};
use std::sync::{Arc, RwLock};

#[derive(Debug, Clone)]
pub struct ProfileStore {
    pub path: PathBuf,
    data: Arc<RwLock<ProfilesFile>>,
}

impl Default for ProfileStore {
    fn default() -> Self {
        Self::new(PathBuf::from("profiles.json"))
    }
}

impl ProfileStore {
    pub fn new(path: PathBuf) -> Self {
        let initial = match std::fs::read_to_string(&path) {
            Ok(text) if !text.trim().is_empty() => {
                serde_json::from_str::<ProfilesFile>(&text).unwrap_or_default()
            }
            _ => ProfilesFile::default(),
        };
        Self {
            path,
            data: Arc::new(RwLock::new(initial)),
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn get(&self, model_id: &str) -> Option<ModelProfile> {
        self.data.read().ok().and_then(|g| g.get(model_id).cloned())
    }

    pub fn all(&self) -> ProfilesFile {
        self.data
            .read()
            .map(|g| g.clone())
            .unwrap_or_default()
    }

    pub fn put(&self, model_id: impl Into<String>, profile: ModelProfile) -> Result<(), CoreError> {
        let mut guard = self
            .data
            .write()
            .map_err(|_| CoreError::Other("ProfileStore lock poisoned".to_string()))?;
        guard.insert(model_id.into(), profile);
        Self::write_atomic(&self.path, &guard)
    }

    pub fn remove(&self, model_id: &str) -> Result<Option<ModelProfile>, CoreError> {
        let mut guard = self
            .data
            .write()
            .map_err(|_| CoreError::Other("ProfileStore lock poisoned".to_string()))?;
        let removed = guard.remove(model_id);
        if removed.is_some() {
            Self::write_atomic(&self.path, &guard)?;
        }
        Ok(removed)
    }

    fn write_atomic(path: &Path, data: &ProfilesFile) -> Result<(), CoreError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent)?;
            }
        }
        let file_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("profiles.json");
        let part = path.with_file_name(format!("{file_name}.part"));
        let json = serde_json::to_string_pretty(data)?;
        std::fs::write(&part, json)?;
        std::fs::rename(&part, path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn profile_store_roundtrip_atomic() {
        let dir = std::env::temp_dir().join(format!("orqis_prof_test_{}", uuid::Uuid::new_v4()));
        let path = dir.join("profiles.json");
        let store = ProfileStore::new(path.clone());
        assert!(store.all().is_empty());

        let prof = ModelProfile {
            load_s: Some(1.23),
            warmup_s: Some(0.15),
            vram_gb: Some(2.0),
            vram_source: Some("runtime".to_string()),
            ttft_ms: Some(12.0),
            tok_s: Some(50.0),
            prompt_tok_s: Some(900.0),
            completion_tokens: Some(64),
            ctx: Some(8192),
            gpu_layers: Some(99),
            runtime_build: Some("fake-1".to_string()),
            measured_at: Some(1700000000.0),
        };
        store.put("small", prof.clone()).unwrap();
        assert_eq!(store.get("small"), Some(prof.clone()));

        let reloaded = ProfileStore::new(path);
        assert_eq!(reloaded.get("small"), Some(prof));

        let _ = std::fs::remove_dir_all(dir);
    }
}
