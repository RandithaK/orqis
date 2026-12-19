use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use async_trait::async_trait;
use orqis_core::assistant::{
    assistant_tool_specs, clean_transcript, encode_pcm16_wav, is_valid_extension_origin,
    needs_approval, sha256_hex, spoken_text, strip_wake_phrase, validate_args, wake_aliases,
    AssistantDeps, AssistantService, BrowserBridge, ASR_FILES, ASR_FOLDER, ASR_MODEL, TTS_RULES,
};
use orqis_core::chat::ChatService;
use orqis_core::events::EventBus;
use orqis_core::history::{ConversationStore, NewMessageFields};
use orqis_core::images::{slugify, unique_path, ImageRequest, ImageService};
use orqis_core::inference::fake::{FakeProvider, ScriptedReply};
use orqis_core::models::ModelRegistry;
use orqis_core::resources::{FakeGpu, ModelManager, ProfileStore};
use orqis_core::tools::filesystem::{
    delete_file, edit_file, list_directory, read_file, search_files, write_file, Root,
    WorkspaceGuard,
};
use orqis_core::tools::python_executor::{import_name, PythonSandbox};
use orqis_core::tools::runner::{describe_call, ToolRunner};
use orqis_core::tools::shell::{
    parse as shell_parse, run_command, truncate_output, FORBIDDEN_CHARS,
};
use orqis_core::tools::tables::inspect_table;
use orqis_core::tools::web::{html_to_text, web_fetch, web_search};
use orqis_core::traits::{CoreError, SpeechPipeline, ToolExecutor};
use orqis_platform::{
    ControlInfo, DesktopAction, DesktopBackend, DesktopInspectResult, InstalledApp, PlatformError,
    ValidatedControl, WindowSummary,
};
use orqis_protocol::{
    AssistantSettings, AssistantStartBody, AudioClientHello, BrowserClientHello, FolderMode,
    HardwareConfig, ImageConfig, ImageModelSpec, ModelSpec, ModelsConfig, Permission,
    RuntimeConfig, ToolGroupPatch, ToolsConfig,
};
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "orqis_core_ta_{prefix}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn repo_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

struct EnvGuard {
    key: &'static str,
    prev: Option<std::ffi::OsString>,
}

impl EnvGuard {
    fn set(key: &'static str, val: &str) -> Self {
        let prev = std::env::var_os(key);
        std::env::set_var(key, val);
        Self { key, prev }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        match &self.prev {
            Some(v) => std::env::set_var(self.key, v),
            None => std::env::remove_var(self.key),
        }
    }
}

// Minimal local SpeechPipeline + DesktopBackend implementations so assistant tests run cleanly
// both with and without `--features test-fakes`.
struct TestSpeechPipeline {
    fail_configure: bool,
}

#[async_trait]
impl SpeechPipeline for TestSpeechPipeline {
    async fn configure(&self, _settings: &AssistantSettings) -> Result<(), CoreError> {
        if self.fail_configure {
            return Err(CoreError::Other("speech configure error".into()));
        }
        Ok(())
    }

    async fn speak(&self, text: &str, _voice: u32, _speed: f64) -> Result<String, CoreError> {
        let wav = encode_pcm16_wav(&[0.0f32; 160], 16000);
        assert!(!text.is_empty());
        use base64::Engine as _;
        Ok(base64::engine::general_purpose::STANDARD.encode(wav))
    }

    async fn feed_audio(&self, _pcm16: &[u8]) -> Result<(), CoreError> {
        Ok(())
    }

    async fn listen(&self, _seconds: u32) -> Result<(), CoreError> {
        Ok(())
    }

    async fn reset(&self) -> Result<(), CoreError> {
        Ok(())
    }

    async fn stop(&self) -> Result<(), CoreError> {
        Ok(())
    }

    fn check_assets(&self, assets_dir: &Path) -> Result<(), CoreError> {
        let asr_dir = assets_dir.join(ASR_FOLDER);
        for f in ASR_FILES {
            if !asr_dir.join(f).exists() {
                return Err(CoreError::Other(format!("Missing {f}")));
            }
        }
        Ok(())
    }
}

struct TestDesktopBackend;

impl DesktopBackend for TestDesktopBackend {
    fn set_protected_pids(&self, _pids: Vec<u32>) {}

    fn list_apps(&self) -> Result<Vec<InstalledApp>, PlatformError> {
        Ok(vec![InstalledApp {
            app: "Calculator".into(),
            path: "/usr/bin/calc".into(),
        }])
    }

