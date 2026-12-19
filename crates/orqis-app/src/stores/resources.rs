use gpui::Context;
use orqis_protocol::{GpuProcessView, ResourceSample};

pub const HISTORY_LEN: usize = 90;

#[derive(Debug, Clone, PartialEq)]
pub struct Metrics {
    pub cpu: f64,
    pub gpu: Option<f64>,
    pub ram: f64,
    pub vram: Option<f64>,
    pub gpu_temp: Option<f64>,
    pub cpu_temp: Option<f64>,
    pub gpu_power: Option<f64>,
    pub tok_s: f64,
    pub ttft_ms: Option<f64>,
    pub gpu_processes: Vec<GpuProcessView>,
}

impl Default for Metrics {
    fn default() -> Self {
        Self {
            cpu: 0.0,
            gpu: None,
            ram: 0.0,
            vram: None,
            gpu_temp: None,
            cpu_temp: None,
            gpu_power: None,
            tok_s: 0.0,
            ttft_ms: None,
            gpu_processes: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ResourceHistory {
    pub cpu: Vec<f64>,
    pub gpu: Vec<f64>,
    pub ram: Vec<f64>,
    pub vram: Vec<f64>,
    pub tok_s: Vec<f64>,
}

impl Default for ResourceHistory {
    fn default() -> Self {
        Self {
            cpu: vec![0.0; HISTORY_LEN],
            gpu: vec![0.0; HISTORY_LEN],
            ram: vec![0.0; HISTORY_LEN],
            vram: vec![0.0; HISTORY_LEN],
            tok_s: vec![0.0; HISTORY_LEN],
        }
    }
}

pub struct ResourcesStore {
    pub metrics: Metrics,
    pub history: ResourceHistory,
}

impl Default for ResourcesStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ResourcesStore {
    pub fn new() -> Self {
        Self {
            metrics: Metrics::default(),
            history: ResourceHistory::default(),
        }
    }

    pub fn ingest(
        &mut self,
        sample: ResourceSample,
        tok_s: f64,
        ttft_ms: Option<f64>,
        cx: &mut Context<Self>,
    ) {
        self.apply_sample(&sample, tok_s, ttft_ms);
        push_ring(&mut self.history.cpu, sample.cpu_percent);
        push_ring(
            &mut self.history.gpu,
            sample.gpu_util_percent.unwrap_or(0.0),
        );
        push_ring(&mut self.history.ram, sample.ram_used_gb);
        push_ring(&mut self.history.vram, sample.vram_used_gb.unwrap_or(0.0));
        push_ring(&mut self.history.tok_s, tok_s);
        cx.notify();
    }

    pub fn ingest_history(&mut self, samples: &[ResourceSample], cx: &mut Context<Self>) {
        if samples.is_empty() {
            return;
        }
        let last = &samples[samples.length_safe_last()];
        self.apply_sample(last, 0.0, None);
        self.history.cpu = pad_history(samples.iter().map(|s| s.cpu_percent).collect());
        self.history.gpu = pad_history(
            samples
                .iter()
                .map(|s| s.gpu_util_percent.unwrap_or(0.0))
                .collect(),
        );
        self.history.ram = pad_history(samples.iter().map(|s| s.ram_used_gb).collect());
        self.history.vram = pad_history(
            samples
                .iter()
                .map(|s| s.vram_used_gb.unwrap_or(0.0))
                .collect(),
        );
        self.history.tok_s = vec![0.0; HISTORY_LEN];
        cx.notify();
    }

    fn apply_sample(&mut self, sample: &ResourceSample, tok_s: f64, ttft_ms: Option<f64>) {
        self.metrics = Metrics {
            cpu: sample.cpu_percent,
            gpu: sample.gpu_util_percent,
            ram: sample.ram_used_gb,
            vram: sample.vram_used_gb,
            gpu_temp: sample.gpu_temp_c,
            cpu_temp: sample.cpu_temp_c,
            gpu_power: sample.gpu_power_w,
            tok_s,
            ttft_ms,
            gpu_processes: sample.gpu_processes.clone(),
        };
    }
}

trait LastIndex {
    fn length_safe_last(&self) -> usize;
}

impl<T> LastIndex for [T] {
    fn length_safe_last(&self) -> usize {
        self.len().saturating_sub(1)
    }
}

fn push_ring(buf: &mut Vec<f64>, val: f64) {
    if buf.len() >= HISTORY_LEN {
        let excess = buf.len() + 1 - HISTORY_LEN;
        buf.drain(0..excess);
    }
    buf.push(val);
    while buf.len() < HISTORY_LEN {
        buf.insert(0, 0.0);
    }
}

fn pad_history(vals: Vec<f64>) -> Vec<f64> {
    if vals.is_empty() {
        return vec![0.0; HISTORY_LEN];
    }
    if vals.len() >= HISTORY_LEN {
        return vals[vals.len() - HISTORY_LEN..].to_vec();
    }
    let fill = vals[0];
    let mut out = vec![fill; HISTORY_LEN - vals.len()];
    out.extend(vals);
    out
}

/// Format an optional sensor reading for UI display.
pub fn fmt_metric(v: Option<f64>, digits: usize, unit: &str) -> String {
    match v {
        Some(n) => format!("{:.*} {unit}", digits, n).trim_end().to_string(),
        None => "n/a".to_string(),
    }
}
