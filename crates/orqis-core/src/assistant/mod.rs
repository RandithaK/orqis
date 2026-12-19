pub mod browser;
pub mod service;
pub mod speech;
pub mod tools;

pub use browser::{
    is_valid_extension_origin, sha256_hex, BrowserBridge, BrowserConnection, BrowserSocketFrame,
};
pub use service::{AssistantDeps, AssistantService, AudioConnection, AudioOutgoingFrame};
#[cfg(feature = "test-fakes")]
pub use speech::FakeSpeechPipeline;
pub use speech::{
    clean_transcript, encode_pcm16_wav, minimal_silence_wav_base64, spoken_text, strip_wake_phrase,
    wake_aliases, SentencePieceModel, SherpaSpeechPipeline, SpeechEvent, ASR_FILES, ASR_FOLDER,
    ASR_MODEL, ASR_SOURCE, KWS_FOLDER, TTS_FOLDER, TTS_RULES, VAD_FILE,
};
#[cfg(feature = "test-fakes")]
pub use tools::FakeDesktopBackend;
pub use tools::{assistant_tool_specs, needs_approval, validate_args, AssistantTools};
