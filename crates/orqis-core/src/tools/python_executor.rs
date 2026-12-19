use crate::tools::filesystem::{WorkspaceGuard, SKIP_DIRS};
use crate::tools::shell::truncate_output;
use crate::traits::CoreError;
use orqis_platform::ChildGuard;
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command as StdCommand, Stdio};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use uuid::Uuid;

#[cfg(windows)]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const BLOCKED_MARKER: &str = "Application Control policy has blocked";
pub const BLOCKED_HINT: &str = "Windows Smart App Control blocked one of this package's compiled modules. Try an older, more widely used version of the package, or turn Smart App Control off.";

pub fn import_name(requirement: &str) -> String {
    let trimmed = requirement.trim();
    let cut = trimmed
        .find(|c: char| c.is_whitespace() || "<>=!~;[".contains(c))
        .unwrap_or(trimmed.len());
    let base = &trimmed[..cut];
    match base.to_ascii_lowercase().as_str() {
        "pillow" => "PIL".to_string(),
        "scikit-learn" => "sklearn".to_string(),
        "matplotlib" => "matplotlib.pyplot".to_string(),
        "pyyaml" => "yaml".to_string(),
        "onnxruntime-directml" => "onnxruntime".to_string(),
        "huggingface-hub" => "huggingface_hub".to_string(),
        other => other.replace('-', "_"),
    }
}

fn scan_mtimes(base: &Path, limit: usize) -> HashMap<PathBuf, SystemTime> {
    let mut seen = HashMap::new();
    let mut stack = vec![base.to_path_buf()];
    while let Some(dir) = stack.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if ft.is_dir() {
                if !SKIP_DIRS.contains(&name.as_str()) {
                    stack.push(path);
                }
            } else if ft.is_file() {
                if let Ok(meta) = fs::metadata(&path) {
                    if let Ok(mtime) = meta.modified() {
                        seen.insert(path, mtime);
                        if seen.len() >= limit {
                            return seen;
                        }
                    }
                }
            }
        }
    }
    seen
}

fn is_test_fakes() -> bool {
    if let Ok(val) = std::env::var("ORQIS_TEST_FAKES") {
        let lower = val.trim().to_ascii_lowercase();
        if matches!(lower.as_str(), "0" | "false" | "no" | "off") {
            return false;
        }
        if matches!(lower.as_str(), "1" | "true" | "yes" | "on") {
            return true;
        }
    }
    cfg!(feature = "test-fakes")
}

pub struct PythonSandbox {
    pub venv: PathBuf,
    pub runs_dir: PathBuf,
    pub cache_dir: PathBuf,
    child_guard: Arc<dyn ChildGuard>,
}

impl std::fmt::Debug for PythonSandbox {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PythonSandbox")
            .field("venv", &self.venv)
            .field("runs_dir", &self.runs_dir)
            .field("cache_dir", &self.cache_dir)
            .finish()
    }
}

impl PythonSandbox {
    pub fn new(venv: PathBuf, runs_dir: PathBuf, cache_dir: PathBuf) -> Self {
        Self {
            venv,
            runs_dir,
            cache_dir,
            child_guard: Arc::from(orqis_platform::create_child_guard(false)),
        }
    }

    pub fn python_path(&self) -> PathBuf {
        #[cfg(windows)]
        {
            self.venv.join("Scripts").join("python.exe")
        }
        #[cfg(not(windows))]
        {
            self.venv.join("bin").join("python")
        }
    }

    pub fn ready(&self) -> bool {
        self.python_path().is_file()
    }

