use serde::{Deserialize, Serialize};
use serde_json::Value;

// ===============================================================================================
// /ws/assistant/audio
// ===============================================================================================

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct AudioClientHello {
    pub token: String,
    pub input_label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AudioServerReady {
    #[serde(rename = "type")]
    pub msg_type: String,
    pub session_id: String,
}

impl AudioServerReady {
    pub fn new(session_id: impl Into<String>) -> Self {
        Self {
            msg_type: "ready".to_string(),
            session_id: session_id.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AudioServerAudio {
    #[serde(rename = "type")]
    pub msg_type: String,
    pub audio_id: String,
    pub turn_id: String,
    pub wav: String,
}

impl AudioServerAudio {
    pub fn new(
        audio_id: impl Into<String>,
        turn_id: impl Into<String>,
        wav: impl Into<String>,
    ) -> Self {
        Self {
            msg_type: "audio".to_string(),
            audio_id: audio_id.into(),
            turn_id: turn_id.into(),
            wav: wav.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct AudioServerInterrupt {
    #[serde(rename = "type")]
    pub msg_type: String,
}

impl Default for AudioServerInterrupt {
    fn default() -> Self {
        Self {
            msg_type: "interrupt".to_string(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "lowercase")]
pub enum AudioClientControl {
    Played { audio_id: String },
    Mute { value: bool },
}

// ===============================================================================================
// /ws/assistant/browser
// ===============================================================================================

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct BrowserClientHello {
    pub token: Option<String>,
    pub code: Option<String>,
    pub name: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct BrowserServerConnected {
    #[serde(rename = "type")]
    pub msg_type: String,
    pub token: String,
}

impl BrowserServerConnected {
    pub fn new(token: impl Into<String>) -> Self {
        Self {
            msg_type: "connected".to_string(),
            token: token.into(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct BrowserRpcResponse {
    pub id: String,
    #[serde(default)]
    pub result: Option<Value>,
    #[serde(default)]
    pub error: Option<String>,
}
