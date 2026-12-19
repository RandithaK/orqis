use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};

use orqis_image_worker::pipeline::save_png;
use orqis_image_worker::tokenizer::ClipTokenizer;
use orqis_protocol::{WorkerCommand, WorkerEvent, WorkerGenerateOptions};
use serde_json::json;

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!(
            "orqis_img_worker_test_{prefix}_{}_{:?}",
            std::process::id(),
            std::thread::current().id()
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

#[test]
fn worker_ipc_protocol_handles_lifecycle_and_missing_model() {
    let bin = env!("CARGO_BIN_EXE_orqis-image-worker");
    let mut child = Command::new(bin)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn orqis-image-worker");

    let mut stdin = child.stdin.take().unwrap();
    let stdout = child.stdout.take().unwrap();
    let mut lines = BufReader::new(stdout).lines();

    let read_event =
        |lines: &mut std::io::Lines<BufReader<std::process::ChildStdout>>| -> WorkerEvent {
            let line = lines.next().expect("worker stdout EOF").expect("read line");
            serde_json::from_str(&line).unwrap_or_else(|e| panic!("bad JSON '{line}': {e}"))
        };

    // 1. Ready on startup (even without onnxruntime dylib installed)
    match read_event(&mut lines) {
        WorkerEvent::Ready { id, pid } => {
            assert!(id.is_none());
            assert_eq!(pid, child.id());
        }
        other => panic!("expected Ready, got {other:?}"),
    }

    // 2. Ping -> Pong
    let ping = serde_json::to_string(&WorkerCommand::Ping {
        id: "p1".to_string(),
    })
    .unwrap();
    writeln!(stdin, "{ping}").unwrap();
    stdin.flush().unwrap();
    assert_eq!(
        read_event(&mut lines),
        WorkerEvent::Pong {
            id: "p1".to_string(),
            loaded: None
        }
    );

    // 3. Invalid JSON emits Error and keeps worker alive
    writeln!(stdin, "{{not valid json").unwrap();
    stdin.flush().unwrap();
    match read_event(&mut lines) {
        WorkerEvent::Error { id, message } => {
            assert!(id.is_none());
            assert!(message.contains("invalid command JSON"));
        }
        other => panic!("expected Error for bad JSON, got {other:?}"),
    }

    // 4. Release -> Released
    let release = serde_json::to_string(&WorkerCommand::Release {
        id: "r1".to_string(),
    })
    .unwrap();
    writeln!(stdin, "{release}").unwrap();
    stdin.flush().unwrap();
    assert_eq!(
        read_event(&mut lines),
        WorkerEvent::Released {
            id: "r1".to_string()
        }
    );

    // 5. Generate with missing model/ORT emits Loading then Error, keeping worker alive
    let tmp = TempDir::new("ipc");
    let gen_cmd = serde_json::to_string(&WorkerCommand::Generate {
        id: "g1".to_string(),
        model_dir: tmp.0.join("missing_model").to_string_lossy().into_owned(),
        prompt: "a blue bird".to_string(),
        negative_prompt: String::new(),
        width: 512,
        height: 512,
        steps: 1,
        guidance: 0.0,
        seed: 7,
        out: tmp.0.join("out.png").to_string_lossy().into_owned(),
        metadata: json!({"prompt": "a blue bird"}),
        options: WorkerGenerateOptions::default(),
    })
    .unwrap();
    writeln!(stdin, "{gen_cmd}").unwrap();
    stdin.flush().unwrap();
    assert_eq!(
        read_event(&mut lines),
        WorkerEvent::Loading {
            id: "g1".to_string()
        }
    );
    match read_event(&mut lines) {
        WorkerEvent::Error { id, message } => {
            assert_eq!(id.as_deref(), Some("g1"));
            assert!(!message.is_empty());
        }
        other => panic!("expected Error on missing model/ORT, got {other:?}"),
    }

    // 6. Still responsive after error
    let ping2 = serde_json::to_string(&WorkerCommand::Ping {
        id: "p2".to_string(),
    })
    .unwrap();
    writeln!(stdin, "{ping2}").unwrap();
    stdin.flush().unwrap();
    assert_eq!(
        read_event(&mut lines),
        WorkerEvent::Pong {
            id: "p2".to_string(),
            loaded: None
        }
    );

    // 7. Quit -> Bye & clean exit 0
    let quit = serde_json::to_string(&WorkerCommand::Quit {
        id: "q1".to_string(),
    })
    .unwrap();
    writeln!(stdin, "{quit}").unwrap();
    stdin.flush().unwrap();
    assert_eq!(
        read_event(&mut lines),
        WorkerEvent::Bye {
            id: "q1".to_string()
        }
    );

    let status = child.wait().expect("wait worker");
    assert!(status.success());
}

#[test]
fn clip_bpe_tokenizer_encodes_pads_truncates_and_normalizes() {
    let tmp = TempDir::new("tok");
    let tok_dir = tmp.0.join("tokenizer");
    fs::create_dir_all(&tok_dir).unwrap();

    // Minimal CLIP-style BPE vocab + merges
    let vocab = json!({
        "a": 0,
        "c": 1,
        "t": 2,
        "d": 3,
        "o": 4,
        "g": 5,
        "a</w>": 6,
        "c</w>": 7,
        "t</w>": 8,
        "ca": 9,
        "cat</w>": 10,
        "do": 11,
        "g</w>": 12,
        "dog</w>": 13,
        "<|startoftext|>": 49406,
        "<|endoftext|>": 49407
    });
    fs::write(
        tok_dir.join("vocab.json"),
        serde_json::to_string_pretty(&vocab).unwrap(),
    )
    .unwrap();

    let merges = "\
#version: 0.2
c a
ca t</w>
d o
do g</w>
";
    fs::write(tok_dir.join("merges.txt"), merges).unwrap();
    fs::write(
        tok_dir.join("special_tokens_map.json"),
        r#"{"pad_token": "<|endoftext|>"}"#,
    )
    .unwrap();

    let tok = ClipTokenizer::from_dir(&tok_dir).expect("load ClipTokenizer");

    let ids = tok.encode("a cat", 10).unwrap();
    assert_eq!(ids.len(), 10);
    assert_eq!(ids[0], 49406); // BOS
    assert_eq!(ids[1], 6); // a</w>
    assert_eq!(ids[2], 10); // cat</w>
    assert_eq!(ids[3], 49407); // EOS
    assert!(ids[4..].iter().all(|&id| id == 49407)); // PAD == EOS

    // Normalization: lowercase + whitespace collapse
    let ids_norm = tok.encode("  A   CAT  ", 10).unwrap();
    assert_eq!(ids_norm, ids);

    // Truncation preserves BOS and EOS within max_len
    let trunc = tok.encode("cat dog cat dog", 4).unwrap();
    assert_eq!(trunc, vec![49406, 10, 13, 49407]);

    // Missing tokenizer dir fails cleanly
    assert!(ClipTokenizer::from_dir(&tmp.0.join("missing")).is_err());
}

#[test]
fn euler_and_euler_ancestral_scheduler_math() {
    // Verify scaled_linear train_sigmas calculation matches SD/SDXL pipeline
    let n_train = 1000usize;
    let b0 = 0.00085_f64;
    let b1 = 0.012_f64;
    let mut train_sigmas = Vec::with_capacity(n_train);
    let mut acp = 1.0_f64;
    for i in 0..n_train {
        let frac = i as f64 / (n_train - 1) as f64;
        let s = b0.sqrt() + frac * (b1.sqrt() - b0.sqrt());
        let beta = s * s;
        acp *= 1.0 - beta;
        train_sigmas.push(((1.0 - acp) / acp).sqrt());
    }
    assert_eq!(train_sigmas.len(), 1000);
    assert!(train_sigmas.windows(2).all(|w| w[1] > w[0]));
    assert!(train_sigmas[0] > 0.02 && train_sigmas[0] < 0.04);
    assert!(train_sigmas[999] > 14.0 && train_sigmas[999] < 16.0);

    // Timestep spacing modes: leading, trailing, linspace
    let steps = 4usize;
    let ratio = n_train / steps;
    let leading: Vec<f64> = (0..steps).rev().map(|i| (i * ratio) as f64).collect();
    assert_eq!(leading, vec![750.0, 500.0, 250.0, 0.0]);

    let trailing_step = n_train as f64 / steps as f64;
    let trailing: Vec<f64> = (0..steps)
        .map(|i| (n_train as f64 - (i as f64) * trailing_step).round() - 1.0)
        .collect();
    assert_eq!(trailing, vec![999.0, 749.0, 499.0, 249.0]);

    let linspace: Vec<f64> = (0..steps)
        .map(|i| ((steps - 1 - i) as f64 * (n_train as f64 - 1.0) / (steps - 1) as f64).round())
        .collect();
    assert_eq!(linspace, vec![999.0, 666.0, 333.0, 0.0]);

    // Epsilon vs v_prediction x0 reconstruction & Euler / Euler-a step invariants
    let s = 2.0_f64;
    let s_next = 1.0_f64;
    let x = 3.0_f64;
    let noise_pred = 0.5_f64;

    // Epsilon: x0 = x - s * eps
    let x0_eps = x - s * noise_pred;
    assert!((x0_eps - 2.0).abs() < 1e-12);

    // v_prediction: x0 = v * (-s / sqrt(s^2 + 1)) + x / (s^2 + 1)
    let denom = (s * s + 1.0).sqrt();
    let x0_v = noise_pred * (-s / denom) + x / (s * s + 1.0);
    let expected_v = -0.5 * 2.0 / 5.0_f64.sqrt() + 3.0 / 5.0;
    assert!((x0_v - expected_v).abs() < 1e-12);

    // Deterministic Euler ODE step moves linearly toward x0
    let x_next_euler = x + (x - x0_eps) / s * (s_next - s);
    assert!((x_next_euler - 2.5).abs() < 1e-12);

    // Ancestral Euler-a decomposes s_next^2 = up^2 + down^2
    let up = (s_next * s_next * (s * s - s_next * s_next) / (s * s)).sqrt();
    let down = (s_next * s_next - up * up).sqrt();
    assert!((up * up + down * down - s_next * s_next).abs() < 1e-12);
    assert!(up > 0.0 && down < s_next);
}

#[test]
fn save_png_writes_atomic_rgb_png_with_text_metadata() {
    let tmp = TempDir::new("png");
    let out_path = tmp.0.join("nested").join("sample.png");
    let width = 4u32;
    let height = 4u32;
    let pixels = vec![128u8; (width * height * 3) as usize];
    let metadata = json!({
        "prompt": "test mountain",
        "seed": 42,
        "steps": 4
    });

    save_png(&pixels, width, height, &out_path, &metadata).expect("save_png");
    assert!(out_path.is_file());
    assert!(!tmp.0.join("nested").join("sample.png.part").exists());

    let file = fs::File::open(&out_path).unwrap();
    let decoder = png::Decoder::new(file);
    let reader = decoder.read_info().unwrap();
    let info = reader.info();
    assert_eq!(info.width, width);
    assert_eq!(info.height, height);
    assert_eq!(info.color_type, png::ColorType::Rgb);

    let software = info
        .uncompressed_latin1_text
        .iter()
        .find(|t| t.keyword == "Software")
        .map(|t| t.text.as_str());
    assert_eq!(software, Some("Orqis"));

    let params_raw = info
        .uncompressed_latin1_text
        .iter()
        .find(|t| t.keyword == "parameters")
        .map(|t| t.text.as_str())
        .expect("parameters tEXt chunk");
    let parsed: serde_json::Value = serde_json::from_str(params_raw).unwrap();
    assert_eq!(parsed["prompt"], "test mountain");
    assert_eq!(parsed["seed"], 42);
}
