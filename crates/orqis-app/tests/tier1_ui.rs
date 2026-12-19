use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui::TestAppContext;
use orqis_app::stores::client::tokio_handle;
use orqis_app::stores::live_runs;
use orqis_app::stores::{
    AppStores, ConnectionStatus, MessageStatus, NoopHostBridge, PageId, ThemePref, WorkspaceMode,
    HISTORY_LEN,
};
use orqis_app::{ActiveViewEntity, AssistantOverlayView, StudioApp};
use orqis_core::engine::Engine;
use orqis_protocol::{
    FolderMode, ImageGenerateBody, Permission, ProjectCreateBody, ProjectUpdateBody, RunStatus,
    SettingsPatch, SettingsView, StepStatus,
};
use orqis_ui_kit::{register_orqis_fonts, OrqisTheme, ThemeMode};
use serde_json::{json, Value};
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

/// Serialize tests that configure process-wide `ORQIS_*` environment variables.
static ENV_LOCK: Mutex<()> = Mutex::new(());

#[derive(Default)]
struct HarnessOptions {
    install_small_model: bool,
    install_all_llms: bool,
    fake_delay_s: Option<f64>,
    fake_script: Option<Value>,
}

struct TestBackend {
    base_url: String,
    data_dir: PathBuf,
    root_dir: PathBuf,
    engine: std::sync::Arc<Engine>,
    shutdown_tx: Option<oneshot::Sender<()>>,
    server_handle: Option<JoinHandle<()>>,
    prev_env: Vec<(&'static str, Option<String>)>,
    _lock: MutexGuard<'static, ()>,
}

impl TestBackend {
    fn start(opts: HarnessOptions) -> Self {
        let lock = ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());

        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let root_dir =
            std::env::temp_dir().join(format!("orqis-tier1-e2e-{}-{nonce}", std::process::id()));
        let data_dir = root_dir.join("data");
        let models_dir = root_dir.join("models");
        let prefs_path = root_dir.join("ui-prefs.json");
        std::fs::create_dir_all(&data_dir).expect("create temp data dir");
        std::fs::create_dir_all(&models_dir).expect("create temp models dir");

        let repo_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .canonicalize()
            .expect("canonicalize repo root");
        let config_dir = repo_root.join("configs");
        let fixtures_models = repo_root.join("tests/fixtures/models");

        if opts.install_small_model || opts.install_all_llms {
            std::fs::copy(
                fixtures_models.join("small.gguf"),
                models_dir.join("Qwen3-1.7B-Q8_0.gguf"),
            )
            .expect("copy small.gguf fixture");
        }
        if opts.install_all_llms {
            std::fs::copy(
                fixtures_models.join("small.gguf"),
                models_dir.join("Qwen3-4B-Q4_K_M.gguf"),
            )
            .expect("copy coding.gguf fixture");
            std::fs::copy(
                fixtures_models.join("big.gguf"),
                models_dir.join("Qwen3-8B-Q4_K_M.gguf"),
            )
            .expect("copy reasoning.gguf fixture");
        }

        let keys = [
            "ORQIS_DATA_DIR",
            "ORQIS_MODELS_DIR",
            "ORQIS_CONFIG_DIR",
            "ORQIS_UI_PREFS_PATH",
            "ORQIS_TEST_FAKES",
            "ORQIS_FAKE_DELAY",
            "ORQIS_FAKE_SCRIPT",
        ];
        let prev_env: Vec<(&'static str, Option<String>)> =
            keys.iter().map(|&k| (k, std::env::var(k).ok())).collect();

        std::env::set_var("ORQIS_DATA_DIR", &data_dir);
        std::env::set_var("ORQIS_MODELS_DIR", &models_dir);
        std::env::set_var("ORQIS_CONFIG_DIR", &config_dir);
        std::env::set_var("ORQIS_UI_PREFS_PATH", &prefs_path);
        std::env::set_var("ORQIS_TEST_FAKES", "1");

        if let Some(delay) = opts.fake_delay_s {
            std::env::set_var("ORQIS_FAKE_DELAY", format!("{delay:.3}"));
        } else {
            std::env::remove_var("ORQIS_FAKE_DELAY");
        }

        if let Some(script) = opts.fake_script {
            let script_path = root_dir.join("fake_script.json");
            std::fs::write(
                &script_path,
                serde_json::to_vec_pretty(&script).expect("serialize fake script"),
            )
            .expect("write fake script");
            std::env::set_var("ORQIS_FAKE_SCRIPT", &script_path);
        } else {
            std::env::remove_var("ORQIS_FAKE_SCRIPT");
        }

        let engine = std::sync::Arc::new(
            Engine::create_with_dirs(config_dir, data_dir.clone(), models_dir)
                .expect("create engine with isolated dirs"),
        );

        let (base_url, shutdown_tx, server_handle) = tokio_handle().block_on(async {
            engine.start().await;
            let listener = TcpListener::bind("127.0.0.1:0")
                .await
                .expect("bind ephemeral port");
            let addr = listener.local_addr().expect("read local addr");
            let router = orqis_server::build_router(engine.clone());
            let (tx, rx) = oneshot::channel::<()>();
            let handle = tokio::spawn(async move {
                let _ = axum::serve(listener, router)
                    .with_graceful_shutdown(async move {
                        let _ = rx.await;
                    })
                    .await;
            });
            (format!("http://{addr}"), tx, handle)
        });

        Self {
            base_url,
            data_dir,
            root_dir,
            engine,
            shutdown_tx: Some(shutdown_tx),
            server_handle: Some(server_handle),
            prev_env,
            _lock: lock,
        }
    }

