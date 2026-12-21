use std::sync::Arc;

use gpui::TestAppContext;
use orqis_app::stores::client::{parse_error_detail, tokio_handle};
use orqis_app::stores::live_runs;
use orqis_app::stores::settings::merge_patch;
use orqis_app::stores::{
    AppStores, ConnectionStatus, MessageStatus, NoopHostBridge, PageId, SettingsStore, ThemePref,
    WorkspaceMode, HISTORY_LEN, RUN_DECISIONS_CAP, RUN_LOGS_CAP, TOOL_ACTIVITY_CAP,
};
use orqis_app::ViewRegistry;
use orqis_protocol::{
    Event, HelloData, ResourceSample, RouteCandidate, RouteDecidedPayload, RunStatus,
    SettingsPatch, SettingsView, StepStatus, SystemBudgets, SystemResponse, ToolCallEntry,
    Workflow, WorkflowStep,
};
use reqwest::Method;
use serde_json::{json, Value};

fn sample_at(cpu: f64, gpu: Option<f64>, ram: f64, vram: Option<f64>) -> ResourceSample {
    ResourceSample {
        ts: 100.0,
        cpu_percent: cpu,
        ram_used_gb: ram,
        ram_total_gb: 32.0,
        gpu_util_percent: gpu,
        vram_used_gb: vram,
        vram_total_gb: Some(8.0),
        gpu_temp_c: Some(55.0),
        gpu_power_w: Some(42.0),
        cpu_temp_c: Some(48.0),
        gpu_processes: Vec::new(),
    }
}

fn sample_workflow(id: &str, status: RunStatus, steps: Vec<WorkflowStep>) -> Workflow {
    Workflow {
        id: id.to_string(),
        conversation_id: "conv-1".to_string(),
        message_id: "msg-run-1".to_string(),
        prompt: "Analyze revenue".to_string(),
        title: "Revenue Analysis".to_string(),
        steps,
        status,
        approvals: true,
        error: None,
        final_output: String::new(),
        plan_s: Some(0.5),
        attachments: Vec::new(),
        created_at: 1_700_000_000.0,
        updated_at: 1_700_000_001.0,
        finished_at: None,
        estimate: Value::Null,
        routes: Vec::new(),
        project_id: None,
    }
}

fn sample_step(id: &str, status: StepStatus) -> WorkflowStep {
    WorkflowStep {
        id: id.to_string(),
        title: format!("Step {id}"),
        short: format!("S{id}"),
        agent: "coding".to_string(),
        instructions: "Do work".to_string(),
        depends_on: Vec::new(),
        checkpoint: false,
        status,
        model_id: Some("qwen-4b".to_string()),
        output: String::new(),
        reasoning: String::new(),
        tool_calls: Vec::new(),
        files: Vec::new(),
        files_abs: Vec::new(),
        error: None,
        warning: None,
        tokens: 0,
        started_at: Some(1_700_000_000.0),
        finished_at: None,
    }
}

fn init_isolated_stores(cx: &mut TestAppContext) -> AppStores {
    cx.background_executor.allow_parking();
    let tmp = std::env::temp_dir().join(format!(
        "orqis-app-test-prefs-{}.json",
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos()
    ));
    std::env::set_var("ORQIS_UI_PREFS_PATH", &tmp);
    cx.update(|cx| {
        AppStores::new(
            Some("http://127.0.0.1:18765".to_string()),
            Some(Arc::new(NoopHostBridge)),
            cx,
        )
    })
}

