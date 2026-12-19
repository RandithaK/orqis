use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use orqis_core::engine::Engine;
use orqis_core::events::EventBus;
use orqis_core::history::{ConversationStore, MessagePatch, NewMessageFields, ProjectDbPatch};
use orqis_core::inference::FakeProvider;
use orqis_core::models::gguf::{read_gguf, read_gguf_meta, GgufValue};
use orqis_core::models::{DownloadManager, ModelRegistry};
use orqis_core::resources::{FakeGpu, ModelManager, ProfileStore, ResourceMonitor};
use orqis_core::settings::SettingsStore;
use orqis_core::traits::{CoreError, InferenceProvider, ModelRecord, ModelState};
use orqis_platform::{pid_exists, NullGpu};
use orqis_protocol::{
    Attachment, FolderMode, HardwareConfig, ModelConfigPatch, ModelMeta, ModelProfile, ModelSource,
    ModelSpec, ModelsConfig, RuntimeConfig, SettingsPatch, ToolRootEntry,
};
use rusqlite::Connection;
use serde_json::json;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

static ENV_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "orqis_core_data_test_{prefix}_{}_{}",
            std::process::id(),
            uuid::Uuid::new_v4().simple()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

struct EnvGuard {
    saved: Vec<(String, Option<String>)>,
}

impl EnvGuard {
    fn new() -> Self {
        Self { saved: Vec::new() }
    }

    fn set(&mut self, key: &str, val: Option<&str>) {
        if !self.saved.iter().any(|(k, _)| k == key) {
            self.saved.push((key.to_string(), std::env::var(key).ok()));
        }
        match val {
            Some(v) => std::env::set_var(key, v),
            None => std::env::remove_var(key),
        }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        for (k, v) in self.saved.iter().rev() {
            match v {
                Some(old) => std::env::set_var(k, old),
                None => std::env::remove_var(k),
            }
        }
    }
}

fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .parent()
        .unwrap()
        .to_path_buf()
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).unwrap();
    for entry in fs::read_dir(src).unwrap().flatten() {
        let p = entry.path();
        let target = dst.join(entry.file_name());
        if p.is_dir() {
            copy_dir_recursive(&p, &target);
        } else {
            fs::copy(&p, &target).unwrap();
        }
    }
}

fn make_gguf_bytes(kv: &[(&str, GgufValue)], padding: usize) -> Vec<u8> {
    fn push_str(out: &mut Vec<u8>, s: &str) {
        let b = s.as_bytes();
        out.extend_from_slice(&(b.len() as u64).to_le_bytes());
        out.extend_from_slice(b);
    }
    let mut body = Vec::new();
    for (k, v) in kv {
        push_str(&mut body, k);
        match v {
            GgufValue::String(s) => {
                body.extend_from_slice(&8u32.to_le_bytes());
                push_str(&mut body, s);
            }
            GgufValue::U32(n) => {
                body.extend_from_slice(&4u32.to_le_bytes());
                body.extend_from_slice(&n.to_le_bytes());
            }
            GgufValue::Array(items) => {
                body.extend_from_slice(&9u32.to_le_bytes());
                body.extend_from_slice(&8u32.to_le_bytes());
                body.extend_from_slice(&(items.len() as u64).to_le_bytes());
                for it in items {
                    if let Some(s) = it.as_str() {
                        push_str(&mut body, s);
                    }
                }
            }
            _ => unreachable!(),
        }
    }
    let mut out = Vec::new();
    out.extend_from_slice(b"GGUF");
    out.extend_from_slice(&3u32.to_le_bytes());
    out.extend_from_slice(&0u64.to_le_bytes());
    out.extend_from_slice(&(kv.len() as u64).to_le_bytes());
    out.extend_from_slice(&body);
    out.resize(out.len() + padding, 0);
    out
}

fn sample_models_config() -> ModelsConfig {
    ModelsConfig {
        runtime: RuntimeConfig::default(),
        models: vec![
            ModelSpec {
                id: "small".to_string(),
                name: "Small".to_string(),
                file: "small.gguf".to_string(),
                source: None,
                ctx: 8192,
                caps: vec!["fast".to_string()],
                ollama_tag: None,
            },
            ModelSpec {
                id: "big".to_string(),
                name: "Big".to_string(),
                file: "big.gguf".to_string(),
                source: None,
                ctx: 16384,
                caps: vec!["reasoning".to_string()],
                ollama_tag: None,
            },
            ModelSpec {
                id: "missing".to_string(),
                name: "Missing".to_string(),
                file: "missing.gguf".to_string(),
                source: Some(ModelSource {
                    repo: "acme/missing-GGUF".to_string(),
                    file: "missing.gguf".to_string(),
                }),
                ctx: 8192,
                caps: vec![],
                ollama_tag: None,
            },
        ],
    }
}

