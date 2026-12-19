"""The planner: turns a task into a small plan of agent steps, as constrained JSON."""

from __future__ import annotations

import json
import time
from typing import Any

from orqis_core.agents.base_agent import AgentSpec
from orqis_core.inference.base_provider import ChatParams, InferenceProvider
from orqis_core.orchestration.workflow import PlanError, WorkflowStep, build_steps


def plan_schema(agent_ids: list[str], max_steps: int) -> dict[str, Any]:
    return {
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
                        "checkpoint": {"type": "boolean"},
                    },
                    "required": ["id", "title", "short", "agent", "instructions", "depends_on", "checkpoint"],
                },
            },
        },
        "required": ["title", "steps"],
    }


def planner_messages(task: str, planner: AgentSpec, agents: list[AgentSpec], folders: str, max_steps: int,
                     attachments: list[str]) -> list[dict[str, str]]:
    roster = "\n".join(f"- {a.id}: {a.name}. {a.description} Tools: {', '.join(a.tools) or 'none'}." for a in agents)
    system = (
        "You are the planner of Orqis, a multi-agent system running on the user's computer. Break the user's task "
        f"into 1 to {max_steps} steps. Each step is done by exactly one agent:\n{roster}\n\n"
        "Rules:\n"
        "- Use as few steps as the task needs. A simple question needs one step.\n"
        "- Steps run one at a time; list a step's id in depends_on when it needs that step's result.\n"
        "- Instructions must be specific: name files, columns, outputs and file names to create.\n"
        "- Set checkpoint=true only for steps that create or change the user's files as a final deliverable.\n"
        "- The last step must produce the answer for the user.\n"
        "- short is a 2-4 word label, e.g. 'Inspect data'.\n"
        f"{planner.instructions}\n\n{folders}"
    )
    user = task + (f"\n\nAttached files: {', '.join(attachments)}" if attachments else "")
    return [{"role": "system", "content": system}, {"role": "user", "content": user}]


async def make_plan(provider: InferenceProvider, model_id: str, task: str, planner: AgentSpec, agents: list[AgentSpec],
                    folders: str, max_steps: int, attachments: list[str] | None = None,
                    seed: int | None = None) -> tuple[str, list[WorkflowStep], dict[str, Any]]:
    """Returns (title, steps, stats)."""
    ids = [a.id for a in agents]
    if not ids:
        raise PlanError("No agents are active. Turn some on in the Agents page.")
    params = ChatParams(max_tokens=1500, temperature=0.2, top_p=0.9, thinking=False, json_schema=plan_schema(ids, max_steps),
                        seed=seed)
    started = time.perf_counter()
    text: list[str] = []
    stats: dict[str, Any] = {}
    async for chunk in provider.chat_stream(model_id, planner_messages(task, planner, agents, folders, max_steps, attachments or []), params):
        if chunk.done:
            stats = chunk.stats
        else:
            text.append(chunk.content)
    raw = "".join(text).strip()
    try:
        data = json.loads(raw[raw.find("{"): raw.rfind("}") + 1])
    except ValueError as e:
        raise PlanError(f"The planner did not return a valid plan: {raw[:300]}") from e
    fallback = "analysis" if "analysis" in ids else ids[0]
    writers = {a.id for a in agents if set(a.tools) & {"fs.write", "fs.delete", "shell"}}
    steps = build_steps(data.get("steps") or [], ids, fallback, max_steps, writers)
    title = str(data.get("title") or task.splitlines()[0])[:80]
    return title, steps, {**stats, "plan_s": round(time.perf_counter() - started, 2)}