    fn connect_stores(&self, cx: &mut TestAppContext) -> AppStores {
        cx.background_executor.allow_parking();
        let stores = cx.update(|cx| {
            register_orqis_fonts(cx);
            let stores = AppStores::new(
                Some(self.base_url.clone()),
                Some(Arc::new(NoopHostBridge)),
                cx,
            );
            assert_eq!(
                stores.connection.read(cx).status,
                ConnectionStatus::Connecting
            );
            stores.start_connection(cx);
            stores
        });

        wait_until(cx, Duration::from_secs(10), "live /ws hello", |cx| {
            stores.connection.read(cx).status == ConnectionStatus::Live
                && stores.models.read(cx).runtime.is_some()
                && stores.projects.read(cx).loaded
                && !stores.agents.read(cx).agents.is_empty()
                && stores.tools.read(cx).info.is_some()
                && stores.images.read(cx).status.is_some()
                && stores.assistant.read(cx).status.is_some()
                && stores.settings.read(cx).settings.is_some()
                && stores.settings.read(cx).runtime.is_some()
        });

        stores
    }
}

impl Drop for TestBackend {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        let handle = self.server_handle.take();
        let engine = self.engine.clone();
        tokio_handle().block_on(async move {
            let _ = tokio::time::timeout(Duration::from_secs(5), engine.stop()).await;
            if let Some(h) = handle {
                let _ = tokio::time::timeout(Duration::from_secs(5), h).await;
            }
        });

        for (key, prev) in &self.prev_env {
            match prev {
                Some(val) => std::env::set_var(key, val),
                None => std::env::remove_var(key),
            }
        }
        let _ = std::fs::remove_dir_all(&self.root_dir);
    }
}

use std::sync::Arc;

fn wait_until(
    cx: &mut TestAppContext,
    timeout: Duration,
    label: &str,
    mut pred: impl FnMut(&mut gpui::App) -> bool,
) {
    let deadline = Instant::now() + timeout;
    loop {
        cx.run_until_parked();
        if cx.update(|cx| pred(cx)) {
            return;
        }
        if Instant::now() >= deadline {
            panic!("timed out after {timeout:?} waiting for: {label}");
        }
        std::thread::sleep(Duration::from_millis(10));
        cx.background_executor
            .advance_clock(Duration::from_millis(10));
    }
}

fn wait_until_visual(
    visual_cx: &mut gpui::VisualTestContext,
    timeout: Duration,
    label: &str,
    mut pred: impl FnMut(&mut gpui::App) -> bool,
) {
    let deadline = Instant::now() + timeout;
    loop {
        visual_cx.run_until_parked();
        if visual_cx.update(|_window, cx| pred(cx)) {
            return;
        }
        if Instant::now() >= deadline {
            panic!("timed out after {timeout:?} waiting for: {label}");
        }
        std::thread::sleep(Duration::from_millis(10));
        visual_cx
            .executor()
            .advance_clock(Duration::from_millis(10));
    }
}

