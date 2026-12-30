use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use async_trait::async_trait;
use orqis_core::agents::{run_agent_loop, AgentLoopContext, AgentStore, ModelHost, ToolHost};
use orqis_core::chat::{ChatRequest, ChatService};
use orqis_core::events::EventBus;
use orqis_core::history::ConversationStore;
use orqis_core::inference::fake::{FakeProvider, ScriptedChunk, ScriptedReply};
use orqis_core::inference::llama_cpp::{parse_arguments, LlamaCppProvider, ThinkTagParser};
use orqis_core::models::ModelRegistry;
use orqis_core::orchestration::orchestrator::Orchestrator;
use orqis_core::orchestration::scheduler::{blocked, next_step, run_order};
use orqis_core::orchestration::workflow::{build_steps, new_workflow, ready_steps, sink_steps};
use orqis_core::routing::chat_router::{classify, route_chat};
use orqis_core::routing::cost_model::{
    capability_of, simulate, CostRouter, GreedyRouter, ModelCost, StepDemand, PREFER_OWN_S,
};
use orqis_core::routing::registry::{
    describe as describe_routers, names as router_names, resolve as resolve_router,
};
use orqis_core::routing::residency::{
    describe_policies, make_policy, policy_names, LruPolicy, StaticPolicy,
};
use orqis_core::routing::stats::{
    RoutingStats, ALPHA, DEFAULT_COMPLETION_TOKENS, DEFAULT_PROMPT_TOKENS,
};
use orqis_core::tools::runner::ToolRunner;
use orqis_core::traits::{
    ChatMessage, ChatParams, ChatStream, ChatToolCall, CoreError, InferenceProvider, LoadOptions,
    ModelRecord, ToolExecutionOutput, ToolExecutor,
};
use orqis_protocol::{
    AgentBody, AgentRole, FolderMode, ModelProfile, ModelSpec, ModelsConfig, OrchestrationConfig,
    OrchestrationPatch, Permission, RunCreateBody, RunStatus, RuntimeConfig, StepStatus,
    ToolGroupPatch,
};
use serde_json::{json, Value};

static ENV_LOCK: Mutex<()> = Mutex::new(());

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "orqis_core_orch_{prefix}_{}_{}",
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

fn seed_fixture_models(dir: &Path) {
    let fixtures = repo_root().join("tests").join("fixtures").join("models");
    fs::create_dir_all(dir).unwrap();
    fs::copy(fixtures.join("small.gguf"), dir.join("small.gguf")).unwrap();
    fs::copy(fixtures.join("big.gguf"), dir.join("big.gguf")).unwrap();
}

fn make_test_models_config() -> ModelsConfig {
    ModelsConfig {
        runtime: RuntimeConfig::default(),
        models: vec![
            ModelSpec {
                id: "small".into(),
                name: "Small".into(),
                file: "small.gguf".into(),
                ollama_tag: None,
                source: None,
                ctx: 8192,
                caps: vec!["fast".into(), "extraction".into(), "summaries".into()],
            },
            ModelSpec {
                id: "coding".into(),
                name: "Coding".into(),
                file: "small.gguf".into(),
                ollama_tag: None,
                source: None,
                ctx: 16384,
                caps: vec!["code".into(), "tool-use".into(), "charts".into()],
            },
            ModelSpec {
                id: "reasoning".into(),
                name: "Reasoning".into(),
                file: "big.gguf".into(),
                ollama_tag: None,
                source: None,
                ctx: 16384,
                caps: vec!["reasoning".into(), "analysis".into(), "review".into()],
            },
        ],
    }
}

/// Capturing wrapper around `FakeProvider` so tests can inspect `messages` and `params`
/// passed to `chat_stream`.
struct RecordingProvider {
    inner: FakeProvider,
    calls: Mutex<Vec<(String, Vec<ChatMessage>, ChatParams)>>,
}

impl RecordingProvider {
    fn new(inner: FakeProvider) -> Self {
        Self {
            inner,
            calls: Mutex::new(Vec::new()),
        }
    }

    fn calls(&self) -> Vec<(String, Vec<ChatMessage>, ChatParams)> {
        self.calls.lock().unwrap().clone()
    }
}

#[async_trait]
impl InferenceProvider for RecordingProvider {
    fn name(&self) -> &str {
        self.inner.name()
    }

    fn is_loaded(&self, model_id: &str) -> bool {
        self.inner.is_loaded(model_id)
    }

    fn availability(&self) -> (bool, String) {
        self.inner.availability()
    }

    async fn version(&self) -> Option<String> {
        self.inner.version().await
    }

    async fn load(&self, model: &ModelRecord, options: LoadOptions) -> Result<(), CoreError> {
        self.inner.load(model, options).await
    }

    async fn unload(&self, model_id: &str) -> Result<(), CoreError> {
        self.inner.unload(model_id).await
    }

    async fn chat_stream(
        &self,
        model_id: &str,
        messages: &[ChatMessage],
        params: &ChatParams,
    ) -> Result<ChatStream, CoreError> {
        self.calls
            .lock()
            .unwrap()
            .push((model_id.to_string(), messages.to_vec(), params.clone()));
        self.inner.chat_stream(model_id, messages, params).await
    }

    async fn shutdown(&self) -> Result<(), CoreError> {
        self.inner.shutdown().await
    }
}

struct MockModelHost {
    registry: ModelRegistry,
    profiles: HashMap<String, ModelProfile>,
    loaded: Mutex<Vec<String>>,
    provider: Arc<dyn InferenceProvider>,
    budget_gb: f64,
}