    fn launch_app(&self, _app: &str) -> Result<u32, PlatformError> {
        Ok(4242)
    }

    fn list_windows(&self) -> Result<Vec<WindowSummary>, PlatformError> {
        Ok(vec![WindowSummary {
            window_id: "w1".into(),
            title: "Notepad".into(),
            pid: 4242,
        }])
    }

    fn focus_window(&self, window_id: &str) -> Result<String, PlatformError> {
        Ok(window_id.to_string())
    }

    fn inspect_window(&self, _window_id: &str) -> Result<DesktopInspectResult, PlatformError> {
        Ok(DesktopInspectResult {
            snapshot_id: "snap1".into(),
            title: "Notepad".into(),
            controls: vec![ControlInfo {
                element_id: "c1".into(),
                name: "Save".into(),
                role: "button".into(),
                bounds: [0, 0, 100, 30],
                enabled: true,
            }],
            width: 800,
            height: 600,
            image_png_base64: String::new(),
        })
    }

    fn validate_control(
        &self,
        _window_id: &str,
        _snapshot_id: &str,
        _element_id: &str,
    ) -> Result<ValidatedControl, PlatformError> {
        Ok(ValidatedControl {
            name: "Save".into(),
            role: "button".into(),
            password: false,
        })
    }

    fn perform_action(
        &self,
        _window_id: &str,
        _action: DesktopAction,
    ) -> Result<String, PlatformError> {
        Ok("ok".into())
    }

    fn clear_snapshots(&self) {}
}

// ===============================================================================================
// 1. Filesystem Guard, File Tools, Tables & Snapshots (`test_tools_fs.py`)
// ===============================================================================================

#[test]
fn filesystem_guard_tools_tables_and_snapshot_restore() {
    let tmp = TempDir::new("tools_fs");
    let ro_dir = tmp.path().join("readonly");
    let rw_dir = tmp.path().join("workspace");
    let outside = tmp.path().join("outside");
    let snaps = tmp.path().join("snapshots");
    fs::create_dir_all(&ro_dir).unwrap();
    fs::create_dir_all(&rw_dir).unwrap();
    fs::create_dir_all(&outside).unwrap();

    fs::write(
        ro_dir.join("ref.txt"),
        "reference line 1\nreference line 2\n",
    )
    .unwrap();
    fs::write(outside.join("secret.txt"), "do not read").unwrap();

    let guard = WorkspaceGuard::new(
        vec![
            Root::new(rw_dir.clone(), FolderMode::Readwrite, "workspace", false),
            Root::new(ro_dir.clone(), FolderMode::Read, "readonly", true),
        ],
        snaps.clone(),
        true,
    );

    // Path traversal & outside access rejected
    assert!(guard.resolve("../outside/secret.txt", false).is_err());
    assert!(guard
        .resolve(&outside.join("secret.txt").to_string_lossy(), false)
        .is_err());

    #[cfg(unix)]
    {
        let link_path = rw_dir.join("escape_link");
        std::os::unix::fs::symlink(outside.join("secret.txt"), &link_path).unwrap();
        assert!(read_file(&guard, "escape_link", 1, 50, 100_000).is_err());
    }

    // Write/edit/delete denied on readonly root
    let ro_target = ro_dir.join("attempt.txt").to_string_lossy().into_owned();
    assert!(write_file(&guard, &ro_target, "bad").is_err());

    // Read from readonly root succeeds
    let ro_file = ro_dir.join("ref.txt").to_string_lossy().into_owned();
    let read_ro = read_file(&guard, &ro_file, 1, 10, 100_000).unwrap();
    assert!(read_ro["content"]
        .as_str()
        .unwrap()
        .contains("reference line 1"));

    // Write -> snapshot -> edit -> snapshot -> delete -> restore
    let w_out = write_file(&guard, "sub/doc.txt", "alpha\nbeta\ngamma\n").unwrap();
    assert_eq!(w_out["created"], true);

    let e_out = edit_file(&guard, "sub/doc.txt", "beta", "BETA").unwrap();
    assert!(e_out["snapshot"].as_str().is_some());
    assert_eq!(
        fs::read_to_string(rw_dir.join("sub/doc.txt")).unwrap(),
        "alpha\nBETA\ngamma\n"
    );

    let snap_id = e_out["snapshot"].as_str().unwrap().to_string();
    guard.restore_snapshot(&snap_id).unwrap();
    assert_eq!(
        fs::read_to_string(rw_dir.join("sub/doc.txt")).unwrap(),
        "alpha\nbeta\ngamma\n"
    );

    let d_out = delete_file(&guard, "sub/doc.txt").unwrap();
    assert!(!rw_dir.join("sub/doc.txt").exists());
    let del_snap = d_out["snapshot"].as_str().unwrap().to_string();
    guard.restore_snapshot(&del_snap).unwrap();
    assert_eq!(
        fs::read_to_string(rw_dir.join("sub/doc.txt")).unwrap(),
        "alpha\nbeta\ngamma\n"
    );

    // list_directory & search_files
    let listed = list_directory(&guard, ".", true, 50).unwrap();
    assert!(listed["entries"]
        .as_array()
        .unwrap()
        .iter()
        .any(|e| { e["path"].as_str().is_some_and(|p| p.ends_with("doc.txt")) }));
    let searched = search_files(&guard, "*.txt", ".", Some("gamma"), 20).unwrap();
    assert!(!searched["matches"].as_array().unwrap().is_empty());

    // inspect_table on CSV
    fs::write(rw_dir.join("data.csv"), "name,score\nAlice,95\nBob,88\n").unwrap();
    let tbl = inspect_table(&guard, "data.csv", 5).unwrap();
    assert_eq!(tbl["rows"], 2);
    assert_eq!(tbl["columns"][0]["name"], "name");
    assert_eq!(tbl["columns"][1]["name"], "score");
    assert_eq!(tbl["columns"][1]["mean"], 91.5);
}

