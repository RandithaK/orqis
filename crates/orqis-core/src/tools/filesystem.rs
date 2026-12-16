use crate::tools::snapshots::SnapshotStore;
use crate::traits::CoreError;
use orqis_protocol::FolderMode;
use regex::RegexBuilder;
use serde_json::{json, Value};
use std::fs;
use std::path::{Component, Path, PathBuf};

pub const SKIP_DIRS: &[&str] = &[
    ".git",
    "node_modules",
    "__pycache__",
    ".venv",
    "venv",
    ".orqis",
    ".mypy_cache",
    ".pytest_cache",
];

pub fn preview_media_type(path: &Path) -> Option<&'static str> {
    let ext = path.extension()?.to_str()?.to_ascii_lowercase();
    match ext.as_str() {
        "png" => Some("image/png"),
        "jpg" | "jpeg" => Some("image/jpeg"),
        "gif" => Some("image/gif"),
        "svg" => Some("image/svg+xml"),
        "webp" => Some("image/webp"),
        _ => None,
    }
}

#[derive(Debug, Clone)]
pub struct Root {
    pub path: PathBuf,
    pub mode: FolderMode,
    pub label: String,
    pub builtin: bool,
}

impl Root {
    pub fn new(
        path: impl Into<PathBuf>,
        mode: FolderMode,
        label: impl Into<String>,
        builtin: bool,
    ) -> Self {
        let p = normalize_resolve(&path.into());
        Self {
            path: p,
            mode,
            label: label.into(),
            builtin,
        }
    }
}

#[derive(Debug, Clone)]
pub struct WorkspaceGuard {
    pub roots: Vec<Root>,
    pub snapshots: SnapshotStore,
    pub snapshot_enabled: bool,
}

impl WorkspaceGuard {
    pub fn new(roots: Vec<Root>, snapshots_dir: PathBuf, snapshot: bool) -> Self {
        Self {
            roots,
            snapshots: SnapshotStore::new(snapshots_dir),
            snapshot_enabled: snapshot,
        }
    }

    pub fn default_root(&self) -> &Root {
        self.roots
            .iter()
            .find(|r| !r.builtin)
            .unwrap_or_else(|| &self.roots[0])
    }

    pub fn root_of(&self, p: &Path) -> Option<&Root> {
        let mut sorted: Vec<&Root> = self.roots.iter().collect();
        sorted.sort_by(|a, b| {
            b.path
                .as_os_str()
                .len()
                .cmp(&a.path.as_os_str().len())
        });
        sorted
            .into_iter()
            .find(|r| path_within(p, &r.path))
    }

    fn by_label(&self, raw: &str) -> Option<PathBuf> {
        let normalized = raw.replace('\\', "/");
        let (head, rest) = match normalized.split_once('/') {
            Some((h, r)) => (h, if r.is_empty() { "." } else { r }),
            None => (normalized.as_str(), "."),
        };
        let head_lc = head.trim().to_ascii_lowercase();
        for r in &self.roots {
            if head_lc == r.label.to_ascii_lowercase() {
                return Some(normalize_resolve(&r.path.join(rest)));
            }
        }
        None
    }

    pub fn resolve(&self, path: &str, write: bool) -> Result<PathBuf, CoreError> {
        let trimmed = path.trim().trim_matches('"').trim();
        let text = if trimmed.is_empty() { "." } else { trimmed };
        let raw = Path::new(text);

        let p = if raw.is_absolute() || raw.has_root() {
            normalize_resolve(raw)
        } else {
            let candidate = normalize_resolve(&self.default_root().path.join(raw));
            if !candidate.exists() {
                self.by_label(text).unwrap_or(candidate)
            } else {
                candidate
            }
        };

        let root = self.root_of(&p).ok_or_else(|| {
            let names = self
                .roots
                .iter()
                .map(|r| r.label.as_str())
                .collect::<Vec<_>>()
                .join(", ");
            CoreError::Tool(format!(
                "'{path}' is outside the folders Orqis may use ({names})."
            ))
        })?;

        if write && root.mode != FolderMode::Readwrite {
            return Err(CoreError::Tool(format!(
                "'{}' is connected read-only, so '{path}' can't be changed.",
                root.label
            )));
        }

        Ok(p)
    }

