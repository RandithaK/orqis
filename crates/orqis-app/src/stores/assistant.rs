use gpui::Context;
use orqis_protocol::{
    AssistantInterruptResponse, AssistantListenResponse, AssistantMemory, AssistantSettings,
    AssistantSetupStatus, AssistantStartBody, AssistantStartResponse, AssistantStatusView,
    AssistantStopResponse, AssistantTurnBody, AssistantTurnResponse, BrowserPairResponse,
    BrowserRevokeResponse, BrowserStatus, DeleteMemoriesResponse, MemoriesResponse,
    MemoryUpdateBody, Message, MicrophoneStatus, ToolCallEntry, VoicePreviewResponse,
};
use serde_json::{json, Value};

use super::AppStores;

pub struct AssistantStore {
    pub status: Option<AssistantStatusView>,
    pub starting: bool,
    pub transcript: String,
    pub microphone: Option<MicrophoneStatus>,
    pub overlay_open: bool,
    pub last_pair_code: Option<(String, u64)>,
}

impl Default for AssistantStore {
    fn default() -> Self {
        Self::new()
    }
}

impl AssistantStore {
    pub fn new() -> Self {
        Self {
            status: None,
            starting: false,
            transcript: String::new(),
            microphone: None,
            overlay_open: false,
            last_pair_code: None,
        }
    }

    pub fn refresh(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        let client = stores.client.clone();
        cx.spawn(async move |this, cx| {
            match client
                .get::<AssistantStatusView>("/api/assistant/status")
                .await
            {
                Ok(status) => {
                    let _ = this.update(cx, |store, cx| {
                        store.microphone = Some(status.microphone.clone());
                        store.status = Some(status);
                        cx.notify();
                    });
                }
                Err(e) => {
                    tracing::warn!("Assistant unavailable: {e}");
                }
            }
        })
        .detach();
    }

    pub fn start_voice(&mut self, test_only: bool, stores: &AppStores, cx: &mut Context<Self>) {
        if self.starting {
            return;
        }
        self.starting = true;
        cx.notify();

        let existing_session = self.status.as_ref().and_then(|s| s.session_id.clone());
        let conv_id = if test_only {
            None
        } else {
            self.status.as_ref().and_then(|s| s.conversation_id.clone())
        };
        let project_id = stores.projects.read(cx).active_id.clone();
        let stores_clone = stores.clone();

        cx.spawn(async move |this, cx| {
            let result: Result<(), String> = async {
                if existing_session.is_some() {
                    stores_clone.bridge.audio_close();
                    stores_clone.bridge.show_assistant_overlay(false);
                    let _ = stores_clone
                        .client
                        .post_empty::<AssistantStopResponse>("/api/assistant/stop")
                        .await;
                }
                stores_clone.bridge.audio_prepare()?;
                let body = AssistantStartBody {
                    voice: true,
                    conversation_id: conv_id,
                    project_id,
                    test_only,
                };
                let started = stores_clone
                    .client
                    .post::<AssistantStartResponse, _>("/api/assistant/start", &body)
                    .await
                    .map_err(|e| e.to_string())?;
                let ws_base = stores_clone.client.ws_base_url();
                stores_clone
                    .bridge
                    .audio_connect(&ws_base, &started.audio_token)?;
                Ok(())
            }
            .await;

            match result {
                Ok(()) => {
                    if !test_only {
                        stores_clone.bridge.show_assistant_overlay(true);
                    }
                    let _ = this.update(cx, |store, cx| {
                        store.starting = false;
                        if !test_only {
                            store.overlay_open = true;
                        }
                        store.refresh(&stores_clone, cx);
                        cx.notify();
                    });
                }
                Err(msg) => {
                    stores_clone.bridge.audio_close();
                    let _ = stores_clone
                        .client
                        .post_empty::<AssistantStopResponse>("/api/assistant/stop")
                        .await;
                    let _ = this.update(cx, |store, cx| {
                        store.starting = false;
                        cx.notify();
                    });
                    stores_clone.app.update(cx, |app, cx| {
                        app.toast_error(msg, cx);
                    });
                }
            }
        })
        .detach();
    }