// ===============================================================================================
// 2. Shell, PythonSandbox, Web Tools & ToolRunner (`test_tool_runner.py`)
// ===============================================================================================

#[tokio::test]
async fn shell_python_web_and_tool_runner_approvals_and_permissions() {
    let tmp = TempDir::new("tool_runner");
    let ws = tmp.path().join("ws");
    fs::create_dir_all(&ws).unwrap();
    fs::write(ws.join("hello.txt"), "hi there\n").unwrap();

    // 1. Shell parsing, forbidden chars, allowlist & truncation
    for bad_ch in FORBIDDEN_CHARS {
        let cmd = format!("echo ok {bad_ch} whoami");
        assert!(
            shell_parse(&cmd, &["echo".into()]).is_err(),
            "expected forbidden char {bad_ch:?} rejected"
        );
    }
    assert!(shell_parse("rm -rf /", &["echo".into(), "git".into()]).is_err());
    let parsed = shell_parse("echo \"hello world\"", &["echo".into()]).unwrap();
    assert_eq!(parsed, vec!["echo", "hello world"]);

    let guard = WorkspaceGuard::new(
        vec![Root::new(ws.clone(), FolderMode::Readwrite, "ws", true)],
        tmp.path().join("snaps"),
        false,
    );
    let sandbox = PythonSandbox::new(
        tmp.path().join("sandbox-venv"),
        tmp.path().join("py-runs"),
        tmp.path().join("py-cache"),
    );
    let cmd_out = run_command(
        &guard,
        &sandbox,
        "echo hello-orqis",
        &["echo".into()],
        10.0,
        4000,
        None,
    )
    .await
    .unwrap();
    assert_eq!(cmd_out["exit_code"], 0);
    assert!(cmd_out["output"].as_str().unwrap().contains("hello-orqis"));

    let trunc = truncate_output(&"a".repeat(200), 50);
    assert!(trunc.len() < 200);

    // 2. PythonSandbox import mapping & ORQIS_TEST_FAKES=0 missing-venv error
    assert_eq!(import_name("Pillow"), "PIL");
    assert_eq!(import_name("numpy"), "numpy");

    {
        let _lock = ENV_LOCK.lock().await;
        let _g = EnvGuard::set("ORQIS_TEST_FAKES", "0");
        assert!(!sandbox.ready());
        let py_err = sandbox.run(&guard, "print(1)", 5.0, 1000, None).await;
        assert!(py_err.is_err());
    }

    // 3. Web HTML stripping & real HTTP web_search / web_fetch under ORQIS_TEST_FAKES=0
    let (title, body_text) = html_to_text("<html><style>x{}</style><script>bad()</script><body><h1>Title</h1><p>Hello world</p></body></html>");
    assert!(title.is_none());
    assert!(body_text.contains("Title"));
    assert!(body_text.contains("Hello world"));
    assert!(!body_text.contains("bad()"));

    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        for _ in 0..2 {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let mut buf = [0u8; 2048];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let body = if req.contains("GET /page") {
                "<html><title>LocalPage</title><body><p>Orqis fetch works</p></body></html>"
            } else {
                r#"<html><body><div class="result"><a class="result__a" href="https://example.org/doc">Example Doc</a><a class="result__snippet">Snippet body</a></div></body></html>"#
            };
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = sock.write_all(resp.as_bytes()).await;
        }
    });

    {
        let _lock = ENV_LOCK.lock().await;
        let _g = EnvGuard::set("ORQIS_TEST_FAKES", "0");
        let search_url = format!("http://{addr}/search");
        let sr = web_search("rust", 5, 4000, Some(&search_url))
            .await
            .unwrap();
        assert_eq!(sr["results"][0]["title"], "Example Doc");
        assert_eq!(sr["results"][0]["url"], "https://example.org/doc");

        let fetch_url = format!("http://{addr}/page");
        let fr = web_fetch(&fetch_url, 4000).await.unwrap();
        assert!(fr["content"]
            .as_str()
            .unwrap()
            .contains("Orqis fetch works"));
    }

    // 4. ToolRunner groups, roots, approval queue (delete_file always_ask), remember, failure_reason
    let bus = EventBus::new(64);
    let runner = Arc::new(
        ToolRunner::new(
            tmp.path().join("tools.json"),
            tmp.path().to_path_buf(),
            Some(bus.clone()),
        )
        .with_config(ToolsConfig::default()),
    );
    runner
        .add_root(&ws.to_string_lossy(), FolderMode::Readwrite)
        .unwrap();
    assert!(runner
        .schemas(None)
        .iter()
        .any(|s| s["function"]["name"] == "read_file"));
    assert_eq!(
        describe_call("read_file", &json!({"path": "a.txt"})).0,
        "Read file: a.txt"
    );

    // Non-user read_file works cleanly (fs.read defaults to allow)
    let r = runner
        .execute("read_file", json!({"path": "hello.txt"}), None, false)
        .await
        .unwrap();
    assert_eq!(r.status, "ok");

    // delete_file is always_ask -> even if updated to allow, effective permission remains ask!
    runner
        .update_group(
            "fs.delete",
            ToolGroupPatch {
                permission: Some(Permission::Allow),
                enabled: Some(true),
            },
        )
        .unwrap();
    assert_eq!(runner.effective_permission("fs.delete"), Permission::Ask);

    // Execute delete_file concurrently with approval resolution (approve = false -> denied)
    fs::write(ws.join("keep.txt"), "keep").unwrap();
    let runner_bg = Arc::clone(&runner);
    let del_task = tokio::spawn(async move {
        runner_bg
            .execute("delete_file", json!({"path": "keep.txt"}), None, false)
            .await
            .unwrap()
    });
    let deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    let req_id = loop {
        let list = runner.approvals();
        if let Some(first) = list.first() {
            break first.id.clone();
        }
        assert!(tokio::time::Instant::now() < deadline);
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    runner.resolve_approval(&req_id, false, false).unwrap();
    let del_out = del_task.await.unwrap();
    assert_eq!(del_out.status, "denied");
    assert!(ws.join("keep.txt").exists());

    // Now write_file (fs.write = ask by default) with approve=true, remember=true -> sets group to allow
    let runner_bg2 = Arc::clone(&runner);
    let write_task = tokio::spawn(async move {
        runner_bg2
            .execute(
                "write_file",
                json!({"path": "approved.txt", "content": "yes"}),
                None,
                false,
            )
            .await
            .unwrap()
    });
    let req_id2 = loop {
        let list = runner.approvals();
        if let Some(first) = list.first() {
            break first.id.clone();
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    };
    runner.resolve_approval(&req_id2, true, true).unwrap();
    let w_out = write_task.await.unwrap();
    assert_eq!(w_out.status, "ok");
    assert_eq!(runner.effective_permission("fs.write"), Permission::Allow);
    assert!(ToolRunner::failure_reason("run_command", &json!({"timed_out": true})).is_some());
    assert!(ToolRunner::failure_reason("run_python", &json!({"exit_code": 1})).is_some());
    assert!(ToolRunner::failure_reason("read_file", &json!({"exit_code": 1})).is_none());
}

// ===============================================================================================
// 3. Images Service (`test_images.py`)
// ===============================================================================================

#[tokio::test]
async fn image_service_gallery_downloads_and_worker_ipc_lifecycle() {
    let tmp = TempDir::new("images");
    assert_eq!(slugify("A Red Fox! 42", 40), "a-red-fox-42");
    fs::write(tmp.path().join("fox.png"), b"png1").unwrap();
    let uniq = unique_path(&tmp.path().join("fox.png")).unwrap();
    assert!(uniq
        .file_name()
        .unwrap()
        .to_string_lossy()
        .contains("fox-2"));

    let cfg = ImageConfig {
        output_folder: "images".into(),
        models: vec![ImageModelSpec {
            id: "sd-test".into(),
            name: "SD Test".into(),
            publisher: "Test".into(),
            description: "Test model".into(),
            repo: "test/sd-test".into(),
            revision: "main".into(),
            include: vec!["model.txt".into()],
            size_gb: 0.1,
            vram_gb: 2.0,
            width: 512,
            height: 512,
            steps: 2,
            max_steps: 10,
            guidance: 1.0,
            architecture: "sd".into(),
            sampler: "euler".into(),
            timestep_spacing: None,
            cpu_text_encoders: false,
            fp16: false,
            tags: vec![],
            content_note: String::new(),
            license: "Apache-2.0".into(),
            license_url: String::new(),
        }],
        ..ImageConfig::default()
    };
    let bus = EventBus::new(64);
    let history =
        Arc::new(ConversationStore::open(tmp.path().join("data").join("orqis.db")).unwrap());
    let svc = Arc::new(ImageService::new(
        tmp.path().join("data"),
        tmp.path().join("models"),
        bus.clone(),
        cfg,
    ));
    assert!(!svc.installed("sd-test"));
    assert!(svc.resident().is_none());

    // Local mock HuggingFace download server
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((mut sock, _)) = listener.accept().await {
            let mut buf = [0u8; 2048];
            let n = sock.read(&mut buf).await.unwrap_or(0);
            let req = String::from_utf8_lossy(&buf[..n]);
            let resp = if req.contains("api/models") {
                let json_body = r#"[{"type":"file","path":"model.txt","size":11}]"#;
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                    json_body.len(),
                    json_body
                )
            } else {
                let body = b"model-bytes";
                format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                )
            };
            let _ = sock.write_all(resp.as_bytes()).await;
            if !req.contains("api/models") {
                let _ = sock.write_all(b"model-bytes").await;
            }
        }
    });

    {
        let _lock = ENV_LOCK.lock().await;
        let _g = EnvGuard::set("ORQIS_TEST_FAKES", "0");
        svc.set_hf_base_url(format!("http://{addr}"));
        svc.start_download("sd-test").unwrap();
        let dl_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
        while !svc.installed("sd-test") && tokio::time::Instant::now() < dl_deadline {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    }
    assert!(svc.installed("sd-test"));

    // Setup portable cross-platform mock worker simulating JSON-lines IPC
    #[cfg(unix)]
    {
        let mock_worker = tmp.path().join("mock_worker.sh");
        fs::write(
            &mock_worker,
            r#"#!/bin/sh
echo "{\"event\":\"ready\",\"id\":null,\"pid\":$$}"
while IFS= read -r line; do
  id=$(printf '%s' "$line" | sed -n 's/.*"id":"\([^"]*\)".*/\1/p')
  case "$line" in
    *'"cmd":"ping"'*) echo "{\"event\":\"pong\",\"id\":\"$id\",\"loaded\":null}" ;;
    *'"cmd":"release"'*) echo "{\"event\":\"released\",\"id\":\"$id\"}" ;;
    *'"cmd":"quit"'*) echo "{\"event\":\"bye\",\"id\":\"$id\"}"; exit 0 ;;
    *'"cmd":"generate"'*)
      out=$(printf '%s' "$line" | sed -n 's/.*"out":"\([^"]*\)".*/\1/p')
      mkdir -p "$(dirname "$out")"
      printf '\211PNG\r\n\032\nFAKEPNG' > "$out"
      echo "{\"event\":\"loading\",\"id\":\"$id\"}"
      echo "{\"event\":\"progress\",\"id\":\"$id\",\"step\":1,\"steps\":2}"
      echo "{\"event\":\"done\",\"id\":\"$id\",\"path\":\"$out\",\"load_s\":0.01,\"generate_s\":0.05,\"device\":\"cpu\"}"
      ;;
  esac