    pub fn display(&self, p: &Path) -> String {
        let Some(root) = self.root_of(p) else {
            return p.to_string_lossy().into_owned();
        };
        let rel = relative_posix(p, &root.path);
        if std::ptr::eq(root, self.default_root()) {
            return rel;
        }
        if rel == "." {
            root.label.clone()
        } else {
            format!("{}/{}", root.label, rel)
        }
    }

    pub fn take_snapshot(&self, p: &Path) -> Result<Option<String>, CoreError> {
        if !self.snapshot_enabled {
            return Ok(None);
        }
        self.snapshots.take(p)
    }

    pub fn restore_snapshot(&self, snap_id: &str) -> Result<PathBuf, CoreError> {
        self.snapshots.restore(snap_id, self)
    }

    /// Resolve a previewable image path for `GET /api/tools/file`.
    /// Maps outside-root paths to `CoreError::Forbidden` (403) and unsupported/missing files to `CoreError::NotFound` (404).
    pub fn resolve_image_file(&self, path: &str) -> Result<(PathBuf, &'static str), CoreError> {
        let p = self
            .resolve(path, false)
            .map_err(|e| CoreError::Forbidden(e.to_string()))?;
        let media = preview_media_type(&p)
            .ok_or_else(|| CoreError::NotFound("Not a previewable image".to_string()))?;
        if !p.is_file() {
            return Err(CoreError::NotFound("Not a previewable image".to_string()));
        }
        Ok((p, media))
    }

    pub fn read_image_file(&self, path: &str) -> Result<(Vec<u8>, &'static str), CoreError> {
        let (p, media) = self.resolve_image_file(path)?;
        let bytes = fs::read(&p)?;
        Ok((bytes, media))
    }
}

fn strip_verbatim_prefix(p: PathBuf) -> PathBuf {
    #[cfg(windows)]
    {
        if let Some(s) = p.to_str() {
            if let Some(rest) = s.strip_prefix(r"\\?\UNC\") {
                return PathBuf::from(format!(r"\\{rest}"));
            }
            if let Some(rest) = s.strip_prefix(r"\\?\") {
                return PathBuf::from(rest);
            }
        }
    }
    p
}

/// Resolve `.`, `..`, and symlinks (even when the leaf or intermediate segments do not yet exist).
pub fn normalize_resolve(path: &Path) -> PathBuf {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else if path.has_root() {
        let base = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
        let mut anchored = PathBuf::new();
        for comp in base.components() {
            if let Component::Prefix(p) = comp {
                anchored.push(p.as_os_str());
                break;
            }
        }
        anchored.push(path);
        anchored
    } else {
        std::env::current_dir()
            .unwrap_or_else(|_| PathBuf::from("."))
            .join(path)
    };

    resolve_components(&abs, 0)
}

fn resolve_components(abs: &Path, depth: u8) -> PathBuf {
    let mut cur = PathBuf::new();
    for comp in abs.components() {
        match comp {
            Component::Prefix(p) => cur.push(p.as_os_str()),
            Component::RootDir => cur.push(Component::RootDir.as_os_str()),
            Component::CurDir => {}
            Component::ParentDir => {
                let can_pop = cur
                    .components()
                    .any(|c| matches!(c, Component::Normal(_)));
                if can_pop {
                    cur.pop();
                }
            }
            Component::Normal(seg) => {
                cur.push(seg);
                if depth < 40 {
                    if let Ok(meta) = fs::symlink_metadata(&cur) {
                        if meta.file_type().is_symlink() {
                            if let Ok(target) = fs::read_link(&cur) {
                                let resolved_target = if target.is_absolute() {
                                    target
                                } else {
                                    cur.parent().unwrap_or_else(|| Path::new("/")).join(target)
                                };
                                cur = resolve_components(&resolved_target, depth + 1);
                            }
                        } else if let Ok(canon) = fs::canonicalize(&cur) {
                            cur = strip_verbatim_prefix(canon);
                        }
                    }
                }
            }
        }
    }
    if let Ok(canon) = fs::canonicalize(&cur) {
        strip_verbatim_prefix(canon)
    } else {
        cur
    }
}

