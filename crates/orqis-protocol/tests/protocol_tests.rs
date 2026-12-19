use std::collections::HashSet;
use std::path::PathBuf;

use orqis_protocol::*;
use serde_json::json;

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

#[test]
fn event_bus_names_and_roundtrips() {
    assert_eq!(PUBLISHED_EVENT_TYPES.len(), 50);

    let unique: HashSet<&str> = PUBLISHED_EVENT_TYPES.iter().copied().collect();
    assert_eq!(
        unique.len(),
        50,
        "PUBLISHED_EVENT_TYPES must have no duplicates"
    );
    assert!(!unique.contains("hello"));

    // Every published event name maps through EventKind::from_name and serde roundtrips
    for name in PUBLISHED_EVENT_TYPES {
        let kind =
            EventKind::from_name(name).unwrap_or_else(|| panic!("missing EventKind for {name}"));
        assert_eq!(kind.as_str(), name);
        let serialized = serde_json::to_string(&kind).unwrap();
        assert_eq!(serialized, format!("\"{name}\""));
        let deserialized: EventKind = serde_json::from_str(&serialized).unwrap();
        assert_eq!(deserialized, kind);
    }

    // Hello snapshot event
    assert_eq!(EventKind::from_name("hello"), Some(EventKind::Hello));
    assert_eq!(EventKind::Hello.as_str(), "hello");
    assert_eq!(EventKind::from_name("nonexistent.event"), None);

    // Event wire format {"type", "ts", "data"}
    let ev = Event::new(
        "chat.delta",
        json!({"message_id": "m1", "delta": "hi"}),
        1234.5,
    );
    let raw = serde_json::to_string(&ev).unwrap();
    let v: serde_json::Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(v["type"], "chat.delta");
    assert_eq!(v["ts"], 1234.5);
    assert_eq!(v["data"]["delta"], "hi");
    let ev_back: Event = serde_json::from_str(&raw).unwrap();
    assert_eq!(ev_back, ev);

    // HelloEvent wire format {"type": "hello", "data": {...}}
    let hello = HelloEvent::new(HelloData {
        version: "0.1.0".to_string(),
        system: SystemResponse {
            os: "linux".to_string(),
            cpu_name: "Test CPU".to_string(),
            cpu_cores: Some(8),
            cpu_threads: Some(16),
            ram_total_gb: 32.0,
            gpu: Some(SystemGpuView {
                name: "Fake RTX".to_string(),
                vram_total_gb: 8.0,
                driver: Some("999.99".to_string()),
            }),
            budgets: SystemBudgets {
                vram_gb: 8.0,
                ram_gb: 32.0,
            },
            sample_interval_s: 1.0,
        },
        history: vec![],
    });
    let hello_json = serde_json::to_string(&hello).unwrap();
    let hello_back: HelloEvent = serde_json::from_str(&hello_json).unwrap();
    assert_eq!(hello_back, hello);
    assert_eq!(hello_back.event_type, "hello");
}

#[test]
fn domain_error_status_codes_and_api_body() {
    let cases = [
        (
            DomainError::validation("bad field"),
            ErrorKind::Validation422,
            422,
        ),
        (
            DomainError::bad_request("bad req"),
            ErrorKind::BadRequest400,
            400,
        ),
        (
            DomainError::forbidden("denied"),
            ErrorKind::Forbidden403,
            403,
        ),
        (
            DomainError::not_found("missing"),
            ErrorKind::NotFound404,
            404,
        ),
        (DomainError::conflict("busy"), ErrorKind::Conflict409, 409),
        (DomainError::internal("boom"), ErrorKind::Internal500, 500),
    ];
    for (err, expected_kind, expected_status) in cases {
        assert_eq!(err.kind, expected_kind);
        assert_eq!(err.status_code(), expected_status);
        let body = ApiErrorBody::from(&err);
        assert_eq!(body.detail, err.detail());
        let json_str = serde_json::to_string(&body).unwrap();
        let back: ApiErrorBody = serde_json::from_str(&json_str).unwrap();
        assert_eq!(back, body);
    }
}

