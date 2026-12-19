from __future__ import annotations

import json
from dataclasses import asdict
from typing import Literal

from fastapi import APIRouter, HTTPException, Request
from orqis_core.agents.base_agent import AgentSpec
from orqis_core.engine import Engine
from orqis_core.orchestration.orchestrator import OrchestratorBusy
from orqis_core.resources import residency_policy as policies
from orqis_core.routing import registry as routers
from pydantic import BaseModel, Field

router = APIRouter(prefix="/api", tags=["workflows"])


def engine(request: Request) -> Engine:
    return request.app.state.engine


# ---- runs -------------------------------------------------------------------------------------
class AttachmentBody(BaseModel):
    name: str = Field(max_length=260)
    content: str = Field(max_length=200_000)


class RunBody(BaseModel):
    prompt: str = Field(min_length=1, max_length=50_000)
    conversation_id: str | None = None
    approvals: bool | None = None
    attachments: list[AttachmentBody] = Field(default_factory=list, max_length=10)
    project_id: str | None = None


@router.post("/runs", status_code=202)
async def start_run(body: RunBody, request: Request) -> dict:
    """Plan and run a task with the agent team. Progress streams as run.*, step.* and route.decided events."""
    eng = engine(request)
    try:
        return await eng.orchestrator.start(body.prompt, body.conversation_id, body.approvals,
                                            [a.model_dump() for a in body.attachments], project_id=body.project_id)
    except OrchestratorBusy as e:
        raise HTTPException(409, str(e)) from e
    except KeyError as e:
        raise HTTPException(404, str(e).strip("'\"")) from e
    except ValueError as e:
        raise HTTPException(400, str(e)) from e


@router.get("/runs/active")
def active_run(request: Request) -> dict:
    eng = engine(request)
    rid = eng.orchestrator.active
    return {"run": eng.orchestrator.get(rid).to_dict() if rid else None}


@router.get("/runs/{run_id}")
def get_run(run_id: str, request: Request) -> dict:
    try:
        return engine(request).orchestrator.get(run_id).to_dict()
    except KeyError as e:
        raise HTTPException(404, "Run not found") from e


@router.post("/runs/{run_id}/stop")
async def stop_run(run_id: str, request: Request) -> dict:
    return {"stopped": await engine(request).orchestrator.stop(run_id)}


@router.post("/runs/{run_id}/retry", status_code=202)
async def retry_run(run_id: str, request: Request) -> dict:
    eng = engine(request)
    try:
        return await eng.orchestrator.retry(run_id)
    except KeyError as e:
        raise HTTPException(404, "Run not found") from e
    except OrchestratorBusy as e:
        raise HTTPException(409, str(e)) from e
    except ValueError as e:
        raise HTTPException(400, str(e)) from e


class CheckpointBody(BaseModel):
    approve: bool


@router.post("/runs/{run_id}/steps/{step_id}/checkpoint")
def checkpoint(run_id: str, step_id: str, body: CheckpointBody, request: Request) -> dict:
    if not engine(request).orchestrator.resolve_checkpoint(run_id, step_id, body.approve):
        raise HTTPException(404, "That step isn't waiting for approval")
    return {"approved": body.approve}


# ---- agents -----------------------------------------------------------------------------------
class AgentBody(BaseModel):
    name: str | None = Field(None, min_length=1, max_length=60)
    role: Literal["Planner", "Executor", "Reviewer", "Custom"] | None = None
    model: str | None = None
    tools: list[str] | None = None
    description: str | None = Field(None, max_length=500)
    instructions: str | None = Field(None, max_length=4000)
    active: bool | None = None


@router.get("/agents")
def list_agents(request: Request) -> dict:
    return {"agents": [asdict(a) for a in engine(request).agents.list()]}


@router.put("/agents/{agent_id}")
def update_agent(agent_id: str, body: AgentBody, request: Request) -> dict:
    eng = engine(request)
    try:
        eng.agents.get(agent_id)
    except KeyError as e:
        raise HTTPException(404, str(e)) from e
    agent = eng.agents.update(agent_id, **body.model_dump())
    eng.bus.publish("agents.changed", {})
    return asdict(agent)


