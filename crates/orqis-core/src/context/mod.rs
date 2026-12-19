use crate::traits::ChatMessage;
use orqis_protocol::{
    AgentSpec, AssistantMemory, Attachment, Message, Project, StepStatus, Workflow, WorkflowStep,
};

pub const CHARS_PER_TOKEN: f64 = 3.5;

pub const CHAT_SYSTEM_PROMPT: &str = "You are Orqis, a helpful AI assistant. You run locally on this computer, so the conversation stays private and model inference stays on this computer. Tools may access the internet when you request it. Answer clearly and concisely, and use Markdown for structure, tables and code.";

pub fn estimate_tokens(text: &str) -> usize {
    ((text.chars().count() as f64) / CHARS_PER_TOKEN) as usize + 1
}

/// Truncate `text` to at most `max_chars` Unicode scalar values.
pub fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    match text.char_indices().nth(max_chars) {
        Some((idx, _)) => text[..idx].to_string(),
        None => text.to_string(),
    }
}

/// Trim the middle of `text` to at most `limit` Unicode scalar values, preserving head and tail.
pub fn trim_middle(text: &str, limit: usize) -> String {
    let total = text.chars().count();
    if total <= limit {
        return text.to_string();
    }
    let half = (limit / 2).saturating_sub(40).max(200);
    let head = take_head_chars(text, half);
    let tail = take_tail_chars(text, half);
    format!("{head}\n… [middle trimmed to fit the context window] …\n{tail}")
}

fn take_head_chars(text: &str, count: usize) -> &str {
    if count == 0 {
        return "";
    }
    match text.char_indices().nth(count) {
        Some((idx, _)) => &text[..idx],
        None => text,
    }
}

fn take_tail_chars(text: &str, count: usize) -> &str {
    if count == 0 {
        return "";
    }
    let total = text.chars().count();
    if count >= total {
        return text;
    }
    let start_char = total - count;
    match text.char_indices().nth(start_char) {
        Some((idx, _)) => &text[idx..],
        None => "",
    }
}

/// Format attachments into `<file name="...">` blocks preceding `text`.
pub fn format_attachments(text: &str, attachments: Option<&[Attachment]>) -> String {
    let Some(atts) = attachments else {
        return text.to_string();
    };
    if atts.is_empty() {
        return text.to_string();
    }
    let mut blocks: Vec<String> = atts
        .iter()
        .map(|a| format!("<file name=\"{}\">\n{}\n</file>", a.name, a.content))
        .collect();
    blocks.push(text.to_string());
    blocks.join("\n\n")
}

/// The project's instructions and remembered facts, added to system prompts in that project.
pub fn project_note(project: Option<&Project>) -> String {
    project_note_budgeted(project, 4000)
}

pub fn project_note_budgeted(project: Option<&Project>, max_chars: usize) -> String {
    let Some(p) = project else {
        return String::new();
    };
    let intro = if p.description.is_empty() {
        format!("This conversation belongs to the project '{}'.", p.name)
    } else {
        format!(
            "This conversation belongs to the project '{}'. {}",
            p.name, p.description
        )
    };
    let mut parts = vec![intro];
    let instr = p.instructions.trim();
    if !instr.is_empty() {
        parts.push(format!("Project instructions (follow them):\n{instr}"));
    }
    if !p.memory.is_empty() {
        let facts = p
            .memory
            .iter()
            .map(|m| format!("- {m}"))
            .collect::<Vec<_>>()
            .join("\n");
        parts.push(format!("Facts to remember about this project:\n{facts}"));
    }
    trim_middle(&parts.join("\n\n"), max_chars)
}

