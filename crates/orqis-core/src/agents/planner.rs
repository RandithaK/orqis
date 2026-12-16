use crate::context::truncate_chars;
use crate::orchestration::workflow::build_steps;
use crate::traits::{ChatMessage, ChatParams, CoreError, InferenceProvider};
use futures_util::StreamExt;
use orqis_protocol::{AgentSpec, WorkflowStep};
use serde_json::{json, Map, Value};
use std::collections::HashSet;
use std::time::Instant;

pub fn plan_schema(agent_ids: &[String], max_steps: usize) -> Value {
    json!({
        "type": "object",
        "properties": {
            "title": {"type": "string"},
            "steps": {
                "type": "array",
                "minItems": 1,
                "maxItems": max_steps,
                "items": {
                    "type": "object",
                    "properties": {
                        "id": {"type": "string"},
                        "title": {"type": "string"},
                        "short": {"type": "string"},
                        "agent": {"type": "string", "enum": agent_ids},
                        "instructions": {"type": "string"},
                        "depends_on": {"type": "array", "items": {"type": "string"}},
                        "checkpoint": {"type": "boolean"}
                    },
                    "required": ["id", "title", "short", "agent", "instructions", "depends_on", "checkpoint"]
                }
            }
        },
        "required": ["title", "steps"]
    })
}

pub fn planner_messages(
    task: &str,
    planner: &AgentSpec,
    agents: &[AgentSpec],
    folders: &str,
    max_steps: usize,
    attachments: &[String],
) -> Vec<ChatMessage> {
    let roster = agents
        .iter()
        .map(|a| {
            let tools_str = if a.tools.is_empty() {
                "none".to_string()
            } else {
                a.tools.join(", ")
            };
            format!(
                "- {}: {}. {} Tools: {}.",
                a.id, a.name, a.description, tools_str
            )
        })
        .collect::<Vec<_>>()
        .join("\n");

    let system = format!(
        "You are the planner of Orqis, a multi-agent system running on the user's computer. Break the user's task \
         into 1 to {max_steps} steps. Each step is done by exactly one agent:\n{roster}\n\n\
         Rules:\n\
         - Use as few steps as the task needs. A simple question needs one step.\n\
         - Steps run one at a time; list a step's id in depends_on when it needs that step's result.\n\
         - Instructions must be specific: name files, columns, outputs and file names to create.\n\
         - Set checkpoint=true only for steps that create or change the user's files as a final deliverable.\n\
         - The last step must produce the answer for the user.\n\
         - short is a 2-4 word label, e.g. 'Inspect data'.\n\
         {}\n\n{folders}",
        planner.instructions
    );

    let user = if attachments.is_empty() {
        task.to_string()
    } else {
        format!("{task}\n\nAttached files: {}", attachments.join(", "))
    };

    vec![ChatMessage::system(system), ChatMessage::user(user)]
}

#[allow(clippy::too_many_arguments)]
pub async fn make_plan(
    provider: &dyn InferenceProvider,
    model_id: &str,
    task: &str,
    planner: &AgentSpec,
    agents: &[AgentSpec],
    folders: &str,
    max_steps: usize,
    attachments: &[String],
    seed: Option<u64>,
) -> Result<(String, Vec<WorkflowStep>, Value), CoreError> {
    let ids: Vec<String> = agents.iter().map(|a| a.id.clone()).collect();
    if ids.is_empty() {
        return Err(CoreError::BadRequest(
            "No agents are active. Turn some on in the Agents page.".to_string(),
        ));
    }
    let params = ChatParams {
        max_tokens: 1500,
        temperature: 0.2,
        top_p: 0.9,
        thinking: Some(false),
        stop: None,
        tools: None,
        json_schema: Some(plan_schema(&ids, max_steps)),
        seed,
        extra: Value::Object(Map::new()),
    };
    let msgs = planner_messages(task, planner, agents, folders, max_steps, attachments);
    let started = Instant::now();
    let mut text = String::new();
    let mut stats_map: Map<String, Value> = Map::new();

    let mut stream = provider.chat_stream(model_id, &msgs, &params).await?;
    while let Some(item) = stream.next().await {
        let chunk = item?;
        if chunk.done {
            if let Some(obj) = chunk.stats.as_object() {
                for (k, v) in obj {
                    stats_map.insert(k.clone(), v.clone());
                }
            }
        } else {
            text.push_str(&chunk.content);
        }
    }

    let raw = text.trim();
    let json_slice = match (raw.find('{'), raw.rfind('}')) {
        (Some(start), Some(end)) if end >= start => &raw[start..=end],
        _ => {
            return Err(CoreError::Provider(format!(
                "The planner did not return a valid plan: {}",
                truncate_chars(raw, 300)
            )));
        }
    };

    let data: Value = serde_json::from_str(json_slice).map_err(|_| {
        CoreError::Provider(format!(
            "The planner did not return a valid plan: {}",
            truncate_chars(raw, 300)
        ))
    })?;

    let fallback = if ids.iter().any(|id| id == "analysis") {
        "analysis".to_string()
    } else {
        ids[0].clone()
    };
    let writers: HashSet<String> = agents
        .iter()
        .filter(|a| {
            a.tools
                .iter()
                .any(|t| matches!(t.as_str(), "fs.write" | "fs.delete" | "shell"))
        })
        .map(|a| a.id.clone())
        .collect();

    let raw_steps = data
        .get("steps")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    let steps = build_steps(raw_steps, &ids, &fallback, max_steps, Some(&writers))?;

    let raw_title = data
        .get("title")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| task.lines().next().unwrap_or(""));
    let title = truncate_chars(raw_title, 80);

    let plan_s = (started.elapsed().as_secs_f64() * 100.0).round() / 100.0;
    stats_map.insert("plan_s".to_string(), Value::from(plan_s));

    Ok((title, steps, Value::Object(stats_map)))
}
