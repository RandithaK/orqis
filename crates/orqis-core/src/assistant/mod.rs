use orqis_protocol::{AssistantSettings, AssistantStatusView};
use std::path::PathBuf;

#[derive(Debug)]
pub struct AssistantService {
    pub settings_path: PathBuf,
    pub settings: AssistantSettings,
}

impl AssistantService {
    pub fn new(data_dir: PathBuf) -> Self {
        Self {
            settings_path: data_dir.join("assistant.json"),
            settings: AssistantSettings::default(),
        }
    }

    pub fn active(&self) -> bool {
        false
    }

    pub async fn shutdown(&self) {}

    pub fn status_stub(&self) -> AssistantStatusView {
        AssistantStatusView {
            state: "off".to_string(),
            error: None,
            session_id: None,
            turn_id: String::new(),
            conversation_id: None,
            voice: false,
            muted: false,
            microphone: Default::default(),
            testing: false,
            runtime_ready: false,
            model_ready: false,
            visual_ready: false,
            settings: self.settings.clone(),
            setup: Default::default(),
            browser: Default::default(),
            memories: Vec::new(),
            messages: Vec::new(),
        }
    }
}