fn path_within(p: &Path, root: &Path) -> bool {
    #[cfg(windows)]
    {
        let p_comps: Vec<String> = p
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
            .collect();
        let r_comps: Vec<String> = root
            .components()
            .map(|c| c.as_os_str().to_string_lossy().to_ascii_lowercase())
            .collect();
        p_comps.len() >= r_comps.len() && p_comps[..r_comps.len()] == r_comps[..]
    }
    #[cfg(not(windows))]
    {
        p == root || p.starts_with(root)
    }
}

pub fn relative_posix(p: &Path, base: &Path) -> String {
    let p_comps: Vec<_> = p.components().collect();
    let b_comps: Vec<_> = base.components().collect();
    let matches_prefix = if cfg!(windows) {
        p_comps.len() >= b_comps.len()
            && p_comps[..b_comps.len()]
                .iter()
                .zip(b_comps.iter())
                .all(|(a, b)| {
                    a.as_os_str()
                        .to_string_lossy()
                        .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
                })
    } else {
        p_comps.len() >= b_comps.len() && p_comps[..b_comps.len()] == b_comps[..]
    };

    if matches_prefix {
        let rest: Vec<String> = p_comps[b_comps.len()..]
            .iter()
            .map(|c| c.as_os_str().to_string_lossy().into_owned())
            .collect();
        if rest.is_empty() {
            ".".to_string()
        } else {
            rest.join("/")
        }
    } else {
        p.to_string_lossy().replace('\\', "/")
    }
}

fn is_skip_dir(name: &str) -> bool {
    SKIP_DIRS.contains(&name)
}

fn is_binary(sample: &[u8]) -> bool {
    sample.contains(&0)
}

// ---- Tool Implementations ------------------------------------------------------------------

pub fn list_directory(
    guard: &WorkspaceGuard,
    path: &str,
    recursive: bool,
    max_entries: usize,
) -> Result<Value, CoreError> {
    let base = guard.resolve(path, false)?;
    if !base.is_dir() {
        return Err(CoreError::Tool(format!("'{path}' is not a folder")));
    }

    let mut entries: Vec<Value> = Vec::new();
    let mut truncated = false;
    let mut stack = vec![base.clone()];

    while let Some(here) = stack.pop() {
        let read_dir = match fs::read_dir(&here) {
            Ok(rd) => rd,
            Err(_) => continue,
        };
        let mut dirnames: Vec<(String, PathBuf)> = Vec::new();
        let mut filenames: Vec<(String, PathBuf)> = Vec::new();

        for item in read_dir.flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            let ft = match item.file_type() {
                Ok(ft) => ft,
                Err(_) => continue,
            };
            let item_path = item.path();
            if ft.is_dir() {
                if !is_skip_dir(&name) {
                    dirnames.push((name, item_path));
                }
            } else if ft.is_file() {
                filenames.push((name, item_path));
            } else if ft.is_symlink() {
                let resolved = normalize_resolve(&item_path);
                if guard.root_of(&resolved).is_some() {
                    if resolved.is_dir() && !is_skip_dir(&name) {
                        // Do not recurse into symlinked dirs to avoid cycles, just list
                        dirnames.push((name, item_path));
                    } else if resolved.is_file() {
                        filenames.push((name, item_path));
                    }
                }
            }
        }

        dirnames.sort_by(|a, b| a.0.cmp(&b.0));
        filenames.sort_by(|a, b| a.0.cmp(&b.0));

        for (_, dp) in &dirnames {
            let rel = relative_posix(dp, &base);
            entries.push(json!({
                "path": format!("{rel}/"),
                "type": "dir",
            }));
        }
        for (_, fp) in &filenames {
            let Ok(meta) = fs::metadata(fp) else {
                continue;
            };
            let rel = relative_posix(fp, &base);
            entries.push(json!({
                "path": rel,
                "type": "file",
                "size": meta.len(),
            }));
        }

        if entries.len() >= max_entries {
            truncated = true;
            break;
        }

        if recursive {
            // Push in reverse sorted order so stack pops in ascending order
            for (_, dp) in dirnames.into_iter().rev() {
                if fs::symlink_metadata(&dp)
                    .map(|m| !m.file_type().is_symlink())
                    .unwrap_or(false)
                {
                    stack.push(dp);
                }
            }
        }
    }

    entries.truncate(max_entries);
    Ok(json!({
        "folder": guard.display(&base),
        "entries": entries,
        "truncated": truncated,
    }))
}

