use orqis_protocol::{OrchestrationConfig, Workflow};

#[derive(Debug)]
pub struct Orchestrator {
    pub config: OrchestrationConfig,
}

impl Orchestrator {
    pub fn new(config: OrchestrationConfig) -> Self {
        Self { config }
    }

    pub fn active(&self) -> Option<String> {
        None
    }

    pub fn get(&self, _run_id: &str) -> Option<Workflow> {
        None
    }

    pub async fn shutdown(&self) {}
}