#[test]
fn parse_all_7_configs_and_fixture_configs() {
    let root = repo_root();
    let dirs = [
        root.join("configs"),
        root.join("tests").join("fixtures").join("configs"),
    ];

    for dir in dirs {
        assert!(dir.is_dir(), "missing config dir: {}", dir.display());

        let hw_yaml = std::fs::read_to_string(dir.join("hardware.yaml")).unwrap();
        let hw: HardwareConfig = serde_yaml_ng::from_str(&hw_yaml).unwrap();
        hw.validate().unwrap();
        assert!(hw.history_len >= 2);

        let models_yaml = std::fs::read_to_string(dir.join("models.yaml")).unwrap();
        let models: ModelsConfig = serde_yaml_ng::from_str(&models_yaml).unwrap();
        assert!(!models.models.is_empty());
        assert!(!models.runtime.llama_server.is_empty());

        let catalog_yaml = std::fs::read_to_string(dir.join("catalog.yaml")).unwrap();
        let catalog: Vec<CatalogEntry> = serde_yaml_ng::from_str(&catalog_yaml).unwrap();
        assert!(!catalog.is_empty());
        for entry in &catalog {
            let src = entry.source();
            assert!(src.url().starts_with("https://huggingface.co/"));
        }

        let agents_yaml = std::fs::read_to_string(dir.join("agents.yaml")).unwrap();
        let agents: Vec<AgentSpec> = serde_yaml_ng::from_str(&agents_yaml).unwrap();
        assert!(!agents.is_empty());
        assert!(agents.iter().any(|a| a.role == AgentRole::Planner));

        let orch_yaml = std::fs::read_to_string(dir.join("orchestration.yaml")).unwrap();
        let orch: OrchestrationConfig = serde_yaml_ng::from_str(&orch_yaml).unwrap();
        assert!(!orch.router.is_empty());
        assert!(orch.max_plan_steps >= 1);

        let tools_yaml = std::fs::read_to_string(dir.join("tools.yaml")).unwrap();
        let tools: ToolsConfig = serde_yaml_ng::from_str(&tools_yaml).unwrap();
        assert!(!tools.permissions.is_empty());
        assert!(!tools.shell_allowlist.is_empty());

        let images_yaml = std::fs::read_to_string(dir.join("images.yaml")).unwrap();
        let images: ImageConfig = serde_yaml_ng::from_str(&images_yaml).unwrap();
        assert!(!images.models.is_empty());
        assert!(!images.output_folder.is_empty());
    }
}

