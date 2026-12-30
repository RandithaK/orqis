use orqis_core::computer::{
    check_args, check_launch_file, check_launch_url, invalidates, needs_approval, normalize_keys,
    ComputerController,
};
use orqis_core::CoreError;
use orqis_platform::{
    ControlInfo, DesktopAction, DesktopBackend, DesktopInspectResult, DesktopLaunchOptions,
    DesktopWaitResult, InstalledApp, PlatformError, ValidatedControl, WindowSummary,
};
use serde_json::json;
use std::sync::{Arc, Mutex};

#[derive(Default)]
struct RecordingDesktopBackend {
    calls: Mutex<Vec<(String, String)>>,
    last_snapshot: Mutex<Option<String>>,
    last_launch_opts: Mutex<Option<DesktopLaunchOptions>>,
}

impl RecordingDesktopBackend {
    fn record(&self, op: &str, detail: impl Into<String>) {
        self.calls
            .lock()
            .unwrap()
            .push((op.to_string(), detail.into()));
    }
}

impl DesktopBackend for RecordingDesktopBackend {
    fn set_protected_pids(&self, _pids: Vec<u32>) {}

    fn list_apps(&self) -> Result<Vec<InstalledApp>, PlatformError> {
        self.record("apps", "");
        Ok(vec![InstalledApp {
            app: "notepad.exe".to_string(),
            path: "C:\\Windows\\System32\\notepad.exe".to_string(),
        }])
    }

    fn launch_app(&self, app: &str) -> Result<u32, PlatformError> {
        self.launch_app_with_options(app, DesktopLaunchOptions::default())
    }

    fn launch_app_with_options(
        &self,
        app: &str,
        options: DesktopLaunchOptions,
    ) -> Result<u32, PlatformError> {
        self.record("launch", app);
        *self.last_launch_opts.lock().unwrap() = Some(options);
        Ok(1234)
    }

    fn list_windows(&self) -> Result<Vec<WindowSummary>, PlatformError> {
        self.record("list", "");
        Ok(vec![WindowSummary {
            window_id: "100".to_string(),
            title: "Notepad".to_string(),
            pid: 1234,
        }])
    }

    fn focus_window(&self, window_id: &str) -> Result<String, PlatformError> {
        self.record("focus", window_id);
        Ok("Notepad".to_string())
    }

    fn inspect_window(&self, window_id: &str) -> Result<DesktopInspectResult, PlatformError> {
        self.record("inspect", window_id);
        let sid = "snap-1".to_string();
        *self.last_snapshot.lock().unwrap() = Some(sid.clone());
        Ok(DesktopInspectResult {
            snapshot_id: sid,
            title: "Notepad".to_string(),
            controls: vec![ControlInfo {
                element_id: "1".to_string(),
                name: "Editor".to_string(),
                role: "Edit".to_string(),
                bounds: [0, 0, 800, 600],
                enabled: true,
            }],
            width: 800,
            height: 600,
            image_png_base64: String::new(),
        })
    }

    fn wait_for_text(
        &self,
        window_id: &str,
        text: &str,
        _seconds: u64,
    ) -> Result<DesktopWaitResult, PlatformError> {
        self.record("wait", text);
        Ok(DesktopWaitResult {
            found: true,
            window_id: Some(window_id.to_string()),
            title: Some("Save As".to_string()),
            message: None,
        })
    }

    fn validate_control(
        &self,
        _window_id: &str,
        snapshot_id: &str,
        element_id: &str,
    ) -> Result<ValidatedControl, PlatformError> {
        self.record("validate", format!("{snapshot_id}:{element_id}"));
        Ok(ValidatedControl {
            name: "Editor".to_string(),
            role: "Edit".to_string(),
            password: false,
        })
    }

    fn perform_action(
        &self,
        _window_id: &str,
        action: DesktopAction,
    ) -> Result<String, PlatformError> {
        match action {
            DesktopAction::ReadText { element_id, .. } => {
                self.record("read_text", element_id);
                Ok("Document contents".to_string())
            }
            DesktopAction::Hotkey { keys, .. } => {
                self.record("hotkey", keys);
                Ok("Action completed".to_string())
            }
            DesktopAction::Drag { .. } => {
                self.record("drag", "");
                Ok("Action completed".to_string())
            }
            DesktopAction::Invoke { element_id, .. } => {
                self.record("invoke", element_id);
                Ok("Action completed".to_string())
            }
            _ => {
                self.record("action", "");
                Ok("Action completed".to_string())
            }
        }
    }

