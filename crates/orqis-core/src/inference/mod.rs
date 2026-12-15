use crate::traits::{
    ChatMessage, ChatParams, ChatStream, CoreError, InferenceProvider, LoadOptions, ModelRecord,
};
use async_trait::async_trait;
use orqis_protocol::RuntimeConfig;
use std::path::PathBuf;

#[derive(Debug)]
pub struct LlamaCppProvider {
    pub config: RuntimeConfig,
    pub logs_dir: PathBuf,
}

impl LlamaCppProvider {
    pub fn new(config: RuntimeConfig, logs_dir: PathBuf) -> Self {
        Self { config, logs_dir }
    }
}

#[async_trait]
impl InferenceProvider for LlamaCppProvider {
    fn name(&self) -> &str {
        "llama.cpp"
    }

    fn availability(&self) -> (bool, String) {
        (false, "llama.cpp stub".to_string())
    }

    async fn version(&self) -> Option<String> {
        None
    }

    async fn load(&self, _model: &ModelRecord, _opts: LoadOptions) -> Result<(), CoreError> {
        Err(CoreError::Provider("llama.cpp stub".to_string()))
    }

    async fn unload(&self, _model_id: &str) -> Result<(), CoreError> {
        Ok(())
    }

    fn is_loaded(&self, _model_id: &str) -> bool {
        false
    }

    async fn chat_stream(
        &self,
        _model_id: &str,
        _messages: &[ChatMessage],
        _params: &ChatParams,
    ) -> Result<ChatStream, CoreError> {
        Err(CoreError::Provider("llama.cpp stub".to_string()))
    }

    async fn shutdown(&self) -> Result<(), CoreError> {
        Ok(())
    }
}

#[derive(Debug)]
pub struct OllamaProvider {
    pub config: RuntimeConfig,
    pub data_dir: PathBuf,
}

impl OllamaProvider {
    pub fn new(config: RuntimeConfig, data_dir: PathBuf) -> Self {
        Self { config, data_dir }
    }
}

#[async_trait]
impl InferenceProvider for OllamaProvider {
    fn name(&self) -> &str {
        "Ollama"
    }

    fn availability(&self) -> (bool, String) {
        (false, "Ollama stub".to_string())
    }

    async fn version(&self) -> Option<String> {
        None
    }

    async fn load(&self, _model: &ModelRecord, _opts: LoadOptions) -> Result<(), CoreError> {
        Err(CoreError::Provider("Ollama stub".to_string()))
    }

    async fn unload(&self, _model_id: &str) -> Result<(), CoreError> {
        Ok(())
    }

    fn is_loaded(&self, _model_id: &str) -> bool {
        false
    }

    async fn chat_stream(
        &self,
        _model_id: &str,
        _messages: &[ChatMessage],
        _params: &ChatParams,
    ) -> Result<ChatStream, CoreError> {
        Err(CoreError::Provider("Ollama stub".to_string()))
    }

    async fn shutdown(&self) -> Result<(), CoreError> {
        Ok(())
    }
}