#[gpui::test]
fn resources_store_ring_buffer_and_ingest_history(cx: &mut TestAppContext) {
    let stores = init_isolated_stores(cx);

    cx.update(|cx| {
        let res = stores.resources.read(cx);
        assert_eq!(res.history.cpu.len(), HISTORY_LEN);
        assert!(res.history.cpu.iter().all(|&v| v == 0.0));
        assert!(res.history.tok_s.iter().all(|&v| v == 0.0));
        assert_eq!(res.metrics.cpu, 0.0);
        assert_eq!(res.metrics.tok_s, 0.0);
    });

    // Ingest short history (3 samples) -> left-padded with first sample to 90 entries
    cx.update(|cx| {
        stores.resources.update(cx, |res, cx| {
            let hist = vec![
                sample_at(12.0, Some(20.0), 8.0, Some(2.0)),
                sample_at(18.0, Some(30.0), 8.5, Some(2.5)),
                sample_at(24.0, Some(40.0), 9.0, Some(3.0)),
            ];
            res.ingest_history(&hist, cx);
            assert_eq!(res.history.cpu.len(), HISTORY_LEN);
            assert_eq!(res.history.cpu[0], 12.0);
            assert_eq!(res.history.cpu[HISTORY_LEN - 3], 12.0);
            assert_eq!(res.history.cpu[HISTORY_LEN - 2], 18.0);
            assert_eq!(res.history.cpu[HISTORY_LEN - 1], 24.0);
            assert_eq!(res.metrics.cpu, 24.0);
            assert_eq!(res.metrics.gpu, Some(40.0));
            assert!(res.history.tok_s.iter().all(|&v| v == 0.0));
        });
    });

    // Ingest 120 live samples -> ring buffer stays capped at 90 and retains newest
    cx.update(|cx| {
        stores.resources.update(cx, |res, cx| {
            for i in 1..=120 {
                res.ingest(
                    sample_at(i as f64, Some(50.0), 10.0, Some(4.0)),
                    i as f64 * 0.5,
                    Some(120.0),
                    cx,
                );
            }
            assert_eq!(res.history.cpu.len(), HISTORY_LEN);
            assert_eq!(res.history.cpu[0], 31.0);
            assert_eq!(res.history.cpu[HISTORY_LEN - 1], 120.0);
            assert_eq!(res.history.tok_s[HISTORY_LEN - 1], 60.0);
            assert_eq!(res.metrics.ttft_ms, Some(120.0));
        });
    });
}

#[gpui::test]
fn connection_store_transitions_and_event_routing(cx: &mut TestAppContext) {
    let stores = init_isolated_stores(cx);

    cx.update(|cx| {
        let conn = stores.connection.read(cx);
        assert_eq!(conn.status, ConnectionStatus::Connecting);
        assert!(!conn.is_live());
    });

    // Ingest `hello` -> transitions to Live, ingests history, updates budgets, resets run mode to Chat
    cx.update(|cx| {
        stores.run.update(cx, |r, cx| {
            r.set_mode(WorkspaceMode::Autonomous, cx);
        });
        let hello = HelloData {
            version: "0.9.1".to_string(),
            system: SystemResponse {
                os: "linux".to_string(),
                cpu_name: "Test CPU".to_string(),
                cpu_cores: Some(8),
                cpu_threads: Some(16),
                ram_total_gb: 32.0,
                gpu: None,
                budgets: SystemBudgets {
                    vram_gb: 12.0,
                    ram_gb: 24.0,
                },
                sample_interval_s: 1.0,
            },
            history: vec![sample_at(33.0, None, 11.0, None)],
        };
        stores.connection.update(cx, |conn, cx| {
            conn.handle_hello(hello, &stores, cx);
            assert_eq!(conn.status, ConnectionStatus::Live);
            assert!(conn.is_live());
            assert_eq!(conn.version.as_deref(), Some("0.9.1"));
        });
    });

    cx.run_until_parked();

    cx.update(|cx| {
        assert_eq!(stores.app.read(cx).vram_limit_gb, 12.0);
        assert_eq!(stores.app.read(cx).ram_limit_gb, 24.0);
        assert_eq!(stores.resources.read(cx).metrics.cpu, 33.0);
        assert_eq!(stores.run.read(cx).mode, WorkspaceMode::Chat);
    });

    // Ingest `resources.sample` and `settings.changed` via ConnectionStore::ingest_event
    cx.update(|cx| {
        stores.connection.update(cx, |conn, cx| {
            conn.ingest_event(
                Event::new(
                    "resources.sample",
                    serde_json::to_value(sample_at(77.0, Some(88.0), 14.0, Some(5.5))).unwrap(),
                    101.0,
                ),
                &stores,
                cx,
            );
            let settings = SettingsView {
                vram_budget_gb: 10.0,
                vram_ceiling_gb: Some(12.0),
                ram_budget_gb: 20.0,
                threads: 6,
                batch_size: 512,
                gpu_layers: 99,
                flash_attn: true,
                provider: "llama_cpp".to_string(),
                restart_required: false,
                customised: vec!["threads".to_string()],
            };
            conn.ingest_event(
                Event::new(
                    "settings.changed",
                    serde_json::to_value(settings).unwrap(),
                    102.0,
                ),
                &stores,
                cx,
            );
        });
    });

    cx.run_until_parked();

    cx.update(|cx| {
        assert_eq!(stores.resources.read(cx).metrics.cpu, 77.0);
        assert_eq!(
            stores.settings.read(cx).settings.as_ref().unwrap().threads,
            6
        );
        assert_eq!(stores.app.read(cx).vram_limit_gb, 10.0);
    });
}