#[gpui::test]
fn journey_01_live_ws_hello_and_initial_store_hydrate(cx: &mut TestAppContext) {
    let backend = TestBackend::start(HarnessOptions {
        install_small_model: true,
        ..Default::default()
    });
    let stores = backend.connect_stores(cx);

    cx.update(|cx| {
        let conn = stores.connection.read(cx);
        assert!(conn.is_live());
        assert!(conn.version.as_deref().is_some_and(|v| !v.is_empty()));
        let sys = conn.system.as_ref().expect("system info from hello");
        assert!(sys.budgets.vram_gb > 0.0);
        assert!(sys.budgets.ram_gb > 0.0);

        let app = stores.app.read(cx);
        assert_eq!(app.vram_limit_gb, sys.budgets.vram_gb);
        assert_eq!(app.ram_limit_gb, sys.budgets.ram_gb);

        let res = stores.resources.read(cx);
        assert_eq!(res.history.cpu.len(), HISTORY_LEN);
        assert!(res.metrics.ram >= 0.0);
        assert!(sys.ram_total_gb > 0.0);

        assert_eq!(stores.run.read(cx).mode, WorkspaceMode::Chat);
        assert!(stores
            .models
            .read(cx)
            .by_id("small")
            .is_some_and(|m| m.installed));
        assert!(!stores.models.read(cx).catalog.is_empty());
        assert!(stores.models.read(cx).storage.is_some());
        assert!(stores.agents.read(cx).by_id("planner").is_some());
        assert!(stores.tools.read(cx).info.is_some());
        assert!(stores.images.read(cx).status.is_some());
        assert!(stores.assistant.read(cx).status.is_some());
        assert!(stores.settings.read(cx).settings.is_some());
        assert!(stores.settings.read(cx).runtime.is_some());
    });

    // Live resource sample pushed over EventBus updates ResourcesStore via /ws.
    backend.engine.bus.publish(
        "resources.sample",
        json!({
            "ts": 999.0,
            "cpu_percent": 67.5,
            "ram_used_gb": 12.25,
            "ram_total_gb": 32.0,
            "gpu_util_percent": 44.0,
            "vram_used_gb": 3.5,
            "vram_total_gb": 8.0,
            "gpu_temp_c": 60.0,
            "gpu_power_w": 55.0,
            "cpu_temp_c": 52.0,
            "gpu_processes": []
        }),
    );

    wait_until(
        cx,
        Duration::from_secs(5),
        "live resources.sample update",
        |cx| (stores.resources.read(cx).metrics.cpu - 67.5).abs() < 0.01,
    );
}

#[gpui::test]
fn journey_02_studio_app_renders_and_navigates_all_14_pages_without_demo_mode(
    cx: &mut TestAppContext,
) {
    let backend = TestBackend::start(HarnessOptions::default());
    let stores = backend.connect_stores(cx);

    // Compile-time + runtime verification that ConnectionStatus has no Demo variant.
    cx.update(|cx| {
        let status = stores.connection.read(cx).status;
        match status {
            ConnectionStatus::Live => {}
            ConnectionStatus::Connecting | ConnectionStatus::Disconnected => {
                panic!("expected Live connection, got {status:?}");
            }
        }
    });

    let (studio_view, visual_cx) = cx.add_window_view(|_, cx| StudioApp::new(stores.clone(), cx));

    for page in PageId::ALL {
        visual_cx.update(|window, cx| {
            stores.app.update(cx, |app, cx| {
                app.set_page(page, cx);
            });
            assert_eq!(stores.app.read(cx).page, page);

            let views = studio_view.read(cx).views().clone();
            let active = views.view_for(page, cx);
            match (page, active) {
                (PageId::Home, ActiveViewEntity::Home(_))
                | (PageId::Workspace, ActiveViewEntity::Workspace(_))
                | (PageId::Assistant, ActiveViewEntity::Assistant(_))
                | (PageId::Images, ActiveViewEntity::Images(_))
                | (PageId::Projects, ActiveViewEntity::Projects(_))
                | (PageId::Agents, ActiveViewEntity::Agents(_))
                | (PageId::Models, ActiveViewEntity::Models(_))
                | (PageId::Orchestration, ActiveViewEntity::Orchestration(_))
                | (PageId::Resources, ActiveViewEntity::Resources(_))
                | (PageId::Tools, ActiveViewEntity::Tools(_))
                | (PageId::History, ActiveViewEntity::History(_))
                | (PageId::Settings, ActiveViewEntity::Settings(_))
                | (PageId::Automations | PageId::Integrations, ActiveViewEntity::ComingSoon(_)) => {
                }
                _ => panic!("ViewRegistry returned mismatched view for {page:?}"),
            }

            window.refresh();
            window.draw(cx).clear(cx);
        });
    }
}

