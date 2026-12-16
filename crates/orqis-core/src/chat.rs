use crate::agents::{run_agent_loop, AgentLoopContext, ModelHost, ToolHost};
use crate::context::{
    chat_system_prompt, format_attachments, trim_chat_history, truncate_chars,
};
use crate::events::EventBus;
use crate::history::{ConversationStore, MessagePatch, NewMessageFields};
use crate::routing::route_chat;
use crate::traits::{ChatMessage, ChatParams, CoreError, ModelState};
use orqis_protocol::{
    ActiveChatRef, Attachment as ProtocolAttachment, ChatRequestBody, ChatStartResponse,
    RouteDecision, ToolCallEntry,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::watch;
use tokio::task::JoinHandle;
use tracing::warn;

pub const FLUSH_EVERY: Duration = Duration::from_millis(50);
pub const MAX_ATTACHMENT_CHARS: usize = 60_000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Attachment {
    pub name: String,
    pub content: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChatRequest {
    pub text: String,
    pub conversation_id: Option<String>,
    pub model: String,
    pub thinking: bool,
    pub tools: bool,
    pub attachments: Vec<Attachment>,
    pub project_id: Option<String>,
}

impl From<ChatRequestBody> for ChatRequest {
    fn from(b: ChatRequestBody) -> Self {
        Self {
            text: b.text,
            conversation_id: b.conversation_id,
            model: b.model,
            thinking: b.thinking,
            tools: b.tools,
            attachments: b
                .attachments
                .into_iter()
                .map(|a| Attachment {
                    name: a.name,
                    content: a.content,
                })
                .collect(),
            project_id: b.project_id,
        }
    }
}

pub fn user_content(text: &str, attachments: Option<&[ProtocolAttachment]>) -> String {
    format_attachments(text, attachments)
}

#[derive(Clone)]
struct ChatDeps {
    models: Arc<dyn ModelHost>,
    store: Arc<ConversationStore>,
    bus: EventBus,
    tools: Option<Arc<dyn ToolHost>>,
}

struct ActiveChat {
    info: ActiveChatRef,
    cancel_tx: watch::Sender<bool>,
    handle: Arc<tokio::sync::Mutex<Option<JoinHandle<()>>>>,
}

#[derive(Default)]
struct TurnBuffers {
    content: String,
    reasoning: String,
    pending_c: String,
    pending_r: String,
    tool_log: Vec<ToolCallEntry>,
    stats: Option<Value>,
}

enum TurnOutcome {
    Complete,
    Cancelled,
    Error(String),
}

pub type GpuBusyCheck = Arc<dyn Fn() -> bool + Send + Sync>;

#[derive(Clone)]
pub struct ChatService {
    deps: Option<ChatDeps>,
    active_chat: Arc<Mutex<Option<ActiveChat>>>,
    gpu_busy_elsewhere: Arc<RwLock<GpuBusyCheck>>,
}

impl std::fmt::Debug for ChatService {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ChatService")
            .field("active", &self.active())
            .finish()
    }
}

impl Default for ChatService {
    fn default() -> Self {
        Self {
            deps: None,
            active_chat: Arc::new(Mutex::new(None)),
            gpu_busy_elsewhere: Arc::new(RwLock::new(Arc::new(|| false))),
        }
    }
}

impl ChatService {
    pub fn new(
        models: Arc<dyn ModelHost>,
        store: Arc<ConversationStore>,
        bus: EventBus,
        tools: Option<Arc<dyn ToolHost>>,
    ) -> Self {
        Self {
            deps: Some(ChatDeps {
                models,
                store,
                bus,
                tools,
            }),
            active_chat: Arc::new(Mutex::new(None)),
            gpu_busy_elsewhere: Arc::new(RwLock::new(Arc::new(|| false))),
        }
    }

    pub fn set_gpu_busy_check(&self, check: Arc<dyn Fn() -> bool + Send + Sync>) {
        if let Ok(mut guard) = self.gpu_busy_elsewhere.write() {
            *guard = check;
        }
    }

    fn is_gpu_busy_elsewhere(&self) -> bool {
        let f = self
            .gpu_busy_elsewhere
            .read()
            .unwrap_or_else(|e| e.into_inner())
            .clone();
        f()
    }

    pub fn active(&self) -> Option<ActiveChatRef> {
        self.active_chat
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .as_ref()
            .map(|a| a.info.clone())
    }

    pub fn route(&self, text: &str, tools: bool) -> Result<RouteDecision, CoreError> {
        let deps = self
            .deps
            .as_ref()
            .ok_or_else(|| CoreError::Other("ChatService is not initialized".to_string()))?;
        let records = deps.models.list_models();
        let installed: HashSet<String> = records
            .iter()
            .filter(|r| r.installed() && r.state != ModelState::Error)
            .map(|r| r.id().to_string())
            .collect();
        let loaded: HashSet<String> = records
            .iter()
            .filter(|r| r.state == ModelState::Loaded)
            .map(|r| r.id().to_string())
            .collect();
        route_chat(text, &installed, &loaded, tools)
    }

    pub async fn start(&self, req: ChatRequest) -> Result<ChatStartResponse, CoreError> {
        let deps = self
            .deps
            .as_ref()
            .ok_or_else(|| CoreError::Other("ChatService is not initialized".to_string()))?
            .clone();

        if self.active().is_some() {
            return Err(CoreError::Busy(
                "A reply is already being generated. Stop it or wait for it to finish.".to_string(),
            ));
        }
        if self.is_gpu_busy_elsewhere() {
            return Err(CoreError::Busy(
                "A multi-agent task is running. Stop it or wait for it to finish.".to_string(),
            ));
        }

        let text = req.text.trim().to_string();
        if text.is_empty() {
            return Err(CoreError::BadRequest("Message is empty".to_string()));
        }

        let conv = if let Some(ref cid) = req.conversation_id {
            Some(
                deps.store
                    .conversation(cid)?
                    .ok_or_else(|| CoreError::NotFound(format!("Unknown conversation '{cid}'")))?,
            )
        } else {
            None
        };

        if conv.is_none() {
            if let Some(ref pid) = req.project_id {
                if deps.store.project(pid)?.is_none() {
                    return Err(CoreError::NotFound(format!("Unknown project '{pid}'")));
                }
            }
        }

        let conv = match conv {
            Some(c) => c,
            None => {
                let title = truncate_chars(text.lines().next().unwrap_or(""), 80);
                deps.store
                    .create_conversation(&title, "chat", req.project_id.as_deref())?
            }
        };

        let use_tools = req.tools
            && deps
                .tools
                .as_ref()
                .is_some_and(|t| !t.schemas(None).is_empty());

        let decision = if req.model == "auto" {
            self.route(&text, use_tools)?
        } else {
            let rec = deps.models.get_model(&req.model)?;
            if !rec.installed() {
                return Err(CoreError::BadRequest(format!(
                    "{} isn't downloaded",
                    rec.spec.name
                )));
            }
            RouteDecision {
                model_id: req.model.clone(),
                reason: "chosen manually".to_string(),
                preferred: None,
                avoided_switch: false,
                candidates: Vec::new(),
            }
        };

        let attachments: Vec<ProtocolAttachment> = req
            .attachments
            .into_iter()
            .map(|a| ProtocolAttachment {
                name: a.name,
                content: truncate_chars(&a.content, MAX_ATTACHMENT_CHARS),
            })
            .collect();
        let attachment_names: Vec<String> = attachments.iter().map(|a| a.name.clone()).collect();

        let user_msg = deps.store.add_message(
            &conv.id,
            "user",
            &text,
            NewMessageFields {
                attachments: if attachments.is_empty() {
                    None
                } else {
                    Some(attachments)
                },
                ..Default::default()
            },
        )?;
        let reply_msg = deps.store.add_message(
            &conv.id,
            "assistant",
            "",
            NewMessageFields {
                model_id: Some(decision.model_id.clone()),
                route_reason: Some(decision.reason.clone()),
                status: Some("streaming".to_string()),
                ..Default::default()
            },
        )?;

        let info = ChatStartResponse {
            conversation_id: conv.id.clone(),
            conversation_title: conv.title,
            user_message_id: user_msg.id,
            user_text: text,
            attachments: attachment_names,
            message_id: reply_msg.id.clone(),
            model_id: Some(decision.model_id.clone()),
            reason: decision.reason,
            preferred: decision.preferred,
            avoided_switch: decision.avoided_switch,
            thinking: req.thinking,
            tools: use_tools,
            project_id: conv.project.clone(),
            image: None,
        };

        if let Ok(val) = serde_json::to_value(&info) {
            deps.bus.publish("chat.started", val);
        }

        let (cancel_tx, cancel_rx) = watch::channel(false);
        let this = self.clone();
        let conv_id = conv.id;
        let msg_id = reply_msg.id;
        let model_id = decision.model_id;
        let thinking = req.thinking;
        let project_id = conv.project;

        let mut guard = self.active_chat.lock().unwrap_or_else(|e| e.into_inner());
        let handle = tokio::spawn(async move {
            this.run_turn(
                conv_id,
                msg_id,
                model_id,
                thinking,
                use_tools,
                project_id,
                cancel_rx,
            )
            .await;
        });

        *guard = Some(ActiveChat {
            info: ActiveChatRef {
                conversation_id: info.conversation_id.clone(),
                message_id: info.message_id.clone(),
            },
            cancel_tx,
            handle: Arc::new(tokio::sync::Mutex::new(Some(handle))),
        });

        Ok(info)
    }

    pub async fn cancel(&self, message_id: Option<&str>) -> bool {
        let (cancel_tx, handle_arc) = {
            let guard = self.active_chat.lock().unwrap_or_else(|e| e.into_inner());
            let Some(ref active) = *guard else {
                return false;
            };
            if let Some(mid) = message_id {
                if active.info.message_id != mid {
                    return false;
                }
            }
            (active.cancel_tx.clone(), Arc::clone(&active.handle))
        };

        let _ = cancel_tx.send(true);
        let handle = handle_arc.lock().await.take();
        if let Some(h) = handle {
            let _ = h.await;
        }
        true
    }

    pub async fn shutdown(&self) {
        let _ = self.cancel(None).await;
    }

    pub async fn make_resident(&self, model_id: &str, ids: Value) -> Result<(), CoreError> {
        let deps = self
            .deps
            .as_ref()
            .ok_or_else(|| CoreError::Other("ChatService is not initialized".to_string()))?
            .clone();
        let rec = deps.models.get_model(model_id)?;
        if rec.state == ModelState::Loaded && deps.models.is_loaded(model_id) {
            return Ok(());
        }
        let (need, _) = deps.models.vram_needed(&rec);
        let budget = deps.models.vram_budget_gb();

        let mut others_with_vram: Vec<(String, f64)> = deps
            .models
            .loaded_ids()
            .into_iter()
            .filter(|m| m != model_id)
            .map(|m| {
                let v = deps
                    .models
                    .get_model(&m)
                    .map(|r| deps.models.vram_needed(&r).0)
                    .unwrap_or(0.0);
                (m, v)
            })
            .collect();
        others_with_vram.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));

        let mut evicted = Vec::new();
        for (other, _) in others_with_vram {
            if deps.models.vram_committed(Some(model_id)) + need <= budget {
                continue;
            }
            evicted.push(other.clone());
            deps.models.unload(&other).await?;
        }

        let mut status_map = match ids {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        status_map.insert("status".to_string(), Value::String("loading".to_string()));
        status_map.insert("model_id".to_string(), Value::String(model_id.to_string()));
        status_map.insert("evicted".to_string(), json!(evicted));
        deps.bus.publish("chat.status", Value::Object(status_map));

        deps.models.load(model_id).await?;
        Ok(())
    }

    pub fn build_history(
        &self,
        conv_id: &str,
        reply_id: &str,
        ctx: u32,
        max_tokens: u32,
        system: &str,
    ) -> Result<Vec<ChatMessage>, CoreError> {
        let deps = self
            .deps
            .as_ref()
            .ok_or_else(|| CoreError::Other("ChatService is not initialized".to_string()))?;
        let messages = deps.store.messages(conv_id)?;
        Ok(trim_chat_history(
            system,
            &messages,
            Some(reply_id),
            ctx,
            max_tokens,
        ))
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_turn_body(
        &self,
        conv_id: &str,
        msg_id: &str,
        model_id: &str,
        thinking: bool,
        use_tools: bool,
        project_id: Option<&str>,
        buf: Arc<Mutex<TurnBuffers>>,
    ) -> Result<(), CoreError> {
        let deps = self
            .deps
            .as_ref()
            .ok_or_else(|| CoreError::Other("ChatService is not initialized".to_string()))?
            .clone();
        let started = Instant::now();
        let ids = json!({
            "conversation_id": conv_id,
            "message_id": msg_id,
        });

        let switch_started = Instant::now();
        self.make_resident(model_id, ids.clone()).await?;
        let switch_s = switch_started.elapsed().as_secs_f64();

        let rec = deps.models.get_model(model_id)?;
        let max_tokens = if thinking { 4096 } else { 2048 };
        let tools_opt = if use_tools {
            deps.tools.clone()
        } else {
            None
        };
        let project = match project_id {
            Some(pid) => deps.store.project(pid)?,
            None => None,
        };
        if let Some(ref tool_host) = deps.tools {
            tool_host.set_focus(project.as_ref().and_then(|p| p.folder.as_deref()));
        }

        let tools_note = tools_opt.as_ref().map(|t| t.system_note());
        let system = chat_system_prompt(project.as_ref(), tools_note.as_deref(), &[]);
        let temperature = if thinking {
            0.6
        } else if use_tools {
            0.4
        } else {
            0.7
        };
        let schemas = tools_opt.as_ref().map(|t| t.schemas(None));
        let params = ChatParams {
            max_tokens,
            temperature,
            top_p: if thinking { 0.95 } else { 0.8 },
            thinking: Some(thinking),
            stop: None,
            tools: schemas,
            json_schema: None,
            seed: None,
            extra: Value::Object(Map::new()),
        };

        let mut messages = self.build_history(conv_id, msg_id, rec.ctx(), max_tokens, &system)?;
        let loop_ctx = AgentLoopContext {
            context: ids,
            max_tool_calls: None,
            assistant: false,
        };

        let max_rounds = tools_opt
            .as_ref()
            .map(|t| t.max_tool_steps())
            .unwrap_or(0);
        let provider = deps.models.provider();
        let tool_exec = tools_opt.as_ref().map(|t| t.as_executor());
        let bus = deps.bus.clone();
        let last_flush = Arc::new(Mutex::new(Instant::now()));

        let result = {
            let buf_text = Arc::clone(&buf);
            let bus_text = bus.clone();
            let lf_text = Arc::clone(&last_flush);
            let cid_text = conv_id.to_string();
            let mid_text = msg_id.to_string();
            let on_text = move |text: &str, thought: &str| {
                let delta = {
                    let mut b = buf_text.lock().unwrap_or_else(|e| e.into_inner());
                    b.content.push_str(text);
                    b.reasoning.push_str(thought);
                    b.pending_c.push_str(text);
                    b.pending_r.push_str(thought);
                    let mut lf = lf_text.lock().unwrap_or_else(|e| e.into_inner());
                    if lf.elapsed() >= FLUSH_EVERY {
                        *lf = Instant::now();
                        if b.pending_c.is_empty() && b.pending_r.is_empty() {
                            None
                        } else {
                            Some((
                                std::mem::take(&mut b.pending_c),
                                std::mem::take(&mut b.pending_r),
                            ))
                        }
                    } else {
                        None
                    }
                };
                if let Some((pc, pr)) = delta {
                    bus_text.publish(
                        "chat.delta",
                        json!({
                            "conversation_id": cid_text,
                            "message_id": mid_text,
                            "content": pc,
                            "reasoning": pr,
                        }),
                    );
                }
            };

            let buf_tool = Arc::clone(&buf);
            let bus_tool = bus.clone();
            let lf_tool = Arc::clone(&last_flush);
            let cid_tool = conv_id.to_string();
            let mid_tool = msg_id.to_string();
            let on_tool = move |entry: &ToolCallEntry| {
                let delta = {
                    let mut b = buf_tool.lock().unwrap_or_else(|e| e.into_inner());
                    let d = if b.pending_c.is_empty() && b.pending_r.is_empty() {
                        None
                    } else {
                        *lf_tool.lock().unwrap_or_else(|e| e.into_inner()) = Instant::now();
                        Some((
                            std::mem::take(&mut b.pending_c),
                            std::mem::take(&mut b.pending_r),
                        ))
                    };
                    if let Some(slot) = b.tool_log.iter_mut().find(|t| t.id == entry.id) {
                        *slot = entry.clone();
                    } else {
                        b.tool_log.push(entry.clone());
                    }
                    d
                };
                if let Some((pc, pr)) = delta {
                    bus_tool.publish(
                        "chat.delta",
                        json!({
                            "conversation_id": cid_tool,
                            "message_id": mid_tool,
                            "content": pc,
                            "reasoning": pr,
                        }),
                    );
                }
                bus_tool.publish(
                    "chat.tool",
                    json!({
                        "conversation_id": cid_tool,
                        "message_id": mid_tool,
                        "call": entry,
                    }),
                );
            };

            run_agent_loop(
                provider.as_ref(),
                model_id,
                &mut messages,
                &params,
                tool_exec,
                &loop_ctx,
                on_text,
                on_tool,
                max_rounds,
            )
            .await?
        };

        let mut stats_map = match result.stats {
            Value::Object(m) => m,
            _ => Map::new(),
        };
        stats_map.insert(
            "switch_s".to_string(),
            Value::from((switch_s * 100.0).round() / 100.0),
        );
        stats_map.insert("thinking".to_string(), Value::from(thinking));
        stats_map.insert(
            "total_s".to_string(),
            Value::from((started.elapsed().as_secs_f64() * 100.0).round() / 100.0),
        );
        buf.lock().unwrap_or_else(|e| e.into_inner()).stats = Some(Value::Object(stats_map));
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_turn(
        &self,
        conv_id: String,
        msg_id: String,
        model_id: String,
        thinking: bool,
        use_tools: bool,
        project_id: Option<String>,
        mut cancel_rx: watch::Receiver<bool>,
    ) {
        let Some(deps) = self.deps.clone() else {
            return;
        };
        let buf = Arc::new(Mutex::new(TurnBuffers::default()));

        let outcome = tokio::select! {
            biased;
            _ = async {
                while !*cancel_rx.borrow() {
                    if cancel_rx.changed().await.is_err() {
                        break;
                    }
                }
            } => TurnOutcome::Cancelled,
            res = self.run_turn_body(
                &conv_id,
                &msg_id,
                &model_id,
                thinking,
                use_tools,
                project_id.as_deref(),
                Arc::clone(&buf),
            ) => match res {
                Ok(()) => TurnOutcome::Complete,
                Err(e) => TurnOutcome::Error(e.to_string()),
            },
        };

        let final_buf = {
            let mut guard = buf.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *guard)
        };

        if !final_buf.pending_c.is_empty() || !final_buf.pending_r.is_empty() {
            deps.bus.publish(
                "chat.delta",
                json!({
                    "conversation_id": conv_id,
                    "message_id": msg_id,
                    "content": final_buf.pending_c,
                    "reasoning": final_buf.pending_r,
                }),
            );
        }

        let (status, error) = match outcome {
            TurnOutcome::Complete => ("complete", None),
            TurnOutcome::Cancelled => ("cancelled", None),
            TurnOutcome::Error(e) => {
                warn!("Chat generation failed: {e}");
                ("error", Some(e))
            }
        };

        let tool_calls_opt = if final_buf.tool_log.is_empty() {
            None
        } else {
            Some(final_buf.tool_log)
        };
        *self.active_chat.lock().unwrap_or_else(|e| e.into_inner()) = None;
        if let Some(ref tool_host) = deps.tools {
            tool_host.set_focus(None);
        }

        let trimmed_content = final_buf.content.trim().to_string();
        if let Err(e) = deps.store.update_message(
            &msg_id,
            MessagePatch::default()
                .content(trimmed_content)
                .reasoning(final_buf.reasoning)
                .status(status)
                .error(error.clone())
                .stats(final_buf.stats.clone())
                .tool_calls(tool_calls_opt),
        ) {
            warn!("Failed to persist chat message {msg_id}: {e}");
        }

        deps.bus.publish(
            "chat.done",
            json!({
                "conversation_id": conv_id,
                "message_id": msg_id,
                "status": status,
                "error": error,
                "stats": final_buf.stats.unwrap_or_else(|| json!({})),
                "model_id": model_id,
            }),
        );
    }
}
