"""Picks the next step to run. One step runs at a time because the GPU holds one model at a
time on this hardware, so the order among *ready* steps decides how often models switch.

The baseline runs ready steps in plan order. With ``model_of`` (used by routers that set
``reorder_steps``), a ready step whose model is the one just used goes first, which saves a
switch whenever the plan has independent branches for different agents.
"""

from __future__ import annotations

from collections.abc import Callable

from orqis_core.orchestration.workflow import Workflow, WorkflowStep

ModelOf = Callable[[WorkflowStep], str]


def run_order(workflow: Workflow, model_of: ModelOf | None = None, current: str | None = None,
              first: WorkflowStep | None = None) -> list[WorkflowStep]:
    """Pending steps in the order they will run if every step succeeds.

    ``first`` is a step that is about to run (whatever its status): it leads the order and
    counts as done for its dependants.
    """
    done = {s.id for s in workflow.steps if s.status == "done"}
    pending = [s for s in workflow.steps if s.status == "pending" and s is not first]
    if first is not None:
        done.add(first.id)
        current = model_of(first) if model_of is not None else current
    order: list[WorkflowStep] = []
    last = current
    while pending:
        ready = [s for s in pending if all(d in done for d in s.depends_on)]
        if not ready:
            break
        pick = next((s for s in ready if model_of is not None and model_of(s) == last), ready[0])
        order.append(pick)
        pending.remove(pick)
        done.add(pick.id)
        last = model_of(pick) if model_of is not None else None
    return [first, *order] if first is not None else order


def next_step(workflow: Workflow, model_of: ModelOf | None = None, current: str | None = None) -> WorkflowStep | None:
    order = run_order(workflow, model_of, current)
    return order[0] if order else None


def blocked(workflow: Workflow) -> bool:
    """True if steps remain but none can run (a dependency failed or was skipped)."""
    pending = [s for s in workflow.steps if s.status == "pending"]
    return bool(pending) and not workflow.ready()
