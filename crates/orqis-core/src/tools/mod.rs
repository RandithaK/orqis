use crate::events::EventBus;
use crate::traits::{CoreError, ToolExecutionOutput, ToolExecutor};
use async_trait::async_trait;
use serde_json::Value;
use std::collections::HashSet;
use std::path::PathBuf;

#[derive(Debug)]
pub struct ToolRunner {
    pub settings_path: PathBuf,
    pub data_dir: PathBuf,
    pub bus: Option<EventBus>,
}

impl ToolRunner {
    pub fn new(settings_path: PathBuf, data_dir: PathBuf, bus: Option<EventBus>) -> Self {
        Self {
            settings_path,
            data_dir,
            bus,
        }
    }
}

#[async_trait]
impl ToolExecutor for ToolRunner {
    fn schemas(&self, _groups: Option<&HashSet<String>>) -> Vec<Value> {
        Vec::new()
    }

    fn system_note(&self) -> String {
        String::new()
    }

    async fn execute(
        &self,
        name: &str,
        _args: Value,
        _context: Option<Value>,
        _user_initiated: bool,
    ) -> Result<ToolExecutionOutput, CoreError> {
        Err(CoreError::Tool(format!("ToolRunner stub: {name}")))
    }

    fn max_output_chars(&self) -> usize {
        12_000
    }

    fn max_tool_steps(&self) -> usize {
        8
    }
}
