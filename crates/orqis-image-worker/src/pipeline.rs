use crate::tokenizer::ClipTokenizer;
use anyhow::{anyhow, Context, Result};
use half::f16;
use orqis_protocol::WorkerGenerateOptions;
use ort::environment::Environment;
use ort::ep::{self, ExecutionProvider, ExecutionProviderDispatch};
use ort::logging::LogLevel;
use ort::session::{Session, SessionInputValue};
use ort::value::{DynValue, Tensor, TensorElementType, ValueType};
use rand::rngs::StdRng;
use rand::{Rng, SeedableRng};
use serde_json::Value;
use std::borrow::Cow;
use std::collections::HashMap;
use std::fs::File;
use std::io::BufWriter;
use std::path::{Path, PathBuf};
use std::sync::Arc;

#[derive(Clone, Copy, Debug)]
struct InputSpec {
    dtype: TensorElementType,
    is_scalar: bool,
}

fn find_ort_dylib() -> Option<PathBuf> {
    if let Some(val) = std::env::var_os("ORT_DYLIB_PATH") {
        let p = PathBuf::from(val);
        if p.is_file() {
            return Some(p);
        }
    }

    #[cfg(target_os = "windows")]
    let lib_names = ["onnxruntime.dll"];
    #[cfg(target_os = "macos")]
    let lib_names = ["libonnxruntime.dylib"];
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    let lib_names = ["libonnxruntime.so"];

    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            for name in lib_names {
                let mut candidates = vec![
                    dir.join("runtime").join("onnxruntime").join(name),
                    dir.join("onnxruntime").join(name),
                ];
                if let Some(parent) = dir.parent() {
                    candidates.push(parent.join("Frameworks").join(name));
                    candidates.push(parent.join("runtime").join("onnxruntime").join(name));
                    candidates.push(
                        parent
                            .join("Resources")
                            .join("runtime")
                            .join("onnxruntime")
                            .join(name),
                    );
                    candidates.push(
                        parent
                            .join("lib")
                            .join("orqis-studio")
                            .join("runtime")
                            .join("onnxruntime")
                            .join(name),
                    );
                    candidates.push(
                        parent
                            .join("lib")
                            .join("Orqis Studio")
                            .join("runtime")
                            .join("onnxruntime")
                            .join(name),
                    );
                }
                candidates
                    .push(PathBuf::from("/usr/lib/orqis-studio/runtime/onnxruntime").join(name));
                candidates
                    .push(PathBuf::from("/usr/lib/Orqis Studio/runtime/onnxruntime").join(name));
                candidates.push(dir.join(name));
                if let Some(parent) = dir.parent() {
                    candidates.push(parent.join(name));
                }
                for cand in candidates {
                    if cand.is_file() {
                        return Some(cand);
                    }
                }
            }
        }
    }
    None
}

pub fn init_environment() -> Result<Arc<Environment>> {
    let env = if let Some(dylib) = find_ort_dylib() {
        ort::init_from(&dylib)
            .map_err(|e| anyhow!("loading ONNX Runtime from {}: {e}", dylib.display()))?
            .with_name("orqis-image-worker")
            .build()
            .map_err(|e| anyhow!("initializing ONNX Runtime: {e}"))?
    } else {
        ort::init()
            .with_name("orqis-image-worker")
            .build()
            .map_err(|e| anyhow!("initializing ONNX Runtime: {e}"))?
    };
    Ok(Arc::new(env))
}

fn gpu_ep_dispatch() -> Option<(&'static str, ExecutionProviderDispatch)> {
    #[cfg(target_os = "windows")]
    {
        if ep::DirectML::is_available().unwrap_or(false) {
            return Some((
                "DirectML",
                ep::DirectML::default().build().error_on_failure(),
            ));
        }
        None
    }
    #[cfg(target_os = "macos")]
    {
        if ep::CoreML::is_available().unwrap_or(false) {
            return Some(("CoreML", ep::CoreML::default().build().error_on_failure()));
        }
        None
    }
    #[cfg(target_os = "linux")]
    {
        if ep::CUDA::is_available().unwrap_or(false) {
            return Some(("CUDA", ep::CUDA::default().build().error_on_failure()));
        }
        None
    }
    #[cfg(not(any(target_os = "windows", target_os = "macos", target_os = "linux")))]
    {
        None
    }
}

