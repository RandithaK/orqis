pub mod base;
pub mod planner;

pub use base::{describe_call, run_agent_loop, AgentLoopContext, AgentStore, LoopResult};
pub use planner::{make_plan, plan_schema, planner_messages};

use crate::traits::{CoreError, InferenceProvider, ModelRecord, ToolExecutor};
use async_trait::async_trait;
use orqis_protocol::ModelProfile;
use std::sync::Arc;

/// Abstraction over `ModelManager` + `ModelRegistry` + `ProfileStore` + `HardwareConfig`
/// so `ChatService` and `Orchestrator` stay decoupled from `resources`/`models` internals
/// and remain independently testable with fakes.
#[async_trait]
pub trait ModelHost: Send + Sync {
    fn list_models(&self) -> Vec<ModelRecord>;
    fn get_model(&self, model_id: &str) -> Result<ModelRecord, CoreError>;
    fn profile(&self, model_id: &str) -> Option<ModelProfile>;
    fn vram_needed(&self, rec: &ModelRecord) -> (f64, String);
    fn vram_committed(&self, exclude: Option<&str>) -> f64;
    fn vram_budget_gb(&self) -> f64;
    fn loaded_ids(&self) -> Vec<String>;
    fn is_loaded(&self, model_id: &str) -> bool;
    fn provider(&self) -> Arc<dyn InferenceProvider>;
    async fn load(&self, model_id: &str) -> Result<f64, CoreError>;
    async fn unload(&self, model_id: &str) -> Result<(), CoreError>;
}

/// Extension over `ToolExecutor` providing workspace focus, image readiness, and deliverable existence checks.
pub trait ToolHost: ToolExecutor {
    fn as_executor(&self) -> &dyn ToolExecutor;
    fn set_focus(&self, folder: Option<&str>);
    fn images_ready(&self) -> bool;
    fn path_exists(&self, rel_path: &str) -> bool;
}