#[gpui::test]
fn journey_03_chat_stream_delta_done_cancel_and_history_update(cx: &mut TestAppContext) {
    let script = json!([
        { "chunks": [
            { "content": "Hello " },
            { "content": "from " },
            { "content": "tier1!" }
        ]},
        { "chunks": [
            { "content": "One " },
            { "content": "Two " },
            { "content": "Three " },
            { "content": "Four " },
            { "content": "Five " },
            { "content": "Six " },
            { "content": "Seven " },
            { "content": "Eight" }
        ]}
    ]);
    let backend = TestBackend::start(HarnessOptions {
        install_small_model: true,
        fake_delay_s: Some(0.06),
        fake_script: Some(script),
        ..Default::default()
    });
    let stores = backend.connect_stores(cx);

    cx.update(|cx| {
        stores.chat.update(cx, |chat, cx| {
            chat.set_model("small", cx);
            chat.set_tools(false, cx);
            chat.send("Say hello".to_string(), Vec::new(), &stores, cx);
        });
    });

    // Observe streaming delta before completion.
    wait_until(cx, Duration::from_secs(10), "streaming chat.delta", |cx| {
        let chat = stores.chat.read(cx);
        chat.messages
            .iter()
            .any(|m| m.role == "assistant" && !m.content.is_empty())
    });

    // Wait for completion + conversation list refresh.
    wait_until(
        cx,
        Duration::from_secs(10),
        "chat.done complete + conversations refreshed",
        |cx| {
            let chat = stores.chat.read(cx);
            chat.active_message_id.is_none()
                && chat.messages.len() >= 2
                && chat.messages[1].status == MessageStatus::Complete
                && chat.messages[1].content == "Hello from tier1!"
                && chat.last_stats.is_some()
                && !chat.conversations.is_empty()
        },
    );

    let conv_id = cx.update(|cx| {
        stores
            .chat
            .read(cx)
            .conversation_id
            .clone()
            .expect("conversation id")
    });

    // Second turn: start streaming and cancel mid-flight.
    cx.update(|cx| {
        stores.chat.update(cx, |chat, cx| {
            chat.send("Count slowly".to_string(), Vec::new(), &stores, cx);
        });
    });

    wait_until(cx, Duration::from_secs(10), "second turn started", |cx| {
        stores.chat.read(cx).active_message_id.is_some()
    });

    cx.update(|cx| {
        stores.chat.update(cx, |chat, cx| {
            chat.cancel(&stores, cx);
        });
    });

    wait_until(cx, Duration::from_secs(10), "second turn cancelled", |cx| {
        let chat = stores.chat.read(cx);
        chat.active_message_id.is_none()
            && chat
                .messages
                .last()
                .is_some_and(|m| m.status == MessageStatus::Cancelled)
    });

    // Rename and reopen the conversation from backend history.
    cx.update(|cx| {
        stores.chat.update(cx, |chat, cx| {
            chat.rename("Renamed Tier1 Chat".to_string(), &stores, cx);
        });
    });

    wait_until(
        cx,
        Duration::from_secs(10),
        "conversation renamed in list",
        |cx| {
            stores
                .chat
                .read(cx)
                .conversations
                .iter()
                .any(|c| c.id == conv_id && c.title == "Renamed Tier1 Chat")
        },
    );

    // Clear active chat and reopen the conversation from persisted history.
    cx.update(|cx| {
        stores.chat.update(cx, |chat, cx| {
            chat.new_chat(&stores, cx);
            assert!(chat.conversation_id.is_none());
            assert!(chat.messages.is_empty());
            chat.open(conv_id.clone(), &stores, cx);
        });
    });

    wait_until(
        cx,
        Duration::from_secs(10),
        "reopened conversation from history",
        |cx| {
            let chat = stores.chat.read(cx);
            chat.conversation_id.as_deref() == Some(conv_id.as_str())
                && chat.title == "Renamed Tier1 Chat"
                && chat.messages.len() >= 4
        },
    );
}