impl MockModelHost {
    fn new(tmp: &Path, provider: Arc<dyn InferenceProvider>, budget_gb: f64) -> Self {
        let models_dir = tmp.join("models");
        seed_fixture_models(&models_dir);
        let registry = ModelRegistry::new(make_test_models_config(), models_dir, None, None);
        let mut profiles = HashMap::new();
        for (idx, id) in ["small", "coding", "reasoning"].iter().enumerate() {
            profiles.insert(
                (*id).to_string(),
                ModelProfile {
                    vram_gb: Some(2.0 + idx as f64),
                    warmup_s: Some(0.1),
                    vram_source: Some("profiled".into()),
                    ttft_ms: Some(20.0),
                    tok_s: Some(60.0 - idx as f64 * 10.0),
                    prompt_tok_s: Some(300.0),
                    load_s: Some(1.5),
                    ctx: Some(8192),
                    gpu_layers: Some(99),
                    completion_tokens: Some(128),
                    measured_at: Some(0.0),
                    runtime_build: Some(String::new()),
                },
            );
        }
        Self {
            registry,
            profiles,
            loaded: Mutex::new(Vec::new()),
            provider,
            budget_gb,
        }
    }
}

#[async_trait]
impl ModelHost for MockModelHost {
    fn list_models(&self) -> Vec<ModelRecord> {
        self.registry.list()
    }

    fn get_model(&self, model_id: &str) -> Result<ModelRecord, CoreError> {
        self.registry.get(model_id)
    }

    fn profile(&self, model_id: &str) -> Option<ModelProfile> {
        self.profiles.get(model_id).cloned()
    }

    fn vram_needed(&self, rec: &ModelRecord) -> (f64, String) {
        let v = self
            .profiles
            .get(rec.id())
            .and_then(|p| p.vram_gb)
            .unwrap_or(2.0);
        (v, "profiled".to_string())
    }

    fn vram_committed(&self, exclude: Option<&str>) -> f64 {
        let loaded = self.loaded.lock().unwrap();
        loaded
            .iter()
            .filter(|id| exclude != Some(id.as_str()))
            .filter_map(|id| self.profiles.get(id))
            .filter_map(|p| p.vram_gb)
            .sum()
    }

    fn vram_budget_gb(&self) -> f64 {
        self.budget_gb
    }

    fn loaded_ids(&self) -> Vec<String> {
        self.loaded.lock().unwrap().clone()
    }

    fn is_loaded(&self, model_id: &str) -> bool {
        self.loaded.lock().unwrap().iter().any(|x| x == model_id)
    }

    fn provider(&self) -> Arc<dyn InferenceProvider> {
        Arc::clone(&self.provider)
    }

    async fn load(&self, model_id: &str) -> Result<f64, CoreError> {
        let rec = self.get_model(model_id)?;
        self.provider
            .load(
                &rec,
                LoadOptions {
                    ctx: rec.spec.ctx,
                    gpu_layers: 99,
                },
            )
            .await?;
        let mut loaded = self.loaded.lock().unwrap();
        if !loaded.iter().any(|x| x == model_id) {
            loaded.push(model_id.to_string());
        }
        Ok(0.1)
    }

    async fn unload(&self, model_id: &str) -> Result<(), CoreError> {
        self.provider.unload(model_id).await?;
        self.loaded.lock().unwrap().retain(|x| x != model_id);
        Ok(())
    }
}

struct TestToolHost {
    runner: Arc<ToolRunner>,
}

#[async_trait]
impl ToolExecutor for TestToolHost {
    fn schemas(&self, groups: Option<&HashSet<String>>) -> Vec<Value> {
        self.runner.schemas(groups)
    }

    fn system_note(&self) -> String {
        self.runner.system_note()
    }

    async fn execute(
        &self,
        name: &str,
        args: Value,
        context: Option<Value>,
        user_initiated: bool,
    ) -> Result<ToolExecutionOutput, CoreError> {
        self.runner
            .execute(name, args, context, user_initiated)
            .await
    }

    fn max_output_chars(&self) -> usize {
        self.runner.max_output_chars()
    }

    fn max_tool_steps(&self) -> usize {
        self.runner.max_tool_steps()
    }
}

impl ToolHost for TestToolHost {
    fn as_executor(&self) -> &dyn ToolExecutor {
        self
    }

    fn set_focus(&self, folder: Option<&str>) {
        self.runner.set_focus(folder.map(str::to_string));
    }

    fn images_ready(&self) -> bool {
        false
    }

    fn path_exists(&self, rel_path: &str) -> bool {
        self.runner
            .guard()
            .resolve(rel_path, false)
            .map(|p| p.exists())
            .unwrap_or(false)
    }
}

fn make_sample_model_costs() -> HashMap<String, ModelCost> {
    let mut map = HashMap::new();
    map.insert(
        "small".to_string(),
        ModelCost {
            id: "small".to_string(),
            name: "Small 1.7B".to_string(),
            capability: 1.7,
            vram_gb: 2.0,
            prefill_tps: 500.0,
            gen_tps: 100.0,
            load_s: 1.0,
            ctx: 8192,
        },
    );
    map.insert(
        "coding".to_string(),
        ModelCost {
            id: "coding".to_string(),
            name: "Coding 4B".to_string(),
            capability: 4.0,
            vram_gb: 3.5,
            prefill_tps: 300.0,
            gen_tps: 60.0,
            load_s: 2.0,
            ctx: 16384,
        },
    );
    map.insert(
        "reasoning".to_string(),
        ModelCost {
            id: "reasoning".to_string(),
            name: "Reasoning 8B".to_string(),
            capability: 8.0,
            vram_gb: 6.0,
            prefill_tps: 180.0,
            gen_tps: 35.0,
            load_s: 3.5,
            ctx: 16384,
        },
    );
    map
}