pub fn read_file(
    guard: &WorkspaceGuard,
    path: &str,
    start_line: usize,
    max_lines: usize,
    max_bytes: usize,
) -> Result<Value, CoreError> {
    let p = guard.resolve(path, false)?;
    if !p.is_file() {
        return Err(CoreError::Tool(format!(
            "'{path}' does not exist or is not a file"
        )));
    }
    let meta = fs::metadata(&p)?;
    if meta.len() > max_bytes as u64 {
        return Err(CoreError::Tool(format!(
            "'{path}' is {} MB; use run_python to process large files",
            meta.len() / 1_000_000
        )));
    }
    let data = fs::read(&p)?;
    let probe_len = data.len().min(4096);
    if is_binary(&data[..probe_len]) {
        return Err(CoreError::Tool(format!(
            "'{path}' is a binary file; use inspect_table or run_python instead"
        )));
    }

    let text = String::from_utf8_lossy(&data);
    let lines: Vec<&str> = text.lines().collect();
    let total_lines = lines.len();
    let start = start_line.max(1);
    let idx = start - 1;
    let end_idx = idx.saturating_add(max_lines).min(total_lines);
    let chunk = if idx < total_lines {
        &lines[idx..end_idx]
    } else {
        &[]
    };
    let end_line: isize = (start as isize) + (chunk.len() as isize) - 1;
    let truncated = idx + chunk.len() < total_lines;

    Ok(json!({
        "file": guard.display(&p),
        "start_line": start,
        "end_line": end_line,
        "total_lines": total_lines,
        "content": chunk.join("\n"),
        "truncated": truncated,
    }))
}

fn compile_fnmatch(pattern: &str) -> Result<regex::Regex, CoreError> {
    let mut re = String::from("^");
    let chars: Vec<char> = pattern.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '*' => re.push_str(".*"),
            '?' => re.push('.'),
            '[' => {
                if let Some(rel_end) = chars[i + 1..].iter().position(|&c| c == ']') {
                    let end = i + 1 + rel_end;
                    re.push('[');
                    let mut j = i + 1;
                    if j < end && (chars[j] == '!' || chars[j] == '^') {
                        re.push('^');
                        j += 1;
                    }
                    while j < end {
                        let ch = chars[j];
                        if ch == '\\' {
                            re.push_str("\\\\");
                        } else {
                            re.push(ch);
                        }
                        j += 1;
                    }
                    re.push(']');
                    i = end;
                } else {
                    re.push_str("\\[");
                }
            }
            c => re.push_str(&regex::escape(&c.to_string())),
        }
        i += 1;
    }
    re.push('$');
    RegexBuilder::new(&re)
        .case_insensitive(true)
        .dot_matches_new_line(true)
        .build()
        .map_err(|e| CoreError::Tool(format!("Invalid search pattern '{pattern}': {e}")))
}

