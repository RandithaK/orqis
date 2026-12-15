use orqis_protocol::AgentSpec;
use std::path::PathBuf;

#[derive(Debug)]
pub struct AgentStore {
    pub path: PathBuf,
    agents: Vec<AgentSpec>,
}

impl AgentStore {
    pub fn new(path: PathBuf) -> Self {
        Self {
            path,
            agents: Vec::new(),
        }
    }

    pub fn list(&self) -> &[AgentSpec] {
        &self.agents
    }
}