fn seed_fixture_models(dir: &Path) {
    let fixtures = repo_root().join("tests").join("fixtures").join("models");
    fs::create_dir_all(dir).unwrap();
    fs::copy(fixtures.join("small.gguf"), dir.join("small.gguf")).unwrap();
    fs::copy(fixtures.join("big.gguf"), dir.join("big.gguf")).unwrap();
}

// ===============================================================================================
// 1. GGUF (`test_gguf.py`)
// ===============================================================================================

#[test]
fn gguf_reads_fixtures_skips_big_arrays_and_rejects_bad_files() {
    let fixtures = repo_root().join("tests").join("fixtures").join("models");

    let small = read_gguf(&fixtures.join("small.gguf"), 64).unwrap();
    assert_eq!(small.architecture(), Some("qwen3"));
    assert_eq!(small.quantization().as_deref(), Some("Q8_0"));
    assert_eq!(small.context_length(), Some(32768));
    assert_eq!(small.block_count(), Some(28));
    assert_eq!(small.size_label(), Some("1.7B"));

    let big = read_gguf(&fixtures.join("big.gguf"), 64).unwrap();
    assert_eq!(big.architecture(), Some("qwen3"));
    assert_eq!(big.context_length(), Some(40960));
    assert_eq!(big.block_count(), Some(36));
    assert_eq!(big.size_label(), Some("8B"));
    assert_eq!(
        big.get("tokenizer.ggml.tokens"),
        Some(&GgufValue::SkippedArray(500))
    );

    let meta = read_gguf_meta(&fixtures.join("big.gguf")).unwrap();
    assert_eq!(meta.quantization.as_deref(), Some("Q4_K_M"));
    assert_eq!(meta.head_dim, Some(128));
    assert_eq!(meta.kv_heads, Some(8));

    let tmp = TempDir::new("gguf");
    let non_gguf = tmp.0.join("bad.gguf");
    fs::write(&non_gguf, b"not-gguf-at-all").unwrap();
    assert!(read_gguf(&non_gguf, 64).is_err());

    let trunc = tmp.0.join("trunc.gguf");
    let full = fs::read(fixtures.join("big.gguf")).unwrap();
    fs::write(&trunc, &full[..40]).unwrap();
    assert!(read_gguf(&trunc, 64).is_err());
}

// ===============================================================================================
// 2. ModelRegistry (`test_registry.py`)
// ===============================================================================================

