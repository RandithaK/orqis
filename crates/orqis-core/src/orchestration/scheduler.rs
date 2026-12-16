use crate::orchestration::workflow::ready_steps;
use orqis_protocol::{StepStatus, Workflow, WorkflowStep};
use std::collections::HashSet;

pub fn run_order(
    workflow: &Workflow,
    model_of: Option<&dyn Fn(&WorkflowStep) -> String>,
    current: Option<&str>,
    first: Option<&WorkflowStep>,
) -> Vec<WorkflowStep> {
    let mut done: HashSet<String> = workflow
        .steps
        .iter()
        .filter(|s| s.status == StepStatus::Done)
        .map(|s| s.id.clone())
        .collect();
    let mut pending: Vec<WorkflowStep> = workflow
        .steps
        .iter()
        .filter(|s| {
            s.status == StepStatus::Pending && first.is_none_or(|f| f.id != s.id)
        })
        .cloned()
        .collect();

    let mut last: Option<String> = current.map(str::to_string);
    if let Some(f) = first {
        done.insert(f.id.clone());
        if let Some(mof) = model_of {
            last = Some(mof(f));
        }
    }

    let mut order = Vec::new();
    while !pending.is_empty() {
        let ready_indices: Vec<usize> = pending
            .iter()
            .enumerate()
            .filter(|(_, s)| s.depends_on.iter().all(|d| done.contains(d)))
            .map(|(idx, _)| idx)
            .collect();
        if ready_indices.is_empty() {
            break;
        }
        let pick_idx = match (model_of, last.as_deref()) {
            (Some(mof), Some(last_m)) => ready_indices
                .iter()
                .copied()
                .find(|&idx| mof(&pending[idx]) == last_m)
                .unwrap_or(ready_indices[0]),
            _ => ready_indices[0],
        };
        let pick = pending.remove(pick_idx);
        done.insert(pick.id.clone());
        last = model_of.map(|mof| mof(&pick));
        order.push(pick);
    }

    if let Some(f) = first {
        let mut out = Vec::with_capacity(order.len() + 1);
        out.push(f.clone());
        out.extend(order);
        out
    } else {
        order
    }
}

pub fn next_step(
    workflow: &Workflow,
    model_of: Option<&dyn Fn(&WorkflowStep) -> String>,
    current: Option<&str>,
) -> Option<WorkflowStep> {
    run_order(workflow, model_of, current, None).into_iter().next()
}

pub fn blocked(workflow: &Workflow) -> bool {
    let has_pending = workflow
        .steps
        .iter()
        .any(|s| s.status == StepStatus::Pending);
    has_pending && ready_steps(workflow).is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::orchestration::workflow::new_workflow;

    fn mk_step(id: &str, agent: &str, deps: &[&str]) -> WorkflowStep {
        WorkflowStep {
            id: id.into(),
            title: id.into(),
            short: id.into(),
            agent: agent.into(),
            instructions: String::new(),
            depends_on: deps.iter().map(|s| (*s).into()).collect(),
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
        }
    }

    #[test]
    fn run_order_prefers_loaded_model_among_ready_steps() {
        let mut wf = new_workflow("c", "m", "task", true, vec![], None);
        wf.steps = vec![
            mk_step("s1", "data", &[]),
            mk_step("s2", "analysis", &[]),
            mk_step("s3", "writing", &["s1", "s2"]),
        ];
        let model_of = |s: &WorkflowStep| match s.agent.as_str() {
            "data" | "writing" => "coding".to_string(),
            _ => "reasoning".to_string(),
        };
        let plain: Vec<String> = run_order(&wf, None, None, None)
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(plain, vec!["s1", "s2", "s3"]);

        let reordered: Vec<String> = run_order(&wf, Some(&model_of), Some("reasoning"), None)
            .into_iter()
            .map(|s| s.id)
            .collect();
        assert_eq!(reordered, vec!["s2", "s1", "s3"]);
    }
}