    pub fn env(&self) -> BTreeMap<String, String> {
        const KEEP: &[&str] = &[
            "SYSTEMROOT",
            "SYSTEMDRIVE",
            "WINDIR",
            "TEMP",
            "TMP",
            "TMPDIR",
            "USERPROFILE",
            "HOMEDRIVE",
            "HOMEPATH",
            "LOCALAPPDATA",
            "APPDATA",
            "HOME",
            "USER",
            "NUMBER_OF_PROCESSORS",
            "PROCESSOR_ARCHITECTURE",
            "COMSPEC",
            "PATHEXT",
            "LANG",
            "LC_ALL",
            "LC_CTYPE",
            "SSL_CERT_FILE",
            "SSL_CERT_DIR",
        ];

        let mut env = BTreeMap::new();
        for (k, v) in std::env::vars() {
            if KEEP.iter().any(|&allowed| k.eq_ignore_ascii_case(allowed)) {
                env.insert(k, v);
            }
        }

        let scripts_dir = self
            .python_path()
            .parent()
            .map(|p| p.to_string_lossy().into_owned())
            .unwrap_or_default();

        #[cfg(windows)]
        let path_val = {
            let sys_root =
                std::env::var("SYSTEMROOT").unwrap_or_else(|_| r"C:\Windows".to_string());
            let system32 = Path::new(&sys_root).join("System32");
            format!("{scripts_dir};{}", system32.display())
        };
        #[cfg(not(windows))]
        let path_val = format!("{scripts_dir}:/usr/local/bin:/usr/bin:/bin");

        env.insert("PATH".to_string(), path_val);
        env.insert("PYTHONIOENCODING".to_string(), "utf-8".to_string());
        env.insert("PYTHONUTF8".to_string(), "1".to_string());
        env.insert("MPLBACKEND".to_string(), "Agg".to_string());
        env.insert(
            "MPLCONFIGDIR".to_string(),
            self.cache_dir
                .join("matplotlib")
                .to_string_lossy()
                .into_owned(),
        );
        env.insert("PYTHONDONTWRITEBYTECODE".to_string(), "1".to_string());
        env
    }

    fn has_uv() -> bool {
        let mut cmd = StdCommand::new("uv");
        cmd.arg("--version")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        cmd.status().map(|s| s.success()).unwrap_or(false)
    }

    fn create_venv(&self, use_uv: bool) -> Result<bool, CoreError> {
        if let Some(parent) = self.venv.parent() {
            fs::create_dir_all(parent)?;
        }

        if use_uv {
            let mut cmd = StdCommand::new("uv");
            cmd.arg("venv")
                .arg(&self.venv)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            if let Ok(out) = cmd.output() {
                if out.status.success() && self.ready() {
                    return Ok(true);
                }
            }
        }

        #[cfg(windows)]
        let candidates: &[(&str, &[&str])] = &[
            ("py", &["-3", "-m", "venv"]),
            ("python", &["-m", "venv"]),
            ("python3", &["-m", "venv"]),
        ];
        #[cfg(not(windows))]
        let candidates: &[(&str, &[&str])] =
            &[("python3", &["-m", "venv"]), ("python", &["-m", "venv"])];

        let mut last_err = String::new();
        for (exe, prefix) in candidates {
            let mut cmd = StdCommand::new(exe);
            cmd.args(*prefix)
                .arg(&self.venv)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            match cmd.output() {
                Ok(out) if out.status.success() && self.ready() => return Ok(false),
                Ok(out) => {
                    let msg = String::from_utf8_lossy(&out.stderr).trim().to_string();
                    if !msg.is_empty() {
                        last_err = msg;
                    }
                }
                Err(e) => last_err = e.to_string(),
            }
        }

        Err(CoreError::Tool(if last_err.is_empty() {
            "Could not create Python virtual environment (install uv or Python 3)".to_string()
        } else {
            format!("Could not create Python virtual environment: {last_err}")
        }))
    }

