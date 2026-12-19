"""What each agent sees: its role, the overall task, results of the steps it depends on,
all trimmed to fit the model's context window.

Token counts are estimated from characters (Ollama has no tokenizer endpoint); actual
prompt token counts reported by the runtime are recorded per step for calibration.
"""

from __future__ import annotations

from typing import Any

from orqis_core.agents.base_agent import AgentSpec
from orqis_core.orchestration.workflow import Workflow, WorkflowStep

CHARS_PER_TOKEN = 3.5


def estimate_tokens(text: str) -> int:
    return int(len(text) / CHARS_PER_TOKEN) + 1


def _trim(text: str, limit: int) -> str:
    if len(text) <= limit:
        return text
    half = max(200, limit // 2 - 40)
    return text[:half] + "\n… [middle trimmed to fit the context window] …\n" + text[-half:]


def project_note(project: dict[str, Any] | None, max_chars: int = 4000) -> str:
    """The project's instructions and remembered facts, added to every system prompt in that project."""
    if not project:
        return ""
    parts = [f"This conversation belongs to the project '{project['name']}'."
             + (f" {project['description']}" if project.get("description") else "")]
    if project.get("instructions", "").strip():
        parts.append("Project instructions (follow them):\n" + project["instructions"].strip())
    if project.get("memory"):
        parts.append("Facts to remember about this project:\n" + "\n".join(f"- {m}" for m in project["memory"]))
    return _trim("\n\n".join(parts), max_chars)


def shared_context(wf: WorkflowStep | None, workflow: Workflow, budget_chars: int) -> str:
    """Outputs of the steps this one depends on (directly), newest last, within a character budget."""
    if wf is None or not wf.depends_on:
        return ""
    deps = [workflow.step(d) for d in wf.depends_on if workflow.step(d).status == "done"]
    if not deps:
        return ""
    position = workflow.steps.index(wf)
    others = [s for s in workflow.steps[:position] if s.status == "done" and s not in deps]
    brief = 500
    per = max(600, (budget_chars - brief * len(others)) // len(deps))
    blocks = []
    for d in others:  # older context, kept short
        blocks.append(f"### {d.title} (by {d.agent}, summary)\n{_trim(d.output or '(no text output)', brief)}")
    for d in deps:
        files = f"\nFiles produced: {', '.join(d.files)}" if d.files else ""
        blocks.append(f"### {d.title} (by {d.agent})\n{_trim(d.output or '(no text output)', per)}{files}")
    return "Results from earlier steps:\n\n" + "\n\n".join(blocks)


def step_messages(agent: AgentSpec, step: WorkflowStep, workflow: Workflow, tools_note: str | None,
                  ctx_tokens: int, max_tokens: int, project: str = "") -> list[dict[str, str]]:
    position = workflow.steps.index(step) + 1
    system = (
        f"You are the {agent.name} in Orqis, a team of AI agents working on the user's computer. {agent.description}\n"
        f"{agent.instructions}\n\n"
        f"Overall task from the user: {workflow.prompt}\n"
        f"You are doing step {position} of {len(workflow.steps)}: {step.title}. Do only this step; other agents "
        "handle the rest. Finish with a short, concrete summary of what you found or produced (numbers, file names), "
        "because the next agents will build on it."
    )
    if project:
        system += "\n\n" + project
    if tools_note:
        system += "\n\n" + tools_note
    budget_chars = int((ctx_tokens - max_tokens) * CHARS_PER_TOKEN * 0.85) - len(system) - len(step.instructions)
    context = shared_context(step, workflow, max(1000, budget_chars))
    user = step.instructions + ("\n\n" + context if context else "")
    return [{"role": "system", "content": system}, {"role": "user", "content": user}]