#[gpui::test]
fn chat_store_streaming_tok_s_tools_and_completion(cx: &mut TestAppContext) {
    let stores = init_isolated_stores(cx);

    cx.update(|cx| {
        stores.chat.update(cx, |chat, cx| {
            chat.on_event(
                "chat.started",
                &json!({
                    "conversation_id": "c-1",
                    "conversation_title": "Test Chat",
                    "user_message_id": "u-1",
                    "user_text": "Hello",
                    "attachments": [],
                    "message_id": "a-1",
                    "model_id": "qwen-4b",
                    "reason": "fastest",
                    "preferred": null,
                    "avoided_switch": false,
                    "thinking": false,
                    "tools": true,
                    "project_id": null
                }),
                &stores,
                cx,
            );
            assert_eq!(chat.conversation_id.as_deref(), Some("c-1"));
            assert_eq!(chat.active_message_id.as_deref(), Some("a-1"));
            assert_eq!(chat.messages.len(), 2);

            chat.on_event(
                "chat.status",
                &json!({
                    "message_id": "a-1",
                    "model_id": "qwen-4b",
                    "evicted": ["small"]
                }),
                &stores,
                cx,
            );
            assert_eq!(chat.switching.as_ref().unwrap().evicted, vec!["small"]);

            chat.on_event(
                "chat.delta",
                &json!({
                    "message_id": "a-1",
                    "content": "Hello world! ",
                    "reasoning": "thinking..."
                }),
                &stores,
                cx,
            );
            assert!(chat.live_tokens_per_second() > 0.0);
            assert_eq!(chat.messages[1].content, "Hello world! ");
            assert_eq!(chat.messages[1].reasoning, "thinking...");

            let tool_running = ToolCallEntry {
                id: "tc-1".to_string(),
                name: "read_file".to_string(),
                title: "Read notes.txt".to_string(),
                args: json!({ "path": "notes.txt" }),
                status: "running".to_string(),
                error: None,
                preview: None,
                duration_ms: None,
                files: None,
                files_abs: None,
                snapshot: None,
                approval: None,
            };
            chat.on_event(
                "chat.tool",
                &json!({ "message_id": "a-1", "call": tool_running }),
                &stores,
                cx,
            );
            assert_eq!(chat.messages[1].tool_calls.as_ref().unwrap().len(), 1);

            let tool_done = ToolCallEntry {
                status: "ok".to_string(),
                duration_ms: Some(18),
                ..tool_running
            };
            chat.on_event(
                "chat.tool",
                &json!({ "message_id": "a-1", "call": tool_done }),
                &stores,
                cx,
            );
            assert_eq!(chat.messages[1].tool_calls.as_ref().unwrap().len(), 1);
            assert_eq!(
                chat.messages[1].tool_calls.as_ref().unwrap()[0].status,
                "ok"
            );

            chat.on_event(
                "chat.done",
                &json!({
                    "message_id": "a-1",
                    "status": "cancelled",
                    "error": null,
                    "stats": { "ttft_ms": 42.0, "tok_s": 55.5 }
                }),
                &stores,
                cx,
            );
            assert_eq!(chat.active_message_id, None);
            assert_eq!(chat.switching, None);
            assert_eq!(chat.live_tokens_per_second(), 0.0);
            assert_eq!(chat.messages[1].status, MessageStatus::Cancelled);
            assert_eq!(chat.last_stats.as_ref().unwrap().tok_s, Some(55.5));
        });
    });
}