@router.post("/agents", status_code=201)
def create_agent(body: AgentBody, request: Request) -> dict:
    eng = engine(request)
    if not body.name:
        raise HTTPException(400, "A name is required")
    base = "".join(ch if ch.isalnum() else "-" for ch in body.name.lower()).strip("-") or "agent"
    agent_id, n = base, 2
    existing = {a.id for a in eng.agents.list()}
    while agent_id in existing:
        agent_id, n = f"{base}-{n}", n + 1
    spec = AgentSpec(id=agent_id, name=body.name, role=body.role or "Custom", model=body.model or "coding",
                     tools=body.tools or [], description=body.description or "", instructions=body.instructions or "",
                     active=True if body.active is None else body.active, builtin=False)
    agent = eng.agents.update(agent_id, **{k: v for k, v in asdict(spec).items() if k not in ("id", "builtin")})
    eng.bus.publish("agents.changed", {})
    return asdict(agent)


@router.delete("/agents/{agent_id}")
def delete_agent(agent_id: str, request: Request) -> dict:
    eng = engine(request)
    try:
        eng.agents.delete(agent_id)
    except KeyError as e:
        raise HTTPException(404, str(e)) from e
    except ValueError as e:
        raise HTTPException(400, str(e)) from e
    eng.bus.publish("agents.changed", {})
    return {"deleted": agent_id}


# ---- orchestration settings ---------------------------------------------------------------------
POLICY_LABELS = {"lru": ("LRU", "Unloads the least recently used model first."),
                 "static": ("Static", "Keeps only the model in use; unloads the others.")}


def _policy_info() -> list[dict]:
    out = []
    for name, cls in policies.available().items():
        label, text = POLICY_LABELS.get(name, (getattr(cls, "label", "") or name.capitalize(), getattr(cls, "description", "")))
        out.append({"id": name, "label": label, "description": text})
    return out


class OrchestrationBody(BaseModel):
    router: str | None = None
    residency_policy: str | None = None
    preload: bool | None = None
    approvals: bool | None = None


def _settings(eng: Engine) -> dict:
    c = eng.orchestrator.config
    return {"router": eng.orchestrator.router_name, "routers": routers.names(), "router_info": routers.describe(),
            "residency_policy": eng.orchestrator.policy.name, "policies": sorted(policies.available()),
            "policy_info": _policy_info(),
            "preload": c.preload, "allow_downgrade": c.allow_downgrade, "approvals": c.approvals,
            "max_plan_steps": c.max_plan_steps}


@router.get("/orchestration")
def get_orchestration(request: Request) -> dict:
    return _settings(engine(request))


@router.put("/orchestration")
def update_orchestration(body: OrchestrationBody, request: Request) -> dict:
    eng = engine(request)
    cfg = eng.orchestrator.config
    if body.router is not None:
        if body.router not in routers.names():
            raise HTTPException(400, f"Unknown router; choose one of {', '.join(routers.names())}")
        cfg.router = body.router
    if body.residency_policy is not None:
        available = policies.available()
        if body.residency_policy not in available:
            raise HTTPException(400, f"Unknown policy; choose one of {', '.join(sorted(available))}")
        cfg.residency_policy = body.residency_policy
        eng.orchestrator.policy = policies.make_policy(body.residency_policy)
    if body.preload is not None:
        cfg.preload = body.preload
    if body.approvals is not None:
        cfg.approvals = body.approvals
    (eng.data / "orchestration.json").write_text(json.dumps({"router": cfg.router, "residency_policy": cfg.residency_policy,
                                                             "preload": cfg.preload, "approvals": cfg.approvals}),
                                                 encoding="utf-8")
    return _settings(eng)


@router.get("/routing/stats")
def routing_stats(request: Request) -> dict:
    """What the cost-based routers have learned (per-model speeds and switch times, per-agent token use) and the
    cost model it currently plans with."""
    orch = engine(request).orchestrator
    costs = orch.model_costs()
    return {**orch.stats.view(), "costs": {m: {"name": c.name, "vram_gb": round(c.vram_gb, 2), "load_s": round(c.load_s, 2),
                                               "gen_tps": round(c.gen_tps, 1), "prefill_tps": round(c.prefill_tps),
                                               "capability": c.capability} for m, c in costs.items()}}


@router.delete("/routing/stats")
def reset_routing_stats(request: Request) -> dict:
    engine(request).orchestrator.stats.reset()
    return routing_stats(request)
