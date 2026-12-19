"""Workflow model: a task broken into steps with dependencies (a DAG), plus run state."""

from __future__ import annotations

import itertools
import re
import time
import uuid
from dataclasses import asdict, dataclass, field, fields
from typing import Any, Literal

StepStatus = Literal["pending", "loading", "running", "awaiting", "done", "failed", "skipped", "cancelled"]
RunStatus = Literal["planning", "running", "awaiting", "done", "failed", "stopped"]


@dataclass
class WorkflowStep:
    id: str
    title: str
    short: str
    agent: str
    instructions: str
    depends_on: list[str] = field(default_factory=list)
    checkpoint: bool = False
    status: StepStatus = "pending"
    model_id: str | None = None
    output: str = ""
    reasoning: str = ""
    tool_calls: list[dict[str, Any]] = field(default_factory=list)
    files: list[str] = field(default_factory=list)
    files_abs: list[str] = field(default_factory=list)
    error: str | None = None
    warning: str | None = None
    tokens: int = 0
    started_at: float | None = None
    finished_at: float | None = None

    def reset(self) -> None:
        self.status = "pending"
        self.output = self.reasoning = ""
        self.tool_calls, self.files, self.files_abs = [], [], []
        self.error, self.warning, self.started_at, self.finished_at, self.tokens = None, None, None, None, 0


@dataclass
class Workflow:
    id: str
    conversation_id: str
    message_id: str
    prompt: str
    title: str = ""
    steps: list[WorkflowStep] = field(default_factory=list)
    status: RunStatus = "planning"
    approvals: bool = True
    error: str | None = None
    final: str = ""
    plan_s: float | None = None
    attachments: list[dict[str, str]] = field(default_factory=list)
    created_at: float = field(default_factory=time.time)
    updated_at: float = field(default_factory=time.time)
    finished_at: float | None = None
    # Routing: the router's expected cost vs the static baseline, and what actually happened.
    estimate: dict[str, Any] = field(default_factory=dict)
    routes: list[dict[str, Any]] = field(default_factory=list)  # route.decided payloads, so reopened runs show them
    project_id: str | None = None

    @staticmethod
    def new(conversation_id: str, message_id: str, prompt: str, approvals: bool = True,
            attachments: list[dict[str, str]] | None = None, project_id: str | None = None) -> Workflow:
        return Workflow(id=f"run_{uuid.uuid4().hex[:12]}", conversation_id=conversation_id, message_id=message_id,
                        prompt=prompt, title=prompt.splitlines()[0][:80], approvals=approvals, attachments=attachments or [],
                        project_id=project_id)

    def step(self, step_id: str) -> WorkflowStep:
        return next(s for s in self.steps if s.id == step_id)

    def ready(self) -> list[WorkflowStep]:
        """Pending steps whose dependencies are all done, in plan order."""
        done = {s.id for s in self.steps if s.status == "done"}
        return [s for s in self.steps if s.status == "pending" and all(d in done for d in s.depends_on)]

    def sinks(self) -> list[WorkflowStep]:
        """Steps nothing depends on: their outputs form the final answer."""
        used = {d for s in self.steps for d in s.depends_on}
        return [s for s in self.steps if s.id not in used]

    def to_dict(self) -> dict[str, Any]:
        return asdict(self)

    @staticmethod
    def from_dict(d: dict[str, Any]) -> Workflow:
        step_keys = {f.name for f in fields(WorkflowStep)}
        steps = [WorkflowStep(**{k: v for k, v in s.items() if k in step_keys}) for s in d.get("steps", [])]
        known = {f.name for f in fields(Workflow)}
        return Workflow(**{**{k: v for k, v in d.items() if k in known}, "steps": steps})


# ---- plan validation -------------------------------------------------------------------------
class PlanError(ValueError):
    pass


_STEP_PREFIX = re.compile(r"^\s*step\s*\d+\s*[:.\-–)]\s*", re.IGNORECASE)


def build_steps(raw_steps: list[dict[str, Any]], agent_ids: list[str], fallback_agent: str, max_steps: int,
                writers: set[str] | None = None) -> list[WorkflowStep]:
    """Turn planner output into a valid DAG.

    Ids are normalised to s1..sN, unknown agents fall back, and dependencies may only point to
    earlier steps (which also rules out cycles). Steps beyond ``max_steps`` are dropped.
    """
    if not raw_steps:
        raise PlanError("The plan has no steps")
    steps: list[WorkflowStep] = []
    id_map: dict[str, str] = {}
    for i, raw in enumerate(raw_steps[:max_steps], start=1):
        sid = f"s{i}"
        id_map[str(raw.get("id") or sid)] = sid
        deps = [id_map[str(d)] for d in raw.get("depends_on") or [] if str(d) in id_map and id_map[str(d)] != sid]
        agent = raw.get("agent") if raw.get("agent") in agent_ids else fallback_agent
        # The UI numbers steps itself, so drop the "Step 2:" prefixes models like to add.
        title = _STEP_PREFIX.sub("", str(raw.get("title") or "").strip())[:120] or f"Step {i}"
        short = _STEP_PREFIX.sub("", str(raw.get("short") or "").strip()) or title
        short = " ".join(short.split()[:4])[:40]
        steps.append(WorkflowStep(id=sid, title=title, short=short, agent=agent,
                                  instructions=str(raw.get("instructions") or title).strip()[:2000],
                                  depends_on=sorted(set(deps)),
                                  # Checkpoints only make sense where the agent can change the user's files.
                                  checkpoint=bool(raw.get("checkpoint", False)) and (writers is None or agent in writers)))
    # A step with no dependencies after the first usually means the planner forgot them: chain it.
    for prev, step in itertools.pairwise(steps):
        if not step.depends_on:
            step.depends_on = [prev.id]
    return steps