#[test]
fn registry_discovers_models_persists_overrides_emits_events_and_keeps_state() {
    let tmp = TempDir::new("registry");
    let model_dir = tmp.0.join("models");
    seed_fixture_models(&model_dir);

    let custom_bytes = make_gguf_bytes(
        &[
            ("general.architecture", GgufValue::String("qwen3".into())),
            ("general.size_label", GgufValue::String("4B".into())),
            ("general.file_type", GgufValue::U32(15)),
            ("qwen3.context_length", GgufValue::U32(40960)),
            ("qwen3.block_count", GgufValue::U32(36)),
            ("qwen3.attention.head_count", GgufValue::U32(32)),
            ("qwen3.attention.head_count_kv", GgufValue::U32(8)),
            ("qwen3.embedding_length", GgufValue::U32(4096)),
        ],
        128,
    );
    fs::write(model_dir.join("My Custom-Model.Q4.gguf"), custom_bytes).unwrap();

    let bus = EventBus::default();
    let sub = bus.subscribe();
    let overrides_path = tmp.0.join("model_overrides.json");
    let reg = ModelRegistry::new(
        sample_models_config(),
        model_dir.clone(),
        Some(bus),
        Some(overrides_path.clone()),
    );

    let by_id: BTreeMap<String, ModelRecord> = reg
        .list()
        .into_iter()
        .map(|r| (r.id().to_string(), r))
        .collect();
    assert_eq!(by_id.len(), 4);
    assert!(by_id.contains_key("my-custom-model-q4"));
    assert!(by_id["small"].installed());
    assert_eq!(by_id["small"].state, ModelState::OnDemand);
    assert!(!by_id["missing"].installed());
    assert_eq!(by_id["missing"].state, ModelState::NotInstalled);
    assert!(!by_id["my-custom-model-q4"].configured);
    assert_eq!(by_id["big"].meta.quantization.as_deref(), Some("Q4_K_M"));
    assert_eq!(by_id["big"].meta.head_dim, Some(128));

    // Overrides persist and ctx is clamped to trained ctx (40960)
    reg.set_override(
        "big",
        ModelConfigPatch {
            ctx: Some(100_000),
            gpu_layers: Some(20),
        },
    )
    .unwrap();
    assert_eq!(reg.get("big").unwrap().ctx(), 40960);

    let reg2 = ModelRegistry::new(
        sample_models_config(),
        model_dir,
        None,
        Some(overrides_path),
    );
    assert_eq!(reg2.get("big").unwrap().gpu_layers(99), 20);

    // State changes emit model.state and refresh preserves runtime state
    reg.set_state("small", ModelState::Loaded, None).unwrap();
    let mut types = Vec::new();
    while let Some(ev) = sub.try_recv() {
        types.push(ev.event_type);
    }
    assert_eq!(types.last().map(String::as_str), Some("model.state"));

    reg.refresh();
    assert_eq!(reg.get("small").unwrap().state, ModelState::Loaded);

    // KV cache estimate check: 2 * 36 * 8 * 128 * 16384 * 2 / 1024^3 == 2.25 GiB
    let meta = ModelMeta {
        layers: Some(36),
        kv_heads: Some(8),
        head_dim: Some(128),
        ..Default::default()
    };
    assert!((meta.kv_cache_gb(16384, 2.0).unwrap() - 2.25).abs() < 1e-6);
    assert!(ModelMeta::default().kv_cache_gb(1024, 2.0).is_none());
}

// ===============================================================================================
// 3. ModelManager (`test_manager.py`)
// ===============================================================================================

fn make_manager(
    tmp: &Path,
    budget: f64,
    provider: Arc<FakeProvider>,
) -> (ModelManager, ModelRegistry, EventBus) {
    let model_dir = tmp.join("models");
    seed_fixture_models(&model_dir);
    let bus = EventBus::default();
    let reg = ModelRegistry::new(
        sample_models_config(),
        model_dir,
        Some(bus.clone()),
        Some(tmp.join("o.json")),
    );
    let mgr = ModelManager::new(
        provider,
        RuntimeConfig::default(),
        HardwareConfig {
            vram_budget_gb: budget,
            ..Default::default()
        },
        ProfileStore::new(tmp.join("p.json")),
        Some(bus.clone()),
    );
    mgr.sync_from_registry(&reg);
    (mgr, reg, bus)
}