#[gpui::test]
fn run_store_and_live_runs_reducer_and_caps(cx: &mut TestAppContext) {
    let stores = init_isolated_stores(cx);

    cx.update(|cx| {
        let initial = sample_workflow("run-1", RunStatus::Planning, vec![]);
        live_runs::on_run_event(
            "run.created",
            &json!({ "run": initial, "user_message_id": "u-run-1" }),
            &stores,
            cx,
        );
        assert_eq!(stores.run.read(cx).active_run_id.as_deref(), Some("run-1"));
        assert_eq!(stores.run.read(cx).messages.len(), 2);

        let mut planned_step = sample_step("s1", StepStatus::Pending);
        let planned = sample_workflow("run-1", RunStatus::Running, vec![planned_step.clone()]);
        live_runs::on_run_event("run.planned", &json!({ "run": planned }), &stores, cx);
        assert_eq!(stores.run.read(cx).active_run().unwrap().steps.len(), 1);

        let route = RouteDecidedPayload {
            run_id: "run-1".to_string(),
            id: "dec-1".to_string(),
            time: "10:00:01".to_string(),
            step_id: "s1".to_string(),
            step: "Ss1".to_string(),
            agent: "coding".to_string(),
            model_id: "qwen-4b".to_string(),
            reason: "best coding".to_string(),
            preferred: Some("qwen-4b".to_string()),
            switch_s: Some(1.2),
            preloaded: false,
            evicted: Vec::new(),
            candidates: vec![RouteCandidate {
                model_id: "qwen-4b".to_string(),
                score: 0.92,
                est_s: Some(2.0),
                switches: Some(0),
                own: true,
            }],
            plan: None,
            router: "adaptive".to_string(),
            policy: "lru".to_string(),
        };
        live_runs::on_run_event(
            "route.decided",
            &serde_json::to_value(&route).unwrap(),
            &stores,
            cx,
        );
        assert_eq!(stores.run.read(cx).decisions.len(), 1);

        planned_step.status = StepStatus::Running;
        live_runs::on_run_event(
            "step.status",
            &json!({ "run_id": "run-1", "step": planned_step }),
            &stores,
            cx,
        );
        live_runs::on_run_event(
            "step.delta",
            &json!({ "run_id": "run-1", "step_id": "s1", "content": "partial output" }),
            &stores,
            cx,
        );
        assert_eq!(
            stores.run.read(cx).active_run().unwrap().steps[0].output,
            "partial output"
        );

        let mut done_wf = sample_workflow(
            "run-1",
            RunStatus::Done,
            vec![WorkflowStep {
                status: StepStatus::Done,
                files: vec!["chart.png".to_string()],
                files_abs: vec!["/tmp/chart.png".to_string()],
                ..planned_step
            }],
        );
        done_wf.final_output = "Final summary".to_string();
        done_wf.finished_at = Some(1_700_000_010.0);
        live_runs::on_run_event("run.done", &json!({ "run": done_wf }), &stores, cx);

        let r = stores.run.read(cx);
        assert_eq!(r.active_run().unwrap().status, RunStatus::Done);
        assert_eq!(r.active_run().unwrap().artifacts.len(), 1);
        assert!(r.messages.iter().any(|m| m.content == "Final summary"));

        // Verify logs cap 300 & decisions cap 200
        for i in 0..350 {
            live_runs::on_run_event(
                "run.log",
                &json!({ "time": "10:00:00", "level": "info", "source": "Test", "msg": format!("log-{i}") }),
                &stores,
                cx,
            );
        }
        for i in 0..240 {
            let mut d = route.clone();
            d.id = format!("dec-{i}");
            live_runs::on_run_event(
                "route.decided",
                &serde_json::to_value(&d).unwrap(),
                &stores,
                cx,
            );
        }
        let r = stores.run.read(cx);
        assert_eq!(r.logs.len(), RUN_LOGS_CAP);
        assert_eq!(r.logs.last().unwrap().msg, "log-349");
        assert_eq!(r.decisions.len(), RUN_DECISIONS_CAP);
        assert_eq!(r.decisions.last().unwrap().id, "dec-239");
    });
}

#[gpui::test]
fn tools_store_approval_queue_activity_cap_and_settings_patch(cx: &mut TestAppContext) {
    let stores = init_isolated_stores(cx);

    cx.update(|cx| {
        stores.tools.update(cx, |tools, cx| {
            // FIFO approval queue + deduplication + resolve
            for i in 1..=3 {
                tools.on_event(
                    "approval.requested",
                    &json!({
                        "id": format!("ap-{i}"),
                        "tool": "run_python",
                        "group": "python",
                        "title": format!("Approval {i}"),
                        "detail": "Run script",
                        "context": {},
                        "created_at": i as f64
                    }),
                    &stores,
                    cx,
                );
            }
            assert_eq!(tools.approvals.len(), 3);
            assert_eq!(tools.approvals[0].id, "ap-1");

            tools.on_event("approval.resolved", &json!({ "id": "ap-1" }), &stores, cx);
            assert_eq!(tools.approvals.len(), 2);
            assert_eq!(tools.approvals[0].id, "ap-2");

            // Activity cap 200 (newest inserted at index 0)
            for i in 0..230 {
                tools.on_event(
                    "tool.activity",
                    &json!({
                        "id": format!("act-{i}"),
                        "name": "read_file",
                        "group": "fs.read",
                        "title": format!("Read {i}"),
                        "status": "ok",
                        "error": null,
                        "preview": "ok",
                        "duration_ms": 5,
                        "snapshot": null,
                        "files": [],
                        "files_abs": [],
                        "approval": null,
                        "started_at": i as f64
                    }),
                    &stores,
                    cx,
                );
            }
            assert_eq!(tools.activity.len(), TOOL_ACTIVITY_CAP);
            assert_eq!(tools.activity[0].id, "act-229");
        });
    });

    // SettingsPatch coalescing & serialization
    let mut dst = SettingsPatch::default();
    merge_patch(
        &mut dst,
        &SettingsPatch {
            threads: Some(8),
            flash_attn: Some(true),
            ..Default::default()
        },
    );
    merge_patch(
        &mut dst,
        &SettingsPatch {
            threads: Some(12),
            vram_budget_gb: Some(10.5),
            ..Default::default()
        },
    );
    let json = serde_json::to_value(&dst).unwrap();
    assert_eq!(json["threads"], 12);
    assert_eq!(json["flash_attn"], true);
    assert_eq!(json["vram_budget_gb"], 10.5);

    // Ensure SettingsStore exists cleanly
    cx.update(|cx| {
        let _ = SettingsStore::new();
        stores.app.update(cx, |app, cx| {
            app.set_theme(ThemePref::Dark, cx);
        });
        assert_eq!(stores.app.read(cx).theme, ThemePref::Dark);
    });
}

