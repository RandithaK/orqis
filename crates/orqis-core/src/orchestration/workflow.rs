use crate::context::truncate_chars;
use crate::traits::CoreError;
use orqis_protocol::{Attachment, RunStatus, StepStatus, Workflow, WorkflowStep};
use regex::Regex;
use serde_json::{json, Value};
use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};
use uuid::Uuid;

pub fn now_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

fn step_prefix_re() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^\s*step\s*\d+\s*[:.\-\x{2013})]\s*").expect("valid step prefix regex")
    })
}

pub fn new_workflow(
    conversation_id: impl Into<String>,
    message_id: impl Into<String>,
    prompt: impl Into<String>,
    approvals: bool,
    attachments: Vec<Attachment>,
    project_id: Option<String>,
) -> Workflow {
    let prompt_str = prompt.into();
    let title = truncate_chars(prompt_str.lines().next().unwrap_or(""), 80);
    let now = now_secs();
    let hex = Uuid::new_v4().simple().to_string();
    Workflow {
        id: format!("run_{}", &hex[..12]),
        conversation_id: conversation_id.into(),
        message_id: message_id.into(),
        prompt: prompt_str,
        title,
        steps: Vec::new(),
        status: RunStatus::Planning,
        approvals,
        error: None,
        final_output: String::new(),
        plan_s: None,
        attachments,
        created_at: now,
        updated_at: now,
        finished_at: None,
        estimate: json!({}),
        routes: Vec::new(),
        project_id,
    }
}

pub fn reset_step(step: &mut WorkflowStep) {
    step.status = StepStatus::Pending;
    step.output.clear();
    step.reasoning.clear();
    step.tool_calls.clear();
    step.files.clear();
    step.files_abs.clear();
    step.error = None;
    step.warning = None;
    step.started_at = None;
    step.finished_at = None;
    step.tokens = 0;
}

pub fn ready_steps(wf: &Workflow) -> Vec<&WorkflowStep> {
    let done: HashSet<&str> = wf
        .steps
        .iter()
        .filter(|s| s.status == StepStatus::Done)
        .map(|s| s.id.as_str())
        .collect();
    wf.steps
        .iter()
        .filter(|s| {
            s.status == StepStatus::Pending
                && s.depends_on.iter().all(|d| done.contains(d.as_str()))
        })
        .collect()
}

pub fn sink_steps(wf: &Workflow) -> Vec<&WorkflowStep> {
    let used: HashSet<&str> = wf
        .steps
        .iter()
        .flat_map(|s| s.depends_on.iter().map(String::as_str))
        .collect();
    wf.steps
        .iter()
        .filter(|s| !used.contains(s.id.as_str()))
        .collect()
}

