use crate::traits::CoreError;
use orqis_protocol::{ActiveChatRef, ChatStartResponse};
use serde::{Deserialize, Serialize};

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

#[derive(Debug, Default)]
pub struct ChatService;

impl ChatService {
    pub fn active(&self) -> Option<ActiveChatRef> {
        None
    }

    pub async fn start(&self, _req: ChatRequest) -> Result<ChatStartResponse, CoreError> {
        Err(CoreError::Other("ChatService stub".to_string()))
    }

    pub async fn cancel(&self, _message_id: Option<&str>) -> bool {
        false
    }

    pub async fn shutdown(&self) {}
}