// ===============================================================================================
// 1. GreedyRouter, CostRouter Registry, ResidencyPolicies & RoutingStats (`test_routing.py`)
// ===============================================================================================

#[test]
fn greedy_router_plans_simulates_and_tracks_routing_stats() {
    assert!((capability_of(Some("1.7B"), None) - 1.7).abs() < 1e-6);
    assert!((capability_of(Some("4B"), None) - 4.0).abs() < 1e-6);
    assert!((capability_of(Some("8B"), None) - 8.0).abs() < 1e-6);
    assert!(capability_of(None, Some(4_000_000_000)) > 1.0);

    // Registry exposes built-in routers & policies with descriptions, and falls back gracefully.
    assert_eq!(router_names(), vec!["static", "greedy"]);
    assert_eq!(describe_routers().len(), 2);
    assert_eq!(resolve_router("static"), "static");
    assert_eq!(resolve_router("greedy"), "greedy");
    assert_eq!(resolve_router("adaptive"), "greedy");
    assert_eq!(policy_names(), vec!["lru", "static"]);
    assert_eq!(describe_policies().len(), 2);

    let costs = make_sample_model_costs();
    let router = GreedyRouter::new(costs.clone(), 8.0, false);

    let step_coding = StepDemand::new("s1", "Write code", "coding", "coding", 1000.0, 300.0);
    let step_reason = StepDemand::new("s2", "Analyze", "analysis", "reasoning", 2000.0, 500.0);

    // Eligible respects allow_downgrade=false
    let elig_coding = router.cost_model().eligible(&step_coding);
    assert!(elig_coding.contains(&"coding".to_string()));
    assert!(elig_coding.contains(&"reasoning".to_string()));
    assert!(!elig_coding.contains(&"small".to_string()));

    // Greedy plan picks fast models and respects PREFER_OWN_S
    const {
        assert!(PREFER_OWN_S > 0.0);
    }
    let plan = router
        .plan(&[step_coding.clone(), step_reason.clone()], &[], None)
        .unwrap();
    assert_eq!(plan.choices.len(), 2);

    // Fixed assignment overrides router choice
    let mut fixed = HashMap::new();
    fixed.insert(0usize, "reasoning".to_string());
    let fixed_plan = router
        .plan(std::slice::from_ref(&step_coding), &[], Some(&fixed))
        .unwrap();
    assert_eq!(fixed_plan.choices[0].model_id, "reasoning");

    // Infeasible tight budget fails unless allow_downgrade = true
    let tight = GreedyRouter::new(costs.clone(), 4.0, false);
    assert!(tight
        .plan(std::slice::from_ref(&step_reason), &[], None)
        .is_err());

    let downgraded = GreedyRouter::new(costs.clone(), 4.0, true).with_downgrade_penalty(1.5);
    let dg_plan = downgraded
        .plan(std::slice::from_ref(&step_reason), &[], None)
        .unwrap();
    assert_ne!(dg_plan.choices[0].model_id, "reasoning");

    // Decide explains choice and ranks candidates
    let decision = router
        .decide(&[step_coding.clone(), step_reason.clone()], &[])
        .unwrap();
    assert_eq!(decision.preferred, "coding");
    assert!(!decision.candidates.is_empty());

    // Simulate residency policies (Static, LRU)
    let assignment = vec![
        "coding".to_string(),
        "reasoning".to_string(),
        "coding".to_string(),
    ];
    let static_sim = simulate(
        &costs,
        &[
            step_coding.clone(),
            step_reason.clone(),
            step_coding.clone(),
        ],
        &assignment,
        &[],
        &StaticPolicy,
        12.0,
    )
    .unwrap();
    assert_eq!(static_sim.switches(), 3);

    let lru_roomy = simulate(
        &costs,
        &[
            step_coding.clone(),
            step_reason.clone(),
            step_coding.clone(),
        ],
        &assignment,
        &[],
        &LruPolicy,
        12.0,
    )
    .unwrap();
    assert!(lru_roomy.switches() <= 2);

    // Constrained 7 GB budget must evict coding when reasoning (6.0) loads under LRU
    let lru_tight = simulate(
        &costs,
        &[
            step_coding.clone(),
            step_reason.clone(),
            step_coding.clone(),
        ],
        &assignment,
        &[],
        &LruPolicy,
        7.0,
    )
    .unwrap();
    assert!(lru_tight.choices.iter().any(|c| !c.evicted.is_empty()));
    assert_eq!(make_policy("static").name(), "static");
    assert_eq!(make_policy("lru").name(), "lru");
    assert_eq!(make_policy("workflow").name(), "lru");
    assert_eq!(make_policy("unknown").name(), "lru");

    // RoutingStats EMA & persistence
    let tmp = TempDir::new("routing_stats");
    let stats_path = tmp.path().join("routing_stats.json");
    let stats = RoutingStats::new(Some(stats_path.clone()));
    assert_eq!(
        stats.demand("unseen"),
        (DEFAULT_PROMPT_TOKENS, DEFAULT_COMPLETION_TOKENS)
    );

    // Below min thresholds (prompt < 128, completion < 16) -> entry exists with None tps
    stats.observe_generation("coding", 64, 8, 1.0, 1.0);
    let m0 = stats.model_stat("coding").unwrap();
    assert!(m0.gen_tps.is_none());
    assert!(m0.prefill_tps.is_none());
    assert_eq!(m0.gen_n, 0);

    // Valid observations use EMA ALPHA=0.3
    stats.observe_generation("coding", 256, 50, 1.0, 1.0);
    let m1 = stats.model_stat("coding").unwrap();
    assert_eq!(m1.gen_tps, Some(50.0));
    assert_eq!(m1.prefill_tps, Some(256.0));
    stats.observe_generation("coding", 256, 100, 1.0, 1.0);
    let m2 = stats.model_stat("coding").unwrap();
    let expected_gen = ((1.0 - ALPHA) * 50.0 + ALPHA * 100.0).round();
    assert!((m2.gen_tps.unwrap() - expected_gen).abs() < 1.0);

    // Load <= 0.05s ignored
    stats.observe_load("coding", 0.01);
    assert_eq!(stats.model_stat("coding").unwrap().load_n, 0);
    stats.observe_load("coding", 2.5);
    assert_eq!(stats.model_stat("coding").unwrap().load_s, Some(2.5));

    stats.observe_step("analysis", 1500, 300);
    assert_eq!(stats.demand("analysis"), (1500.0, 300.0));

    // Reload from disk preserves stats, reset clears
    let reloaded = RoutingStats::new(Some(stats_path));
    assert_eq!(reloaded.demand("analysis"), (1500.0, 300.0));
    reloaded.reset();
    assert!(reloaded.snapshot().models.is_empty());
    assert!(reloaded.snapshot().agents.is_empty());
}