pub fn build_steps(
    raw_steps: &[Value],
    agent_ids: &[String],
    fallback_agent: &str,
    max_steps: usize,
    writers: Option<&HashSet<String>>,
) -> Result<Vec<WorkflowStep>, CoreError> {
    if raw_steps.is_empty() {
        return Err(CoreError::Provider("The plan has no steps".to_string()));
    }
    let agent_set: HashSet<&str> = agent_ids.iter().map(String::as_str).collect();
    let mut steps = Vec::new();
    let mut id_map: HashMap<String, String> = HashMap::new();

    for (idx, raw) in raw_steps.iter().take(max_steps).enumerate() {
        let i = idx + 1;
        let sid = format!("s{i}");
        let raw_id = raw
            .get("id")
            .and_then(|v| match v {
                Value::String(s) if !s.is_empty() => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .unwrap_or_else(|| sid.clone());
        id_map.insert(raw_id, sid.clone());

        let mut deps_set = BTreeSet::new();
        if let Some(arr) = raw.get("depends_on").and_then(Value::as_array) {
            for item in arr {
                let d_str = match item {
                    Value::String(s) => Some(s.as_str()),
                    _ => None,
                };
                if let Some(ds) = d_str {
                    if let Some(mapped) = id_map.get(ds) {
                        if mapped != &sid {
                            deps_set.insert(mapped.clone());
                        }
                    }
                }
            }
        }

        let agent = raw
            .get("agent")
            .and_then(Value::as_str)
            .filter(|a| agent_set.contains(*a))
            .unwrap_or(fallback_agent)
            .to_string();

        let raw_title = raw
            .get("title")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let stripped_title = step_prefix_re().replace(raw_title, "");
        let title = {
            let t = truncate_chars(stripped_title.trim(), 120);
            if t.is_empty() {
                format!("Step {i}")
            } else {
                t
            }
        };

        let raw_short = raw
            .get("short")
            .and_then(Value::as_str)
            .unwrap_or("")
            .trim();
        let stripped_short = step_prefix_re().replace(raw_short, "");
        let short_base = if stripped_short.trim().is_empty() {
            title.as_str()
        } else {
            stripped_short.trim()
        };
        let short_words: String = short_base
            .split_whitespace()
            .take(4)
            .collect::<Vec<_>>()
            .join(" ");
        let short = truncate_chars(&short_words, 40);

        let raw_instr = raw
            .get("instructions")
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or(&title)
            .trim();
        let instructions = truncate_chars(raw_instr, 2000);

        let want_cp = raw
            .get("checkpoint")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let checkpoint = want_cp && writers.is_none_or(|w| w.contains(&agent));

        steps.push(WorkflowStep {
            id: sid,
            title,
            short,
            agent,
            instructions,
            depends_on: deps_set.into_iter().collect(),
            checkpoint,
            status: StepStatus::Pending,
            model_id: None,
            output: String::new(),
            reasoning: String::new(),
            tool_calls: Vec::new(),
            files: Vec::new(),
            files_abs: Vec::new(),
            error: None,
            warning: None,
            tokens: 0,
            started_at: None,
            finished_at: None,
        });
    }

    for i in 1..steps.len() {
        if steps[i].depends_on.is_empty() {
            let prev_id = steps[i - 1].id.clone();
            steps[i].depends_on.push(prev_id);
        }
    }

    Ok(steps)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_steps_normalizes_and_validates() {
        let agents: Vec<String> = ["data", "analysis", "coding", "writing"]
            .iter()
            .map(|s| (*s).to_string())
            .collect();
        let raw = vec![
            json!({
                "id": "inspect",
                "title": "Step 1: Inspect the CSV file thoroughly",
                "short": "Step 1 - Inspect the data file now",
                "agent": "data",
                "instructions": "Read sales.csv",
                "depends_on": []
            }),
            json!({
                "id": "x",
                "title": "Analyse",
                "agent": "wizard",
                "instructions": "Trends",
                "depends_on": ["inspect", "later", "x"]
            }),
            json!({
                "id": "y",
                "title": "Write",
                "agent": "writing",
                "instructions": "Report",
                "depends_on": [],
                "checkpoint": true
            }),
        ];
        let steps = build_steps(&raw, &agents, "analysis", 6, None).unwrap();
        assert_eq!(
            steps.iter().map(|s| s.id.as_str()).collect::<Vec<_>>(),
            vec!["s1", "s2", "s3"]
        );
        assert_eq!(steps[0].title, "Inspect the CSV file thoroughly");
        assert_eq!(steps[0].short, "Inspect the data file");
        assert_eq!(steps[1].agent, "analysis");
        assert_eq!(steps[1].depends_on, vec!["s1"]);
        assert_eq!(steps[2].depends_on, vec!["s2"]);
        assert!(steps[2].checkpoint);
    }

    #[test]
    fn checkpoints_only_for_writers() {
        let agents = vec!["data".to_string(), "writing".to_string()];
        let writers: HashSet<String> = ["writing".to_string()].into_iter().collect();
        let raw = vec![
            json!({"title": "Inspect", "agent": "data", "checkpoint": true}),
            json!({"title": "Write", "agent": "writing", "checkpoint": true}),
        ];
        let steps = build_steps(&raw, &agents, "data", 6, Some(&writers)).unwrap();
        assert!(!steps[0].checkpoint);
        assert!(steps[1].checkpoint);
    }
}