#[tokio::test]
async fn model_manager_load_unload_budgets_profiles_and_reconcile() {
    let tmp = TempDir::new("manager");
    let provider = Arc::new(FakeProvider::new());
    let (mgr, _reg, _bus) = make_manager(&tmp.0, 8.0, provider.clone());

    // Load & unload
    mgr.load("small").await.unwrap();
    assert_eq!(mgr.state_of("small"), Some(ModelState::Loaded));
    assert_eq!(provider.loaded_options("small").unwrap().ctx, 8192);
    assert_eq!(mgr.loaded_ids(), vec!["small"]);
    assert!(mgr.last_warmup_s("small").is_some());
    assert!(mgr.last_load_s("small").unwrap() >= mgr.last_warmup_s("small").unwrap());

    mgr.unload("small").await.unwrap();
    assert_eq!(mgr.state_of("small"), Some(ModelState::OnDemand));
    assert!(!provider.is_loaded("small"));

    // Cannot load missing file
    let err = mgr.load("missing").await.unwrap_err();
    assert!(matches!(err, CoreError::Provider(_)));
    assert!(err.to_string().contains("downloaded"));

    // Budget blocks second model
    mgr.profiles()
        .put(
            "big",
            ModelProfile {
                vram_gb: Some(6.0),
                ctx: Some(16384),
                ..Default::default()
            },
        )
        .unwrap();
    mgr.profiles()
        .put(
            "small",
            ModelProfile {
                vram_gb: Some(2.5),
                ctx: Some(8192),
                ..Default::default()
            },
        )
        .unwrap();
    mgr.load("big").await.unwrap();
    let b_err = mgr.load("small").await.unwrap_err();
    assert!(matches!(b_err, CoreError::Budget(_)));
    assert!(b_err.to_string().contains("Unload Big"));
    assert_eq!(mgr.state_of("small"), Some(ModelState::OnDemand));
    mgr.unload("big").await.unwrap();

    // Measured profile beats estimate, falls back when ctx differs
    mgr.profiles().remove("big").unwrap();
    let big_rec = mgr.get_record("big").unwrap();
    let (est, src) = mgr.vram_needed(&big_rec);
    assert_eq!(src, "estimated");
    assert!(est > 0.0);

    mgr.profiles()
        .put(
            "big",
            ModelProfile {
                vram_gb: Some(4.2),
                ctx: Some(16384),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(mgr.vram_needed(&big_rec), (4.2, "measured"));

    mgr.profiles()
        .put(
            "big",
            ModelProfile {
                vram_gb: Some(4.2),
                ctx: Some(4096),
                ..Default::default()
            },
        )
        .unwrap();
    assert_eq!(mgr.vram_needed(&big_rec).1, "estimated");

    // Runtime-reported size gets compute margin
    mgr.profiles()
        .put(
            "big",
            ModelProfile {
                vram_gb: Some(4.0),
                ctx: Some(16384),
                vram_source: Some("runtime".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    let (need, src2) = mgr.vram_needed(&big_rec);
    assert_eq!(src2, "measured");
    assert!((need - (4.0 + RuntimeConfig::default().vram_overhead_gb)).abs() < 1e-6);

    // Native vision model gets +0.5GB image buffer headroom
    let tmp2 = TempDir::new("manager_vision");
    let mut cfg = sample_models_config();
    cfg.models[0].ollama_tag = Some("qwen3-vl:4b".to_string());
    let model_dir2 = tmp2.0.join("models");
    seed_fixture_models(&model_dir2);
    // Ollama models are stored as JSON metadata cache files at spec.file
    fs::write(
        model_dir2.join("small.gguf"),
        json!({"size_bytes": 1_000_000, "meta": {"architecture": "qwen3vl"}}).to_string(),
    )
    .unwrap();
    let reg_v = ModelRegistry::new(cfg, model_dir2, None, Some(tmp2.0.join("o.json")));
    let mgr_v = ModelManager::new(
        Arc::new(FakeProvider::new()),
        RuntimeConfig::default(),
        HardwareConfig {
            vram_budget_gb: 6.4,
            ..Default::default()
        },
        ProfileStore::new(tmp2.0.join("p.json")),
        None,
    );
    mgr_v.sync_from_registry(&reg_v);
    mgr_v
        .profiles()
        .put(
            "small",
            ModelProfile {
                vram_gb: Some(3.35),
                ctx: Some(8192),
                vram_source: Some("runtime".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    mgr_v
        .profiles()
        .put(
            "big",
            ModelProfile {
                vram_gb: Some(2.3),
                ctx: Some(16384),
                vram_source: Some("runtime".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    mgr_v.load("small").await.unwrap();
    assert!(matches!(mgr_v.load("big").await, Err(CoreError::Budget(_))));

    // Failed load sets ModelState::Error
    let tmp3 = TempDir::new("manager_fail");
    let (mgr_f, _, _) = make_manager(
        &tmp3.0,
        8.0,
        Arc::new(FakeProvider::new().with_fail_load(true)),
    );
    assert!(matches!(
        mgr_f.load("small").await,
        Err(CoreError::Provider(_))
    ));
    assert_eq!(mgr_f.state_of("small"), Some(ModelState::Error));
    assert_eq!(mgr_f.error_of("small").as_deref(), Some("boom"));

    // Reconcile detects runtime eviction
    let tmp4 = TempDir::new("manager_rec");
    let p4 = Arc::new(FakeProvider::new());
    let (mgr_r, _, bus_r) = make_manager(&tmp4.0, 20.0, p4.clone());
    let sub_r = bus_r.subscribe();
    mgr_r.load("small").await.unwrap();
    mgr_r.load("big").await.unwrap();
    p4.drop_resident("small");
    let evicted = mgr_r.reconcile().await.unwrap();
    assert_eq!(evicted, vec!["small"]);
    assert_eq!(mgr_r.state_of("small"), Some(ModelState::OnDemand));
    assert_eq!(mgr_r.state_of("big"), Some(ModelState::Loaded));
    let mut saw_evict = false;
    while let Some(ev) = sub_r.try_recv() {
        if ev.event_type == "model.evicted" && ev.data["id"] == "small" {
            saw_evict = true;
        }
    }
    assert!(saw_evict);
}

// ===============================================================================================
// 4. DownloadManager (`test_downloads.py`)
// ===============================================================================================

async fn spawn_range_http_server(
    payload: Vec<u8>,
) -> (
    String,
    Arc<Mutex<Vec<Option<String>>>>,
    tokio::task::JoinHandle<()>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let ranges = Arc::new(Mutex::new(Vec::new()));
    let ranges_clone = Arc::clone(&ranges);

    let handle = tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                break;
            };
            let payload = payload.clone();
            let ranges_inner = Arc::clone(&ranges_clone);
            tokio::spawn(async move {
                let mut buf = [0u8; 4096];
                let n = sock.read(&mut buf).await.unwrap_or(0);
                if n == 0 {
                    return;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let path = first_line.split_whitespace().nth(1).unwrap_or("/");
                let range_hdr = req
                    .lines()
                    .find(|l| l.to_ascii_lowercase().starts_with("range:"))
                    .and_then(|l| l.split_once(':'))
                    .map(|(_, v)| v.trim().to_string());
                ranges_inner.lock().unwrap().push(range_hdr.clone());

                if path == "/missing.gguf" {
                    let resp =
                        "HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n";
                    let _ = sock.write_all(resp.as_bytes()).await;
                    return;
                }

                if let Some(r) = range_hdr {
                    if let Some(start_str) =
                        r.strip_prefix("bytes=").and_then(|s| s.strip_suffix('-'))
                    {
                        if let Ok(start) = start_str.parse::<usize>() {
                            let body = &payload[start.min(payload.len())..];
                            let hdr = format!(
                                "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                                body.len()
                            );
                            let _ = sock.write_all(hdr.as_bytes()).await;
                            let _ = sock.write_all(body).await;
                            return;
                        }
                    }
                }

                let hdr = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    payload.len()
                );
                let _ = sock.write_all(hdr.as_bytes()).await;
                let _ = sock.write_all(&payload).await;
            });
        }
    });

    (format!("http://{addr}"), ranges, handle)
}

#[tokio::test]
async fn downloads_http_resume_404_and_path_traversal() {
    let payload: Vec<u8> = (0u8..=255).cycle().take(256 * 1024).collect();
    let (base_url, ranges, server_handle) = spawn_range_http_server(payload.clone()).await;

    let tmp = TempDir::new("downloads");
    let finished = Arc::new(Mutex::new(Vec::new()));
    let finished_cb = Arc::clone(&finished);

    // Ensure ORQIS_FAKE_DOWNLOAD_DIR / ORQIS_TEST_FAKES don't hijack HTTP test
    {
        let _lock = ENV_LOCK.lock().await;
        let mut guard = EnvGuard::new();
        guard.set("ORQIS_FAKE_DOWNLOAD_DIR", None);
        guard.set("ORQIS_TEST_FAKES", Some("0"));

        let mgr = DownloadManager::new(tmp.0.clone(), None).with_on_finish(Arc::new(move |st| {
            finished_cb.lock().unwrap().push(st.clone());
        }));

        // Path traversal rejected
        for bad in ["../x.gguf", "a/b.gguf", ".hidden"] {
            assert!(mgr.start("k", &format!("{base_url}/x"), bad).is_err());
        }

        // Interrupted .part download resumes with Range: bytes=1000-
        fs::write(tmp.0.join("m.gguf.part"), &payload[..1000]).unwrap();
        mgr.start("m", &format!("{base_url}/m.gguf"), "m.gguf")
            .unwrap();
        let st = mgr.wait("m").await.unwrap();
        assert_eq!(st.status, "done");
        assert_eq!(st.received, payload.len() as u64);
        assert_eq!(fs::read(tmp.0.join("m.gguf")).unwrap(), payload);
        assert!(!tmp.0.join("m.gguf.part").exists());
        assert_eq!(ranges.lock().unwrap()[0].as_deref(), Some("bytes=1000-"));

        // 404 reported cleanly
        mgr.start("err", &format!("{base_url}/missing.gguf"), "missing.gguf")
            .unwrap();
        let err_st = mgr.wait("err").await.unwrap();
        assert_eq!(err_st.status, "error");
        assert!(err_st.error.as_deref().unwrap_or("").contains("404"));
    }

    server_handle.abort();
}

// ===============================================================================================
// 5. History / SQLite (`test_history.py` + `test_events_and_storage.py` SQLite checks)
// ===============================================================================================

#[test]
fn history_roundtrip_wal_fk_pre_m4_migration_and_crash_recovery() {
    let tmp = TempDir::new("history");
    let db_path = tmp.0.join("orqis.db");
    let store = ConversationStore::open(&db_path).unwrap();

    let conv = store
        .create_conversation("Sales questions", "chat", None)
        .unwrap();
    let user_msg = store
        .add_message(
            &conv.id,
            "user",
            "What grew fastest?",
            NewMessageFields {
                attachments: Some(vec![Attachment {
                    name: "sales.csv".to_string(),
                    content: "a,b".to_string(),
                }]),
                ..Default::default()
            },
        )
        .unwrap();
    let reply = store
        .add_message(
            &conv.id,
            "assistant",
            "",
            NewMessageFields {
                model_id: Some("small".to_string()),
                status: Some("streaming".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
    store
        .update_message(
            &reply.id,
            MessagePatch::default()
                .content("Online sales.")
                .status("complete")
                .stats(Some(json!({"tok_s": 100.0}))),
        )
        .unwrap();

    let msgs = store.messages(&conv.id).unwrap();
    assert_eq!(
        msgs.iter().map(|m| m.role.as_str()).collect::<Vec<_>>(),
        vec!["user", "assistant"]
    );
    assert_eq!(msgs[0].attachments.as_ref().unwrap()[0].name, "sales.csv");
    assert_eq!(msgs[1].stats, Some(json!({"tok_s": 100.0})));
    assert_eq!(msgs[1].content, "Online sales.");

    // Search, rename, delete
    let b = store
        .create_conversation("Thesis notes", "chat", None)
        .unwrap();
    store
        .add_message(
            &b.id,
            "user",
            "Summarise the routing survey",
            NewMessageFields::default(),
        )
        .unwrap();
    let listed = store.list_conversations(None, None, 50, None).unwrap();
    assert_eq!(listed[0].id, b.id);
    let hits = store
        .list_conversations(None, Some("routing"), 50, None)
        .unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].id, b.id);

    store.rename(&conv.id, "Q3 sales").unwrap();
    assert_eq!(
        store.conversation(&conv.id).unwrap().unwrap().title,
        "Q3 sales"
    );

    // Memory cascade via foreign_keys=ON
    store
        .remember("pref", "Likes tables", &user_msg.id)
        .unwrap();
    assert_eq!(store.assistant_memories().unwrap().len(), 1);
    assert!(store.delete(&conv.id).unwrap());
    assert!(store.conversation(&conv.id).unwrap().is_none());
    assert!(store.messages(&conv.id).unwrap().is_empty());
    assert!(store.assistant_memories().unwrap().is_empty());

    // WAL + 5 tables + 3 indexes
    store.close();
    {
        let conn = Connection::open(&db_path).unwrap();
        let mode: String = conn
            .query_row("PRAGMA journal_mode", [], |r| r.get(0))
            .unwrap();
        assert_eq!(mode.to_ascii_lowercase(), "wal");
        let mut tables = Vec::new();
        let mut stmt = conn
            .prepare("SELECT name FROM sqlite_master WHERE type='table'")
            .unwrap();
        for r in stmt.query_map([], |row| row.get::<_, String>(0)).unwrap() {
            tables.push(r.unwrap());
        }
        for req in [
            "conversations",
            "messages",
            "runs",
            "projects",
            "assistant_memories",
        ] {
            assert!(tables.contains(&req.to_string()), "missing table {req}");
        }
    }

    // Startup crash recovery on interrupted streaming message
    let crash_db = tmp.0.join("crash.db");
    {
        let s1 = ConversationStore::open(&crash_db).unwrap();
        let c = s1.create_conversation("x", "chat", None).unwrap();
        s1.add_message(
            &c.id,
            "assistant",
            "partial",
            NewMessageFields {
                status: Some("streaming".to_string()),
                ..Default::default()
            },
        )
        .unwrap();
        s1.close();
        let s2 = ConversationStore::open(&crash_db).unwrap();
        assert_eq!(s2.messages(&c.id).unwrap()[0].status, "cancelled");
    }

    // Pre-M4 golden fixture migration (`tests/fixtures/orqis_data/orqis_pre_m4.db`)
    let fixtures_data = repo_root()
        .join("tests")
        .join("fixtures")
        .join("orqis_data");
    let pre_m4 = fixtures_data.join("orqis_pre_m4.db");
    let mig_db = tmp.0.join("pre_m4_copy.db");
    fs::copy(&pre_m4, &mig_db).unwrap();
    let mig_store = ConversationStore::open(&mig_db).unwrap();
    let convs = mig_store.list_conversations(None, None, 100, None).unwrap();
    assert!(!convs.is_empty());
    mig_store.close();
    {
        let conn = Connection::open(&mig_db).unwrap();
        let mut cols = Vec::new();
        let mut stmt = conn.prepare("PRAGMA table_info(messages)").unwrap();
        for r in stmt.query_map([], |row| row.get::<_, String>(1)).unwrap() {
            cols.push(r.unwrap());
        }
        assert!(cols.contains(&"tool_calls".to_string()));
    }
}

// ===============================================================================================
// 6. Lifecycle & Engine boot (`test_lifecycle.py` + `test_projects.py` settings)
// ===============================================================================================

#[tokio::test]
async fn lifecycle_child_exit_and_engine_settings_persistence() {
    // Child exit detection via pid_exists (mirrors watch_parent)
    #[cfg(unix)]
    let mut child = Command::new("true")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    #[cfg(windows)]
    let mut child = Command::new("cmd")
        .args(["/c", "exit 0"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let pid = child.id();
    let _ = child.wait();
    assert!(!pid_exists(pid));

    // Engine start/stop + SettingsStore persistence & ceiling cap
    let tmp = TempDir::new("lifecycle");
    let cfg_dir = tmp.0.join("configs");
    copy_dir_recursive(
        &repo_root().join("tests").join("fixtures").join("configs"),
        &cfg_dir,
    );
    let data_dir = tmp.0.join("data");
    let models_dir = tmp.0.join("models");
    seed_fixture_models(&models_dir);

    {
        let engine =
            Engine::create_with_dirs(cfg_dir.clone(), data_dir.clone(), models_dir.clone())
                .unwrap();
        engine.start().await;
        let view = engine
            .update_settings(SettingsPatch {
                vram_budget_gb: Some(50.0),
                ram_budget_gb: Some(16.0),
                threads: Some(4),
                batch_size: Some(256),
                gpu_layers: Some(20),
                flash_attn: Some(false),
            })
            .unwrap();
        assert_eq!(view.threads, 4);
        assert_eq!(view.batch_size, 256);
        assert_eq!(view.gpu_layers, 20);
        assert!(!view.flash_attn);
        assert_eq!(view.ram_budget_gb, 16.0);
        if let Some(ceil) = view.vram_ceiling_gb {
            assert!((view.vram_budget_gb - ceil).abs() < 1e-6);
        }
        engine.stop().await;
    }

    // SettingsStore reload applies saved values
    let reloaded = SettingsStore::new(
        data_dir.join("settings.json"),
        HardwareConfig::default(),
        RuntimeConfig::default(),
    );
    assert_eq!(reloaded.runtime().threads, 4);
    assert_eq!(reloaded.runtime().gpu_layers, 20);
    assert_eq!(reloaded.hardware().ram_budget_gb, 16.0);
}

// ===============================================================================================
// 7. Projects (`test_projects.py`)
// ===============================================================================================

#[test]
fn projects_crud_files_tree_artifacts_and_clear_history() {
    let tmp = TempDir::new("projects");
    let store = ConversationStore::open(tmp.0.join("orqis.db")).unwrap();

    let proj_dir = tmp.0.join("proj");
    fs::create_dir_all(proj_dir.join("data")).unwrap();
    fs::create_dir_all(proj_dir.join(".git")).unwrap();
    fs::create_dir_all(proj_dir.join("node_modules")).unwrap();
    fs::write(proj_dir.join("data").join("sales.csv"), "a,b\n").unwrap();
    fs::write(proj_dir.join("notes.md"), "# hi").unwrap();

    let p = store
        .create_project(
            "Churn study",
            Some(&proj_dir.to_string_lossy()),
            "",
            "Use British spelling.",
        )
        .unwrap();
    let view = store.project_view(
        p.clone(),
        &[ToolRootEntry {
            path: proj_dir.to_string_lossy().into_owned(),
            mode: FolderMode::Read,
        }],
    );
    assert!(view.folder_exists);
    assert_eq!(view.folder_mode, Some(FolderMode::Read));

    let upd = store
        .update_project(
            &p.id,
            ProjectDbPatch {
                description: Some("Q3 churn".to_string()),
                memory: Some(vec!["Revenue is in EUR".to_string()]),
                ..Default::default()
            },
        )
        .unwrap()
        .unwrap();
    assert_eq!(upd.description, "Q3 churn");
    assert_eq!(upd.memory, vec!["Revenue is in EUR"]);

    let tree = store.project_files(&p.id).unwrap().unwrap();
    assert_eq!(tree.tree.len(), 2); // .git and node_modules skipped
    assert_eq!(
        store
            .project_artifacts(&p.id)
            .unwrap()
            .unwrap()
            .artifacts
            .len(),
        0
    );

    // Deleting project keeps its conversations with project = None
    let conv = store
        .create_conversation("Project chat", "chat", Some(&p.id))
        .unwrap();
    assert_eq!(store.projects().unwrap()[0].conversation_count, Some(1));
    assert!(store.delete_project(&p.id).unwrap());
    assert!(store.project(&p.id).unwrap().is_none());
    assert!(store
        .conversation(&conv.id)
        .unwrap()
        .unwrap()
        .project
        .is_none());

    // Clearing all conversations keeps projects
    let p2 = store.create_project("Keep me", None, "", "").unwrap();
    assert_eq!(store.delete_all().unwrap(), 1);
    assert!(store
        .list_conversations(None, None, 50, None)
        .unwrap()
        .is_empty());
    assert!(store.project(&p2.id).unwrap().is_some());
}

// ===============================================================================================
// 8. ResourceMonitor (`test_monitor.py`)
// ===============================================================================================

#[tokio::test]
async fn monitor_samples_fake_and_null_gpu_and_caps_history() {
    let hw = HardwareConfig {
        gpu_index: 0,
        vram_budget_gb: 8.0,
        ram_budget_gb: 32.0,
        sample_interval_s: 0.03,
        history_len: 4,
    };

    let fake_gpu = FakeGpu::new();
    let fake_ref = fake_gpu.clone();
    let bus = EventBus::default();
    let sub = bus.subscribe();
    let mon = ResourceMonitor::with_gpu(hw.clone(), Some(bus), Box::new(fake_gpu));

    let s = mon.sample();
    assert!((0.0..=100.0).contains(&s.cpu_percent));
    assert!(s.ram_used_gb > 0.0 && s.ram_used_gb <= s.ram_total_gb);
    assert_eq!(s.gpu_util_percent, Some(42.0));
    assert_eq!(s.vram_used_gb, Some(3.5));
    assert_eq!(s.gpu_temp_c, Some(61.0));
    assert_eq!(s.gpu_processes[0].name.as_deref(), Some("llama-server.exe"));

    let info = mon.system_info();
    assert_eq!(info.gpu.as_ref().unwrap().name, "Fake RTX");
    assert!(info.cpu_threads.unwrap_or(0) >= 1);
    assert!(!info.cpu_name.is_empty());

    mon.start();
    let ev = tokio::time::timeout(Duration::from_secs(2), sub.recv())
        .await
        .unwrap()
        .unwrap();
    assert_eq!(ev.event_type, "resources.sample");
    assert_eq!(ev.data["vram_used_gb"], json!(3.5));
    tokio::time::sleep(Duration::from_millis(160)).await;
    mon.stop().await;
    assert!(mon.history().len() <= 4);
    assert!(!mon.history().is_empty());
    assert!(fake_ref.is_closed());

    let null_mon = ResourceMonitor::with_gpu(hw, None, Box::new(NullGpu));
    let ns = null_mon.sample();
    assert_eq!(ns.gpu_util_percent, None);
    assert_eq!(ns.vram_used_gb, None);
    assert!(ns.gpu_processes.is_empty());
    assert!(null_mon.system_info().gpu.is_none());
}