pub fn search_files(
    guard: &WorkspaceGuard,
    pattern: &str,
    path: &str,
    contains: Option<&str>,
    max_results: usize,
) -> Result<Value, CoreError> {
    let base = guard.resolve(path, false)?;
    if !base.is_dir() {
        return Err(CoreError::Tool(format!("'{path}' is not a folder")));
    }

    let pat = if pattern.is_empty() { "*" } else { pattern };
    let matcher = compile_fnmatch(pat)?;
    let needle = contains.filter(|s| !s.is_empty()).map(|s| s.to_lowercase());

    let mut matches: Vec<Value> = Vec::new();
    let mut stack = vec![base.clone()];

    while let Some(here) = stack.pop() {
        let Ok(read_dir) = fs::read_dir(&here) else {
            continue;
        };
        let mut subdirs: Vec<PathBuf> = Vec::new();
        let mut files: Vec<(String, PathBuf)> = Vec::new();

        for item in read_dir.flatten() {
            let name = item.file_name().to_string_lossy().into_owned();
            let Ok(ft) = item.file_type() else {
                continue;
            };
            let item_path = item.path();
            if ft.is_dir() && !ft.is_symlink() {
                if !is_skip_dir(&name) {
                    subdirs.push(item_path);
                }
            } else if ft.is_file() {
                files.push((name, item_path));
            }
        }

        subdirs.sort();
        files.sort_by(|a, b| a.0.cmp(&b.0));

        for (fname, fp) in files {
            if !matcher.is_match(&fname) {
                continue;
            }
            let rel = relative_posix(&fp, &base);
            if let Some(ref needle_lc) = needle {
                let Ok(meta) = fs::metadata(&fp) else {
                    continue;
                };
                if meta.len() > 2_000_000 {
                    continue;
                }
                let Ok(bytes) = fs::read(&fp) else {
                    continue;
                };
                let text = String::from_utf8_lossy(&bytes);
                let lower = text.to_lowercase();
                let Some(byte_idx) = lower.find(needle_lc) else {
                    continue;
                };
                // Count newlines up to byte_idx (using original text or lower; line count matches)
                let prefix = &lower[..byte_idx];
                let line_no = prefix.bytes().filter(|&b| b == b'\n').count() + 1;
                let snippet: String = text
                    .lines()
                    .nth(line_no - 1)
                    .unwrap_or("")
                    .trim()
                    .chars()
                    .take(200)
                    .collect();
                matches.push(json!({
                    "path": rel,
                    "line": line_no,
                    "snippet": snippet,
                }));
            } else {
                matches.push(json!({
                    "path": rel,
                }));
            }

            if matches.len() >= max_results {
                return Ok(json!({
                    "folder": guard.display(&base),
                    "matches": matches,
                    "truncated": true,
                }));
            }
        }

        for dp in subdirs.into_iter().rev() {
            stack.push(dp);
        }
    }

    Ok(json!({
        "folder": guard.display(&base),
        "matches": matches,
        "truncated": false,
    }))
}

pub fn write_file(guard: &WorkspaceGuard, path: &str, content: &str) -> Result<Value, CoreError> {
    let p = guard.resolve(path, true)?;
    if p.is_dir() {
        return Err(CoreError::Tool(format!("'{path}' is a folder")));
    }
    let existed = p.exists();
    let snap = if existed {
        guard.take_snapshot(&p)?
    } else {
        None
    };
    if let Some(parent) = p.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::write(&p, content.as_bytes())?;
    Ok(json!({
        "file": guard.display(&p),
        "created": !existed,
        "bytes": content.len(),
        "snapshot": snap,
    }))
}

pub fn edit_file(
    guard: &WorkspaceGuard,
    path: &str,
    old_text: &str,
    new_text: &str,
) -> Result<Value, CoreError> {
    let p = guard.resolve(path, true)?;
    if !p.is_file() {
        return Err(CoreError::Tool(format!("'{path}' does not exist")));
    }
    let text = fs::read_to_string(&p)
        .map_err(|e| CoreError::Tool(format!("Could not read '{path}' as UTF-8: {e}")))?;
    let count = if old_text.is_empty() {
        0
    } else {
        text.matches(old_text).count()
    };
    if count == 0 {
        return Err(CoreError::Tool(
            "old_text was not found in the file; read the file first and copy the text exactly"
                .to_string(),
        ));
    }
    if count > 1 {
        return Err(CoreError::Tool(format!(
            "old_text appears {count} times; include more surrounding text so it is unique"
        )));
    }
    let snap = guard.take_snapshot(&p)?;
    let updated = text.replacen(old_text, new_text, 1);
    fs::write(&p, updated.as_bytes())?;
    Ok(json!({
        "file": guard.display(&p),
        "replaced": 1,
        "snapshot": snap,
    }))
}

pub fn delete_file(guard: &WorkspaceGuard, path: &str) -> Result<Value, CoreError> {
    let p = guard.resolve(path, true)?;
    if p.is_dir() {
        return Err(CoreError::Tool(
            "Deleting folders isn't supported; delete files one at a time".to_string(),
        ));
    }
    if !p.is_file() {
        return Err(CoreError::Tool(format!("'{path}' does not exist")));
    }
    let snap = guard.take_snapshot(&p)?;
    fs::remove_file(&p)?;
    Ok(json!({
        "file": guard.display(&p),
        "deleted": true,
        "snapshot": snap,
    }))
}
