use std::collections::HashSet;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use gpui::Context;
use orqis_protocol::{
    AttachmentInput, ChatCancelResponse, ChatRequestBody, ChatStartResponse,
    ConversationDetailResponse, ConversationSummary, ConversationsListResponse,
    DeleteConversationResponse, ImageChatBody, Message, RenameConversationBody, ToolCallEntry,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::AppStores;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MessageStatus {
    Streaming,
    #[default]
    Complete,
    Cancelled,
    Error,
}

impl MessageStatus {
    pub fn from_wire(s: &str) -> Self {
        match s {
            "streaming" => Self::Streaming,
            "cancelled" => Self::Cancelled,
            "error" => Self::Error,
            _ => Self::Complete,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ChatStats {
    pub ttft_ms: Option<f64>,
    pub tok_s: Option<f64>,
    pub prompt_tok_s: Option<f64>,
    pub completion_tokens: Option<u64>,
    pub prompt_tokens: Option<u64>,
    pub switch_s: Option<f64>,
    pub total_s: Option<f64>,
    pub finish_reason: Option<String>,
    pub thinking: Option<bool>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct MessageAttachmentRef {
    pub name: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub content: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct LiveMessage {
    pub id: String,
    pub conversation_id: String,
    pub role: String,
    pub content: String,
    pub reasoning: String,
    pub model_id: Option<String>,
    pub route_reason: Option<String>,
    pub status: MessageStatus,
    pub error: Option<String>,
    pub stats: Option<ChatStats>,
    pub attachments: Option<Vec<MessageAttachmentRef>>,
    pub tool_calls: Option<Vec<ToolCallEntry>>,
    pub created_at: f64,
}

impl From<Message> for LiveMessage {
    fn from(m: Message) -> Self {
        let stats = m
            .stats
            .and_then(|v| serde_json::from_value::<ChatStats>(v).ok());
        let attachments = m.attachments.map(|list| {
            list.into_iter()
                .map(|a| MessageAttachmentRef {
                    name: a.name,
                    content: Some(a.content),
                })
                .collect()
        });
        Self {
            id: m.id,
            conversation_id: m.conversation_id,
            role: m.role,
            content: m.content,
            reasoning: m.reasoning,
            model_id: m.model_id,
            route_reason: m.route_reason,
            status: MessageStatus::from_wire(&m.status),
            error: m.error,
            stats,
            attachments,
            tool_calls: m.tool_calls,
            created_at: m.created_at,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SwitchingInfo {
    pub message_id: String,
    pub model_id: String,
    pub evicted: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct DeltaSample {
    pub t: Instant,
    pub n: usize,
}

pub struct ChatStore {
    pub conversation_id: Option<String>,
    pub title: String,
    pub messages: Vec<LiveMessage>,
    pub active_message_id: Option<String>,
    pub switching: Option<SwitchingInfo>,
    pub conversations: Vec<ConversationSummary>,
    pub thinking: bool,
    pub tools: bool,
    pub model: String,
    pub recent: Vec<DeltaSample>,
    pub last_stats: Option<ChatStats>,
}

impl Default for ChatStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ChatStore {
    pub fn new() -> Self {
        Self {
            conversation_id: None,
            title: "New chat".to_string(),
            messages: Vec::new(),
            active_message_id: None,
            switching: None,
            conversations: Vec::new(),
            thinking: false,
            tools: true,
            model: "auto".to_string(),
            recent: Vec::new(),
            last_stats: None,
        }
    }

    pub fn set_thinking(&mut self, thinking: bool, cx: &mut Context<Self>) {
        self.thinking = thinking;
        cx.notify();
    }

    pub fn set_tools(&mut self, tools: bool, cx: &mut Context<Self>) {
        self.tools = tools;
        cx.notify();
    }

    pub fn set_model(&mut self, model: impl Into<String>, cx: &mut Context<Self>) {
        self.model = model.into();
        cx.notify();
    }

    /// Rough live generation speed from recent deltas (~3.5 characters per token over 1.5s window).
    pub fn live_tokens_per_second(&self) -> f64 {
        if self.active_message_id.is_none() {
            return 0.0;
        }
        let now = Instant::now();
        let chars: usize = self
            .recent
            .iter()
            .filter(|x| now.duration_since(x.t) < Duration::from_millis(1500))
            .map(|x| x.n)
            .sum();
        (chars as f64) / 3.5 / 1.5
    }

    fn ensure_started_messages(
        &mut self,
        info: &ChatStartResponse,
        override_text: Option<&str>,
        override_attachments: Option<&[AttachmentInput]>,
    ) {
        if let Some(ref cur) = self.conversation_id {
            if cur != &info.conversation_id {
                return;
            }
        }
        let now = now_secs();
        let existing_ids: HashSet<String> = self.messages.iter().map(|m| m.id.clone()).collect();
        let user_text = override_text.unwrap_or(&info.user_text);
        let attach_names: Vec<String> = match override_attachments {
            Some(atts) => atts.iter().map(|a| a.name.clone()).collect(),
            None => info.attachments.clone(),
        };

        if !existing_ids.contains(&info.user_message_id) {
            self.messages.push(LiveMessage {
                id: info.user_message_id.clone(),
                conversation_id: info.conversation_id.clone(),
                role: "user".to_string(),
                content: user_text.to_string(),
                reasoning: String::new(),
                model_id: None,
                route_reason: None,
                status: MessageStatus::Complete,
                error: None,
                stats: None,
                attachments: if attach_names.is_empty() {
                    None
                } else {
                    Some(
                        attach_names
                            .into_iter()
                            .map(|name| MessageAttachmentRef {
                                name,
                                content: None,
                            })
                            .collect(),
                    )
                },
                tool_calls: None,
                created_at: now,
            });
        }

        if !existing_ids.contains(&info.message_id) {
            self.messages.push(LiveMessage {
                id: info.message_id.clone(),
                conversation_id: info.conversation_id.clone(),
                role: "assistant".to_string(),
                content: String::new(),
                reasoning: String::new(),
                model_id: info.model_id.clone(),
                route_reason: Some(info.reason.clone()),
                status: MessageStatus::Streaming,
                error: None,
                stats: None,
                attachments: None,
                tool_calls: None,
                created_at: now,
            });
        }

        if self.conversation_id.is_none() && !info.conversation_title.is_empty() {
            self.title = info.conversation_title.clone();
        }
        self.conversation_id = Some(info.conversation_id.clone());
        self.active_message_id = Some(info.message_id.clone());
    }

    pub fn send(
        &mut self,
        text: String,
        attachments: Vec<AttachmentInput>,
        stores: &AppStores,
        cx: &mut Context<Self>,
    ) {
        if self.active_message_id.is_some() {
            return;
        }
        let project_id = if self.conversation_id.is_some() {
            None
        } else {
            stores.projects.read(cx).active_id.clone()
        };
        let body = ChatRequestBody {
            text: text.clone(),
            conversation_id: self.conversation_id.clone(),
            model: self.model.clone(),
            thinking: self.thinking,
            tools: self.tools,
            attachments: attachments.clone(),
            project_id,
        };
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .post::<ChatStartResponse, _>("/api/chat", &body)
                .await
            {
                Ok(info) => {
                    let _ = this.update(cx, |store, cx| {
                        store.ensure_started_messages(&info, Some(&text), Some(&attachments));
                        cx.notify();
                    });
                }
                Err(e) => {
                    let msg = e.to_string();
                    stores_clone.app.update(cx, |app, cx| {
                        app.toast_error(msg, cx);
                    });
                }
            }
        })
        .detach();
    }

    pub fn send_image(
        &mut self,
        text: String,
        model: Option<String>,
        width: u32,
        height: u32,
        stores: &AppStores,
        cx: &mut Context<Self>,
    ) {
        if self.active_message_id.is_some() {
            return;
        }
        let project_id = if self.conversation_id.is_some() {
            None
        } else {
            stores.projects.read(cx).active_id.clone()
        };
        let body = ImageChatBody {
            text: text.clone(),
            conversation_id: self.conversation_id.clone(),
            project_id,
            model,
            width: Some(width),
            height: Some(height),
            steps: None,
            seed: None,
        };
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .post::<ChatStartResponse, _>("/api/images/chat", &body)
                .await
            {
                Ok(info) => {
                    let _ = this.update(cx, |store, cx| {
                        store.ensure_started_messages(&info, Some(&text), Some(&[]));
                        cx.notify();
                    });
                }
                Err(e) => {
                    let msg = e.to_string();
                    stores_clone.app.update(cx, |app, cx| {
                        app.toast_error(msg, cx);
                    });
                }
            }
        })
        .detach();
    }

    pub fn cancel(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        let Some(id) = self.active_message_id.clone() else {
            return;
        };
        let stores_clone = stores.clone();
        let enc: String = url::form_urlencoded::byte_serialize(id.as_bytes()).collect();
        cx.spawn(async move |_, cx| {
            if let Err(e) = stores_clone
                .client
                .post_empty::<ChatCancelResponse>(&format!("/api/chat/cancel?message_id={enc}"))
                .await
            {
                let msg = e.to_string();
                stores_clone.app.update(cx, |app, cx| {
                    app.toast_error(msg, cx);
                });
            }
        })
        .detach();
    }

    pub fn new_chat(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        if self.active_message_id.is_some() {
            let app = stores.app.clone();
            cx.spawn(async move |_, cx| {
                app.update(cx, |a, cx| {
                    a.toast_error(
                        "Wait for the current reply to finish, or stop it first.",
                        cx,
                    );
                });
            })
            .detach();
            return;
        }
        self.conversation_id = None;
        self.title = "New chat".to_string();
        self.messages.clear();
        self.switching = None;
        cx.notify();
    }

    pub fn open(&mut self, id: String, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .get::<ConversationDetailResponse>(&format!("/api/conversations/{id}"))
                .await
            {
                Ok(conv) => {
                    let project = conv.project.clone();
                    stores_clone.projects.update(cx, |p, cx| {
                        p.set_active(project, cx);
                    });
                    let _ = this.update(cx, |store, cx| {
                        let messages: Vec<LiveMessage> =
                            conv.messages.into_iter().map(LiveMessage::from).collect();
                        let active = messages
                            .iter()
                            .find(|m| m.status == MessageStatus::Streaming)
                            .map(|m| m.id.clone());
                        store.conversation_id = Some(conv.id);
                        store.title = conv.title;
                        store.messages = messages;
                        store.active_message_id = active;
                        store.switching = None;
                        cx.notify();
                    });
                }
                Err(e) => {
                    let msg = e.to_string();
                    stores_clone.app.update(cx, |app, cx| {
                        app.toast_error(msg, cx);
                    });
                }
            }
        })
        .detach();
    }

    pub fn refresh_list(&mut self, q: Option<String>, stores: &AppStores, cx: &mut Context<Self>) {
        let client = stores.client.clone();
        cx.spawn(async move |this, cx| {
            let path = match q.filter(|s| !s.is_empty()) {
                Some(query) => {
                    let enc: String =
                        url::form_urlencoded::byte_serialize(query.as_bytes()).collect();
                    format!("/api/conversations?q={enc}")
                }
                None => "/api/conversations".to_string(),
            };
            match client.get::<ConversationsListResponse>(&path).await {
                Ok(resp) => {
                    let _ = this.update(cx, |store, cx| {
                        store.conversations = resp.conversations;
                        cx.notify();
                    });
                }
                Err(e) => {
                    tracing::warn!("Could not load conversations: {e}");
                }
            }
        })
        .detach();
    }

    pub fn rename(&mut self, title: String, stores: &AppStores, cx: &mut Context<Self>) {
        self.title = title.clone();
        cx.notify();
        let Some(id) = self.conversation_id.clone() else {
            return;
        };
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .patch::<Value, _>(
                    &format!("/api/conversations/{id}"),
                    &RenameConversationBody { title },
                )
                .await
            {
                Ok(_) => {
                    let _ = this.update(cx, |store, cx| {
                        store.refresh_list(None, &stores_clone, cx);
                    });
                }
                Err(e) => {
                    let msg = e.to_string();
                    stores_clone.app.update(cx, |app, cx| {
                        app.toast_error(msg, cx);
                    });
                }
            }
        })
        .detach();
    }

    pub fn remove(&mut self, id: String, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .delete::<DeleteConversationResponse>(&format!("/api/conversations/{id}"))
                .await
            {
                Ok(_) => {
                    let _ = this.update(cx, |store, cx| {
                        if store.conversation_id.as_deref() == Some(id.as_str()) {
                            store.conversation_id = None;
                            store.title = "New chat".to_string();
                            store.messages.clear();
                            store.active_message_id = None;
                        }
                        store.conversations.retain(|c| c.id != id);
                        cx.notify();
                    });
                }
                Err(e) => {
                    let msg = e.to_string();
                    stores_clone.app.update(cx, |app, cx| {
                        app.toast_error(msg, cx);
                    });
                }
            }
        })
        .detach();
    }

    pub fn on_event(
        &mut self,
        event_type: &str,
        data: &Value,
        stores: &AppStores,
        cx: &mut Context<Self>,
    ) {
        let msg_id = data
            .get("message_id")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        match event_type {
            "chat.started" => {
                if let Ok(info) = serde_json::from_value::<ChatStartResponse>(data.clone()) {
                    self.ensure_started_messages(&info, None, None);
                    cx.notify();
                }
            }
            "chat.tool" => {
                if let Some(call_val) = data.get("call") {
                    if let Ok(call) = serde_json::from_value::<ToolCallEntry>(call_val.clone()) {
                        if let Some(m) = self.messages.iter_mut().find(|m| m.id == msg_id) {
                            let calls = m.tool_calls.get_or_insert_with(Vec::new);
                            if let Some(slot) = calls.iter_mut().find(|c| c.id == call.id) {
                                *slot = call;
                            } else {
                                calls.push(call);
                            }
                            cx.notify();
                        }
                    }
                }
            }
            "chat.status" => {
                let model_id = data
                    .get("model_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let evicted = data
                    .get("evicted")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|v| v.as_str().map(str::to_string))
                            .collect()
                    })
                    .unwrap_or_default();
                self.switching = Some(SwitchingInfo {
                    message_id: msg_id,
                    model_id,
                    evicted,
                });
                cx.notify();
            }
            "chat.delta" => {
                let content = data.get("content").and_then(|v| v.as_str()).unwrap_or("");
                let reasoning = data.get("reasoning").and_then(|v| v.as_str()).unwrap_or("");
                if let Some(m) = self.messages.iter_mut().find(|m| m.id == msg_id) {
                    m.content.push_str(content);
                    m.reasoning.push_str(reasoning);
                }
                let now = Instant::now();
                self.recent
                    .retain(|x| now.duration_since(x.t) < Duration::from_millis(3000));
                let delta_len = content.len() + reasoning.len();
                if delta_len > 0 {
                    self.recent.push(DeltaSample {
                        t: now,
                        n: delta_len,
                    });
                }
                cx.notify();
            }
            "chat.done" => {
                let status_str = data
                    .get("status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("complete");
                let status = MessageStatus::from_wire(status_str);
                let error = data
                    .get("error")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let stats = data
                    .get("stats")
                    .and_then(|v| serde_json::from_value::<ChatStats>(v.clone()).ok());

                if let Some(m) = self.messages.iter_mut().find(|m| m.id == msg_id) {
                    m.status = status;
                    m.error = error.clone();
                    m.stats = stats.clone();
                }
                if self.active_message_id.as_deref() == Some(msg_id.as_str()) {
                    self.active_message_id = None;
                }
                self.switching = None;
                self.recent.clear();
                if stats.is_some() {
                    self.last_stats = stats;
                }
                cx.notify();

                if status == MessageStatus::Error {
                    let err_txt = error.unwrap_or_else(|| "unknown error".to_string());
                    let app = stores.app.clone();
                    cx.spawn(async move |_, cx| {
                        app.update(cx, |a, cx| {
                            a.toast_error(format!("Reply failed: {err_txt}"), cx);
                        });
                    })
                    .detach();
                }
                self.refresh_list(None, stores, cx);
            }
            _ => {}
        }
    }
}

fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}
