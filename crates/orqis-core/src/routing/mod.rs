use orqis_protocol::{RouteDecision, RoutingStatsFile};
use std::collections::HashSet;
use std::path::PathBuf;

#[derive(Debug, Default)]
pub struct RoutingStats {
    pub path: Option<PathBuf>,
    pub data: RoutingStatsFile,
}

impl RoutingStats {
    pub fn new(path: Option<PathBuf>) -> Self {
        Self {
            path,
            data: RoutingStatsFile::default(),
        }
    }
}

pub fn route_chat(
    _text: &str,
    installed: &HashSet<String>,
    _loaded: &HashSet<String>,
    _tools: bool,
) -> Option<RouteDecision> {
    installed.iter().next().map(|id| RouteDecision {
        model_id: id.clone(),
        reason: "default".to_string(),
        preferred: Some(id.clone()),
        avoided_switch: false,
        candidates: vec![id.clone()],
    })
}