#[gpui::test]
fn journey_04_autonomous_workflow_plan_steps_checkpoint_and_done(cx: &mut TestAppContext) {
    let backend = TestBackend::start(HarnessOptions {
        install_all_llms: true,
        ..Default::default()
    });
    let stores = backend.connect_stores(cx);

    cx.update(|cx| {
        stores.run.update(cx, |r, cx| {
            r.set_mode(WorkspaceMode::Autonomous, cx);
        });
        live_runs::start_run(
            "Inspect workspace and write summary".to_string(),
            Vec::new(),
            Some(true),
            &stores,
            cx,
        );
    });

    // Wait for planner + step 1 execution + checkpoint pause on step s2.
    wait_until(
        cx,
        Duration::from_secs(15),
        "workflow awaiting checkpoint on step s2",
        |cx| {
            let r = stores.run.read(cx);
            r.active_run().is_some_and(|wf| {
                wf.status == RunStatus::Awaiting
                    && wf.steps.len() == 2
                    && wf.steps[0].status == StepStatus::Done
                    && wf.steps[1].id == "s2"
                    && wf.steps[1].status == StepStatus::Awaiting
            })
        },
    );

    let run_id = cx.update(|cx| {
        stores
            .run
            .read(cx)
            .active_run_id
            .clone()
            .expect("active run id")
    });

    cx.update(|cx| {
        live_runs::answer_checkpoint(run_id.clone(), "s2".to_string(), true, &stores, cx);
    });

    wait_until(cx, Duration::from_secs(15), "workflow run.done", |cx| {
        let r = stores.run.read(cx);
        r.active_run().is_some_and(|wf| {
            wf.id == run_id
                && wf.status == RunStatus::Done
                && wf.steps.iter().all(|s| s.status == StepStatus::Done)
                && !wf.final_output.is_empty()
        })
    });

    cx.update(|cx| {
        let r = stores.run.read(cx);
        assert!(!r.decisions.is_empty());
        assert!(!r.logs.is_empty());
        assert!(r.messages.iter().any(|m| m.id == format!("final-{run_id}")));
    });
}

#[gpui::test]
fn journey_05_models_list_load_profile_config_and_unload(cx: &mut TestAppContext) {
    let backend = TestBackend::start(HarnessOptions {
        install_small_model: true,
        ..Default::default()
    });
    let stores = backend.connect_stores(cx);

    cx.update(|cx| {
        let m = stores
            .models
            .read(cx)
            .by_id("small")
            .expect("small model listed");
        assert!(m.installed);
        assert_eq!(m.state, "on-demand");
    });

    // Load model.
    cx.update(|cx| {
        stores.models.update(cx, |m, cx| {
            m.load("small".to_string(), &stores, cx);
        });
    });

    wait_until(cx, Duration::from_secs(10), "model loaded", |cx| {
        let models = stores.models.read(cx);
        models.pending.is_empty() && models.by_id("small").is_some_and(|m| m.state == "loaded")
    });

    // Profile model.
    cx.update(|cx| {
        stores.models.update(cx, |m, cx| {
            m.profile("small".to_string(), &stores, cx);
        });
    });

    wait_until(cx, Duration::from_secs(10), "model profiled", |cx| {
        stores
            .models
            .read(cx)
            .by_id("small")
            .is_some_and(|m| !m.profiling && m.profile.is_some())
    });

    // Update model config.
    cx.update(|cx| {
        stores.models.update(cx, |m, cx| {
            m.update_config(
                "small".to_string(),
                orqis_protocol::ModelConfigPatch {
                    ctx: Some(4096),
                    gpu_layers: None,
                },
                &stores,
                cx,
            );
        });
    });

    wait_until(
        cx,
        Duration::from_secs(10),
        "model ctx config updated",
        |cx| {
            stores
                .models
                .read(cx)
                .by_id("small")
                .is_some_and(|m| m.ctx == 4096)
        },
    );

    // Unload model.
    cx.update(|cx| {
        stores.models.update(cx, |m, cx| {
            m.unload("small".to_string(), &stores, cx);
        });
    });

    wait_until(cx, Duration::from_secs(10), "model unloaded", |cx| {
        let models = stores.models.read(cx);
        models.pending.is_empty()
            && models
                .by_id("small")
                .is_some_and(|m| m.state == "on-demand")
    });
}