    fn clear_snapshots(&self) {
        *self.last_snapshot.lock().unwrap() = None;
    }
}

#[test]
fn hotkey_normalization_canonicalizes_and_refuses_os_escape() {
    assert_eq!(normalize_keys("ctrl + shift + s").unwrap(), "CTRL+SHIFT+S");
    assert_eq!(
        normalize_keys("shift + control + return").unwrap(),
        "CTRL+SHIFT+ENTER"
    );
    assert_eq!(normalize_keys("escape").unwrap(), "ESC");
    assert_eq!(normalize_keys("f5").unwrap(), "F5");

    assert!(normalize_keys("WIN+R").is_err());
    assert!(normalize_keys("CTRL+CTRL+C").is_err());
    assert!(normalize_keys("ALT+TAB").is_err());
    assert!(normalize_keys("CTRL+ALT+DEL").is_err());
    assert!(normalize_keys("CTRL+SHIFT+ESCAPE").is_err());
    assert!(normalize_keys("").is_err());
}

#[test]
fn launch_file_and_url_validation() {
    assert!(check_launch_file(r"C:\Users\me\notes.txt").is_ok());
    assert!(check_launch_file(r"C:\Users\me\folder").is_ok());
    assert!(check_launch_file("relative.txt").is_err());
    assert!(check_launch_file("-flag").is_err());
    assert!(check_launch_file(r"C:\Users\me\evil.exe").is_err());
    assert!(check_launch_file(r"C:\Users\me\run.ps1").is_err());

    assert!(check_launch_url("chrome", "https://example.com/a").is_ok());
    assert!(check_launch_url("edge", "http://localhost:8080").is_ok());
    assert!(check_launch_url("notepad", "https://example.com").is_err());
    assert!(check_launch_url("chrome", "file:///C:/Windows").is_err());
    assert!(check_launch_url("chrome", "javascript:alert(1)").is_err());
}

#[test]
fn approval_policy_for_new_actions_and_launch() {
    // Launch safe app without file -> no approval; with url -> no approval; with file -> approval.
    assert!(!needs_approval("desktop_launch", &json!({"app": "notepad"}), None).unwrap());
    assert!(!needs_approval(
        "desktop_launch",
        &json!({"app": "chrome", "url": "https://example.com"}),
        None
    )
    .unwrap());
    assert!(needs_approval(
        "desktop_launch",
        &json!({"app": "notepad", "file": r"C:\Users\me\notes.txt"}),
        None
    )
    .unwrap());
    assert!(needs_approval("desktop_launch", &json!({"app": "powershell"}), None).unwrap());

    // Read-only and context-menu actions need no approval.
    assert!(!needs_approval(
        "desktop_wait",
        &json!({"window_id": "1", "text": "Done"}),
        None
    )
    .unwrap());
    assert!(!needs_approval(
        "desktop_action",
        &json!({"action": "read_text", "element_id": "1"}),
        Some(&json!({"name": "Editor", "role": "Edit", "password": false}))
    )
    .unwrap());
    assert!(!needs_approval(
        "desktop_action",
        &json!({"action": "right_click", "element_id": "1"}),
        Some(&json!({"name": "Editor", "role": "Edit", "password": false}))
    )
    .unwrap());

    // Drag and click_coordinate always require approval.
    assert!(needs_approval(
        "desktop_action",
        &json!({"action": "drag", "element_id": "1", "to_element_id": "2"}),
        Some(&json!({"name": "Item", "role": "ListItem", "password": false}))
    )
    .unwrap());

    // type_text: allowed on Document/Edit without newline, requires approval with newline.
    let doc = json!({"name": "Page", "role": "Document", "password": false});
    assert!(!needs_approval(
        "desktop_action",
        &json!({"action": "type_text", "text": "hello world"}),
        Some(&doc)
    )
    .unwrap());
    assert!(needs_approval(
        "desktop_action",
        &json!({"action": "type_text", "text": "hello\n"}),
        Some(&doc)
    )
    .unwrap());

    // select checks both control name and selected text for sensitive keywords.
    let combo = json!({"name": "Action", "role": "ComboBox", "password": false});
    assert!(needs_approval(
        "desktop_action",
        &json!({"action": "select", "element_id": "1", "text": "Delete all"}),
        Some(&combo)
    )
    .unwrap());

    // Hotkey canonicalization + safe-key allowlist.
    assert!(!needs_approval(
        "desktop_action",
        &json!({"action": "hotkey", "keys": "control + c"}),
        None
    )
    .unwrap());
    assert!(needs_approval(
        "desktop_action",
        &json!({"action": "hotkey", "keys": "ctrl + s"}),
        None
    )
    .unwrap());

    // Password control always errors.
    let pw = json!({"name": "Password", "role": "Edit", "password": true});
    assert!(needs_approval(
        "desktop_action",
        &json!({"action": "type", "element_id": "1", "text": "abc"}),
        Some(&pw)
    )
    .is_err());
}