    fn run_streaming_install(
        &self,
        program: &str,
        args: &[String],
        log_cb: &(dyn Fn(&str) + Send + Sync),
    ) -> Result<(), CoreError> {
        let mut cmd = StdCommand::new(program);
        cmd.args(args)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        #[cfg(windows)]
        {
            use std::os::windows::process::CommandExt;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd
            .spawn()
            .map_err(|e| CoreError::Tool(format!("Failed to launch {program}: {e}")))?;
        let _ = self.child_guard.assign(child.id());

        let stdout = child.stdout.take();
        let stderr = child.stderr.take();

        let err_handle = stderr.map(|s| {
            std::thread::spawn(move || {
                let mut lines = Vec::new();
                let reader = BufReader::new(s);
                for line in reader.lines().map_while(Result::ok) {
                    let trimmed = line.trim_end();
                    if !trimmed.trim().is_empty() {
                        lines.push(trimmed.chars().take(200).collect::<String>());
                    }
                }
                lines
            })
        });

        if let Some(out) = stdout {
            let reader = BufReader::new(out);
            for line in reader.lines().map_while(Result::ok) {
                let trimmed = line.trim_end();
                if !trimmed.trim().is_empty() {
                    let capped: String = trimmed.chars().take(200).collect();
                    log_cb(&capped);
                }
            }
        }

        if let Some(handle) = err_handle {
            if let Ok(err_lines) = handle.join() {
                for line in err_lines {
                    log_cb(&line);
                }
            }
        }

        let status = child.wait()?;
        if !status.success() {
            return Err(CoreError::Tool(
                "pip install failed; see the setup log".to_string(),
            ));
        }
        Ok(())
    }

    pub fn setup(
        &self,
        packages: &[String],
        log_cb: &(dyn Fn(&str) + Send + Sync),
    ) -> Result<(), CoreError> {
        if is_test_fakes() {
            log_cb("Fake sandbox ready");
            return Ok(());
        }

        let use_uv = Self::has_uv();
        let mut created_with_uv = use_uv;
        if !self.ready() {
            log_cb(&format!("Creating {} …", self.venv.display()));
            created_with_uv = self.create_venv(use_uv)?;
        }

        if !packages.is_empty() {
            log_cb(&format!("Installing {} …", packages.join(", ")));
            let py_exe = self.python_path().to_string_lossy().into_owned();
            if use_uv && created_with_uv {
                let mut args = vec![
                    "pip".to_string(),
                    "install".to_string(),
                    "--python".to_string(),
                    py_exe.clone(),
                ];
                args.extend(packages.iter().cloned());
                if self.run_streaming_install("uv", &args, log_cb).is_err() {
                    let mut pip_args = vec![
                        "-m".to_string(),
                        "pip".to_string(),
                        "install".to_string(),
                        "--disable-pip-version-check".to_string(),
                        "--progress-bar".to_string(),
                        "off".to_string(),
                    ];
                    pip_args.extend(packages.iter().cloned());
                    self.run_streaming_install(&py_exe, &pip_args, log_cb)?;
                }
            } else {
                let mut pip_args = vec![
                    "-m".to_string(),
                    "pip".to_string(),
                    "install".to_string(),
                    "--disable-pip-version-check".to_string(),
                    "--progress-bar".to_string(),
                    "off".to_string(),
                ];
                pip_args.extend(packages.iter().cloned());
                self.run_streaming_install(&py_exe, &pip_args, log_cb)?;
            }
        }

        fs::create_dir_all(self.cache_dir.join("matplotlib"))?;
        let env = self.env();
        let mut failed = Vec::new();

        for pkg in packages {
            let module = import_name(pkg);
            let mut cmd = StdCommand::new(self.python_path());
            cmd.args(["-I", "-c", &format!("import {module}")])
                .env_clear()
                .envs(&env)
                .stdin(Stdio::null())
                .stdout(Stdio::piped())
                .stderr(Stdio::piped());
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(CREATE_NO_WINDOW);
            }
            let out = cmd.output()?;
            if !out.status.success() {
                let stderr = String::from_utf8_lossy(&out.stderr);
                let reason = if stderr.contains(BLOCKED_MARKER) {
                    BLOCKED_HINT.to_string()
                } else {
                    stderr
                        .lines()
                        .rev()
                        .find(|l| !l.trim().is_empty())
                        .unwrap_or("import failed")
                        .trim()
                        .chars()
                        .take(200)
                        .collect()
                };
                log_cb(&format!("✗ {module} doesn't import: {reason}"));
                failed.push(format!("{module}: {reason}"));
            } else {
                log_cb(&format!("✓ {module}"));
            }
        }

        if !failed.is_empty() {
            return Err(CoreError::Tool(format!(
                "Some packages don't load: {}",
                failed.join("; ")
            )));
        }

        log_cb("Python sandbox ready");
        Ok(())
    }