#[gpui::test]
fn journey_06_tools_group_permission_and_live_approval_dialog_resolution(cx: &mut TestAppContext) {
    let script = json!([
        { "chunks": [
            { "tool_calls": [
                {
                    "id": "call-write-1",
                    "name": "write_file",
                    "arguments": { "path": "approved.txt", "content": "approved-body" }
                }
            ]}
        ]},
        { "chunks": [
            { "content": "Done writing approved.txt." }
        ]}
    ]);
    let backend = TestBackend::start(HarnessOptions {
        install_small_model: true,
        fake_script: Some(script),
        ..Default::default()
    });
    let stores = backend.connect_stores(cx);
    let (_studio, visual_cx) = cx.add_window_view(|_, cx| StudioApp::new(stores.clone(), cx));

    // Toggle fs.write permission allow -> ask via ToolsStore.
    visual_cx.update(|_window, cx| {
        stores.tools.update(cx, |t, cx| {
            t.set_group(
                "fs.write".to_string(),
                Some(Permission::Allow),
                Some(true),
                &stores,
                cx,
            );
        });
    });
    wait_until_visual(
        visual_cx,
        Duration::from_secs(10),
        "fs.write permission set to allow",
        |cx| {
            stores
                .tools
                .read(cx)
                .info
                .as_ref()
                .and_then(|i| i.groups.iter().find(|g| g.id == "fs.write"))
                .is_some_and(|g| g.permission == Permission::Allow)
        },
    );

    visual_cx.update(|_window, cx| {
        stores.tools.update(cx, |t, cx| {
            t.set_group(
                "fs.write".to_string(),
                Some(Permission::Ask),
                Some(true),
                &stores,
                cx,
            );
        });
    });
    wait_until_visual(
        visual_cx,
        Duration::from_secs(10),
        "fs.write permission restored to ask",
        |cx| {
            stores
                .tools
                .read(cx)
                .info
                .as_ref()
                .and_then(|i| i.groups.iter().find(|g| g.id == "fs.write"))
                .is_some_and(|g| g.permission == Permission::Ask)
        },
    );

    // Trigger write_file via chat tool call to raise live approval.requested.
    visual_cx.update(|_window, cx| {
        stores.chat.update(cx, |chat, cx| {
            chat.set_model("small", cx);
            chat.set_tools(true, cx);
            chat.send("Create approved.txt".to_string(), Vec::new(), &stores, cx);
        });
    });

    wait_until_visual(
        visual_cx,
        Duration::from_secs(10),
        "approval.requested queued in ToolsStore",
        |cx| stores.tools.read(cx).approvals.len() == 1,
    );

    // Render StudioApp so ApprovalDialog renders the pending live modal.
    let approval_id = visual_cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
        let req = &stores.tools.read(cx).approvals[0];
        assert_eq!(req.tool, "write_file");
        req.id.clone()
    });

    // Resolve approval through ToolsStore::answer -> POST /api/approvals/{id}.
    visual_cx.update(|_window, cx| {
        stores.tools.update(cx, |t, cx| {
            t.answer(approval_id, true, false, &stores, cx);
        });
    });

    wait_until_visual(
        visual_cx,
        Duration::from_secs(10),
        "approval resolved and chat completed",
        |cx| {
            let tools = stores.tools.read(cx);
            let chat = stores.chat.read(cx);
            tools.approvals.is_empty()
                && chat.active_message_id.is_none()
                && chat
                    .messages
                    .last()
                    .is_some_and(|m| m.status == MessageStatus::Complete)
                && tools
                    .activity
                    .iter()
                    .any(|a| a.name == "write_file" && a.status == "ok")
        },
    );

    let written = std::fs::read_to_string(backend.data_dir.join("scratch/approved.txt"))
        .expect("approved.txt written in scratch");
    assert_eq!(written, "approved-body");
}