#[test]
fn check_args_validates_required_fields() {
    assert!(check_args("drag", &json!({"element_id": "1", "to_x": 10, "to_y": 20})).is_ok());
    assert!(check_args("drag", &json!({"element_id": "1"})).is_err());
    assert!(check_args("double_click", &json!({"x": 10, "y": 20})).is_ok());
    assert!(check_args("double_click", &json!({"x": 10})).is_err());
    assert!(check_args("invoke", &json!({"element_id": "1"})).is_ok());
    assert!(check_args("invoke", &json!({})).is_err());
    assert!(check_args("type_text", &json!({"text": "hi"})).is_ok());
    assert!(check_args("type_text", &json!({})).is_err());
}

#[tokio::test]
async fn controller_ownership_snapshot_and_read_text_preservation() {
    let backend = Arc::new(RecordingDesktopBackend::default());
    let controller = ComputerController::new(backend.clone());

    // Owner 1 inspects window 100.
    let (out, _) = controller
        .run("desktop_inspect", &json!({"window_id": "100"}), "assistant")
        .await
        .unwrap();
    assert_eq!(out["snapshot_id"], "snap-1");

    // Another owner is rejected while assistant owns the desktop.
    let busy = controller
        .run("desktop_windows", &json!({}), "workflow")
        .await
        .unwrap_err();
    assert!(matches!(busy, CoreError::Busy(_)));

    // Another owner cannot pass check against assistant's snapshot.
    let wrong_owner = controller
        .check(
            "desktop_action",
            &json!({"window_id": "100", "snapshot_id": "snap-1", "action": "click", "element_id": "1"}),
            "workflow",
        )
        .await;
    assert!(wrong_owner.is_err());

    // read_text does NOT invalidate the snapshot.
    assert!(!invalidates(
        "desktop_action",
        &json!({"action": "read_text"})
    ));
    let (rt_out, _) = controller
        .run(
            "desktop_action",
            &json!({"window_id": "100", "snapshot_id": "snap-1", "action": "read_text", "element_id": "1"}),
            "assistant",
        )
        .await
        .unwrap();
    assert_eq!(rt_out["text"], "Document contents");

    // Snapshot is STILL valid after read_text, so hotkey check succeeds and runs normalized.
    controller
        .check(
            "desktop_action",
            &json!({"window_id": "100", "snapshot_id": "snap-1", "action": "hotkey", "keys": "control + s"}),
            "assistant",
        )
        .await
        .unwrap();
    controller
        .run(
            "desktop_action",
            &json!({"window_id": "100", "snapshot_id": "snap-1", "action": "hotkey", "keys": "control + s"}),
            "assistant",
        )
        .await
        .unwrap();

    // Mutating action invalidated snapshot; next check fails until re-inspected.
    assert!(controller
        .check(
            "desktop_action",
            &json!({"window_id": "100", "snapshot_id": "snap-1", "action": "invoke", "element_id": "1"}),
            "assistant",
        )
        .await
        .is_err());

    // Verify normalized hotkey reached backend.
    {
        let calls = backend.calls.lock().unwrap();
        assert!(calls.iter().any(|(op, d)| op == "hotkey" && d == "CTRL+S"));
    }

    // Release lets workflow claim the desktop.
    controller.release(Some("assistant"));
    let (launch_out, _) = controller
        .run(
            "desktop_launch",
            &json!({"app": "chrome", "url": "https://example.com"}),
            "workflow",
        )
        .await
        .unwrap();
    assert!(launch_out["message"]
        .as_str()
        .unwrap()
        .contains("https://example.com"));
}