done
"#,
        )
        .unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&mock_worker, fs::Permissions::from_mode(0o755)).unwrap();
        svc.set_worker_command(vec!["/bin/sh".into(), mock_worker.to_string_lossy().into()]);
    }
    #[cfg(windows)]
    {
        let mock_worker = tmp.path().join("mock_worker.ps1");
        fs::write(
            &mock_worker,
            r#"[Console]::InputEncoding = [System.Text.Encoding]::UTF8
[Console]::OutputEncoding = [System.Text.Encoding]::UTF8
function Send-Ev($obj) {
    [Console]::Out.WriteLine(($obj | ConvertTo-Json -Compress))
    [Console]::Out.Flush()
}
Send-Ev @{ event = "ready"; id = $null; pid = $PID }
while ($null -ne ($line = [Console]::In.ReadLine())) {
    if ([string]::IsNullOrWhiteSpace($line)) { continue }
    $req = $line | ConvertFrom-Json
    $id = $req.id
    switch ($req.cmd) {
        "ping" { Send-Ev @{ event = "pong"; id = $id; loaded = $null } }
        "release" { Send-Ev @{ event = "released"; id = $id } }
        "quit" { Send-Ev @{ event = "bye"; id = $id }; exit 0 }
        "generate" {
            $out = [string]$req.out
            $dir = Split-Path -Parent $out
            if ($dir) { New-Item -ItemType Directory -Force -Path $dir | Out-Null }
            [System.IO.File]::WriteAllBytes($out, [byte[]](0x89,0x50,0x4E,0x47,0x0D,0x0A,0x1A,0x0A,0x46,0x41,0x4B,0x45,0x50,0x4E,0x47))
            Send-Ev @{ event = "loading"; id = $id }
            Send-Ev @{ event = "progress"; id = $id; step = 1; steps = 2 }
            Send-Ev @{ event = "done"; id = $id; path = $out; load_s = 0.01; generate_s = 0.05; device = "cpu" }
        }
    }
}
"#,
        )
        .unwrap();
        svc.set_worker_command(vec![
            "powershell.exe".into(),
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-ExecutionPolicy".into(),
            "Bypass".into(),
            "-File".into(),
            mock_worker.to_string_lossy().into(),
        ]);
    }
    assert!(svc.ready());

    let out_dir = tmp.path().join("out");
    fs::create_dir_all(&out_dir).unwrap();
    let proj = history.create_project("Proj 1", None, "", "").unwrap();
    let other_proj = history.create_project("Other Proj", None, "", "").unwrap();
    let out_file = out_dir.join("panda.png");
    let gen_res = svc
        .generate(
            ImageRequest {
                prompt: "red panda".into(),
                model: Some("sd-test".into()),
                negative_prompt: String::new(),
                width: Some(512),
                height: Some(512),
                steps: Some(2),
                guidance: Some(1.0),
                seed: Some(7),
            },
            vec![out_file.clone()],
            "page",
            Some(json!({"project_id": proj.id})),
        )
        .await
        .unwrap();
    assert_eq!(gen_res.len(), 1);
    assert!(out_file.exists());

    // Gallery & project gallery persisted to gallery.jsonl
    let all_gallery = svc.gallery(None, 20);
    assert_eq!(all_gallery.len(), 1);
    let proj_gallery = svc
        .gallery_for_project(&history, Some(&proj.id), 20)
        .unwrap();
    assert_eq!(proj_gallery.len(), 1);
    assert!(svc
        .gallery_for_project(&history, Some(&other_proj.id), 20)
        .unwrap()
        .is_empty());

    svc.release().await;
    svc.delete_model("sd-test").await.unwrap();
    assert!(!svc.installed("sd-test"));
    svc.shutdown().await;
}