#[gpui::test]
fn journey_07_projects_create_select_update_and_delete(cx: &mut TestAppContext) {
    let backend = TestBackend::start(HarnessOptions::default());
    let stores = backend.connect_stores(cx);

    let proj_folder = backend.root_dir.join("alpha-project");
    std::fs::create_dir_all(&proj_folder).expect("create project folder");

    cx.update(|cx| {
        stores.projects.update(cx, |p, cx| {
            p.create(
                ProjectCreateBody {
                    name: "Alpha".to_string(),
                    folder: Some(proj_folder.to_string_lossy().into_owned()),
                    mode: FolderMode::Readwrite,
                    description: "Initial description".to_string(),
                    instructions: "Follow instructions".to_string(),
                },
                &stores,
                cx,
            );
        });
    });

    wait_until(cx, Duration::from_secs(10), "project created", |cx| {
        stores
            .projects
            .read(cx)
            .projects
            .iter()
            .any(|p| p.name == "Alpha")
    });

    let project_id = cx.update(|cx| {
        let pid = stores.projects.read(cx).projects[0].id.clone();
        stores.projects.update(cx, |p, cx| {
            p.select(Some(pid.clone()), cx);
            p.set_active(Some(pid.clone()), cx);
        });
        assert_eq!(
            stores
                .projects
                .read(cx)
                .selected_project()
                .map(|p| p.name.as_str()),
            Some("Alpha")
        );
        assert_eq!(
            stores
                .projects
                .read(cx)
                .active_project()
                .map(|p| p.name.as_str()),
            Some("Alpha")
        );
        stores.projects.update(cx, |p, cx| {
            p.update(
                pid.clone(),
                ProjectUpdateBody {
                    name: Some("Alpha Updated".to_string()),
                    folder: None,
                    mode: FolderMode::Readwrite,
                    description: None,
                    instructions: None,
                    memory: None,
                },
                &stores,
                cx,
            );
        });
        pid
    });

    wait_until(cx, Duration::from_secs(10), "project updated", |cx| {
        stores
            .projects
            .read(cx)
            .projects
            .iter()
            .any(|p| p.id == project_id && p.name == "Alpha Updated")
    });

    cx.update(|cx| {
        stores.projects.update(cx, |p, cx| {
            p.remove(project_id.clone(), &stores, cx);
        });
    });

    wait_until(cx, Duration::from_secs(10), "project deleted", |cx| {
        let p = stores.projects.read(cx);
        p.projects.is_empty() && p.selected_id.is_none() && p.active_id.is_none()
    });
}

#[gpui::test]
fn journey_08_images_setup_download_generate_and_gallery_refresh(cx: &mut TestAppContext) {
    let backend = TestBackend::start(HarnessOptions::default());
    let stores = backend.connect_stores(cx);

    cx.update(|cx| {
        stores.images.update(cx, |img, cx| {
            img.setup(&stores, cx);
        });
    });

    wait_until(cx, Duration::from_secs(10), "images runtime ready", |cx| {
        stores
            .images
            .read(cx)
            .status
            .as_ref()
            .is_some_and(|s| s.runtime.ready)
    });

    cx.update(|cx| {
        stores.images.update(cx, |img, cx| {
            img.download_model("sd-turbo".to_string(), &stores, cx);
        });
    });

    wait_until(
        cx,
        Duration::from_secs(10),
        "sd-turbo fake download installed",
        |cx| {
            stores.images.read(cx).status.as_ref().is_some_and(|s| {
                s.ready && s.models.iter().any(|m| m.id == "sd-turbo" && m.installed)
            })
        },
    );

    cx.update(|cx| {
        stores.images.update(cx, |img, cx| {
            img.generate(
                ImageGenerateBody {
                    prompt: "a red fox logo".to_string(),
                    model: Some("sd-turbo".to_string()),
                    negative_prompt: String::new(),
                    width: Some(512),
                    height: Some(512),
                    steps: Some(1),
                    guidance: None,
                    seed: Some(42),
                    count: 1,
                    project_id: None,
                },
                &stores,
                cx,
            );
        });
    });

    wait_until(
        cx,
        Duration::from_secs(10),
        "image.created and image.done in ImagesStore",
        |cx| {
            let img = stores.images.read(cx);
            img.gallery.iter().any(|g| g.prompt == "a red fox logo")
                && img.status.as_ref().is_some_and(|s| s.active.is_none())
        },
    );

    // Explicitly refresh gallery and verify entry persists from gallery.jsonl.
    cx.update(|cx| {
        stores.images.update(cx, |img, cx| {
            img.gallery.clear();
            img.refresh_gallery(&stores, cx);
        });
    });

    wait_until(cx, Duration::from_secs(10), "gallery refreshed", |cx| {
        stores
            .images
            .read(cx)
            .gallery
            .iter()
            .any(|g| g.prompt == "a red fox logo")
    });
}

