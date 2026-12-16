use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct WorkerGenerateOptions {
    pub sampler: String,
    pub timestep_spacing: Option<String>,
    pub cpu_text_encoders: bool,
    pub cfg_split: Option<bool>,
    pub vae_tiling: Option<bool>,
}

impl Default for WorkerGenerateOptions {
    fn default() -> Self {
        Self {
            sampler: "auto".to_string(),
            timestep_spacing: None,
            cpu_text_encoders: true,
            cfg_split: None,
            vae_tiling: None,
        }
    }
}

/// Commands sent from `ImageService` to `orqis-image-worker` over stdin (one JSON line per message).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "cmd", rename_all = "lowercase")]
#[allow(clippy::large_enum_variant)]
pub enum WorkerCommand {
    Ping {
        id: String,
    },
    Release {
        id: String,
    },
    Quit {
        id: String,
    },
    Generate {
        id: String,
        model_dir: String,
        prompt: String,
        #[serde(default)]
        negative_prompt: String,
        width: u32,
        height: u32,
        steps: u32,
        guidance: f32,
        seed: u64,
        out: String,
        #[serde(default)]
        metadata: Value,
        #[serde(default)]
        options: WorkerGenerateOptions,
    },
}

/// Events emitted by `orqis-image-worker` over stdout (one JSON line per message).
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(tag = "event", rename_all = "lowercase")]
pub enum WorkerEvent {
    Ready {
        id: Option<String>,
        pid: u32,
    },
    Pong {
        id: String,
        loaded: Option<String>,
    },
    Released {
        id: String,
    },
    Bye {
        id: String,
    },
    Loading {
        id: String,
    },
    Progress {
        id: String,
        step: u32,
        steps: u32,
    },
    Done {
        id: String,
        path: String,
        load_s: f64,
        generate_s: f64,
        device: String,
    },
    Error {
        id: Option<String>,
        message: String,
    },
}