#[gpui::test]
fn view_registry_instantiates_all_14_pages_cleanly(cx: &mut TestAppContext) {
    let stores = init_isolated_stores(cx);
    cx.update(|cx| {
        let registry = ViewRegistry::new(stores, cx);
        for page in PageId::ALL {
            let _ = registry.view_for(page, cx);
        }
    });
}

#[test]
fn engine_client_parses_detail_errors_and_sets_client_header_on_mutations() {
    let detail = parse_error_detail(
        br#"{"detail":"Missing X-Orqis-Client header"}"#,
        403,
        &Method::POST,
        "http://127.0.0.1:8765/api/chat",
    );
    assert_eq!(detail, "Missing X-Orqis-Client header");

    // Spin up a tiny local TCP server to verify X-Orqis-Client header & 403 detail parsing end-to-end
    let seen_headers = tokio_handle().block_on(async move {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();

        let srv = tokio::spawn(async move {
            async fn read_http_request(
                sock: &mut tokio::net::TcpStream,
            ) -> std::io::Result<String> {
                let mut buf = Vec::new();
                let mut chunk = [0u8; 4096];
                let header_end = loop {
                    if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
                        break pos;
                    }
                    let n = sock.read(&mut chunk).await?;
                    if n == 0 {
                        return Ok(String::from_utf8_lossy(&buf).to_string());
                    }
                    buf.extend_from_slice(&chunk[..n]);
                };

                let headers = String::from_utf8_lossy(&buf[..header_end]);
                let content_length = headers
                    .split("\r\n")
                    .skip(1)
                    .find_map(|line| {
                        let (name, val) = line.split_once(':')?;
                        if name.trim().eq_ignore_ascii_case("content-length") {
                            val.trim().parse::<usize>().ok()
                        } else {
                            None
                        }
                    })
                    .unwrap_or(0);

                let total_len = header_end + 4 + content_length;
                while buf.len() < total_len {
                    let n = sock.read(&mut chunk).await?;
                    if n == 0 {
                        break;
                    }
                    buf.extend_from_slice(&chunk[..n]);
                }

                Ok(String::from_utf8_lossy(&buf).to_string())
            }

            let mut captured = Vec::new();
            for idx in 0..2 {
                let (mut sock, _) = listener.accept().await.unwrap();
                let req = read_http_request(&mut sock).await.unwrap();
                captured.push(req);
                let resp = if idx == 0 {
                    "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}"
                } else {
                    "HTTP/1.1 409 Conflict\r\nContent-Type: application/json\r\nContent-Length: 27\r\nConnection: close\r\n\r\n{\"detail\":\"Busy right now\"}"
                };
                sock.write_all(resp.as_bytes()).await.unwrap();
                sock.flush().await.unwrap();
                let _ = sock.shutdown().await;
            }
            captured
        });

        let client = orqis_app::EngineClient::new(Some(format!("http://{addr}")));
        let _: Value = client.get("/api/health").await.unwrap();
        let err = client
            .post::<Value, _>("/api/chat", &json!({ "text": "hi" }))
            .await
            .unwrap_err();
        assert_eq!(err.status, Some(409));
        assert_eq!(err.detail, "Busy right now");

        srv.await.unwrap()
    });

    let get_req = seen_headers[0].to_ascii_lowercase();
    assert!(!get_req.contains("x-orqis-client:"));
    let post_req = seen_headers[1].to_ascii_lowercase();
    assert!(post_req.contains("x-orqis-client: studio"));
}