// ===============================================================================================
// 2. ChatRouter (`test_chat_router.py`)
// ===============================================================================================

#[test]
fn chat_router_classifies_and_routes_conversations() {
    let (tier_hi, _) = classify("Hi!", false);
    assert_eq!(tier_hi, "small");

    let (tier_tools, _) = classify("Check the workspace files", true);
    assert_ne!(tier_tools, "small");

    let (tier_code, _) = classify(
        "Write a Python function to parse CSV with ```python\nimport csv\n```",
        false,
    );
    assert_eq!(tier_code, "coding");

    let (tier_reason, _) = classify(
        "Compare the architecture tradeoffs and derive the complexity bound step by step",
        false,
    );
    assert_eq!(tier_reason, "reasoning");

    let all: HashSet<String> = ["small", "coding", "reasoning"]
        .into_iter()
        .map(String::from)
        .collect();
    let empty: HashSet<String> = HashSet::new();

    let dec_fast = route_chat("hello there", &all, &empty, false).unwrap();
    assert_eq!(dec_fast.model_id, "small");

    let dec_code = route_chat("fix this rust function compile error", &all, &empty, false).unwrap();
    assert_eq!(dec_code.model_id, "coding");

    let dec_reason = route_chat(
        "analyze why concurrency deadlocks happen and compare locks",
        &all,
        &empty,
        false,
    )
    .unwrap();
    assert_eq!(dec_reason.model_id, "reasoning");

    let only_coding: HashSet<String> = ["coding".to_string()].into_iter().collect();
    let dec_fallback = route_chat("Hi!", &only_coding, &only_coding, false).unwrap();
    assert_eq!(dec_fallback.model_id, "coding");

    assert!(route_chat("Hi!", &empty, &empty, false).is_err());
}

// ===============================================================================================
// 3. LlamaCppProvider (`test_llama_provider.py`)
// ===============================================================================================

