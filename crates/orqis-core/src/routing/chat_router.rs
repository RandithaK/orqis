use crate::traits::CoreError;
use orqis_protocol::RouteDecision;
use regex::Regex;
use std::collections::HashSet;
use std::sync::OnceLock;

pub fn rank_of(model_id: &str) -> Option<i32> {
    match model_id {
        "small" => Some(0),
        "coding" => Some(1),
        "reasoning" => Some(2),
        _ => None,
    }
}

fn code_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)```|\bc\+\+(?:\b|\s|$)|\b(code|coding|python|javascript|typescript|java|rust|golang|sql|regex|function|class|script|bug|debug|stack ?trace|exception|compile|refactor|api|json|yaml|pandas|numpy|html|css)\b",
        )
        .expect("valid code regex")
    })
}

fn reasoning_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(why|explain|prove|proof|analy[sz]e|analysis|compare|comparison|trade-?offs?|reason|derive|plan|strategy|evaluate|critique|pros and cons|step[- ]by[- ]step|math|calculate|estimate|design)\b",
        )
        .expect("valid reasoning regex")
    })
}

fn tools_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(files?|folders?|director(y|ies)|csv|tsv|xlsx|excel|spreadsheet|dataset|read|open|list|save|write|workspace|create a file|run|execute|plot|chart|graph|visuali[sz]e|compute|calculate)\b|\b[\w-]+\.(csv|tsv|xlsx|md|txt|json|py|png|pdf|docx)\b",
        )
        .expect("valid tools regex")
    })
}

fn vision_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(screenshot|vision|ocr|look at (?:this|the) (?:image|screen|photo|picture))\b",
        )
        .expect("valid vision regex")
    })
}

/// Classify a user message into `(role, reason)`.
pub fn classify(text: &str, tools: bool) -> (&'static str, &'static str) {
    if tools && tools_re().is_match(text) {
        return ("coding", "needs tools to work with files or run code");
    }
    if code_re().is_match(text) {
        return ("coding", "code-related request");
    }
    let char_len = text.chars().count();
    if reasoning_re().is_match(text) || char_len > 600 {
        let why = if char_len <= 600 {
            "needs multi-step reasoning"
        } else {
            "long, detailed request"
        };
        return ("reasoning", why);
    }
    ("small", "short conversational request")
}

/// Pick a model id among `available` (installed) models, preferring capable loaded models to avoid switching.
pub fn route_chat(
    text: &str,
    available: &HashSet<String>,
    loaded: &HashSet<String>,
    tools: bool,
) -> Result<RouteDecision, CoreError> {
    if available.is_empty() {
        return Err(CoreError::BadRequest("No models are installed".to_string()));
    }

    if available.contains("assistant") && vision_re().is_match(text) && !code_re().is_match(text) {
        let mut candidates: Vec<String> = available.iter().cloned().collect();
        candidates.sort();
        return Ok(RouteDecision {
            model_id: "assistant".to_string(),
            reason: "vision request".to_string(),
            preferred: Some("assistant".to_string()),
            avoided_switch: false,
            candidates,
        });
    }

    let (role, why) = classify(text, tools);
    let mut ranked: Vec<String> = available
        .iter()
        .filter(|m| rank_of(m).is_some())
        .cloned()
        .collect();
    ranked.sort_by_key(|m| (rank_of(m).unwrap_or(i32::MAX), m.clone()));

    if ranked.is_empty() {
        let mut loaded_avail: Vec<String> = available.intersection(loaded).cloned().collect();
        loaded_avail.sort();
        let mut all_avail: Vec<String> = available.iter().cloned().collect();
        all_avail.sort();
        let pick = loaded_avail
            .into_iter()
            .next()
            .or_else(|| all_avail.first().cloned())
            .ok_or_else(|| CoreError::BadRequest("No models are installed".to_string()))?;
        return Ok(RouteDecision {
            model_id: pick,
            reason: "only model available".to_string(),
            preferred: None,
            avoided_switch: false,
            candidates: all_avail,
        });
    }

    let role_rank = rank_of(role).unwrap_or(0);
    let preferred = if available.contains(role) {
        role.to_string()
    } else {
        ranked
            .iter()
            .min_by_key(|m| (rank_of(m).unwrap_or(0) - role_rank).abs())
            .cloned()
            .expect("ranked is non-empty")
    };
    let pref_rank = rank_of(&preferred).unwrap_or(0);

    let resident: Vec<String> = loaded
        .iter()
        .filter(|m| available.contains(*m))
        .filter(|m| rank_of(m).is_some_and(|r| r >= pref_rank))
        .cloned()
        .collect();

    if !resident.is_empty() && !loaded.contains(&preferred) {
        let pick = resident
            .into_iter()
            .min_by_key(|m| (rank_of(m).unwrap_or(i32::MAX), m.clone()))
            .expect("resident is non-empty");
        return Ok(RouteDecision {
            model_id: pick,
            reason: format!("{why}; already-loaded model is capable enough, so no model switch"),
            preferred: Some(preferred),
            avoided_switch: true,
            candidates: ranked,
        });
    }

    Ok(RouteDecision {
        model_id: preferred.clone(),
        reason: why.to_string(),
        preferred: Some(preferred),
        avoided_switch: false,
        candidates: ranked,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set(items: &[&str]) -> HashSet<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn classify_heuristics_match_python() {
        assert_eq!(classify("hi there!", false).0, "small");
        assert_eq!(classify("What's the capital of France?", false).0, "small");
        assert_eq!(
            classify("Write a Python function to dedupe a list", false).0,
            "coding"
        );
        assert_eq!(
            classify("Why does my regex fail on newlines?", false).0,
            "coding"
        );
        assert_eq!(
            classify("Explain the trade-offs between LRU and LFU caching", false).0,
            "reasoning"
        );
        assert_eq!(classify(&"x".repeat(700), false).0, "reasoning");
        assert_eq!(
            classify("Write a three-line summary to summary.md", true).0,
            "coding"
        );
        assert_eq!(classify("Open notes.txt and fix typos", true).0, "coding");
        assert_eq!(classify("plot the sales data", true).0, "coding");
        assert_eq!(classify("hello there", true).0, "small");
    }

    #[test]
    fn route_chat_avoids_switch_when_capable_model_loaded() {
        let all = set(&["small", "coding", "reasoning"]);
        let d = route_chat("Write a SQL query", &all, &set(&[]), false).unwrap();
        assert_eq!(d.model_id, "coding");
        assert!(!d.avoided_switch);

        let d2 = route_chat("hello", &all, &set(&["reasoning"]), false).unwrap();
        assert_eq!(d2.model_id, "reasoning");
        assert!(d2.avoided_switch);
        assert_eq!(d2.preferred.as_deref(), Some("small"));

        let d3 = route_chat(
            "Explain why the sky is blue, step by step",
            &all,
            &set(&["small"]),
            false,
        )
        .unwrap();
        assert_eq!(d3.model_id, "reasoning");
        assert!(!d3.avoided_switch);
    }

    #[test]
    fn route_chat_empty_errors() {
        assert!(route_chat("hi", &set(&[]), &set(&[]), false).is_err());
    }
}