/// Outputs of the steps this step depends on (directly), newest last, within a character budget.
pub fn shared_context(
    step: Option<&WorkflowStep>,
    workflow: &Workflow,
    budget_chars: usize,
) -> String {
    let Some(wf) = step else {
        return String::new();
    };
    if wf.depends_on.is_empty() {
        return String::new();
    }
    let deps: Vec<&WorkflowStep> = wf
        .depends_on
        .iter()
        .filter_map(|id| workflow.steps.iter().find(|s| &s.id == id))
        .filter(|s| s.status == StepStatus::Done)
        .collect();
    if deps.is_empty() {
        return String::new();
    }
    let position = workflow
        .steps
        .iter()
        .position(|s| s.id == wf.id)
        .unwrap_or(workflow.steps.len());
    let others: Vec<&WorkflowStep> = workflow.steps[..position]
        .iter()
        .filter(|s| s.status == StepStatus::Done && !deps.iter().any(|d| d.id == s.id))
        .collect();

    let brief = 500usize;
    let remaining = budget_chars.saturating_sub(brief * others.len());
    let per = (remaining / deps.len()).max(600);

    let mut blocks = Vec::with_capacity(others.len() + deps.len());
    for d in others {
        let body = if d.output.is_empty() {
            "(no text output)"
        } else {
            &d.output
        };
        blocks.push(format!(
            "### {} (by {}, summary)\n{}",
            d.title,
            d.agent,
            trim_middle(body, brief)
        ));
    }
    for d in deps {
        let body = if d.output.is_empty() {
            "(no text output)"
        } else {
            &d.output
        };
        let files = if d.files.is_empty() {
            String::new()
        } else {
            format!("\nFiles produced: {}", d.files.join(", "))
        };
        blocks.push(format!(
            "### {} (by {})\n{}{}",
            d.title,
            d.agent,
            trim_middle(body, per),
            files
        ));
    }
    format!("Results from earlier steps:\n\n{}", blocks.join("\n\n"))
}

/// Build the initial `[system, user]` message pair for a workflow step, trimmed to fit `ctx_tokens`.
pub fn step_messages(
    agent: &AgentSpec,
    step: &WorkflowStep,
    workflow: &Workflow,
    tools_note: Option<&str>,
    ctx_tokens: u32,
    max_tokens: u32,
    project: &str,
) -> Vec<ChatMessage> {
    let position = workflow
        .steps
        .iter()
        .position(|s| s.id == step.id)
        .map(|i| i + 1)
        .unwrap_or(1);
    let mut system = format!(
        "You are the {} in Orqis, a team of AI agents working on the user's computer. {}\n{}\n\n\
         Overall task from the user: {}\n\
         You are doing step {} of {}: {}. Do only this step; other agents handle the rest. \
         Finish with a short, concrete summary of what you found or produced (numbers, file names), \
         because the next agents will build on it.",
        agent.name,
        agent.description,
        agent.instructions,
        workflow.prompt,
        position,
        workflow.steps.len(),
        step.title
    );
    if !project.is_empty() {
        system.push_str("\n\n");
        system.push_str(project);
    }
    if let Some(note) = tools_note {
        if !note.is_empty() {
            system.push_str("\n\n");
            system.push_str(note);
        }
    }

    let avail_tokens = (ctx_tokens as i64 - max_tokens as i64).max(0) as f64;
    let raw_budget = (avail_tokens * CHARS_PER_TOKEN * 0.85) as isize
        - system.chars().count() as isize
        - step.instructions.chars().count() as isize;
    let budget_chars = raw_budget.max(1000) as usize;
    let context = shared_context(Some(step), workflow, budget_chars);
    let user = if context.is_empty() {
        step.instructions.clone()
    } else {
        format!("{}\n\n{}", step.instructions, context)
    };
    vec![ChatMessage::system(system), ChatMessage::user(user)]
}

/// Format assistant long-term memories for injection into system prompts.
pub fn memories_note(memories: &[AssistantMemory], max_chars: usize) -> String {
    if memories.is_empty() {
        return String::new();
    }
    let lines = memories
        .iter()
        .map(|m| format!("- {}: {}", m.key, m.text))
        .collect::<Vec<_>>()
        .join("\n");
    trim_middle(
        &format!("Remembered facts about the user:\n{lines}"),
        max_chars,
    )
}