#[test]
fn llama_provider_args_wire_messages_think_parser_and_args_parsing() {
    let tmp = TempDir::new("llama");
    let rt = RuntimeConfig {
        llama_server: "/nonexistent/llama-server".into(),
        host: "127.0.0.1".into(),
        base_port: 8801,
        gpu_layers: 99,
        flash_attn: true,
        threads: 6,
        batch_size: 256,
        ..RuntimeConfig::default()
    };
    let prov = LlamaCppProvider::new(rt, tmp.path().join("logs"));
    let (avail, msg) = prov.availability();
    assert!(!avail);
    assert!(!msg.is_empty());

    let model_dir = tmp.path().join("models");
    seed_fixture_models(&model_dir);
    let reg = ModelRegistry::new(make_test_models_config(), model_dir, None, None);
    let rec = reg.get("coding").unwrap();

    let args = prov.build_args(
        &rec,
        LoadOptions {
            ctx: 4096,
            gpu_layers: 42,
        },
        8805,
    );
    assert!(args
        .windows(2)
        .any(|w| w[0] == "--model" && w[1].ends_with("small.gguf")));
    assert!(args.windows(2).any(|w| w == ["--port", "8805"]));
    assert!(args.windows(2).any(|w| w == ["--ctx-size", "4096"]));
    assert!(args.windows(2).any(|w| w == ["--n-gpu-layers", "42"]));
    assert!(args.windows(2).any(|w| w[1] == "6"));
    assert!(args.windows(2).any(|w| w[1] == "256"));
    assert!(args.iter().any(|a| a == "-fa" || a == "--flash-attn"));

    // Wire message serialization
    let tc = ChatToolCall {
        id: "call_1".into(),
        name: "read_file".into(),
        arguments: json!({"path": "a.txt"}),
    };
    let assistant_msg = ChatMessage::assistant("thinking", Some(vec![tc]));
    let wired = LlamaCppProvider::wire_message(&assistant_msg);
    assert_eq!(wired["role"], "assistant");
    assert_eq!(wired["tool_calls"][0]["function"]["name"], "read_file");

    let tool_msg = ChatMessage::tool("call_1", "read_file", r#"{"ok":true}"#);
    let wired_tool = LlamaCppProvider::wire_message(&tool_msg);
    assert_eq!(wired_tool["role"], "tool");
    assert_eq!(wired_tool["tool_call_id"], "call_1");

    // ThinkTagParser streaming across tag splits
    let mut parser = ThinkTagParser::new();
    let mut r_all = String::new();
    let mut c_all = String::new();
    for piece in ["<thi", "nk>step 1 ", "step 2</thi", "nk>Final answer"] {
        let (content, reasoning) = parser.push(piece);
        c_all.push_str(&content);
        r_all.push_str(&reasoning);
    }
    let (tail_c, tail_r) = parser.finish();
    c_all.push_str(&tail_c);
    r_all.push_str(&tail_r);
    assert_eq!(r_all, "step 1 step 2");
    assert_eq!(c_all, "Final answer");

    // Unclosed think tag flushes cleanly on finish()
    let mut parser2 = ThinkTagParser::new();
    let (c1, r1) = parser2.push("<think>partial reasoning");
    let (c2, r2) = parser2.finish();
    assert_eq!(format!("{r1}{r2}"), "partial reasoning");
    assert_eq!(format!("{c1}{c2}"), "");

    // parse_arguments
    assert_eq!(parse_arguments(&json!({"a": 1})), json!({"a": 1}));
    assert_eq!(parse_arguments(&json!(r#"{"x":2}"#)), json!({"x": 2}));
    assert_eq!(parse_arguments(&json!("   ")), json!({}));
    assert_eq!(
        parse_arguments(&json!("{bad json")),
        json!({"_raw": "{bad json"})
    );
}

// ===============================================================================================
// 4. Workflow DAG & Scheduler (`test_workflow.py`)
// ===============================================================================================

#[test]
fn workflow_dag_validation_and_scheduler_order() {
    let agent_ids = vec!["data".into(), "analysis".into(), "writing".into()];
    let raw_steps = vec![
        json!({
            "id": "s1",
            "title": "Step A",
            "short": "A",
            "agent": "data",
            "instructions": "Load data",
            "depends_on": [],
            "checkpoint": false
        }),
        json!({
            "id": "s2",
            "title": "Step B",
            "short": "B",
            "agent": "analysis",
            "instructions": "Analyze",
            "depends_on": ["s1"],
            "checkpoint": false
        }),
        json!({
            "id": "s3",
            "title": "Step C",
            "short": "C",
            "agent": "writing",
            "instructions": "Summarize",
            "depends_on": ["s2"],
            "checkpoint": false
        }),
    ];
    let steps = build_steps(&raw_steps, &agent_ids, "data", 6, None).unwrap();
    let mut wf = new_workflow("conv_1", "msg_1", "Analyze dataset", true, vec![], None);
    wf.steps = steps;

    assert_eq!(ready_steps(&wf).len(), 1);
    assert_eq!(ready_steps(&wf)[0].id, "s1");
    assert_eq!(sink_steps(&wf).len(), 1);
    assert_eq!(sink_steps(&wf)[0].id, "s3");

    let order = run_order(&wf, None, None, None);
    let order_ids: Vec<&str> = order.iter().map(|s| s.id.as_str()).collect();
    assert_eq!(order_ids, vec!["s1", "s2", "s3"]);
    assert_eq!(next_step(&wf, None, None).unwrap().id, "s1");
    assert!(!blocked(&wf));

    // Complete step s1 -> s2 becomes ready; fail step s2 -> s3 becomes blocked
    wf.steps[0].status = StepStatus::Done;
    assert_eq!(next_step(&wf, None, None).unwrap().id, "s2");
    wf.steps[1].status = StepStatus::Failed;
    assert!(next_step(&wf, None, None).is_none());
    assert!(blocked(&wf));

    // Reject empty steps and cycles
    assert!(build_steps(&[], &agent_ids, "data", 6, None).is_err());
    // Back-edges/cycles are stripped in step order so build_steps always returns a valid DAG
    let cycle = vec![
        json!({"id": "x", "title": "X", "agent": "data", "instructions": "X", "depends_on": ["y"]}),
        json!({"id": "y", "title": "Y", "agent": "data", "instructions": "Y", "depends_on": ["x"]}),
    ];
    let cyc_steps = build_steps(&cycle, &agent_ids, "data", 6, None).unwrap();
    assert!(cyc_steps[0].depends_on.is_empty());
    assert_eq!(cyc_steps[1].depends_on, vec!["s1".to_string()]);

    // max_steps caps built step count
    let capped = build_steps(&raw_steps, &agent_ids, "data", 2, None).unwrap();
    assert_eq!(capped.len(), 2);
}

// ===============================================================================================
// 5. ChatService & AgentLoop (`test_chat.py` & `test_chat_tools.py`)
// ===============================================================================================

#[tokio::test]
async fn chat_service_streams_routes_uses_tools_cancels_and_respects_busy_gpu() {
    let tmp = TempDir::new("chat_service");
    let bus = EventBus::new(64);
    let sub = bus.subscribe();

    let fake = FakeProvider::new();
    // Reply 1: direct auto-routed chat reply
    fake.push_reply(ScriptedReply::text("Hello from small model!"));
    // Reply 2: continuation turn
    fake.push_reply(ScriptedReply::text("Follow-up answer."));
    // Reply 3+4: tool-calling chat turn (read_file -> final response)
    fake.push_reply(ScriptedReply::tool_call(
        "tc_read_1",
        "read_file",
        json!({"path": "notes.txt"}),
    ));
    fake.push_reply(ScriptedReply::text("File contents say hello world."));

    let recorder = Arc::new(RecordingProvider::new(fake.clone()));
    let host = Arc::new(MockModelHost::new(tmp.path(), recorder.clone(), 12.0));
    let store =
        Arc::new(ConversationStore::open(tmp.path().join("data").join("orqis.db")).unwrap());

    let ws_dir = tmp.path().join("workspace");
    fs::create_dir_all(&ws_dir).unwrap();
    fs::write(ws_dir.join("notes.txt"), "hello world\n").unwrap();
    let tools_runner = Arc::new(ToolRunner::new(
        tmp.path().join("data").join("tools.json"),
        tmp.path().join("data"),
        Some(bus.clone()),
    ));
    tools_runner
        .add_root(&ws_dir.to_string_lossy(), FolderMode::Readwrite)
        .unwrap();
    let tools_host: Arc<dyn ToolHost> = Arc::new(TestToolHost {
        runner: tools_runner,
    });

    let chat = ChatService::new(host.clone(), store.clone(), bus.clone(), Some(tools_host));

    // 1. Auto-routed quick chat
    let resp = chat
        .start(ChatRequest {
            text: "Hi!".into(),
            conversation_id: None,
            model: "auto".into(),
            thinking: false,
            tools: false,
            attachments: vec![],
            project_id: None,
        })
        .await
        .unwrap();
    assert_eq!(resp.model_id.as_deref(), Some("small"));

    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    while chat.active().is_some() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let msgs = store.messages(&resp.conversation_id).unwrap();
    assert_eq!(msgs.len(), 2);
    assert_eq!(msgs[0].role, "user");
    assert_eq!(msgs[1].content, "Hello from small model!");

    // 2. Continuation preserves conversation history
    let resp2 = chat
        .start(ChatRequest {
            text: "Explain more about Rust lifetimes and why borrow checking matters".into(),
            conversation_id: Some(resp.conversation_id.clone()),
            model: "coding".into(),
            thinking: false,
            tools: false,
            attachments: vec![],
            project_id: None,
        })
        .await
        .unwrap();
    assert_eq!(resp2.conversation_id, resp.conversation_id);
    while chat.active().is_some() && tokio::time::Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let calls = recorder.calls();
    assert!(calls.len() >= 2);
    assert!(calls[1].1.len() >= 3);

    // 3. Tool-calling chat turn
    let resp3 = chat
        .start(ChatRequest {
            text: "Read notes.txt and tell me what it says".into(),
            conversation_id: None,
            model: "coding".into(),
            thinking: false,
            tools: true,
            attachments: vec![],
            project_id: None,
        })
        .await
        .unwrap();
    let deadline3 = tokio::time::Instant::now() + Duration::from_secs(5);
    while chat.active().is_some() && tokio::time::Instant::now() < deadline3 {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let msgs3 = store.messages(&resp3.conversation_id).unwrap();
    let assistant3 = msgs3.iter().rfind(|m| m.role == "assistant").unwrap();
    assert_eq!(assistant3.content, "File contents say hello world.");
    assert!(!assistant3.tool_calls.as_ref().unwrap().is_empty());

    // 4. GPU busy check prevents start
    chat.set_gpu_busy_check(Arc::new(|| true));
    let busy_err = chat
        .start(ChatRequest {
            text: "hello".into(),
            conversation_id: None,
            model: "small".into(),
            thinking: false,
            tools: false,
            attachments: vec![],
            project_id: None,
        })
        .await;
    assert!(matches!(busy_err, Err(CoreError::Busy(_))));

    // 5. Cancellation stops active delayed stream
    chat.set_gpu_busy_check(Arc::new(|| false));
    let slow_fake = FakeProvider::new().with_delay(Duration::from_millis(80));
    slow_fake.push_reply(ScriptedReply {
        chunks: (0..20)
            .map(|i| ScriptedChunk {
                content: format!("word{i} "),
                ..Default::default()
            })
            .collect(),
    });
    let slow_host = Arc::new(MockModelHost::new(
        &tmp.path().join("slow_host"),
        Arc::new(slow_fake),
        12.0,
    ));
    let slow_chat = ChatService::new(slow_host, store.clone(), bus.clone(), None);
    let resp4 = slow_chat
        .start(ChatRequest {
            text: "long reply".into(),
            conversation_id: None,
            model: "small".into(),
            thinking: false,
            tools: false,
            attachments: vec![],
            project_id: None,
        })
        .await
        .unwrap();
    tokio::time::sleep(Duration::from_millis(60)).await;
    assert!(slow_chat.cancel(Some(&resp4.message_id)).await);
    let cancel_deadline = tokio::time::Instant::now() + Duration::from_secs(3);
    while slow_chat.active().is_some() && tokio::time::Instant::now() < cancel_deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    // Drain bus and verify chat events emitted
    let mut seen_types = HashSet::new();
    while let Some(ev) = sub.try_recv() {
        seen_types.insert(ev.event_type);
    }
    assert!(seen_types.contains("chat.started"));
    assert!(seen_types.contains("chat.delta"));
    assert!(seen_types.contains("chat.done"));
}

#[tokio::test]
async fn agent_loop_handles_tool_errors_denials_and_max_rounds() {
    let tmp = TempDir::new("agent_loop");
    let bus = EventBus::new(64);
    let tools = Arc::new(ToolRunner::new(
        tmp.path().join("tools.json"),
        tmp.path().to_path_buf(),
        Some(bus),
    ));
    tools
        .update_group(
            "fs.write",
            ToolGroupPatch {
                permission: Some(Permission::Deny),
                enabled: Some(false),
            },
        )
        .unwrap();

    let fake = FakeProvider::new();
    fake.push_reply(ScriptedReply::tool_call(
        "c1",
        "write_file",
        json!({"path": "x.txt", "content": "hi"}),
    ));
    fake.push_reply(ScriptedReply::tool_call(
        "c2",
        "nonexistent_tool",
        json!({}),
    ));
    fake.push_reply(ScriptedReply::text("Cannot write or run unknown tool."));

    let host = Arc::new(MockModelHost::new(tmp.path(), Arc::new(fake), 8.0));
    host.load("coding").await.unwrap();

    let mut msgs = vec![ChatMessage::user("try writing")];
    let mut params = ChatParams::default();
    let mut allowed = HashSet::new();
    allowed.insert("fs.write".to_string());
    allowed.insert("fs.read".to_string());
    params.tools = Some(tools.schemas(Some(&allowed)));

    let res = run_agent_loop(
        host.provider().as_ref(),
        "coding",
        &mut msgs,
        &params,
        Some(tools.as_ref()),
        &AgentLoopContext::default(),
        |_, _| {},
        |_| {},
        5,
    )
    .await
    .unwrap();

    assert!(res.content.contains("Cannot write or run unknown tool."));
    assert_eq!(res.tool_calls.len(), 2);
    assert_eq!(res.tool_calls[0].status, "denied");
    assert_eq!(res.tool_calls[1].status, "error");
}

// ===============================================================================================
// 6. AgentStore & Orchestrator (`test_orchestrator.py`)
// ===============================================================================================

#[tokio::test]
async fn agent_store_crud_and_orchestrator_runs_checkpoints_stop_retry_and_deliverables() {
    let tmp = TempDir::new("orchestrator");
    let ws = tmp.path().join("workspace");
    fs::create_dir_all(&ws).unwrap();
    fs::write(ws.join("input.csv"), "k,v\na,1\nb,2\n").unwrap();

    let bus = EventBus::new(128);
    let store =
        Arc::new(ConversationStore::open(tmp.path().join("data").join("orqis.db")).unwrap());
    let tools_runner = Arc::new(ToolRunner::new(
        tmp.path().join("data").join("tools.json"),
        tmp.path().join("data"),
        Some(bus.clone()),
    ));
    tools_runner
        .add_root(&ws.to_string_lossy(), FolderMode::Readwrite)
        .unwrap();
    tools_runner
        .update_group(
            "fs.write",
            ToolGroupPatch {
                permission: Some(Permission::Allow),
                enabled: Some(true),
            },
        )
        .unwrap();
    let tools_host: Arc<dyn ToolHost> = Arc::new(TestToolHost {
        runner: tools_runner,
    });

    // AgentStore reads configs/agents.yaml via ORQIS_CONFIG_DIR on init and reload()
    let agents = {
        let _guard = ENV_LOCK.lock().unwrap();
        let prev = std::env::var_os("ORQIS_CONFIG_DIR");
        std::env::set_var("ORQIS_CONFIG_DIR", repo_root().join("configs"));
        let a = Arc::new(AgentStore::with_bus(
            tmp.path().join("data").join("agents.json"),
            bus.clone(),
        ));
        assert!(a.get("planner").is_ok());
        assert!(!a.executors().is_empty());

        // AgentStore create / update / delete + persistence
        let created = a
            .create(AgentBody {
                name: Some("Custom Tester".into()),
                role: Some(AgentRole::Executor),
                model: Some("coding".into()),
                tools: Some(vec!["fs.read".into()]),
                description: Some("Tests things".into()),
                instructions: Some("Be accurate".into()),
                active: Some(true),
            })
            .unwrap();
        assert_eq!(a.get(&created.id).unwrap().name, "Custom Tester");
        a.update(
            &created.id,
            AgentBody {
                name: Some("Updated Tester".into()),
                role: Some(AgentRole::Executor),
                model: Some("coding".into()),
                tools: Some(vec!["fs.read".into()]),
                description: Some("Tests things".into()),
                instructions: Some("Be exact".into()),
                active: Some(true),
            },
        )
        .unwrap();
        assert_eq!(a.get(&created.id).unwrap().name, "Updated Tester");
        a.delete(&created.id).unwrap();
        assert!(a.get(&created.id).is_err());

        match prev {
            Some(v) => std::env::set_var("ORQIS_CONFIG_DIR", v),
            None => std::env::remove_var("ORQIS_CONFIG_DIR"),
        }
        a
    };
    assert!(agents.get("planner").is_ok());

    let fake = FakeProvider::new();
    // Script 1: 2-step planner run without checkpoints
    let plan_json = json!({
        "title": "Analyze CSV",
        "steps": [
            {
                "id": "s1",
                "title": "Inspect CSV",
                "short": "Inspect CSV",
                "agent": "data",
                "instructions": "Inspect input.csv",
                "depends_on": [],
                "checkpoint": false
            },
            {
                "id": "s2",
                "title": "Write summary",
                "short": "Write summary",
                "agent": "writing",
                "instructions": "Summarize results",
                "depends_on": ["s1"],
                "checkpoint": false
            }
        ]
    });
    fake.push_reply(ScriptedReply::text(plan_json.to_string()));
    fake.push_reply(ScriptedReply::text("Found 2 rows: a=1, b=2."));
    fake.push_reply(ScriptedReply::text("Summary: total 2 rows."));

    // Script 2: Checkpoint plan (approved) -> plan + step reply
    let cp_plan = json!({
        "title": "Guarded Step",
        "steps": [
            {
                "id": "s1",
                "title": "Guarded write",
                "short": "Guarded write",
                "agent": "writing",
                "instructions": "Write guarded output",
                "depends_on": [],
                "checkpoint": true
            }
        ]
    });
    fake.push_reply(ScriptedReply::text(cp_plan.to_string()));
    fake.push_reply(ScriptedReply::text("Approved report written."));

    // Script 3: Checkpoint plan (rejected) -> plan only
    fake.push_reply(ScriptedReply::text(cp_plan.to_string()));

    let host = Arc::new(MockModelHost::new(tmp.path(), Arc::new(fake), 12.0));
    let stats = RoutingStats::new(Some(tmp.path().join("data").join("routing_stats.json")));
    let orch = Orchestrator::with_deps(
        OrchestrationConfig::default(),
        Some(tmp.path().join("data").join("orchestration.json")),
        host.clone(),
        tools_host.clone(),
        agents.clone(),
        store.clone(),
        bus.clone(),
        stats,
    );

    // 1. Planner-driven run (no checkpoints)
    let started1 = orch
        .start(RunCreateBody {
            prompt: "Inspect input.csv and summarize".into(),
            conversation_id: None,
            attachments: vec![],
            approvals: Some(false),
            project_id: None,
        })
        .await
        .unwrap();
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let cur = orch.get(&started1.run.id).unwrap();
        if matches!(
            cur.status,
            RunStatus::Done | RunStatus::Failed | RunStatus::Stopped
        ) {
            assert_eq!(cur.status, RunStatus::Done, "run failed: {:?}", cur.error);
            assert_eq!(cur.steps.len(), 2);
            assert!(cur.final_output.contains("Summary: total 2 rows."));
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "timed out waiting for run 1"
        );
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    // 2. Checkpoint pause + approve resume
    let started2 = orch
        .start(RunCreateBody {
            prompt: "Guarded step".into(),
            conversation_id: None,
            attachments: vec![],
            approvals: Some(true),
            project_id: None,
        })
        .await
        .unwrap();
    let cp_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let cur = orch.get(&started2.run.id).unwrap();
        if cur.status == RunStatus::Awaiting {
            break;
        }
        assert!(tokio::time::Instant::now() < cp_deadline);
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(orch.resolve_checkpoint(&started2.run.id, "s1", true));

    let done2_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let cur = orch.get(&started2.run.id).unwrap();
        if cur.status == RunStatus::Done {
            assert_eq!(cur.final_output, "Approved report written.");
            break;
        }
        assert!(tokio::time::Instant::now() < done2_deadline);
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    // 3. Checkpoint reject -> Stopped
    let started3 = orch
        .start(RunCreateBody {
            prompt: "Rejected checkpoint".into(),
            conversation_id: None,
            attachments: vec![],
            approvals: Some(true),
            project_id: None,
        })
        .await
        .unwrap();
    while orch.get(&started3.run.id).unwrap().status != RunStatus::Awaiting {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(orch.resolve_checkpoint(&started3.run.id, "s1", false));
    while orch.active().is_some() {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(
        orch.get(&started3.run.id).unwrap().status,
        RunStatus::Stopped
    );

    // 4. Stop mid-run + Retry
    let slow_fake = FakeProvider::new().with_delay(Duration::from_millis(120));
    let single_step_plan = json!({
        "title": "Slow Task",
        "steps": [{
            "id": "s1",
            "title": "Slow step",
            "short": "Slow",
            "agent": "coding",
            "instructions": "Take time",
            "depends_on": [],
            "checkpoint": false
        }]
    });
    slow_fake.push_reply(ScriptedReply::text(single_step_plan.to_string()));
    slow_fake.push_reply(ScriptedReply {
        chunks: (0..25)
            .map(|i| ScriptedChunk {
                content: format!("chunk{i} "),
                ..Default::default()
            })
            .collect(),
    });
    slow_fake.push_reply(ScriptedReply::text("Retried and succeeded!"));
    let slow_host = Arc::new(MockModelHost::new(
        &tmp.path().join("slow_orch_host"),
        Arc::new(slow_fake),
        12.0,
    ));
    let slow_orch = Orchestrator::with_deps(
        OrchestrationConfig {
            approvals: false,
            ..OrchestrationConfig::default()
        },
        None,
        slow_host,
        tools_host,
        agents,
        store,
        bus,
        RoutingStats::new(None),
    );
    let started4 = slow_orch
        .start(RunCreateBody {
            prompt: "Long task".into(),
            conversation_id: None,
            attachments: vec![],
            approvals: Some(false),
            project_id: None,
        })
        .await
        .unwrap();
    // Wait until plan completes and step starts streaming
    let run_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let cur = slow_orch.get(&started4.run.id).unwrap();
        if cur.status == RunStatus::Running {
            break;
        }
        assert!(tokio::time::Instant::now() < run_deadline);
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    tokio::time::sleep(Duration::from_millis(120)).await;
    assert!(slow_orch.stop(&started4.run.id).await);
    while slow_orch.active().is_some() {
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert_eq!(
        slow_orch.get(&started4.run.id).unwrap().status,
        RunStatus::Stopped
    );

    slow_orch.retry(&started4.run.id).await.unwrap();
    let retry_deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        let cur = slow_orch.get(&started4.run.id).unwrap();
        if cur.status == RunStatus::Done {
            assert_eq!(cur.final_output, "Retried and succeeded!");
            break;
        }
        assert!(tokio::time::Instant::now() < retry_deadline);
        tokio::time::sleep(Duration::from_millis(15)).await;
    }

    // 5. missing_deliverables detects missing created files but ignores read files
    let missing = orch.missing_deliverables(
        "Read input.csv and saved results to report.md and input.csv is verified.",
    );
    assert_eq!(missing, vec!["report.md".to_string()]);
    fs::write(ws.join("report.md"), "ok").unwrap();
    assert!(orch
        .missing_deliverables("Saved final summary to report.md.")
        .is_empty());

    // 6. Config update & routing stats reset
    let updated_cfg = orch
        .update_config(OrchestrationPatch {
            router: Some("static".into()),
            ..Default::default()
        })
        .unwrap();
    assert_eq!(updated_cfg.router, "static");
    assert!(orch.reset_routing_stats().stats.models.is_empty());

    orch.shutdown().await;
    slow_orch.shutdown().await;
}