fn commit_session(
    env: &Environment,
    model_path: &Path,
    eps: Vec<ExecutionProviderDispatch>,
) -> Result<Session> {
    Session::builder(env)
        .map_err(|e| anyhow!("{e}"))?
        .with_log_level(LogLevel::Error)
        .map_err(|e| anyhow!("{e}"))?
        .with_memory_pattern(false)
        .map_err(|e| anyhow!("{e}"))?
        .with_parallel_execution(false)
        .map_err(|e| anyhow!("{e}"))?
        .with_execution_providers(eps)
        .map_err(|e| anyhow!("{e}"))?
        .commit_from_file(model_path)
        .map_err(|e| anyhow!("loading {}: {e}", model_path.display()))
}

fn load_session(
    env: &Environment,
    model_path: &Path,
    prefer_cpu: bool,
) -> Result<(Session, &'static str)> {
    let gpu = gpu_ep_dispatch();
    if prefer_cpu {
        if let Ok(sess) = commit_session(env, model_path, vec![ep::CPU::default().build()]) {
            return Ok((sess, "CPU"));
        }
        if let Some((label, gpu_ep)) = gpu {
            let sess = commit_session(env, model_path, vec![gpu_ep, ep::CPU::default().build()])?;
            return Ok((sess, label));
        }
        anyhow::bail!("failed to load {}", model_path.display());
    }

    if let Some((label, gpu_ep)) = gpu {
        if let Ok(sess) = commit_session(env, model_path, vec![gpu_ep, ep::CPU::default().build()])
        {
            return Ok((sess, label));
        }
    }
    let sess = commit_session(env, model_path, vec![ep::CPU::default().build()])?;
    Ok((sess, "CPU"))
}

fn read_json_file(path: &Path) -> Value {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|s| serde_json::from_str::<Value>(&s).ok())
        .unwrap_or(Value::Null)
}

fn inspect_inputs(session: &Session) -> HashMap<String, InputSpec> {
    let mut map = HashMap::new();
    for outlet in session.inputs() {
        if let ValueType::Tensor { ty, shape, .. } = outlet.dtype() {
            map.insert(
                outlet.name().to_string(),
                InputSpec {
                    dtype: *ty,
                    is_scalar: shape.is_empty(),
                },
            );
        }
    }
    map
}

fn tensor_from_f32(
    spec: InputSpec,
    shape: Vec<usize>,
    data: &[f32],
) -> Result<SessionInputValue<'static>> {
    match spec.dtype {
        TensorElementType::Float16 => {
            let converted: Vec<f16> = data.iter().map(|&v| f16::from_f32(v)).collect();
            let t = Tensor::from_array((shape, converted)).map_err(|e| anyhow!("{e}"))?;
            Ok(SessionInputValue::from(t))
        }
        TensorElementType::Int64 => {
            let converted: Vec<i64> = data.iter().map(|&v| v.round() as i64).collect();
            let t = Tensor::from_array((shape, converted)).map_err(|e| anyhow!("{e}"))?;
            Ok(SessionInputValue::from(t))
        }
        TensorElementType::Int32 => {
            let converted: Vec<i32> = data.iter().map(|&v| v.round() as i32).collect();
            let t = Tensor::from_array((shape, converted)).map_err(|e| anyhow!("{e}"))?;
            Ok(SessionInputValue::from(t))
        }
        _ => {
            let t = Tensor::from_array((shape, data.to_vec())).map_err(|e| anyhow!("{e}"))?;
            Ok(SessionInputValue::from(t))
        }
    }
}

fn tensor_from_i64(
    dtype: TensorElementType,
    shape: Vec<usize>,
    data: &[i64],
) -> Result<SessionInputValue<'static>> {
    match dtype {
        TensorElementType::Int32 => {
            let converted: Vec<i32> = data.iter().map(|&v| v as i32).collect();
            let t = Tensor::from_array((shape, converted)).map_err(|e| anyhow!("{e}"))?;
            Ok(SessionInputValue::from(t))
        }
        _ => {
            let t = Tensor::from_array((shape, data.to_vec())).map_err(|e| anyhow!("{e}"))?;
            Ok(SessionInputValue::from(t))
        }
    }
}

