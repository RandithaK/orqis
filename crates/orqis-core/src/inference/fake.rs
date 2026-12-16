use crate::inference::llama_cpp::MpscChatStream;
use crate::traits::{
    ChatChunk, ChatMessage, ChatParams, ChatStream, ChatToolCall, CoreError, InferenceProvider,
    LoadOptions, ModelRecord, NativePullProgressCb,
};
use async_trait::async_trait;
use orqis_protocol::ProviderKind;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ScriptedChunk {
    #[serde(default)]
    pub content: String,
    #[serde(default)]
    pub reasoning: String,
    #[serde(default)]
    pub tool_calls: Vec<ChatToolCall>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ScriptedReply {
    #[serde(default)]
    pub chunks: Vec<ScriptedChunk>,
}

impl ScriptedReply {
    pub fn from_chunks(chunks: Vec<ScriptedChunk>) -> Self {
        Self { chunks }
    }

    pub fn text(content: impl Into<String>) -> Self {
        Self {
            chunks: vec![ScriptedChunk {
                content: content.into(),
                ..Default::default()
            }],
        }
    }

    pub fn tool_call(id: impl Into<String>, name: impl Into<String>, arguments: Value) -> Self {
        Self {
            chunks: vec![ScriptedChunk {
                tool_calls: vec![ChatToolCall {
                    id: id.into(),
                    name: name.into(),
                    arguments,
                }],
                ..Default::default()
            }],
        }
    }
}

impl From<Vec<ScriptedChunk>> for ScriptedReply {
    fn from(chunks: Vec<ScriptedChunk>) -> Self {
        Self { chunks }
    }
}

fn parse_script_value(raw: Value) -> VecDeque<ScriptedReply> {
    let mut out = VecDeque::new();
    let Some(items) = raw.as_array() else {
        return out;
    };
    for item in items {
        if let Some(arr) = item.as_array() {
            let chunks: Vec<ScriptedChunk> = arr
                .iter()
                .filter_map(|v| serde_json::from_value::<ScriptedChunk>(v.clone()).ok())
                .collect();
            if !chunks.is_empty() {
                out.push_back(ScriptedReply { chunks });
            }
        } else if item.get("chunks").is_some() {
            if let Ok(reply) = serde_json::from_value::<ScriptedReply>(item.clone()) {
                out.push_back(reply);
            }
        } else if let Ok(chunk) = serde_json::from_value::<ScriptedChunk>(item.clone()) {
            out.push_back(ScriptedReply {
                chunks: vec![chunk],
            });
        }
    }
    out
}

fn load_script_file(path: &Path) -> VecDeque<ScriptedReply> {
    let Ok(text) = std::fs::read_to_string(path) else {
        return VecDeque::new();
    };
    let Ok(raw) = serde_json::from_str::<Value>(&text) else {
        return VecDeque::new();
    };
    parse_script_value(raw)
}

#[derive(Debug, Clone)]
pub struct FakeProvider {
    provider_name: String,
    loaded: Arc<Mutex<HashMap<String, LoadOptions>>>,
    script: Arc<Mutex<VecDeque<ScriptedReply>>>,
    delay: Duration,
    fail_load: bool,
    fail_chat: bool,
    vram_per_model_gb: f64,
    native_pull: bool,
}

pub type FakeOllama = FakeProvider;

impl Default for FakeProvider {
    fn default() -> Self {
        Self::new()
    }
}

impl FakeProvider {
    pub fn new() -> Self {
        Self {
            provider_name: "Ollama".to_string(),
            loaded: Arc::new(Mutex::new(HashMap::new())),
            script: Arc::new(Mutex::new(VecDeque::new())),
            delay: Duration::ZERO,
            fail_load: false,
            fail_chat: false,
            vram_per_model_gb: 2.0,
            native_pull: true,
        }
    }

    pub fn from_env() -> Self {
        let mut provider = Self::new();
        if let Ok(delay_str) = std::env::var("ORQIS_FAKE_DELAY") {
            if let Ok(secs) = delay_str.trim().parse::<f64>() {
                if secs.is_finite() && secs > 0.0 {
                    provider.delay = Duration::from_secs_f64(secs);
                }
            }
        }
        if let Ok(script_path) = std::env::var("ORQIS_FAKE_SCRIPT") {
            let trimmed = script_path.trim();
            if !trimmed.is_empty() {
                let path = Path::new(trimmed);
                if path.is_file() {
                    let parsed = load_script_file(path);
                    if let Ok(mut guard) = provider.script.lock() {
                        *guard = parsed;
                    }
                }
            }
        }
        provider
    }

    pub fn with_name(mut self, name: impl Into<String>) -> Self {
        self.provider_name = name.into();
        self
    }

    pub fn with_fail_load(mut self, fail: bool) -> Self {
        self.fail_load = fail;
        self
    }

    pub fn with_fail_chat(mut self, fail: bool) -> Self {
        self.fail_chat = fail;
        self
    }

    pub fn with_delay(mut self, delay: Duration) -> Self {
        self.delay = delay;
        self
    }

    pub fn with_vram_per_model_gb(mut self, vram_gb: f64) -> Self {
        self.vram_per_model_gb = vram_gb;
        self
    }

    pub fn with_native_pull(mut self, enabled: bool) -> Self {
        self.native_pull = enabled;
        self
    }

    pub fn with_provider_kind(mut self, kind: ProviderKind) -> Self {
        match kind {
            ProviderKind::LlamaCpp => {
                self.provider_name = "llama.cpp".to_string();
                self.native_pull = false;
            }
            ProviderKind::Ollama => {
                self.provider_name = "Ollama".to_string();
                self.native_pull = true;
            }
        }
        self
    }

    pub fn script_queue(&self) -> Arc<Mutex<VecDeque<ScriptedReply>>> {
        Arc::clone(&self.script)
    }

    pub fn push_reply(&self, reply: ScriptedReply) {
        if let Ok(mut guard) = self.script.lock() {
            guard.push_back(reply);
        }
    }

    pub fn push_chunks(&self, chunks: Vec<ScriptedChunk>) {
        self.push_reply(ScriptedReply { chunks });
    }

    pub fn loaded_options(&self, model_id: &str) -> Option<LoadOptions> {
        self.loaded
            .lock()
            .ok()
            .and_then(|g| g.get(model_id).copied())
    }

    pub fn drop_resident(&self, model_id: &str) {
        if let Ok(mut guard) = self.loaded.lock() {
            guard.remove(model_id);
        }
    }
}

fn default_schema_reply(schema: &Value) -> String {
    let props = schema.get("properties").and_then(Value::as_object);
    if let Some(map) = props {
        if map.contains_key("steps") {
            return json!({
                "title": "Contract Test Plan",
                "steps": [
                    {
                        "id": "s1",
                        "title": "Inspect workspace",
                        "short": "Inspect workspace",
                        "agent": "data",
                        "instructions": "Review the request.",
                        "depends_on": [],
                        "checkpoint": false
                    },
                    {
                        "id": "s2",
                        "title": "Write summary",
                        "short": "Write summary",
                        "agent": "writing",
                        "instructions": "Summarize findings.",
                        "depends_on": ["s1"],
                        "checkpoint": true
                    }
                ]
            })
            .to_string();
        }
        if map.contains_key("preferences") {
            return json!({ "preferences": [] }).to_string();
        }
    }
    "{}".to_string()
}

#[async_trait]
impl InferenceProvider for FakeProvider {
    fn name(&self) -> &str {
        &self.provider_name
    }

    fn availability(&self) -> (bool, String) {
        (true, "fake".to_string())
    }

    async fn version(&self) -> Option<String> {
        Some("fake-1".to_string())
    }

    async fn load(&self, model: &ModelRecord, opts: LoadOptions) -> Result<(), CoreError> {
        if self.fail_load {
            return Err(CoreError::Provider("boom".to_string()));
        }
        if !model.installed() {
            return Err(CoreError::Provider(format!(
                "{} isn't downloaded",
                model.spec.name
            )));
        }
        let mut guard = self
            .loaded
            .lock()
            .map_err(|_| CoreError::Provider("FakeProvider lock poisoned".to_string()))?;
        guard.insert(model.id().to_string(), opts);
        Ok(())
    }

    async fn unload(&self, model_id: &str) -> Result<(), CoreError> {
        if let Ok(mut guard) = self.loaded.lock() {
            guard.remove(model_id);
        }
        Ok(())
    }

    fn is_loaded(&self, model_id: &str) -> bool {
        self.loaded
            .lock()
            .map(|g| g.contains_key(model_id))
            .unwrap_or(false)
    }

    async fn chat_stream(
        &self,
        model_id: &str,
        _messages: &[ChatMessage],
        params: &ChatParams,
    ) -> Result<ChatStream, CoreError> {
        if !self.is_loaded(model_id) {
            return Err(CoreError::Provider("not loaded".to_string()));
        }
        if self.fail_chat {
            return Err(CoreError::Provider("fake chat error".to_string()));
        }

        let scripted = if params.max_tokens > 1 {
            self.script.lock().ok().and_then(|mut q| q.pop_front())
        } else {
            None
        };
        let delay = self.delay;
        let json_schema = params.json_schema.clone();
        let thinking = params.thinking;
        let max_tokens = params.max_tokens as usize;

        let (tx, rx) = mpsc::channel::<Result<ChatChunk, CoreError>>(32);
        tokio::spawn(async move {
            if let Some(reply) = scripted {
                let mut sent_chunks = 0usize;
                for item in reply.chunks {
                    if !delay.is_zero() {
                        tokio::time::sleep(delay).await;
                    }
                    sent_chunks += 1;
                    if tx
                        .send(Ok(ChatChunk {
                            content: item.content,
                            reasoning: item.reasoning,
                            tool_calls: item.tool_calls,
                            ..Default::default()
                        }))
                        .await
                        .is_err()
                    {
                        return;
                    }
                }
                let completion_tokens = sent_chunks.max(1) as u64;
                let _ = tx
                    .send(Ok(ChatChunk {
                        done: true,
                        finish_reason: Some("stop".to_string()),
                        stats: json!({
                            "ttft_ms": 12.0,
                            "tok_s": 50.0,
                            "prompt_tok_s": 900.0,
                            "completion_tokens": completion_tokens,
                            "prompt_tokens": 12,
                        }),
                        ..Default::default()
                    }))
                    .await;
                return;
            }

            if let Some(schema) = json_schema {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                let body = default_schema_reply(&schema);
                if tx
                    .send(Ok(ChatChunk {
                        content: body,
                        ..Default::default()
                    }))
                    .await
                    .is_err()
                {
                    return;
                }
                let _ = tx
                    .send(Ok(ChatChunk {
                        done: true,
                        finish_reason: Some("stop".to_string()),
                        stats: json!({
                            "ttft_ms": 12.0,
                            "tok_s": 50.0,
                            "prompt_tok_s": 900.0,
                            "completion_tokens": 20,
                            "prompt_tokens": 20,
                        }),
                        ..Default::default()
                    }))
                    .await;
                return;
            }

            if thinking == Some(true)
                && tx
                    .send(Ok(ChatChunk {
                        reasoning: "Let me think.".to_string(),
                        ..Default::default()
                    }))
                    .await
                    .is_err()
            {
                return;
            }

            let words = ["Hello", " world"];
            let count = max_tokens.min(words.len());
            for word in &words[..count] {
                if !delay.is_zero() {
                    tokio::time::sleep(delay).await;
                }
                if tx
                    .send(Ok(ChatChunk {
                        content: (*word).to_string(),
                        ..Default::default()
                    }))
                    .await
                    .is_err()
                {
                    return;
                }
            }
            let _ = tx
                .send(Ok(ChatChunk {
                    done: true,
                    finish_reason: Some("stop".to_string()),
                    stats: json!({
                        "ttft_ms": 12.0,
                        "tok_s": 50.0,
                        "prompt_tok_s": 900.0,
                        "completion_tokens": count as u64,
                        "prompt_tokens": 10,
                    }),
                    ..Default::default()
                }))
                .await;
        });

        Ok(MpscChatStream::into_stream(rx))
    }

    async fn shutdown(&self) -> Result<(), CoreError> {
        if let Ok(mut guard) = self.loaded.lock() {
            guard.clear();
        }
        Ok(())
    }

    async fn resident_ids(&self) -> Option<HashSet<String>> {
        self.loaded
            .lock()
            .ok()
            .map(|g| g.keys().cloned().collect())
    }

    async fn resident_vram_gb(&self, model_id: &str) -> Option<f64> {
        if self.is_loaded(model_id) {
            Some(self.vram_per_model_gb)
        } else {
            None
        }
    }

    fn supports_native_pull(&self) -> bool {
        self.native_pull
    }

    async fn pull_native(
        &self,
        model: &ModelRecord,
        on_progress: Option<NativePullProgressCb>,
    ) -> Result<(), CoreError> {
        if !self.native_pull {
            return Err(CoreError::Provider(
                "Native model pull is not supported by this provider".to_string(),
            ));
        }
        if let Some(cb) = on_progress {
            cb(50, 100, "pulling manifest");
            cb(100, 100, "success");
        }
        if let Some(parent) = model.path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let part = model.path.with_extension("part");
        let payload = json!({
            "size_bytes": 1_000_000,
            "meta": {
                "architecture": "qwen3vl",
                "size_label": "4B",
            },
            "capabilities": ["vision", "tools"],
        });
        std::fs::write(&part, serde_json::to_string(&payload)?)?;
        std::fs::rename(&part, &model.path)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::inference::llama_cpp::ThinkTagParser;
    use futures_util::StreamExt;
    use orqis_protocol::{ModelMeta, ModelOverride, ModelSpec};
    use std::path::PathBuf;

    fn sample_model(id: &str, installed: bool) -> ModelRecord {
        ModelRecord {
            spec: ModelSpec {
                id: id.to_string(),
                name: id.to_string(),
                file: format!("{id}.gguf"),
                source: None,
                ctx: 8192,
                caps: vec!["chat".to_string()],
                ollama_tag: None,
            },
            path: PathBuf::from(format!("/tmp/{id}.gguf")),
            configured: true,
            state: if installed {
                crate::traits::ModelState::OnDemand
            } else {
                crate::traits::ModelState::NotInstalled
            },
            error: None,
            meta: ModelMeta::default(),
            size_bytes: if installed { Some(1024) } else { None },
            overrides: ModelOverride::default(),
        }
    }

    #[tokio::test]
    async fn fake_provider_script_and_planner_json() {
        let p = FakeProvider::new();
        let rec = sample_model("small", true);
        p.load(
            &rec,
            LoadOptions {
                ctx: 8192,
                gpu_layers: 99,
            },
        )
        .await
        .unwrap();
        assert!(p.is_loaded("small"));
        assert_eq!(p.resident_vram_gb("small").await, Some(2.0));

        p.push_reply(ScriptedReply::tool_call(
            "call_1",
            "read_file",
            json!({"path": "a.txt"}),
        ));

        let mut stream = p
            .chat_stream("small", &[ChatMessage::user("hi")], &ChatParams::default())
            .await
            .unwrap();
        let mut chunks = Vec::new();
        while let Some(c) = stream.next().await {
            chunks.push(c.unwrap());
        }
        assert_eq!(chunks.len(), 2);
        assert_eq!(chunks[0].tool_calls[0].name, "read_file");
        assert!(chunks[1].done);
        assert_eq!(chunks[1].stats["ttft_ms"], json!(12.0));
        assert_eq!(chunks[1].stats["tok_s"], json!(50.0));
        assert_eq!(chunks[1].stats["prompt_tok_s"], json!(900.0));

        let params = ChatParams {
            json_schema: Some(json!({ "properties": { "steps": {} } })),
            ..Default::default()
        };
        let mut plan_stream = p
            .chat_stream("small", &[ChatMessage::user("plan")], &params)
            .await
            .unwrap();
        let first = plan_stream.next().await.unwrap().unwrap();
        let parsed: Value = serde_json::from_str(&first.content).unwrap();
        assert_eq!(parsed["title"], "Contract Test Plan");
        assert_eq!(parsed["steps"].as_array().unwrap().len(), 2);
    }

    #[test]
    fn think_tag_parser_splits_across_chunks() {
        let mut parser = ThinkTagParser::new();
        let (c1, r1) = parser.push("<thi");
        assert_eq!((c1.as_str(), r1.as_str()), ("", ""));
        let (c2, r2) = parser.push("nk>step 1</th");
        assert_eq!((c2.as_str(), r2.as_str()), ("", "step 1"));
        let (c3, r3) = parser.push("ink>answer");
        assert_eq!((c3.as_str(), r3.as_str()), ("answer", ""));
        let (c4, r4) = parser.finish();
        assert_eq!((c4.as_str(), r4.as_str()), ("", ""));
    }
}