    pub async fn run(
        &self,
        guard: &WorkspaceGuard,
        code: &str,
        timeout_s: f64,
        max_output: usize,
        cwd: Option<&str>,
    ) -> Result<Value, CoreError> {
        if !self.ready() {
            return Err(CoreError::Tool(
                "The Python sandbox isn't set up yet. Open Tools and click 'Set up Python sandbox'."
                    .to_string(),
            ));
        }

        let workdir = if let Some(c) = cwd {
            guard.resolve(c, true)?
        } else {
            guard.default_root().path.clone()
        };

        if !workdir.is_dir() {
            return Err(CoreError::Tool(format!(
                "'{}' is not a folder",
                cwd.unwrap_or(".")
            )));
        }

        let run_id = Uuid::new_v4().simple().to_string()[..10].to_string();
        let script = self.runs_dir.join(&run_id).join("script.py");
        if let Some(parent) = script.parent() {
            fs::create_dir_all(parent)?;
        }
        fs::create_dir_all(self.cache_dir.join("matplotlib"))?;
        fs::write(&script, code.as_bytes())?;

        let scan_dir = workdir.clone();
        let before = tokio::task::spawn_blocking(move || scan_mtimes(&scan_dir, 5000))
            .await
            .unwrap_or_default();

        let started = Instant::now();
        let mut cmd = Command::new(self.python_path());
        cmd.arg("-I")
            .arg(&script)
            .current_dir(&workdir)
            .env_clear()
            .envs(self.env())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());

        #[cfg(windows)]
        {
            cmd.creation_flags(CREATE_NO_WINDOW);
        }

        let mut child = cmd.spawn()?;
        if let Some(pid) = child.id() {
            let _ = self.child_guard.assign(pid);
        }

        let mut stdout = child.stdout.take();
        let mut stderr = child.stderr.take();

        let out_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(ref mut s) = stdout {
                let _ = s.read_to_end(&mut buf).await;
            }
            buf
        });
        let err_task = tokio::spawn(async move {
            let mut buf = Vec::new();
            if let Some(ref mut s) = stderr {
                let _ = s.read_to_end(&mut buf).await;
            }
            buf
        });

        let wait_dur = Duration::from_secs_f64(if timeout_s.is_finite() && timeout_s > 0.0 {
            timeout_s
        } else {
            0.001
        });

        let (exit_code, timed_out) = match tokio::time::timeout(wait_dur, child.wait()).await {
            Ok(res) => (res?.code(), false),
            Err(_) => {
                let _ = child.kill().await;
                let status = child.wait().await.ok().and_then(|s| s.code());
                (status, true)
            }
        };

        let out_bytes = out_task.await.unwrap_or_default();
        let err_bytes = err_task.await.unwrap_or_default();

        let scan_dir_after = workdir.clone();
        let after = tokio::task::spawn_blocking(move || scan_mtimes(&scan_dir_after, 5000))
            .await
            .unwrap_or_default();

        let mut changed: Vec<PathBuf> = after
            .into_iter()
            .filter_map(|(p, mtime)| {
                if before.get(&p) != Some(&mtime) {
                    Some(p)
                } else {
                    None
                }
            })
            .collect();
        changed.sort();
        changed.truncate(50);

        let files_changed: Vec<String> = changed.iter().map(|p| guard.display(p)).collect();
        let files_changed_abs: Vec<String> = changed
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();

        let out_str = String::from_utf8_lossy(&out_bytes);
        let err_str = String::from_utf8_lossy(&err_bytes);
        let duration_s = (started.elapsed().as_secs_f64() * 100.0).round() / 100.0;

        let mut result = json!({
            "exit_code": exit_code,
            "timed_out": timed_out,
            "duration_s": duration_s,
            "stdout": truncate_output(&out_str, max_output),
            "stderr": truncate_output(&err_str, max_output),
            "cwd": guard.display(&workdir),
            "files_changed": files_changed,
            "files_changed_abs": files_changed_abs,
        });

        if err_str.contains(BLOCKED_MARKER) {
            if let Some(obj) = result.as_object_mut() {
                obj.insert("note".to_string(), Value::String(BLOCKED_HINT.to_string()));
            }
        }

        Ok(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn import_name_maps_known_packages() {
        assert_eq!(import_name("numpy"), "numpy");
        assert_eq!(import_name("pandas==2.3.3"), "pandas");
        assert_eq!(import_name("pillow>=10.0"), "PIL");
        assert_eq!(import_name("matplotlib"), "matplotlib.pyplot");
        assert_eq!(import_name("scikit-learn[all]"), "sklearn");
        assert_eq!(import_name("my-custom-pkg"), "my_custom_pkg");
    }
}