fn extract_f32(val: &DynValue) -> Result<(Vec<usize>, Vec<f32>)> {
    match val.dtype() {
        ValueType::Tensor {
            ty: TensorElementType::Float16,
            ..
        } => {
            let (shape, data) = val
                .try_extract_tensor::<f16>()
                .map_err(|e| anyhow!("{e}"))?;
            let dims = shape.iter().map(|&d| d as usize).collect();
            let floats = data.iter().map(|v| v.to_f32()).collect();
            Ok((dims, floats))
        }
        ValueType::Tensor {
            ty: TensorElementType::Float32,
            ..
        } => {
            let (shape, data) = val
                .try_extract_tensor::<f32>()
                .map_err(|e| anyhow!("{e}"))?;
            let dims = shape.iter().map(|&d| d as usize).collect();
            Ok((dims, data.to_vec()))
        }
        other => anyhow::bail!("unexpected tensor output type: {:?}", other),
    }
}

fn randn(rng: &mut StdRng, len: usize) -> Vec<f64> {
    let mut out = Vec::with_capacity(len);
    while out.len() < len {
        let u1 = (1.0 - rng.gen::<f64>()).max(1e-12);
        let u2 = rng.gen::<f64>();
        let r = (-2.0 * u1.ln()).sqrt();
        let theta = std::f64::consts::TAU * u2;
        out.push(r * theta.cos());
        if out.len() < len {
            out.push(r * theta.sin());
        }
    }
    out
}

fn interp(x: f64, ys: &[f64]) -> f64 {
    if ys.is_empty() {
        return 0.0;
    }
    if x <= 0.0 {
        return ys[0];
    }
    let last = (ys.len() - 1) as f64;
    if x >= last {
        return ys[ys.len() - 1];
    }
    let lo = x.floor() as usize;
    let hi = lo + 1;
    let frac = x - lo as f64;
    ys[lo] + frac * (ys[hi] - ys[lo])
}

pub struct Pipeline {
    pub folder: String,
    pub device: String,
    pub cpu_text_encoders: bool,
    xl: bool,
    text_encoder: Session,
    text_encoder_2: Option<Session>,
    unet: Session,
    vae: Session,
    tok1: ClipTokenizer,
    tok2: Option<ClipTokenizer>,
    sched: Value,
    zero_negative: bool,
    scaling: f64,
    unet_inputs: HashMap<String, InputSpec>,
    vae_input_name: String,
    vae_input_spec: InputSpec,
    train_sigmas: Vec<f64>,
    n_train: usize,
}

