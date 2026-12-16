use crate::tools::filesystem::WorkspaceGuard;
use crate::traits::CoreError;
use chrono::Local;
use std::fs;
use std::path::{Path, PathBuf};
use uuid::Uuid;

#[derive(Debug, Clone)]
pub struct SnapshotStore {
    pub dir: PathBuf,
}

impl SnapshotStore {
    pub fn new(dir: PathBuf) -> Self {
        Self { dir }
    }

    /// Back up `path` into `.orqis/snapshots/<snap_id>/<filename>` with `ORIGINAL_PATH.txt`.
    /// Returns `Ok(None)` if `path` is not an existing file.
    pub fn take(&self, path: &Path) -> Result<Option<String>, CoreError> {
        if !path.is_file() {
            return Ok(None);
        }
        let file_name = path
            .file_name()
            .ok_or_else(|| CoreError::Tool(format!("Invalid file path '{}'", path.display())))?;
        let ts = Local::now().format("%Y%m%d-%H%M%S");
        let suffix = &Uuid::new_v4().simple().to_string()[..6];
        let snap_id = format!("{ts}-{suffix}");
        let snap_dir = self.dir.join(&snap_id);
        fs::create_dir_all(&snap_dir)?;
        let dest = snap_dir.join(file_name);
        fs::copy(path, &dest)?;
        fs::write(
            snap_dir.join("ORIGINAL_PATH.txt"),
            path.to_string_lossy().as_bytes(),
        )?;
        Ok(Some(snap_id))
    }

    /// Restore a previously taken snapshot back to its original path (checked against `guard` with write=true).
    pub fn restore(&self, snap_id: &str, guard: &WorkspaceGuard) -> Result<PathBuf, CoreError> {
        let id = snap_id.trim();
        if id.is_empty()
            || id == "."
            || id == ".."
            || id.contains('/')
            || id.contains('\\')
            || id.contains("..")
        {
            return Err(CoreError::Tool("Invalid snapshot id".to_string()));
        }

        let base_canon = fs::canonicalize(&self.dir)
            .map_err(|_| CoreError::Tool("Invalid snapshot id".to_string()))?;
        let folder_raw = self.dir.join(id);
        if !folder_raw.is_dir() {
            return Err(CoreError::Tool("Invalid snapshot id".to_string()));
        }
        let folder = fs::canonicalize(&folder_raw)
            .map_err(|_| CoreError::Tool("Invalid snapshot id".to_string()))?;
        if !folder.starts_with(&base_canon) || folder == base_canon {
            return Err(CoreError::Tool("Invalid snapshot id".to_string()));
        }

        let orig_path_file = folder.join("ORIGINAL_PATH.txt");
        let original = fs::read_to_string(&orig_path_file)
            .map_err(|e| CoreError::Tool(format!("Could not read snapshot metadata: {e}")))?;
        let target = guard.resolve(original.trim(), true)?;

        let mut backup: Option<PathBuf> = None;
        for entry in fs::read_dir(&folder)? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_name() != "ORIGINAL_PATH.txt" && path.is_file() {
                backup = Some(path);
                break;
            }
        }
        let backup = backup
            .ok_or_else(|| CoreError::Tool("Snapshot has no backed-up file".to_string()))?;
        if let Some(parent) = target.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::copy(&backup, &target)?;
        Ok(target)
    }
}
