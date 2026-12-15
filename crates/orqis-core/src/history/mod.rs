use crate::traits::CoreError;
use orqis_protocol::{
    AssistantMemory, Conversation, ConversationSummary, Message, Project, Workflow,
};
use std::path::Path;

#[derive(Debug)]
pub struct ConversationStore;

impl ConversationStore {
    pub fn open(_path: impl AsRef<Path>) -> Result<Self, CoreError> {
        Ok(Self)
    }

    pub fn close(&self) {}

    pub fn assistant_memories(&self) -> Result<Vec<AssistantMemory>, CoreError> {
        Ok(Vec::new())
    }

    pub fn list_conversations(
        &self,
        _kind: Option<&str>,
        _q: Option<&str>,
        _limit: usize,
        _project: Option<&str>,
    ) -> Result<Vec<ConversationSummary>, CoreError> {
        Ok(Vec::new())
    }

    pub fn conversation(&self, _conv_id: &str) -> Result<Option<Conversation>, CoreError> {
        Ok(None)
    }

    pub fn messages(&self, _conv_id: &str) -> Result<Vec<Message>, CoreError> {
        Ok(Vec::new())
    }

    pub fn project(&self, _project_id: &str) -> Result<Option<Project>, CoreError> {
        Ok(None)
    }

    pub fn projects(&self) -> Result<Vec<Project>, CoreError> {
        Ok(Vec::new())
    }

    pub fn runs_for(&self, _conv_id: &str) -> Result<Vec<Workflow>, CoreError> {
        Ok(Vec::new())
    }
}