impl Pipeline {
    pub fn load(env: &Environment, folder: &str, cpu_text_encoders: bool) -> Result<Self> {
        let root = Path::new(folder);
        let xl = root.join("text_encoder_2").is_dir();
        let text_prefer_cpu = xl && cpu_text_encoders;

        let (text_encoder, _) = load_session(
            env,
            &root.join("text_encoder").join("model.onnx"),
            text_prefer_cpu,
        )?;
        let text_encoder_2 = if xl {
            let (sess, _) = load_session(
                env,
                &root.join("text_encoder_2").join("model.onnx"),
                text_prefer_cpu,
            )?;
            Some(sess)
        } else {
            None
        };
        let (unet, device) = load_session(env, &root.join("unet").join("model.onnx"), false)?;
        let (vae, _) = load_session(env, &root.join("vae_decoder").join("model.onnx"), false)?;

        let tok1 = ClipTokenizer::from_dir(&root.join("tokenizer"))?;
        let tok2 = if xl {
            Some(ClipTokenizer::from_dir(&root.join("tokenizer_2"))?)
        } else {
            None
        };

        let sched = read_json_file(&root.join("scheduler").join("scheduler_config.json"));
        let model_index = read_json_file(&root.join("model_index.json"));
        let vae_cfg = read_json_file(&root.join("vae_decoder").join("config.json"));

        let zero_negative = model_index
            .get("force_zeros_for_empty_prompt")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let scaling = vae_cfg
            .get("scaling_factor")
            .and_then(|v| v.as_f64())
            .filter(|&v| v > 0.0)
            .unwrap_or(if xl { 0.13025 } else { 0.18215 });

        let unet_inputs = inspect_inputs(&unet);
        let vae_in = vae
            .inputs()
            .first()
            .ok_or_else(|| anyhow!("vae_decoder has no inputs"))?;
        let vae_input_name = vae_in.name().to_string();
        let vae_input_spec = match vae_in.dtype() {
            ValueType::Tensor { ty, shape, .. } => InputSpec {
                dtype: *ty,
                is_scalar: shape.is_empty(),
            },
            _ => InputSpec {
                dtype: TensorElementType::Float32,
                is_scalar: false,
            },
        };

        let n_train = sched
            .get("num_train_timesteps")
            .and_then(|v| v.as_u64())
            .unwrap_or(1000) as usize;
        let b0 = sched
            .get("beta_start")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.00085);
        let b1 = sched
            .get("beta_end")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.012);
        let scaled_linear = sched
            .get("beta_schedule")
            .and_then(|v| v.as_str())
            .unwrap_or("scaled_linear")
            == "scaled_linear";

        let mut train_sigmas = Vec::with_capacity(n_train);
        let mut acp = 1.0_f64;
        for i in 0..n_train {
            let frac = if n_train <= 1 {
                0.0
            } else {
                i as f64 / (n_train - 1) as f64
            };
            let beta = if scaled_linear {
                let s = b0.sqrt() + frac * (b1.sqrt() - b0.sqrt());
                s * s
            } else {
                b0 + frac * (b1 - b0)
            };
            acp *= 1.0 - beta;
            train_sigmas.push(((1.0 - acp) / acp).sqrt());
        }

        Ok(Self {
            folder: folder.to_string(),
            device: device.to_string(),
            cpu_text_encoders,
            xl,
            text_encoder,
            text_encoder_2,
            unet,
            vae,
            tok1,
            tok2,
            sched,
            zero_negative,
            scaling,
            unet_inputs,
            vae_input_name,
            vae_input_spec,
            train_sigmas,
            n_train,
        })
    }

    fn timesteps(&self, steps: u32, spacing_opt: Option<&str>) -> Vec<f64> {
        let n = self.n_train as f64;
        let steps_usize = steps.max(1) as usize;
        let spacing = spacing_opt
            .or_else(|| self.sched.get("timestep_spacing").and_then(|v| v.as_str()))
            .unwrap_or("leading");

        match spacing {
            "trailing" => {
                let step = n / steps_usize as f64;
                (0..steps_usize)
                    .map(|i| {
                        let v = n - (i as f64) * step;
                        v.round() - 1.0
                    })
                    .collect()
            }
            "linspace" => {
                if steps_usize == 1 {
                    return vec![0.0];
                }
                (0..steps_usize)
                    .map(|i| {
                        let v = (steps_usize - 1 - i) as f64 * (n - 1.0) / (steps_usize - 1) as f64;
                        v.round()
                    })
                    .collect()
            }
            _ => {
                let ratio = self.n_train / steps_usize;
                let offset = self
                    .sched
                    .get("steps_offset")
                    .and_then(|v| v.as_i64())
                    .unwrap_or(0) as f64;
                (0..steps_usize)
                    .rev()
                    .map(|i| (i * ratio) as f64 + offset)
                    .collect()
            }
        }
    }

    #[allow(clippy::type_complexity)]
    fn run_text_encoder(
        session: &mut Session,
        tok: &ClipTokenizer,
        prompts: &[&str],
    ) -> Result<(Vec<String>, Vec<(Vec<usize>, Vec<f32>)>, Option<Vec<f32>>)> {
        let in_outlet = session
            .inputs()
            .first()
            .ok_or_else(|| anyhow!("text_encoder has no inputs"))?;
        let in_name = in_outlet.name().to_string();
        let in_dtype = match in_outlet.dtype() {
            ValueType::Tensor { ty, .. } => *ty,
            _ => TensorElementType::Int64,
        };
        let out_names: Vec<String> = session
            .outputs()
            .iter()
            .map(|o| o.name().to_string())
            .collect();

        let batch = prompts.len();
        let mut flat_ids = Vec::with_capacity(batch * 77);
        for p in prompts {
            flat_ids.extend(tok.encode(p, 77)?);
        }
        let tensor = tensor_from_i64(in_dtype, vec![batch, 77], &flat_ids)?;
        let outputs = session
            .run(vec![(Cow::from(in_name), tensor)])
            .map_err(|e| anyhow!("running text encoder: {e}"))?;

        let mut all_outs = Vec::with_capacity(out_names.len());
        for name in &out_names {
            let val = outputs
                .get(name)
                .ok_or_else(|| anyhow!("missing output {name}"))?;
            all_outs.push(extract_f32(val)?);
        }

        let pooled = if let Some(val) = outputs.get("text_embeds") {
            Some(extract_f32(val)?.1)
        } else {
            all_outs.first().map(|(_, d)| d.clone())
        };

        Ok((out_names, all_outs, pooled))
    }

    fn select_hidden(
        out_names: &[String],
        all_outs: &[(Vec<usize>, Vec<f32>)],
        penultimate: bool,
    ) -> Result<(Vec<usize>, Vec<f32>)> {
        let mut hidden: Vec<(i32, usize)> = out_names
            .iter()
            .enumerate()
            .filter_map(|(i, n)| {
                n.strip_prefix("hidden_states.")
                    .and_then(|s| s.rsplit('.').next())
                    .and_then(|num| num.parse::<i32>().ok())
                    .map(|idx| (idx, i))
            })
            .collect();
        hidden.sort_by(|a, b| b.cmp(a));

        if penultimate && hidden.len() >= 2 {
            return Ok(all_outs[hidden[1].1].clone());
        }
        if let Some(pos) = out_names.iter().position(|n| n == "last_hidden_state") {
            return Ok(all_outs[pos].clone());
        }
        all_outs
            .first()
            .cloned()
            .ok_or_else(|| anyhow!("text encoder returned no hidden states"))
    }

    #[allow(clippy::type_complexity)]
    fn embed(
        &mut self,
        prompts: &[&str],
    ) -> Result<(Vec<usize>, Vec<f32>, Option<(Vec<usize>, Vec<f32>)>)> {
        if !self.xl {
            let (names, outs, _) =
                Self::run_text_encoder(&mut self.text_encoder, &self.tok1, prompts)?;
            let (shape, data) = Self::select_hidden(&names, &outs, false)?;
            return Ok((shape, data, None));
        }

        let (names1, outs1, _) =
            Self::run_text_encoder(&mut self.text_encoder, &self.tok1, prompts)?;
        let tok2 = self
            .tok2
            .as_ref()
            .ok_or_else(|| anyhow!("missing tokenizer_2 for SDXL"))?;
        let te2 = self
            .text_encoder_2
            .as_mut()
            .ok_or_else(|| anyhow!("missing text_encoder_2 for SDXL"))?;
        let (names2, outs2, pooled_opt) = Self::run_text_encoder(te2, tok2, prompts)?;

        let (s1, h1) = Self::select_hidden(&names1, &outs1, true)?;
        let (s2, h2) = Self::select_hidden(&names2, &outs2, true)?;
        let batch = s1[0];
        let seq = s1[1];
        let d1 = s1[2];
        let d2 = s2[2];
        let mut concat = Vec::with_capacity(batch * seq * (d1 + d2));
        for b in 0..batch {
            for t in 0..seq {
                let off1 = (b * seq + t) * d1;
                let off2 = (b * seq + t) * d2;
                concat.extend_from_slice(&h1[off1..off1 + d1]);
                concat.extend_from_slice(&h2[off2..off2 + d2]);
            }
        }
        let pooled = pooled_opt.ok_or_else(|| anyhow!("missing SDXL text_embeds"))?;
        let p_dim = pooled.len() / batch;
        Ok((
            vec![batch, seq, d1 + d2],
            concat,
            Some((vec![batch, p_dim], pooled)),
        ))
    }

    #[allow(clippy::too_many_arguments)]
    fn run_unet(
        &mut self,
        x_in: &[f32],
        lh: usize,
        lw: usize,
        t: f64,
        emb: &[f32],
        emb_shape: &[usize],
        pooled: Option<&(Vec<usize>, Vec<f32>)>,
        time_ids: Option<&[f32]>,
        row_start: usize,
        row_end: usize,
    ) -> Result<Vec<f64>> {
        let n = row_end - row_start;
        let single_latent_len = 4 * lh * lw;
        let mut sample_data = Vec::with_capacity(n * single_latent_len);
        for _ in 0..n {
            sample_data.extend_from_slice(x_in);
        }

        let sample_spec = *self
            .unet_inputs
            .get("sample")
            .ok_or_else(|| anyhow!("UNet missing 'sample' input"))?;
        let t_spec = *self
            .unet_inputs
            .get("timestep")
            .ok_or_else(|| anyhow!("UNet missing 'timestep' input"))?;
        let emb_spec = *self
            .unet_inputs
            .get("encoder_hidden_states")
            .ok_or_else(|| anyhow!("UNet missing 'encoder_hidden_states' input"))?;

        let sample_val = tensor_from_f32(sample_spec, vec![n, 4, lh, lw], &sample_data)?;
        let t_shape = if t_spec.is_scalar {
            Vec::new()
        } else {
            vec![n]
        };
        let t_len = if t_spec.is_scalar { 1 } else { n };
        let t_val = tensor_from_f32(t_spec, t_shape, &vec![t as f32; t_len])?;

        let emb_row_len = emb_shape[1] * emb_shape[2];
        let emb_slice = &emb[row_start * emb_row_len..row_end * emb_row_len];
        let emb_val = tensor_from_f32(emb_spec, vec![n, emb_shape[1], emb_shape[2]], emb_slice)?;

        let mut feed: Vec<(Cow<'static, str>, SessionInputValue<'static>)> = vec![
            (Cow::Borrowed("sample"), sample_val),
            (Cow::Borrowed("timestep"), t_val),
            (Cow::Borrowed("encoder_hidden_states"), emb_val),
        ];

        if let (Some((p_shape, p_data)), Some(te_spec)) =
            (pooled, self.unet_inputs.get("text_embeds").copied())
        {
            let p_dim = p_shape[1];
            let p_slice = &p_data[row_start * p_dim..row_end * p_dim];
            feed.push((
                Cow::Borrowed("text_embeds"),
                tensor_from_f32(te_spec, vec![n, p_dim], p_slice)?,
            ));
        }

        if let (Some(tids), Some(tid_spec)) = (time_ids, self.unet_inputs.get("time_ids").copied())
        {
            let tid_slice = &tids[row_start * 6..row_end * 6];
            feed.push((
                Cow::Borrowed("time_ids"),
                tensor_from_f32(tid_spec, vec![n, 6], tid_slice)?,
            ));
        }

        let outputs = self
            .unet
            .run(feed)
            .map_err(|e| anyhow!("running UNet: {e}"))?;
        let first = if outputs.len() > 0 {
            &outputs[0]
        } else {
            anyhow::bail!("UNet produced no outputs");
        };
        let (_, data) = extract_f32(first)?;
        Ok(data.into_iter().map(|v| v as f64).collect())
    }

    fn run_vae_tile(&mut self, z: &[f32], h: usize, w: usize) -> Result<Vec<f32>> {
        let tensor = tensor_from_f32(self.vae_input_spec, vec![1, 4, h, w], z)?;
        let outputs = self
            .vae
            .run(vec![(Cow::from(self.vae_input_name.clone()), tensor)])
            .map_err(|e| anyhow!("running VAE decoder: {e}"))?;
        let first = if outputs.len() > 0 {
            &outputs[0]
        } else {
            anyhow::bail!("VAE decoder returned no outputs");
        };
        let (_, data) = extract_f32(first)?;
        Ok(data)
    }

    fn decode(&mut self, z: &[f32], lh: usize, lw: usize, tiling: bool) -> Result<Vec<f32>> {
        let tile = 64usize;
        let overlap = 16usize;
        if !tiling || lh * lw <= ((tile * tile) as f64 * 1.3) as usize {
            return self.run_vae_tile(z, lh, lw);
        }

        let starts = |n: usize| -> Vec<usize> {
            if n <= tile {
                return vec![0];
            }
            let step = tile - overlap;
            let mut pos: Vec<usize> = (0..(n - tile)).step_by(step).collect();
            pos.push(n - tile);
            pos
        };

        let out_h = lh * 8;
        let out_w = lw * 8;
        let plane = out_h * out_w;
        let mut out = vec![0.0_f32; 3 * plane];
        let mut weight = vec![0.0_f32; plane];

        let ramp_len = overlap * 8;
        let ramp: Vec<f32> = (1..=ramp_len)
            .map(|i| i as f32 / (ramp_len + 1) as f32)
            .collect();

        for y in starts(lh) {
            for x in starts(lw) {
                let th = tile.min(lh);
                let tw = tile.min(lw);

                let mut sub = Vec::with_capacity(4 * th * tw);
                for c in 0..4 {
                    for yy in y..y + th {
                        let row_off = (c * lh + yy) * lw + x;
                        sub.extend_from_slice(&z[row_off..row_off + tw]);
                    }
                }
                let part = self.run_vae_tile(&sub, th, tw)?;
                let p_h = th * 8;
                let p_w = tw * 8;
                let p_plane = p_h * p_w;

                let mut wy = vec![1.0_f32; p_h];
                let mut wx = vec![1.0_f32; p_w];
                if y > 0 {
                    wy[..ramp_len].copy_from_slice(&ramp);
                }
                if y + th < lh {
                    for k in 0..ramp_len {
                        wy[p_h - ramp_len + k] = ramp[ramp_len - 1 - k];
                    }
                }
                if x > 0 {
                    wx[..ramp_len].copy_from_slice(&ramp);
                }
                if x + tw < lw {
                    for k in 0..ramp_len {
                        wx[p_w - ramp_len + k] = ramp[ramp_len - 1 - k];
                    }
                }

                for (py, &y_w) in wy.iter().enumerate() {
                    let oy = y * 8 + py;
                    for (px, &x_w) in wx.iter().enumerate() {
                        let ox = x * 8 + px;
                        let m = y_w * x_w;
                        let dst = oy * out_w + ox;
                        let src = py * p_w + px;
                        weight[dst] += m;
                        for c in 0..3 {
                            out[c * plane + dst] += part[c * p_plane + src] * m;
                        }
                    }
                }
            }
        }

        for i in 0..plane {
            let w_i = weight[i].max(1e-6);
            for c in 0..3 {
                out[c * plane + i] /= w_i;
            }
        }
        Ok(out)
    }

    #[allow(clippy::too_many_arguments)]
    pub fn generate<F>(
        &mut self,
        prompt: &str,
        negative: &str,
        width: u32,
        height: u32,
        steps: u32,
        guidance: f32,
        seed: u64,
        options: &WorkerGenerateOptions,
        mut on_step: F,
    ) -> Result<Vec<u8>>
    where
        F: FnMut(u32, u32),
    {
        let cfg = guidance > 1.0;
        let (emb_shape, mut emb, mut pooled) = if cfg {
            let neg = if negative.is_empty() { "" } else { negative };
            self.embed(&[neg, prompt])?
        } else {
            self.embed(&[prompt])?
        };

        if cfg && self.xl && self.zero_negative && negative.is_empty() {
            let row_len = emb_shape[1] * emb_shape[2];
            for v in &mut emb[..row_len] {
                *v = 0.0;
            }
            if let Some((p_shape, p_data)) = pooled.as_mut() {
                for v in &mut p_data[..p_shape[1]] {
                    *v = 0.0;
                }
            }
        }

        let batch_n = emb_shape[0];
        let time_ids = if self.xl {
            let mut tids = Vec::with_capacity(batch_n * 6);
            for _ in 0..batch_n {
                tids.extend_from_slice(&[
                    height as f32,
                    width as f32,
                    0.0,
                    0.0,
                    height as f32,
                    width as f32,
                ]);
            }
            Some(tids)
        } else {
            None
        };

        let ts = self.timesteps(steps, options.timestep_spacing.as_deref());
        let mut sigmas: Vec<f64> = ts.iter().map(|&t| interp(t, &self.train_sigmas)).collect();
        sigmas.push(0.0);

        let lw = (width / 8) as usize;
        let lh = (height / 8) as usize;
        let latent_len = 4 * lh * lw;

        let mut rng = StdRng::seed_from_u64(seed);
        let init_scale = (sigmas[0] * sigmas[0] + 1.0).sqrt();
        let mut x: Vec<f64> = randn(&mut rng, latent_len)
            .into_iter()
            .map(|v| v * init_scale)
            .collect();

        let v_pred = self
            .sched
            .get("prediction_type")
            .and_then(|v| v.as_str())
            .unwrap_or("epsilon")
            == "v_prediction";
        let ancestral = options.sampler == "euler_a" || (options.sampler == "auto" && steps > 1);
        let split = cfg && options.cfg_split.unwrap_or(self.xl);
        let g = guidance as f64;
        let total_steps = ts.len() as u32;

        for (i, &t) in ts.iter().enumerate() {
            let s = sigmas[i];
            let s_next = sigmas[i + 1];
            let denom = (s * s + 1.0).sqrt();
            let x_in: Vec<f32> = x.iter().map(|&v| (v / denom) as f32).collect();

            let noise_pred = if split {
                let uncond = self.run_unet(
                    &x_in,
                    lh,
                    lw,
                    t,
                    &emb,
                    &emb_shape,
                    pooled.as_ref(),
                    time_ids.as_deref(),
                    0,
                    1,
                )?;
                let cond = self.run_unet(
                    &x_in,
                    lh,
                    lw,
                    t,
                    &emb,
                    &emb_shape,
                    pooled.as_ref(),
                    time_ids.as_deref(),
                    1,
                    2,
                )?;
                uncond
                    .iter()
                    .zip(cond.iter())
                    .map(|(&u, &c)| u + g * (c - u))
                    .collect::<Vec<f64>>()
            } else {
                let raw = self.run_unet(
                    &x_in,
                    lh,
                    lw,
                    t,
                    &emb,
                    &emb_shape,
                    pooled.as_ref(),
                    time_ids.as_deref(),
                    0,
                    batch_n,
                )?;
                if cfg {
                    let (u, c) = raw.split_at(latent_len);
                    u.iter()
                        .zip(c.iter())
                        .map(|(&uv, &cv)| uv + g * (cv - uv))
                        .collect::<Vec<f64>>()
                } else {
                    raw
                }
            };

            let x0: Vec<f64> = if v_pred {
                noise_pred
                    .iter()
                    .zip(x.iter())
                    .map(|(&out_v, &xv)| out_v * (-s / denom) + xv / (s * s + 1.0))
                    .collect()
            } else {
                noise_pred
                    .iter()
                    .zip(x.iter())
                    .map(|(&out_v, &xv)| xv - s * out_v)
                    .collect()
            };

            if s_next == 0.0 {
                x = x0;
            } else if ancestral {
                let up = (s_next * s_next * (s * s - s_next * s_next) / (s * s)).sqrt();
                let down = (s_next * s_next - up * up).sqrt();
                let eps = randn(&mut rng, latent_len);
                for j in 0..latent_len {
                    x[j] = x[j] + (x[j] - x0[j]) / s * (down - s) + eps[j] * up;
                }
            } else {
                for j in 0..latent_len {
                    x[j] += (x[j] - x0[j]) / s * (s_next - s);
                }
            }

            on_step(i as u32 + 1, total_steps);
        }

        let scaled_z: Vec<f32> = x.iter().map(|&v| (v / self.scaling) as f32).collect();
        let img = self.decode(&scaled_z, lh, lw, options.vae_tiling.unwrap_or(true))?;
        if !img.iter().all(|v| v.is_finite()) {
            anyhow::bail!(
                "The VAE produced invalid values (this model's VAE may not support 16-bit decoding)"
            );
        }

        let w_px = width as usize;
        let h_px = height as usize;
        let plane = w_px * h_px;
        let mut rgb = Vec::with_capacity(plane * 3);
        for y in 0..h_px {
            for x_px in 0..w_px {
                let idx = y * w_px + x_px;
                for c in 0..3 {
                    let v = ((img[c * plane + idx] + 1.0) * 127.5)
                        .clamp(0.0, 255.0)
                        .round() as u8;
                    rgb.push(v);
                }
            }
        }
        Ok(rgb)
    }
}

pub fn save_png(
    pixels: &[u8],
    width: u32,
    height: u32,
    path: &Path,
    metadata: &Value,
) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
    }
    let tmp = PathBuf::from(format!("{}.part", path.to_string_lossy()));
    {
        let file = File::create(&tmp).with_context(|| format!("creating {}", tmp.display()))?;
        let mut encoder = png::Encoder::new(BufWriter::new(file), width, height);
        encoder.set_color(png::ColorType::Rgb);
        encoder.set_depth(png::BitDepth::Eight);
        encoder
            .add_text_chunk("parameters".to_string(), serde_json::to_string(metadata)?)
            .map_err(|e| anyhow!("writing PNG parameters chunk: {e}"))?;
        encoder
            .add_text_chunk("Software".to_string(), "Orqis".to_string())
            .map_err(|e| anyhow!("writing PNG Software chunk: {e}"))?;
        let mut writer = encoder
            .write_header()
            .map_err(|e| anyhow!("writing PNG header: {e}"))?;
        writer
            .write_image_data(pixels)
            .map_err(|e| anyhow!("writing PNG data: {e}"))?;
    }
    std::fs::rename(&tmp, path).with_context(|| format!("renaming to {}", path.display()))?;
    Ok(())
}