    pub fn start_text(
        &mut self,
        conversation_id: Option<String>,
        stores: &AppStores,
        cx: &mut Context<Self>,
    ) {
        let project_id = stores.projects.read(cx).active_id.clone();
        let stores_clone = stores.clone();
        let body = AssistantStartBody {
            voice: false,
            conversation_id,
            project_id,
            test_only: false,
        };
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .post::<AssistantStartResponse, _>("/api/assistant/start", &body)
                .await
            {
                Ok(_) => {
                    let _ = this.update(cx, |store, cx| {
                        store.refresh(&stores_clone, cx);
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

    pub fn stop(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        stores.bridge.audio_close();
        stores.bridge.show_assistant_overlay(false);
        self.overlay_open = false;
        cx.notify();

        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .post_empty::<AssistantStopResponse>("/api/assistant/stop")
                .await
            {
                Ok(_) => {
                    let _ = this.update(cx, |store, cx| {
                        store.refresh(&stores_clone, cx);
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

    pub fn interrupt(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        stores.bridge.audio_stop_playback();
        let stores_clone = stores.clone();
        cx.spawn(async move |_, cx| {
            if let Err(e) = stores_clone
                .client
                .post_empty::<AssistantInterruptResponse>("/api/assistant/interrupt")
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

    pub fn listen_now(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        cx.spawn(async move |_, cx| {
            if let Err(e) = stores_clone
                .client
                .post_empty::<AssistantListenResponse>("/api/assistant/listen")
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

    pub fn mute(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        if let Some(status) = self.status.as_mut() {
            let next_muted = !status.muted;
            stores.bridge.audio_mute(next_muted);
            status.muted = next_muted;
            cx.notify();
        }
    }

    pub fn send(&mut self, text: String, stores: &AppStores, cx: &mut Context<Self>) {
        let has_session = self
            .status
            .as_ref()
            .and_then(|s| s.session_id.as_ref())
            .is_some();
        let conv_id = self.status.as_ref().and_then(|s| s.conversation_id.clone());
        let project_id = stores.projects.read(cx).active_id.clone();
        let stores_clone = stores.clone();

        cx.spawn(async move |this, cx| {
            if !has_session {
                let start_body = AssistantStartBody {
                    voice: false,
                    conversation_id: conv_id,
                    project_id,
                    test_only: false,
                };
                if let Err(e) = stores_clone
                    .client
                    .post::<AssistantStartResponse, _>("/api/assistant/start", &start_body)
                    .await
                {
                    let msg = e.to_string();
                    stores_clone.app.update(cx, |app, cx| {
                        app.toast_error(msg, cx);
                    });
                    return;
                }
                let _ = this.update(cx, |store, cx| {
                    store.refresh(&stores_clone, cx);
                });
            }
            if let Err(e) = stores_clone
                .client
                .post::<AssistantTurnResponse, _>(
                    "/api/assistant/turn",
                    &AssistantTurnBody { text },
                )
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

    pub fn open(&mut self, id: String, stores: &AppStores, cx: &mut Context<Self>) {
        let had_session = self
            .status
            .as_ref()
            .and_then(|s| s.session_id.as_ref())
            .is_some();
        if had_session {
            stores.bridge.audio_close();
            stores.bridge.show_assistant_overlay(false);
            self.overlay_open = false;
        }
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            if had_session {
                let _ = stores_clone
                    .client
                    .post_empty::<AssistantStopResponse>("/api/assistant/stop")
                    .await;
            }
            let body = AssistantStartBody {
                voice: false,
                conversation_id: Some(id),
                project_id: None,
                test_only: false,
            };
            match stores_clone
                .client
                .post::<AssistantStartResponse, _>("/api/assistant/start", &body)
                .await
            {
                Ok(_) => {
                    let _ = this.update(cx, |store, cx| {
                        store.refresh(&stores_clone, cx);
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

    pub fn new_conversation(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        stores.bridge.audio_close();
        stores.bridge.show_assistant_overlay(false);
        self.overlay_open = false;
        self.transcript.clear();
        cx.notify();

        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            let _ = stores_clone
                .client
                .post_empty::<AssistantStopResponse>("/api/assistant/stop")
                .await;
            let body = json!({});
            match stores_clone
                .client
                .post::<AssistantStartResponse, _>("/api/assistant/start", &body)
                .await
            {
                Ok(_) => {
                    let _ = this.update(cx, |store, cx| {
                        store.refresh(&stores_clone, cx);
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

    pub fn update(&mut self, patch: Value, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .put::<AssistantSettings, _>("/api/assistant/settings", &patch)
                .await
            {
                Ok(settings) => {
                    let _ = this.update(cx, |store, cx| {
                        if let Some(st) = store.status.as_mut() {
                            st.settings = settings;
                            cx.notify();
                        }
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

    pub fn setup(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .post_empty::<AssistantSetupStatus>("/api/assistant/setup")
                .await
            {
                Ok(_) => {
                    let _ = this.update(cx, |store, cx| {
                        store.refresh(&stores_clone, cx);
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

    pub fn cancel_setup(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            if let Err(e) = stores_clone
                .client
                .post_empty::<AssistantSetupStatus>("/api/assistant/setup/cancel")
                .await
            {
                let msg = e.to_string();
                stores_clone.app.update(cx, |app, cx| {
                    app.toast_error(msg, cx);
                });
            }
            let _ = this.update(cx, |store, cx| {
                store.refresh(&stores_clone, cx);
            });
        })
        .detach();
    }

    pub fn forget_memory(
        &mut self,
        key: Option<String>,
        stores: &AppStores,
        cx: &mut Context<Self>,
    ) {
        let stores_clone = stores.clone();
        let path = match key {
            Some(k) => {
                let enc: String = url::form_urlencoded::byte_serialize(k.as_bytes()).collect();
                format!("/api/assistant/memories/{enc}")
            }
            None => "/api/assistant/memories".to_string(),
        };
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .delete::<DeleteMemoriesResponse>(&path)
                .await
            {
                Ok(_) => {
                    let _ = this.update(cx, |store, cx| {
                        store.refresh(&stores_clone, cx);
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

    pub fn update_memory(
        &mut self,
        key: String,
        text: String,
        stores: &AppStores,
        cx: &mut Context<Self>,
    ) {
        let stores_clone = stores.clone();
        let enc: String = url::form_urlencoded::byte_serialize(key.as_bytes()).collect();
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .put::<MemoriesResponse, _>(
                    &format!("/api/assistant/memories/{enc}"),
                    &MemoryUpdateBody { text },
                )
                .await
            {
                Ok(resp) => {
                    let _ = this.update(cx, |store, cx| {
                        if let Some(st) = store.status.as_mut() {
                            st.memories = resp.memories;
                            cx.notify();
                        }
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

    pub fn preview_voice(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        cx.spawn(async move |_, cx| {
            match stores_clone
                .client
                .post_empty::<VoicePreviewResponse>("/api/assistant/voice/preview")
                .await
            {
                Ok(resp) => {
                    if let Err(e) = stores_clone.bridge.audio_play_wav(&resp.wav) {
                        stores_clone.app.update(cx, |app, cx| {
                            app.toast_error(e, cx);
                        });
                    }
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

    pub fn pair_browser(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .post_empty::<BrowserPairResponse>("/api/assistant/browser/pair")
                .await
            {
                Ok(resp) => {
                    let _ = this.update(cx, |store, cx| {
                        store.last_pair_code = Some((resp.code, resp.expires_in));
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

    pub fn unpair_browser(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .delete::<BrowserRevokeResponse>("/api/assistant/browser")
                .await
            {
                Ok(_) => {
                    let _ = this.update(cx, |store, cx| {
                        store.last_pair_code = None;
                        store.refresh(&stores_clone, cx);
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
        if self.status.is_none() {
            self.refresh(stores, cx);
            return;
        }
        match event_type {
            "assistant.state" => {
                let state = data
                    .get("state")
                    .and_then(|v| v.as_str())
                    .unwrap_or("off")
                    .to_string();
                let error = data
                    .get("error")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let session_id = data
                    .get("session_id")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let turn_id = data
                    .get("turn_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let voice = data.get("voice").and_then(|v| v.as_bool()).unwrap_or(false);
                let muted = data.get("muted").and_then(|v| v.as_bool()).unwrap_or(false);

                if let Some(st) = self.status.as_mut() {
                    st.state = state.clone();
                    st.error = error;
                    st.session_id = session_id;
                    st.turn_id = turn_id;
                    st.voice = voice;
                    st.muted = muted;
                }
                if state == "off" {
                    stores.bridge.audio_close();
                    stores.bridge.show_assistant_overlay(false);
                    self.overlay_open = false;
                }
                cx.notify();
            }
            "assistant.microphone" => {
                if let Ok(mic) = serde_json::from_value::<MicrophoneStatus>(data.clone()) {
                    self.microphone = Some(mic.clone());
                    if let Some(st) = self.status.as_mut() {
                        st.microphone = mic;
                    }
                    cx.notify();
                }
            }
            "assistant.setup" => {
                if let Ok(setup) = serde_json::from_value::<AssistantSetupStatus>(data.clone()) {
                    let done_or_err = setup.state == "done" || setup.state == "error";
                    if let Some(st) = self.status.as_mut() {
                        st.setup = setup;
                    }
                    cx.notify();
                    if done_or_err {
                        self.refresh(stores, cx);
                    }
                }
            }
            "assistant.browser" => {
                if let Ok(browser) = serde_json::from_value::<BrowserStatus>(data.clone()) {
                    if let Some(st) = self.status.as_mut() {
                        st.browser = browser;
                    }
                    cx.notify();
                }
            }
            "assistant.memories" => {
                if let Some(mems_val) = data.get("memories") {
                    if let Ok(memories) =
                        serde_json::from_value::<Vec<AssistantMemory>>(mems_val.clone())
                    {
                        if let Some(st) = self.status.as_mut() {
                            st.memories = memories;
                        }
                        cx.notify();
                    }
                }
            }
            "assistant.transcript" => {
                if let Some(text) = data.get("text").and_then(|v| v.as_str()) {
                    self.transcript = text.to_string();
                    cx.notify();
                }
            }
            "assistant.error" => {
                let err = data
                    .get("error")
                    .and_then(|v| v.as_str())
                    .unwrap_or("Assistant error")
                    .to_string();
                let app = stores.app.clone();
                cx.spawn(async move |_, cx| {
                    app.update(cx, |a, cx| a.toast_error(err, cx));
                })
                .detach();
            }
            "assistant.settings" => {
                if let Ok(settings) = serde_json::from_value::<AssistantSettings>(data.clone()) {
                    if let Some(st) = self.status.as_mut() {
                        st.settings = settings;
                    }
                    cx.notify();
                }
            }
            "assistant.started" => {
                let conv_id = data
                    .get("conversation_id")
                    .and_then(|v| v.as_str())
                    .map(str::to_string);
                let turn_id = data
                    .get("turn_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                let user = data
                    .get("user")
                    .and_then(|v| serde_json::from_value::<Message>(v.clone()).ok());
                let reply = data
                    .get("reply")
                    .and_then(|v| serde_json::from_value::<Message>(v.clone()).ok());
                if let Some(st) = self.status.as_mut() {
                    if conv_id.is_some() {
                        st.conversation_id = conv_id;
                    }
                    st.turn_id = turn_id;
                    if let Some(u) = user {
                        st.messages.push(u);
                    }
                    if let Some(r) = reply {
                        st.messages.push(r);
                    }
                }
                cx.notify();
            }
            "assistant.delta" | "assistant.tool" | "assistant.done" => {
                let msg_id = data
                    .get("message_id")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                if let Some(st) = self.status.as_mut() {
                    if let Some(m) = st.messages.iter_mut().find(|m| m.id == msg_id) {
                        match event_type {
                            "assistant.delta" => {
                                if let Some(c) = data.get("content").and_then(|v| v.as_str()) {
                                    m.content.push_str(c);
                                }
                            }
                            "assistant.done" => {
                                if let Some(c) = data.get("content").and_then(|v| v.as_str()) {
                                    m.content = c.to_string();
                                }
                                if let Some(s) = data.get("status").and_then(|v| v.as_str()) {
                                    m.status = s.to_string();
                                }
                                m.error = data
                                    .get("error")
                                    .and_then(|v| v.as_str())
                                    .map(str::to_string);
                                m.stats = data.get("stats").cloned();
                            }
                            "assistant.tool" => {
                                if let Some(call_val) = data.get("call") {
                                    if let Ok(call) =
                                        serde_json::from_value::<ToolCallEntry>(call_val.clone())
                                    {
                                        let calls = m.tool_calls.get_or_insert_with(Vec::new);
                                        if let Some(slot) =
                                            calls.iter_mut().find(|c| c.id == call.id)
                                        {
                                            *slot = call;
                                        } else {
                                            calls.push(call);
                                        }
                                    }
                                }
                            }
                            _ => {}
                        }
                    }
                }
                cx.notify();
            }
            _ => {}
        }
    }
}