// ===============================================================================================
// 4. AssistantService, Speech Helpers, BrowserBridge & AssistantTools (`test_assistant.py`)
// ===============================================================================================

#[tokio::test]
async fn assistant_speech_browser_pairing_memories_turns_and_audio_auth() {
    // 1. Speech text helpers & WAV encoder
    assert_eq!(clean_transcript("  hello world  "), "hello world");
    let spoken = spoken_text("Here is **bold** `code` and [link](https://example.com).");
    assert!(!spoken.contains("**"));
    assert!(!spoken.contains("https://"));

    assert!(!ASR_MODEL.is_empty());
    assert!(!ASR_FOLDER.is_empty());
    assert_eq!(ASR_FILES.len(), 3);
    assert!(!TTS_RULES.is_empty());

    let aliases = wake_aliases("Hey Orqis");
    assert!(!aliases.is_empty());
    let stripped = strip_wake_phrase("Hey Orqis, open notes", "Hey Orqis", false);
    assert_eq!(stripped.as_deref(), Some("open notes"));

    let wav = encode_pcm16_wav(&[0.0, 0.5, -0.5], 16000);
    assert_eq!(&wav[0..4], b"RIFF");
    assert_eq!(&wav[8..12], b"WAVE");
    assert_eq!(wav.len(), 44 + 6);

    // 2. BrowserBridge 6-digit pairing, origin validation & reconnect digest
    assert!(is_valid_extension_origin(Some(
        "chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"
    )));
    assert!(!is_valid_extension_origin(Some("https://evil.example")));

    let tmp = TempDir::new("assistant");
    let bridge = BrowserBridge::new(tmp.path().join("data"), Arc::new(|_, _| {}));
    let pair = bridge.pair();
    assert_eq!(pair.code.len(), 6);
    assert!(pair.code.chars().all(|c| c.is_ascii_digit()));

    let ext_origin = Some("chrome-extension://aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa");
    assert!(bridge
        .authenticate(
            ext_origin,
            BrowserClientHello {
                code: Some("000000".into()),
                token: None,
                name: Some("Chrome".into()),
            }
        )
        .is_err());

    // Wrong code invalidates/consumes the pairing attempt; generate a fresh code
    let pair2 = bridge.pair();
    let conn = bridge
        .authenticate(
            ext_origin,
            BrowserClientHello {
                code: Some(pair2.code.clone()),
                token: None,
                name: Some("Chrome".into()),
            },
        )
        .unwrap();
    let digest = sha256_hex(&conn.token);
    assert_eq!(digest.len(), 64);
    let conn2 = bridge
        .authenticate(
            ext_origin,
            BrowserClientHello {
                code: None,
                token: Some(conn.token.clone()),
                name: Some("Chrome".into()),
            },
        )
        .unwrap();
    assert_eq!(conn2.token, conn.token);
    bridge.revoke().await;

    // 3. AssistantTools specs, argument validation & approval gating
    let specs = assistant_tool_specs();
    assert!(!specs.is_empty());
    let browser_spec = specs.iter().find(|s| s.name == "browser_action").unwrap();
    assert!(validate_args(
        browser_spec,
        &json!({"tab_id": 1, "snapshot_id": "s1", "action": "click", "element_id": "e1"})
    )
    .is_ok());
    assert!(validate_args(
        browser_spec,
        &json!({"tab_id": 1, "snapshot_id": "s1", "action": "bad_action"})
    )
    .is_err());
    assert!(needs_approval(
        "browser_action",
        &json!({"action": "fill", "text": "my password is secret"}),
        None,
    )
    .unwrap());
    assert!(needs_approval("run_python", &json!({}), None).unwrap());

    // 4. AssistantService session, settings, memories, turns & audio socket auth
    let models_dir = tmp.path().join("models");
    let fixtures = repo_root().join("tests").join("fixtures").join("models");
    fs::create_dir_all(&models_dir).unwrap();
    fs::copy(fixtures.join("small.gguf"), models_dir.join("small.gguf")).unwrap();

    let bus = EventBus::new(128);
    let history =
        Arc::new(ConversationStore::open(tmp.path().join("data").join("orqis.db")).unwrap());
    let models_cfg = ModelsConfig {
        runtime: RuntimeConfig::default(),
        models: vec![ModelSpec {
            id: "assistant".into(),
            name: "Assistant".into(),
            file: "small.gguf".into(),
            ollama_tag: None,
            source: None,
            ctx: 8192,
            caps: vec!["assistant".into()],
        }],
    };
    let registry = ModelRegistry::new(
        models_cfg.clone(),
        models_dir.clone(),
        Some(bus.clone()),
        None,
    );
    let profiles = ProfileStore::new(tmp.path().join("data").join("profiles.json"));
    let fake = FakeProvider::new();
    fake.push_reply(ScriptedReply::text("Sure, opening notes for you."));
    let provider: Arc<dyn orqis_core::InferenceProvider> = Arc::new(fake);
    let tools = ToolRunner::new(
        tmp.path().join("data").join("tools.json"),
        tmp.path().join("data"),
        Some(bus.clone()),
    );

    // Build a minimal ChatService backed by a tiny ModelHost via Engine? No, use a minimal ModelManager + ChatService
    let mgr = ModelManager::new(
        provider.clone(),
        RuntimeConfig::default(),
        HardwareConfig::default(),
        profiles.clone(),
        Some(bus.clone()),
    );
    mgr.sync_from_registry(&registry);
    let _gpu = FakeGpu::new();

    struct LocalModelHost {
        reg: ModelRegistry,
        mgr: ModelManager,
        prof: ProfileStore,
        prov: Arc<dyn orqis_core::InferenceProvider>,
    }
    #[async_trait]
    impl orqis_core::agents::ModelHost for LocalModelHost {
        fn list_models(&self) -> Vec<orqis_core::ModelRecord> {
            self.reg.list()
        }
        fn get_model(&self, id: &str) -> Result<orqis_core::ModelRecord, CoreError> {
            self.reg.get(id)
        }
        fn profile(&self, id: &str) -> Option<orqis_protocol::ModelProfile> {
            self.prof.get(id)
        }
        fn vram_needed(&self, rec: &orqis_core::ModelRecord) -> (f64, String) {
            let (v, s) = self.mgr.vram_needed(rec);
            (v, s.to_string())
        }
        fn vram_committed(&self, ex: Option<&str>) -> f64 {
            self.mgr.vram_committed_excluding(ex)
        }
        fn vram_budget_gb(&self) -> f64 {
            self.mgr.effective_vram_budget_gb()
        }
        fn loaded_ids(&self) -> Vec<String> {
            self.mgr.loaded_ids()
        }
        fn is_loaded(&self, id: &str) -> bool {
            self.prov.is_loaded(id)
        }
        fn provider(&self) -> Arc<dyn orqis_core::InferenceProvider> {
            self.prov.clone()
        }
        async fn load(&self, id: &str) -> Result<f64, CoreError> {
            if let Ok(r) = self.reg.get(id) {
                self.mgr.upsert_record(r);
            }
            self.mgr.ensure_loaded(id).await
        }
        async fn unload(&self, id: &str) -> Result<(), CoreError> {
            self.mgr.unload(id).await
        }
    }

    let chat_host: Arc<dyn orqis_core::agents::ModelHost> = Arc::new(LocalModelHost {
        reg: registry.clone(),
        mgr,
        prof: profiles.clone(),
        prov: provider.clone(),
    });
    let chat = ChatService::new(chat_host, history.clone(), bus.clone(), None);

    let svc = AssistantService::new(tmp.path().join("data"));
    svc.bind_dependencies(AssistantDeps {
        bus: bus.clone(),
        history: history.clone(),
        registry,
        profiles,
        provider,
        tools,
        chat,
        models_dir,
        external_busy_check: None,
    });
    svc.set_speech_pipeline(Arc::new(TestSpeechPipeline {
        fail_configure: false,
    }));
    svc.set_desktop_backend(Arc::new(TestDesktopBackend));

    // Settings update & persistence
    let updated = svc
        .update_settings(json!({"wake_phrase": "Hey Computer", "speed": 1.15}))
        .await
        .unwrap();
    assert_eq!(updated.wake_phrase, "Hey Computer");
    assert!((updated.speed - 1.15).abs() < 1e-6);

    // Voice preview works through injected SpeechPipeline
    let prev = svc.voice_preview().await.unwrap();
    assert!(!prev.wav.is_empty());

    // Start session + authenticate audio + reject oversized / odd-byte PCM16 frames
    let started = svc
        .start(AssistantStartBody {
            voice: true,
            conversation_id: None,
            project_id: None,
            test_only: false,
        })
        .await
        .unwrap();
    let _audio_conn = svc
        .authenticate_audio(AudioClientHello {
            input_label: Some("Mic".into()),
            token: started.audio_token.clone(),
        })
        .await
        .unwrap();
    assert!(svc.handle_audio_binary(&[0u8; 3]).await.is_err());
    assert!(svc.handle_audio_binary(&[0u8; 6402]).await.is_err());
    assert!(svc.handle_audio_binary(&[0u8; 640]).await.is_ok());

    // Memories CRUD via history + AssistantService wrappers
    let seed_conv = history
        .create_conversation("Pref", "assistant", None)
        .unwrap();
    let seed_msg = history
        .add_message(
            &seed_conv.id,
            "user",
            "keep it concise",
            NewMessageFields::default(),
        )
        .unwrap();
    history
        .remember("concise", "Prefer concise replies", &seed_msg.id)
        .unwrap();
    assert_eq!(svc.memories().unwrap().len(), 1);
    let corrected = svc
        .correct_memory("concise", "Keep answers under two sentences")
        .unwrap();
    assert_eq!(corrected[0].text, "Keep answers under two sentences");
    svc.forget(Some("concise")).unwrap();
    assert!(svc.memories().unwrap().is_empty());

    // Assistant turn executes cleanly
    let turn = svc.turn("Please keep it short").await.unwrap();
    let turn_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while svc.active() && tokio::time::Instant::now() < turn_deadline {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    let msgs = svc.messages(&turn.conversation_id).unwrap();
    assert!(msgs.iter().any(|m| m.content.contains("opening notes")));

    svc.stop().await;
}