/// Build the system prompt for a chat turn, appending project context, optional memories, and tool instructions.
pub fn chat_system_prompt(
    project: Option<&Project>,
    tools_note: Option<&str>,
    memories: &[AssistantMemory],
) -> String {
    let mut parts = vec![CHAT_SYSTEM_PROMPT.to_string()];
    let p_note = project_note(project);
    if !p_note.is_empty() {
        parts.push(p_note);
    }
    let m_note = memories_note(memories, 2000);
    if !m_note.is_empty() {
        parts.push(m_note);
    }
    if let Some(t_note) = tools_note {
        let trimmed = t_note.trim();
        if !trimmed.is_empty() {
            parts.push(trimmed.to_string());
        }
    }
    parts.join("\n\n")
}

/// Build `[system, ...recent turns]` for a chat turn, trimming oldest turns to fit `ctx_tokens - max_tokens`.
pub fn trim_chat_history(
    system: &str,
    messages: &[Message],
    skip_message_id: Option<&str>,
    ctx_tokens: u32,
    max_tokens: u32,
) -> Vec<ChatMessage> {
    let avail_tokens = (ctx_tokens as i64 - max_tokens as i64).max(0) as f64;
    let mut budget_chars =
        (avail_tokens * CHARS_PER_TOKEN * 0.9) as isize - system.chars().count() as isize;
    let mut turns: Vec<ChatMessage> = Vec::new();
    for m in messages.iter().rev() {
        if skip_message_id == Some(m.id.as_str()) {
            continue;
        }
        if m.status == "error" {
            continue;
        }
        if m.role == "assistant" && m.content.is_empty() {
            continue;
        }
        let mut content = if m.role == "user" {
            format_attachments(&m.content, m.attachments.as_deref())
        } else {
            m.content.clone()
        };
        if m.role == "assistant" {
            if let Some(tool_calls) = &m.tool_calls {
                if !tool_calls.is_empty() {
                    let notes: Vec<String> = tool_calls
                        .iter()
                        .map(|t| {
                            let preview_part = t
                                .preview
                                .as_deref()
                                .filter(|p| !p.is_empty())
                                .map(|p| format!(" -> {}", truncate_chars(p, 600)))
                                .unwrap_or_default();
                            format!("- {}: {}{}", t.title, t.status, preview_part)
                        })
                        .collect();
                    content = format!(
                        "[Tool results from this turn]\n{}\n\n{}",
                        notes.join("\n"),
                        content
                    );
                }
            }
        }
        let len = content.chars().count() as isize;
        if !turns.is_empty() && budget_chars - len < 0 {
            break;
        }
        budget_chars -= len;
        turns.push(ChatMessage {
            role: m.role.clone(),
            content,
            tool_calls: None,
            tool_call_id: None,
            name: None,
            images: None,
        });
    }
    turns.reverse();
    let mut out = Vec::with_capacity(turns.len() + 1);
    out.push(ChatMessage::system(system));
    out.extend(turns);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use orqis_protocol::{AgentRole, RunStatus};

    #[test]
    fn format_attachments_wraps_file_tags() {
        let atts = vec![Attachment {
            name: "notes.txt".into(),
            content: "hello".into(),
        }];
        let out = format_attachments("question", Some(&atts));
        assert_eq!(out, "<file name=\"notes.txt\">\nhello\n</file>\n\nquestion");
        assert_eq!(format_attachments("plain", None), "plain");
    }

    #[test]
    fn trim_middle_preserves_utf8_boundaries() {
        let s = "α".repeat(600);
        let trimmed = trim_middle(&s, 450);
        assert!(trimmed.contains("middle trimmed"));
        assert!(trimmed.starts_with(&"α".repeat(200)));
        assert!(trimmed.ends_with(&"α".repeat(200)));
    }

    #[test]
    fn shared_context_includes_direct_deps_and_summaries() {
        let mut wf = Workflow {
            id: "run_1".into(),
            conversation_id: "conv_1".into(),
            message_id: "msg_1".into(),
            prompt: "Analyse".into(),
            title: "Analyse".into(),
            steps: vec![
                WorkflowStep {
                    id: "s1".into(),
                    title: "Read".into(),
                    short: "Read".into(),
                    agent: "data".into(),
                    instructions: "Read".into(),
                    depends_on: vec![],
                    checkpoint: false,
                    status: StepStatus::Done,
                    model_id: None,
                    output: "2 rows".into(),
                    reasoning: String::new(),
                    tool_calls: vec![],
                    files: vec!["out.csv".into()],
                    files_abs: vec![],
                    error: None,
                    warning: None,
                    tokens: 0,
                    started_at: None,
                    finished_at: None,
                },
                WorkflowStep {
                    id: "s2".into(),
                    title: "Write".into(),
                    short: "Write".into(),
                    agent: "writing".into(),
                    instructions: "Write".into(),
                    depends_on: vec!["s1".into()],
                    checkpoint: false,
                    status: StepStatus::Pending,
                    model_id: None,
                    output: String::new(),
                    reasoning: String::new(),
                    tool_calls: vec![],
                    files: vec![],
                    files_abs: vec![],
                    error: None,
                    warning: None,
                    tokens: 0,
                    started_at: None,
                    finished_at: None,
                },
            ],
            status: RunStatus::Running,
            approvals: true,
            error: None,
            final_output: String::new(),
            plan_s: None,
            attachments: vec![],
            created_at: 0.0,
            updated_at: 0.0,
            finished_at: None,
            estimate: serde_json::Value::Null,
            routes: vec![],
            project_id: None,
        };
        let s2 = wf.steps[1].clone();
        let ctx = shared_context(Some(&s2), &wf, 2000);
        assert!(ctx.contains("2 rows"));
        assert!(ctx.contains("Files produced: out.csv"));

        let agent = AgentSpec {
            id: "writing".into(),
            name: "Writing Agent".into(),
            role: AgentRole::Executor,
            model: "coding".into(),
            tools: vec![],
            description: "Writes".into(),
            instructions: "Be brief".into(),
            active: true,
            builtin: true,
        };
        wf.steps[1].status = StepStatus::Running;
        let msgs = step_messages(&agent, &wf.steps[1], &wf, None, 8192, 2048, "");
        assert_eq!(msgs.len(), 2);
        assert!(msgs[0].content.contains("step 2 of 2"));
        assert!(msgs[1].content.contains("2 rows"));
    }

    #[test]
    fn chat_system_prompt_and_history_trimming() {
        let project = Project {
            id: "proj_1".into(),
            name: "Alpha".into(),
            folder: None,
            description: "Desc".into(),
            instructions: "Be concise".into(),
            memory: vec!["Fact 1".into()],
            created_at: 0.0,
            updated_at: 0.0,
            conversation_count: None,
        };
        let memories = vec![AssistantMemory {
            key: "style".into(),
            text: "Direct".into(),
            source_message: "m1".into(),
            updated_at: 0.0,
        }];
        let sys = chat_system_prompt(Some(&project), Some("Use tools."), &memories);
        assert!(sys.contains("Orqis"));
        assert!(sys.contains("Alpha"));
        assert!(sys.contains("Fact 1"));
        assert!(sys.contains("style: Direct"));
        assert!(sys.contains("Use tools."));

        let messages = vec![
            Message {
                id: "m1".into(),
                conversation_id: "c1".into(),
                role: "user".into(),
                content: "first".into(),
                reasoning: String::new(),
                model_id: None,
                route_reason: None,
                status: "complete".into(),
                error: None,
                stats: None,
                attachments: Some(vec![Attachment {
                    name: "a.txt".into(),
                    content: "abc".into(),
                }]),
                created_at: 1.0,
                tool_calls: None,
            },
            Message {
                id: "m2".into(),
                conversation_id: "c1".into(),
                role: "assistant".into(),
                content: "".into(),
                reasoning: String::new(),
                model_id: None,
                route_reason: None,
                status: "streaming".into(),
                error: None,
                stats: None,
                attachments: None,
                created_at: 2.0,
                tool_calls: None,
            },
        ];
        let trimmed = trim_chat_history(&sys, &messages, Some("m2"), 8192, 2048);
        assert_eq!(trimmed.len(), 2);
        assert_eq!(trimmed[0].role, "system");
        assert!(trimmed[1].content.contains("<file name=\"a.txt\">"));
    }
}
