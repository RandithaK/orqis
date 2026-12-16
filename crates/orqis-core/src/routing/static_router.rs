use crate::traits::CoreError;
use orqis_protocol::{AgentSpec, RouteDecision};
use std::collections::HashSet;

pub const FALLBACK_ORDER: [&str; 3] = ["coding", "reasoning", "small"];

pub fn route_static(
    agent: &AgentSpec,
    installed: &HashSet<String>,
) -> Result<RouteDecision, CoreError> {
    if installed.contains(&agent.model) {
        return Ok(RouteDecision {
            model_id: agent.model.clone(),
            reason: format!("{}'s assigned model", agent.name),
            preferred: Some(agent.model.clone()),
            avoided_switch: false,
            candidates: vec![agent.model.clone()],
        });
    }
    let mut sorted_installed: Vec<String> = installed.iter().cloned().collect();
    sorted_installed.sort();
    let fallback = FALLBACK_ORDER
        .iter()
        .find(|m| installed.contains(**m))
        .map(|s| (*s).to_string())
        .or_else(|| sorted_installed.first().cloned())
        .ok_or_else(|| CoreError::BadRequest("No models are installed".to_string()))?;
    Ok(RouteDecision {
        model_id: fallback.clone(),
        reason: format!(
            "{}'s model '{}' isn't installed; using {}",
            agent.name, agent.model, fallback
        ),
        preferred: Some(agent.model.clone()),
        avoided_switch: false,
        candidates: sorted_installed,
    })
}