#[test]
fn dto_validation_and_roundtrips() {
    // HardwareConfig bounds
    let bad_hw = HardwareConfig {
        vram_budget_gb: 0.0,
        ..Default::default()
    };
    assert_eq!(bad_hw.validate().unwrap_err().status_code(), 422);

    let bad_hist = HardwareConfig {
        history_len: 1,
        ..Default::default()
    };
    assert_eq!(bad_hist.validate().unwrap_err().status_code(), 422);

    // SettingsPatch bounds
    let ok_patch = SettingsPatch {
        vram_budget_gb: Some(8.0),
        ram_budget_gb: Some(16.0),
        threads: Some(4),
        batch_size: Some(512),
        gpu_layers: Some(99),
        flash_attn: Some(true),
    };
    ok_patch.validate().unwrap();
    let bad_threads = SettingsPatch {
        threads: Some(0),
        ..Default::default()
    };
    assert_eq!(bad_threads.validate().unwrap_err().status_code(), 422);

    // ModelConfigPatch bounds
    assert_eq!(
        ModelConfigPatch {
            ctx: Some(256),
            gpu_layers: None
        }
        .validate()
        .unwrap_err()
        .status_code(),
        422
    );
    ModelConfigPatch {
        ctx: Some(4096),
        gpu_layers: Some(32),
    }
    .validate()
    .unwrap();

    // ChatRequestBody bounds
    let empty_chat = ChatRequestBody {
        text: "".to_string(),
        conversation_id: None,
        model: "auto".to_string(),
        thinking: false,
        tools: true,
        attachments: vec![],
        project_id: None,
    };
    assert_eq!(empty_chat.validate().unwrap_err().status_code(), 422);

    let too_many_att = ChatRequestBody {
        text: "hello".to_string(),
        conversation_id: None,
        model: "auto".to_string(),
        thinking: false,
        tools: true,
        attachments: (0..11)
            .map(|i| AttachmentInput {
                name: format!("f{i}.txt"),
                content: "x".to_string(),
            })
            .collect(),
        project_id: None,
    };
    assert_eq!(too_many_att.validate().unwrap_err().status_code(), 422);

    // AssistantSettings validation & normalization (400 BadRequest parity)
    let mut asst = AssistantSettings {
        wake_phrase: "  Hey   Orquis  ".to_string(),
        ..Default::default()
    };
    asst = asst.normalized();
    assert_eq!(asst.wake_phrase, "Hey Orquis");
    asst.validate().unwrap();

    let bad_wake = AssistantSettings {
        wake_phrase: "Orquis".to_string(),
        ..Default::default()
    };
    assert_eq!(bad_wake.validate().unwrap_err().status_code(), 400);

    // ModelMeta KV cache math
    let meta = ModelMeta {
        architecture: Some("llama".to_string()),
        size_label: Some("8B".to_string()),
        quantization: Some("Q4_K_M".to_string()),
        ctx_train: Some(8192),
        layers: Some(32),
        kv_heads: Some(8),
        head_dim: Some(128),
    };
    assert_eq!(meta.kv_values_per_token(), Some(2 * 32 * 8 * 128));
    let kv_gb = meta.kv_cache_gb(8192, 2.0).unwrap();
    assert!((kv_gb - 1.0).abs() < 1e-6);

    // WorkerCommand / WorkerEvent serde roundtrip
    let cmd = WorkerCommand::Generate {
        id: "g1".to_string(),
        model_dir: "/tmp/m".to_string(),
        prompt: "a cat".to_string(),
        negative_prompt: String::new(),
        width: 512,
        height: 512,
        steps: 1,
        guidance: 0.0,
        seed: 42,
        out: "/tmp/out.png".to_string(),
        metadata: json!({"prompt": "a cat"}),
        options: WorkerGenerateOptions::default(),
    };
    let cmd_s = serde_json::to_string(&cmd).unwrap();
    assert!(cmd_s.contains("\"cmd\":\"generate\""));
    let cmd_back: WorkerCommand = serde_json::from_str(&cmd_s).unwrap();
    assert_eq!(cmd_back, cmd);

    let ev = WorkerEvent::Progress {
        id: "g1".to_string(),
        step: 1,
        steps: 4,
    };
    let ev_s = serde_json::to_string(&ev).unwrap();
    let ev_back: WorkerEvent = serde_json::from_str(&ev_s).unwrap();
    assert_eq!(ev_back, ev);

    // WebSocket DTOs
    let audio_ctrl = AudioClientControl::Mute { value: true };
    let ac_s = serde_json::to_string(&audio_ctrl).unwrap();
    assert_eq!(
        serde_json::from_str::<AudioClientControl>(&ac_s).unwrap(),
        audio_ctrl
    );

    let rpc = BrowserRpcResponse {
        id: "r1".to_string(),
        result: Some(json!({"ok": true})),
        error: None,
    };
    let rpc_s = serde_json::to_string(&rpc).unwrap();
    assert_eq!(
        serde_json::from_str::<BrowserRpcResponse>(&rpc_s).unwrap(),
        rpc
    );

    // Workflow DTO roundtrip
    let wf = Workflow {
        id: "run-1".to_string(),
        conversation_id: "conv-1".to_string(),
        message_id: "msg-1".to_string(),
        prompt: "Build it".to_string(),
        title: "Build".to_string(),
        steps: vec![WorkflowStep {
            id: "s1".to_string(),
            title: "Plan".to_string(),
            short: "Plan".to_string(),
            agent: "planner".to_string(),
            instructions: "Do plan".to_string(),
            depends_on: vec![],
            checkpoint: false,
            status: StepStatus::Pending,
            model_id: None,
            output: String::new(),
            reasoning: String::new(),
            tool_calls: vec![],
            files: vec![],
            files_abs: vec![],
            error: None,
            warning: None,
            tokens: 0,
            started_at: None,
            finished_at: None,
        }],
        status: RunStatus::Planning,
        approvals: true,
        error: None,
        final_output: String::new(),
        plan_s: None,
        attachments: vec![],
        created_at: 100.0,
        updated_at: 100.0,
        finished_at: None,
        estimate: json!({}),
        routes: vec![],
        project_id: None,
    };
    let wf_s = serde_json::to_string(&wf).unwrap();
    let wf_back: Workflow = serde_json::from_str(&wf_s).unwrap();
    assert_eq!(wf_back, wf);
}