#[gpui::test]
fn journey_09_assistant_start_turn_stop_and_overlay_view(cx: &mut TestAppContext) {
    let backend = TestBackend::start(HarnessOptions::default());
    let stores = backend.connect_stores(cx);

    cx.update(|cx| {
        stores.assistant.update(cx, |a, cx| {
            a.setup(&stores, cx);
        });
    });

    wait_until(
        cx,
        Duration::from_secs(10),
        "assistant fake setup complete",
        |cx| {
            stores
                .assistant
                .read(cx)
                .status
                .as_ref()
                .is_some_and(|s| s.runtime_ready && s.model_ready && s.visual_ready)
        },
    );

    let (_overlay, visual_cx) =
        cx.add_window_view(|_, cx| AssistantOverlayView::new(stores.clone(), cx));

    // Start text session.
    visual_cx.update(|_window, cx| {
        stores.assistant.update(cx, |a, cx| {
            a.start_text(None, &stores, cx);
        });
    });

    wait_until_visual(
        visual_cx,
        Duration::from_secs(10),
        "assistant session armed",
        |cx| {
            stores
                .assistant
                .read(cx)
                .status
                .as_ref()
                .is_some_and(|s| s.session_id.is_some() && s.state == "armed")
        },
    );

    visual_cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });

    // Send a turn and verify response messages arrive in AssistantStore.
    visual_cx.update(|_window, cx| {
        stores.assistant.update(cx, |a, cx| {
            a.send("Hello assistant".to_string(), &stores, cx);
        });
    });

    wait_until_visual(
        visual_cx,
        Duration::from_secs(10),
        "assistant turn completed",
        |cx| {
            stores.assistant.read(cx).status.as_ref().is_some_and(|s| {
                s.messages.iter().any(|m| {
                    m.role == "assistant" && m.status == "complete" && !m.content.is_empty()
                }) && s.state == "armed"
            })
        },
    );

    visual_cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });

    // Stop the assistant session.
    visual_cx.update(|_window, cx| {
        stores.assistant.update(cx, |a, cx| {
            a.stop(&stores, cx);
        });
    });

    wait_until_visual(
        visual_cx,
        Duration::from_secs(10),
        "assistant session stopped",
        |cx| {
            let a = stores.assistant.read(cx);
            !a.overlay_open
                && a.status
                    .as_ref()
                    .is_some_and(|s| s.session_id.is_none() && s.state == "off")
        },
    );

    visual_cx.update(|window, cx| {
        window.refresh();
        window.draw(cx).clear(cx);
    });
}

#[gpui::test]
fn journey_10_settings_debounced_update_and_theme_toggle(cx: &mut TestAppContext) {
    let backend = TestBackend::start(HarnessOptions::default());
    let stores = backend.connect_stores(cx);

    cx.update(|cx| {
        stores.settings.update(cx, |s, cx| {
            s.update(
                SettingsPatch {
                    vram_budget_gb: Some(6.0),
                    threads: Some(4),
                    flash_attn: Some(false),
                    ..Default::default()
                },
                &stores,
                cx,
            );
            // Optimistic update takes effect immediately.
            assert_eq!(s.settings.as_ref().unwrap().threads, 4);
        });
    });

    // Wait past the 350ms debounce for PUT /api/settings + settings.changed sync.
    wait_until(
        cx,
        Duration::from_secs(10),
        "debounced PUT /api/settings propagated",
        |cx| {
            (stores.app.read(cx).vram_limit_gb - 6.0).abs() < 0.01
                && stores
                    .settings
                    .read(cx)
                    .settings
                    .as_ref()
                    .is_some_and(|s| s.threads == 4 && !s.flash_attn)
        },
    );

    // Verify persistence on the backend via direct GET /api/settings.
    let persisted: SettingsView = tokio_handle()
        .block_on(stores.client.get("/api/settings"))
        .expect("GET /api/settings");
    assert_eq!(persisted.threads, 4);
    assert!(!persisted.flash_attn);
    assert!((persisted.vram_budget_gb - 6.0).abs() < 0.01);

    // Toggle ThemePref Dark <-> Light in AppStore.
    cx.update(|cx| {
        stores.app.update(cx, |app, cx| {
            app.set_theme(ThemePref::Dark, cx);
        });
        assert_eq!(stores.app.read(cx).theme, ThemePref::Dark);
        assert_eq!(OrqisTheme::global(cx).mode, ThemeMode::Dark);

        stores.app.update(cx, |app, cx| {
            app.set_theme(ThemePref::Light, cx);
        });
        assert_eq!(stores.app.read(cx).theme, ThemePref::Light);
        assert_eq!(OrqisTheme::global(cx).mode, ThemeMode::Light);
    });
}
