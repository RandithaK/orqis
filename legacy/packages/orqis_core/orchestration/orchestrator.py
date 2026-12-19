"""Runs multi-agent workflows: plan → (checkpoint) → route → make room → run each agent step.

One workflow runs at a time and steps run one after another, because the GPU holds one
model at a time on this hardware. Everything the UI shows comes from events:

- ``run.created`` / ``run.planned`` / ``run.status`` / ``run.done``  (carry the run)
- ``step.status``   a step changed state (carries the step)
- ``step.delta``    streamed text from the agent working on a step
- ``step.tool``     a tool call in a step started/finished
- ``route.decided`` which model a step (or the planner) runs on, why, switch time, evictions
- ``run.log``       human-readable log lines
"""

from __future__ import annotations

import asyncio
import contextlib
import json
import logging
import re
import time
import uuid
from collections.abc import Callable
from dataclasses import asdict, dataclass, fields
from pathlib import Path
from typing import Any

from orqis_core.agents.base_agent import AgentSpec, AgentStore, run_agent_loop
from orqis_core.agents.planner_agent import make_plan
from orqis_core.config import load_yaml
from orqis_core.context.context_manager import project_note, step_messages
from orqis_core.events import EventBus
from orqis_core.history.store import ConversationStore
from orqis_core.inference.base_provider import ChatParams, ProviderError
from orqis_core.orchestration.scheduler import blocked, next_step, run_order
from orqis_core.orchestration.workflow import PlanError, Workflow, WorkflowStep
from orqis_core.resources.memory_manager import ModelManager
from orqis_core.resources.residency_policy import ResidencyState, make_policy
from orqis_core.routing import registry as routers
from orqis_core.routing.cost_model import CostRouter, ModelCost, RoutePlan, StepDemand, capability_of, simulate
from orqis_core.routing.static_router import route_static
from orqis_core.routing.stats import RoutingStats
from orqis_core.tools.registry import ToolRunner, describe_call

log = logging.getLogger(__name__)
FLUSH_EVERY_S = 0.08


class OrchestratorBusy(RuntimeError):
    pass


class _StepFailed(Exception):
    pass


class _Rejected(Exception):
    pass


@dataclass
class OrchestrationConfig:
    router: str = "static"            # static | greedy | an installed router plugin
    residency_policy: str = "lru"     # static | lru | an installed residency policy plugin
    preload: bool = True              # load the next step's model during this step when both fit
    allow_downgrade: bool = False     # cost-based routers may use a weaker model than the agent's own
    seed: int | None = None           # sampling seed for every model call
    max_plan_steps: int = 6
    step_tool_rounds: int = 6
    step_max_tokens: int = 2048
    approvals: bool = True
    reorder_steps: bool = True        # routers that support it may prioritize ready steps by model

    @classmethod
    def load(cls, overrides: Path | None = None) -> OrchestrationConfig:
        raw = load_yaml("orchestration.yaml")
        if overrides is not None:
            with contextlib.suppress(OSError, ValueError):
                raw.update(json.loads(overrides.read_text(encoding="utf-8")))  # choices made in the app
        known = {f.name for f in fields(cls)}
        return cls(**{k: v for k, v in raw.items() if k in known})


class Orchestrator:
    def __init__(self, manager: ModelManager, tools: ToolRunner, agents: AgentStore, store: ConversationStore,
                 bus: EventBus, config: OrchestrationConfig | None = None, stats: RoutingStats | None = None) -> None:
        self.manager = manager
        self.tools = tools
        self.agents = agents
        self.store = store
        self.bus = bus
        self.config = config or OrchestrationConfig.load()
        self.policy = make_policy(self.config.residency_policy)
        self.stats = stats or RoutingStats()
        self.runs: dict[str, Workflow] = {}
        self.last_used: dict[str, float] = {}
        self.gpu_busy_elsewhere: Callable[[], bool] = lambda: False
        self._task: asyncio.Task[None] | None = None
        self._run_id: str | None = None
        self._checkpoints: dict[str, asyncio.Future[bool]] = {}
        self._preload: tuple[str, asyncio.Task[float]] | None = None  # (model id, background load)
        self._current: str | None = None  # model the last step ran on

    # ---- public API ------------------------------------------------------------------------
    @property
    def active(self) -> str | None:
        return self._run_id if self._task and not self._task.done() else None

    def get(self, run_id: str) -> Workflow:
        if run_id in self.runs:
            return self.runs[run_id]
        data = self.store.run(run_id)
        if data is None:
            raise KeyError(f"Unknown run '{run_id}'")
        wf = Workflow.from_dict(data)
        self.runs[run_id] = wf
        return wf

    async def start(self, prompt: str, conversation_id: str | None = None, approvals: bool | None = None,
                    attachments: list[dict[str, str]] | None = None, project_id: str | None = None) -> dict[str, Any]:
        if self.active or self.gpu_busy_elsewhere():
            raise OrchestratorBusy("Another task or chat reply is using the GPU. Stop it or wait for it to finish.")
        prompt = prompt.strip()
        if not prompt:
            raise ValueError("The task is empty")
        conv = self.store.conversation(conversation_id) if conversation_id else None
        if conversation_id and conv is None:
            raise KeyError(f"Unknown conversation '{conversation_id}'")
        if conv is None and project_id and self.store.project(project_id) is None:
            raise KeyError(f"Unknown project '{project_id}'")
        if conv is None:
            conv = self.store.create_conversation(prompt.splitlines()[0][:80], kind="task", project=project_id)
        user = self.store.add_message(conv["id"], "user", prompt, attachments=attachments or None)
        reply = self.store.add_message(conv["id"], "assistant", "", route_reason="multi-agent run", status="streaming")
        wf = Workflow.new(conv["id"], reply["id"], prompt, self.config.approvals if approvals is None else approvals, attachments,
                          project_id=conv.get("project"))
        self.runs[wf.id] = wf
        self._save(wf)
        self.bus.publish("run.created", {"run": wf.to_dict(), "user_message_id": user["id"], "conversation_title": conv["title"]})
        self._launch(wf)
        return {"run_id": wf.id, "conversation_id": conv["id"], "message_id": reply["id"], "user_message_id": user["id"],
                "run": wf.to_dict()}

    async def stop(self, run_id: str) -> bool:
        if self.active != run_id or not self._task:
            return False
        self._task.cancel()
        with contextlib.suppress(asyncio.CancelledError):
            await self._task
        return True

    async def retry(self, run_id: str) -> dict[str, Any]:
        if self.active or self.gpu_busy_elsewhere():
            raise OrchestratorBusy("Another task or chat reply is using the GPU.")
        wf = self.get(run_id)
        if wf.status not in ("stopped", "failed"):
            raise ValueError(f"Only stopped or failed runs can be retried (this one is {wf.status})")
        for s in wf.steps:
            if s.status != "done":
                s.reset()
        wf.status, wf.error, wf.final = ("running" if wf.steps else "planning"), None, ""
        self.store.update_message(wf.message_id, status="streaming", error=None)
        self._save(wf)
        self.bus.publish("run.status", {"run": wf.to_dict()})
        self._log(wf, "info", "Orchestrator", "Retrying from the first unfinished step")
        self._launch(wf)
        return wf.to_dict()

    def resolve_checkpoint(self, run_id: str, step_id: str, approve: bool) -> bool:
        fut = self._checkpoints.get(f"{run_id}:{step_id}")
        if not fut or fut.done():
            return False
        fut.set_result(approve)
        return True

    async def shutdown(self) -> None:
        if self.active:
            await self.stop(self.active)

    # ---- internals ---------------------------------------------------------------------------
    def _launch(self, wf: Workflow) -> None:
        self._run_id = wf.id
        self._task = asyncio.get_running_loop().create_task(self._execute(wf), name=f"workflow-{wf.id}")

    def _project(self, wf: Workflow) -> dict[str, Any] | None:
        return self.store.project(wf.project_id) if wf.project_id else None

    def _save(self, wf: Workflow) -> None:
        wf.updated_at = time.time()
        self.store.save_run(wf.to_dict())

    def _log(self, wf: Workflow, level: str, source: str, msg: str) -> None:
        self.bus.publish("run.log", {"run_id": wf.id, "time": time.strftime("%H:%M:%S"), "level": level, "source": source, "msg": msg})

    def _step_event(self, wf: Workflow, step: WorkflowStep) -> None:
        self._save(wf)
        self.bus.publish("step.status", {"run_id": wf.id, "step": asdict(step)})

    def _installed(self) -> set[str]:
        return {r.id for r in self.manager.registry.list() if r.installed and r.state != "error"}

    def _agent_of(self, step: WorkflowStep) -> AgentSpec:
        try:
            return self.agents.get(step.agent)
        except KeyError:
            return self.agents.executors()[0]

    def _plannable_agents(self) -> list[AgentSpec]:
        """Executors the planner may use: an agent that needs image generation only once it is set up."""
        images_ready = self.tools.images is not None and self.tools.images.ready()
        return [a for a in self.agents.executors() if images_ready or "image" not in a.tools]

    def _own_model(self, agent: AgentSpec) -> str:
        """The agent's assigned model, or the static fallback when it isn't installed."""
        return route_static(agent, self._installed()).model_id

    # ---- cost model ----------------------------------------------------------------------------
    def model_costs(self) -> dict[str, ModelCost]:
        """Per installed model: VRAM, switch time and speeds, learned from real runs where available."""
        out: dict[str, ModelCost] = {}
        for rec in self.manager.registry.list():
            if not rec.installed or rec.state == "error":
                continue
            prof = self.manager.profiles.get(rec.id) or {}
            learned = self.stats.models.get(rec.id) or {}
            capability = capability_of(rec.meta.size_label, rec.size_bytes)
            gen = learned.get("gen_tps") or prof.get("tok_s") or max(5.0, 500.0 / max(capability, 0.5))
            # The profile's prefill figure comes from a ~20-token prompt and is far too low; real
            # multi-thousand-token prompts run ~40x faster than generation on this kind of GPU.
            prefill = learned.get("prefill_tps") or max(float(prof.get("prompt_tok_s") or 0.0), 40.0 * gen)
            load = learned.get("load_s") or ((prof.get("load_s") or 0.0) + (prof.get("warmup_s") or 0.0)) or 3.0
            out[rec.id] = ModelCost(rec.id, rec.spec.name, self.manager.vram_needed(rec)[0], float(load), float(gen),
                                    float(prefill), capability, rec.ctx)
        return out

    def _demands(self, steps: list[WorkflowStep]) -> list[StepDemand]:
        out = []
        for s in steps:
            agent = self._agent_of(s)
            prompt, completion = self.stats.demand(agent.id)
            out.append(StepDemand(s.id, s.short, agent.name, self._own_model(agent), prompt, completion))
        return out

    @property
    def router_name(self) -> str:
        """The router in use: the configured one, or the default when that one isn't installed."""
        return routers.resolve(self.config.router)

    def _router_cls(self) -> type[CostRouter] | None:
        return routers.get(self.config.router)

    def _planner(self, costs: dict[str, ModelCost]) -> CostRouter:
        cls = self._router_cls() or routers.cost_routers()[routers.DEFAULT]
        return cls(costs, self.manager.hardware.vram_budget_gb, allow_downgrade=self.config.allow_downgrade)

    def _reorders(self) -> bool:
        cls = self._router_cls()
        return cls is not None and cls.reorder_steps and self.config.reorder_steps

    def _order(self, wf: Workflow, first: WorkflowStep | None = None) -> list[WorkflowStep]:
        """Remaining steps in run order, starting with ``first`` if given (switch-aware when the router asks for it)."""
        if self._reorders():
            return run_order(wf, lambda s: self._own_model(self._agent_of(s)), self._current, first)
        return run_order(wf, first=first)

    def _estimate(self, wf: Workflow) -> dict[str, Any]:
        """Expected time of the remaining plan for the active router vs the static + LRU baseline."""
        steps = self._order(wf)
        if not steps:
            return {}
        costs = self.model_costs()
        demands = self._demands(steps)
        resident = self.manager.loaded_ids()
        own = [d.preferred for d in demands]
        try:
            baseline = simulate(costs, demands, own, resident, make_policy("lru"), self.manager.hardware.vram_budget_gb)
            if self._router_cls() is not None:
                chosen = self._planner(costs).plan(demands, resident)
            else:
                chosen = simulate(costs, demands, own, resident, self.policy, self.manager.hardware.vram_budget_gb)
        except (LookupError, KeyError, ValueError):
            return {}
        return {"router": self.router_name, "policy": self.policy.name, "plan": chosen.to_dict(),
                "baseline": baseline.to_dict(), "baseline_label": "static routing + LRU",
                "actual": {"switches": 0, "load_s": 0.0, "hidden_load_s": 0.0}}

    # ---- routing & residency -------------------------------------------------------------------
    def _route_step(self, wf: Workflow, step: WorkflowStep, agent: AgentSpec) -> dict[str, Any]:
        """Model for ``step`` plus the reasoning the UI shows; ``upcoming`` drives eviction and preloading."""
        static = route_static(agent, self._installed())
        rest = self._order(wf, first=step)[1:]
        cls = self._router_cls()
        if cls is None:
            return {"model_id": static.model_id, "reason": static.reason, "preferred": static.model_id,
                    "candidates": [{"model_id": static.model_id, "score": 1.0, "own": True}],
                    "upcoming": [self._own_model(self._agent_of(s)) for s in rest], "plan": None}
        planner = self._planner(self.model_costs())
        resident = self.manager.loaded_ids()
        try:
            if cls.lookahead:
                decision = planner.decide(self._demands([step, *rest]), resident)
                upcoming = decision.plan.models()[1:]
            else:
                decision = planner.decide(self._demands([step]), resident)
                upcoming = [self._own_model(self._agent_of(s)) for s in rest]
        except LookupError as e:
            raise ProviderError(str(e)) from e
        return {"model_id": decision.model_id, "reason": decision.reason, "preferred": decision.preferred,
                "candidates": decision.candidates, "upcoming": upcoming, "plan": decision.plan}

    async def _await_preload(self, wf: Workflow) -> str | None:
        """Wait for a background preload to finish; returns the model it loaded (None if none or it failed)."""
        if self._preload is None:
            return None
        model_id, task = self._preload
        self._preload = None
        try:
            seconds = await task
        except asyncio.CancelledError:
            raise
        except Exception as e:  # noqa: BLE001 - a failed preload just means the step loads normally
            self._log(wf, "warn", "Residency", f"Preloading {self._name(model_id)} failed: {e}")
            return None
        self.stats.observe_load(model_id, seconds)
        if wf.estimate.get("actual") is not None:
            wf.estimate["actual"]["hidden_load_s"] = round(wf.estimate["actual"].get("hidden_load_s", 0.0) + seconds, 2)
        return model_id

    async def _cancel_preload(self) -> None:
        if self._preload is None:
            return
        _, task = self._preload
        self._preload = None
        task.cancel()
        with contextlib.suppress(BaseException):
            await task

    def _maybe_preload(self, wf: Workflow, current: str, upcoming: list[str]) -> None:
        """Start loading the next step's model now if it fits next to everything resident (no evictions)."""
        if not self.config.preload or not upcoming or self._preload is not None:
            return
        nxt = upcoming[0]
        mgr = self.manager
        if nxt == current or nxt not in self._installed() or nxt in mgr.loaded_ids():
            return
        need = mgr.vram_needed(mgr.registry.get(nxt))[0]
        if mgr.vram_committed() + need > mgr.hardware.vram_budget_gb:
            return
        self._log(wf, "info", "Residency", f"Preloading {self._name(nxt)} for the next step while {self._name(current)} works")
        self._preload = (nxt, asyncio.get_running_loop().create_task(mgr.load(nxt), name=f"preload-{nxt}"))

    def _name(self, model_id: str) -> str:
        try:
            return self.manager.registry.get(model_id).spec.name
        except KeyError:
            return model_id

    async def _make_resident(self, wf: Workflow, model_id: str, upcoming: list[str] | None = None) -> tuple[float, list[dict[str, str]], bool]:
        """Load ``model_id``, evicting per the residency policy. Returns (switch seconds, evictions, was preloaded)."""
        preloaded = await self._await_preload(wf) == model_id
        mgr = self.manager
        rec = mgr.registry.get(model_id)
        if rec.state == "loaded" and mgr.provider.is_loaded(model_id):
            return 0.0, [], preloaded
        costs = self.model_costs()
        state = ResidencyState(
            loaded=mgr.loaded_ids(),
            vram_of=lambda m: mgr.vram_needed(mgr.registry.get(m))[0],
            budget_gb=mgr.hardware.vram_budget_gb,
            last_used=dict(self.last_used),
            upcoming=list(upcoming or []),
            reload_s={m: c.load_s for m, c in costs.items()},
            plan_known=upcoming is not None,
        )
        evicted = []
        for victim, why in self.policy.victims(model_id, state):
            await mgr.unload(victim)
            evicted.append({"model_id": victim, "why": why})
            self._log(wf, "warn", "Residency", f"Unloaded {self._name(victim)}: {why}")
        started = time.perf_counter()
        await mgr.load(model_id)
        seconds = time.perf_counter() - started
        self.stats.observe_load(model_id, seconds)
        actual = wf.estimate.get("actual")
        if actual is not None:
            actual["switches"] = int(actual.get("switches", 0)) + 1
            actual["load_s"] = round(float(actual.get("load_s", 0.0)) + seconds, 2)
        return seconds, evicted, False

    def _publish_route(self, wf: Workflow, step_id: str, step_label: str, agent: AgentSpec, route: dict[str, Any],
                       switch_s: float, evicted: list[dict[str, str]], preloaded: bool = False) -> None:
        model_id = route["model_id"]
        plan: RoutePlan | None = route.get("plan")
        payload = {
            "run_id": wf.id, "id": f"{wf.id}:{step_id}:{time.time():.3f}", "time": time.strftime("%H:%M:%S"),
            "step_id": step_id, "step": step_label, "agent": agent.name, "model_id": model_id, "reason": route["reason"],
            "preferred": route.get("preferred"), "switch_s": round(switch_s, 2) if switch_s > 0.05 else None,
            "preloaded": preloaded, "evicted": evicted, "candidates": route["candidates"],
            "plan": plan.to_dict() if plan is not None else None, "router": self.router_name, "policy": self.policy.name,
        }
        wf.routes = [*wf.routes, payload][-50:]
        self.bus.publish("route.decided", payload)
        verb = "preloaded during the previous step" if preloaded else f"loaded in {switch_s:.1f}s" if switch_s > 0.05 else "already loaded"
        self._log(wf, "route", "Router", f"{step_label} → {self._name(model_id)} ({route['reason']}; {verb})")

    async def _plan(self, wf: Workflow) -> None:
        planner = self.agents.get("planner")
        static = route_static(planner, self._installed())
        route = {"model_id": static.model_id, "reason": static.reason, "preferred": static.model_id,
                 "candidates": [{"model_id": static.model_id, "score": 1.0, "own": True}], "plan": None}
        model_id = static.model_id
        switch_s, evicted, preloaded = await self._make_resident(wf, model_id)
        self._publish_route(wf, "plan", "Plan the work", planner, route, switch_s, evicted, preloaded)
        title, steps, stats = await make_plan(
            self.manager.provider, model_id, wf.prompt, planner, self._plannable_agents(),
            "\n\n".join(x for x in (project_note(self._project(wf)), self.tools.system_note()) if x),
            self.config.max_plan_steps, [a["name"] for a in wf.attachments], seed=self.config.seed)
        self.last_used[model_id] = time.time()
        self._current = model_id
        if stats.get("completion_tokens") and stats.get("tok_s"):
            ct, pt = int(stats["completion_tokens"]), int(stats.get("prompt_tokens") or 0)
            self.stats.observe_generation(model_id, pt, ct, pt / stats["prompt_tok_s"] if pt and stats.get("prompt_tok_s") else 0.0,
                                          ct / stats["tok_s"])
        wf.title, wf.steps, wf.plan_s = title, steps, stats.get("plan_s")
        wf.estimate = self._estimate(wf)
        self._save(wf)
        self.bus.publish("run.planned", {"run": wf.to_dict()})
        self._log(wf, "info", "Planner", f"Planned {len(steps)} step{'s' if len(steps) != 1 else ''} "
                                         f"for {len({s.agent for s in steps})} agent(s) in {stats.get('plan_s')}s")
        est = wf.estimate
        if est and est["router"] != routers.STATIC:
            p, b = est["plan"], est["baseline"]
            self._log(wf, "info", "Router", f"{self.router_name.capitalize()} plan: {p['switches']} model switch{'es' if p['switches'] != 1 else ''}, "
                                            f"~{p['total_s']:.0f}s expected (static routing: {b['switches']} switches, ~{b['total_s']:.0f}s)")

    def _next(self, wf: Workflow) -> WorkflowStep | None:
        if self._reorders():
            return next_step(wf, lambda s: self._own_model(self._agent_of(s)), self._current)
        return next_step(wf)

    async def _checkpoint(self, wf: Workflow, step: WorkflowStep) -> None:
        step.status, wf.status = "awaiting", "awaiting"
        self._step_event(wf, step)
        self.bus.publish("run.status", {"run": wf.to_dict()})
        self._log(wf, "warn", "Checkpoint", f"Waiting for your approval before “{step.short}”")
        fut: asyncio.Future[bool] = asyncio.get_running_loop().create_future()
        key = f"{wf.id}:{step.id}"
        self._checkpoints[key] = fut
        try:
            approved = await fut
        finally:
            self._checkpoints.pop(key, None)
        if not approved:
            step.status = "skipped"
            self._step_event(wf, step)
            self._log(wf, "warn", "You", f"Rejected “{step.short}”")
            raise _Rejected(step.id)
        step.status, wf.status = "pending", "running"
        self.bus.publish("run.status", {"run": wf.to_dict()})
        self._log(wf, "ok", "You", f"Approved “{step.short}”")

    async def _run_step(self, wf: Workflow, step: WorkflowStep, preapproved: list[str] | None = None) -> None:
        agent = self._agent_of(step)
        step.status, step.started_at = "loading", time.time()
        try:
            route = self._route_step(wf, step, agent)
            model_id = route["model_id"]
            step.model_id = model_id
            self._step_event(wf, step)
            switch_s, evicted, preloaded = await self._make_resident(wf, model_id, route["upcoming"])
        except ProviderError as e:
            step.status, step.error = "failed", str(e)
            self._step_event(wf, step)
            raise _StepFailed(f"{step.short}: {e}") from e
        self._publish_route(wf, step.id, step.short, agent, route, switch_s, evicted, preloaded)
        self._current = model_id
        step.status = "running"
        self._step_event(wf, step)
        self._maybe_preload(wf, model_id, route["upcoming"])

        groups = set(agent.tools)
        schemas = self.tools.schemas(groups) if groups else []
        rec = self.manager.registry.get(model_id)
        max_tokens = self.config.step_max_tokens
        messages = step_messages(agent, step, wf, self.tools.system_note() if schemas else None, rec.ctx, max_tokens,
                                 project=project_note(self._project(wf)))
        params = ChatParams(max_tokens=max_tokens, temperature=0.4 if schemas else 0.6, top_p=0.8, thinking=False,
                            tools=schemas or None, seed=self.config.seed)
        pending: list[str] = []
        last_flush = time.monotonic()

        def flush() -> None:
            nonlocal last_flush
            if pending:
                self.bus.publish("step.delta", {"run_id": wf.id, "step_id": step.id, "content": "".join(pending)})
                pending.clear()
            last_flush = time.monotonic()

        def on_text(text: str, _thought: str) -> None:
            step.output += text
            pending.append(text)
            if time.monotonic() - last_flush >= FLUSH_EVERY_S:
                flush()

        def on_tool(entry: dict[str, Any]) -> None:
            flush()
            i = next((k for k, t in enumerate(step.tool_calls) if t["id"] == entry["id"]), None)
            if i is None:
                step.tool_calls.append(entry)
            else:
                step.tool_calls[i] = entry
                level = "tool" if entry["status"] == "ok" else "warn"
                self._log(wf, level, agent.name, f"{entry['title']} → {entry['status']}"
                                                 + (f": {entry['error']}" if entry.get("error") else ""))
            self.bus.publish("step.tool", {"run_id": wf.id, "step_id": step.id, "call": entry})

        context = {"run_id": wf.id, "step_id": step.id, "conversation_id": wf.conversation_id, "message_id": wf.message_id,
                   "preapproved": preapproved or []}
        try:
            result = await run_agent_loop(self.manager.provider, model_id, messages, params, self.tools if schemas else None,
                                          context=context, on_text=on_text, on_tool=on_tool, max_rounds=self.config.step_tool_rounds)
        except ProviderError as e:
            flush()
            step.status, step.error, step.finished_at = "failed", str(e), time.time()
            self._step_event(wf, step)
            raise _StepFailed(f"{step.short}: {e}") from e
        flush()
        missing: list[str] = []
        if groups & {"fs.write", "python", "image"}:
            missing = self._missing_deliverables(step.instructions)
            if step in wf.sinks():  # the last step also owes the files named in the user's own request
                missing += [f for f in self._missing_deliverables(wf.prompt) if f not in missing]
        if missing:
            # Agents sometimes describe a file instead of creating it: give them one more turn to actually do it.
            self._log(wf, "warn", agent.name, f"{', '.join(missing)} wasn't created; asking {agent.name} to create it")
            messages.append({"role": "assistant", "content": result.content})
            messages.append({"role": "user", "content": (
                f"Your step asked for {', '.join(missing)}, which doesn't exist yet. Create it now (write_file for text, "
                "run_python for charts or data files, generate_image for pictures) using the real results above, then confirm in one line.")})
            try:
                extra = await run_agent_loop(self.manager.provider, model_id, messages, params, self.tools, context=context,
                                             on_text=lambda _t, _r: None, on_tool=on_tool, max_rounds=3)
            except ProviderError as e:
                self._log(wf, "warn", agent.name, f"Follow-up failed: {e}")
            else:
                result.tool_calls.extend(extra.tool_calls)
                for key in ("prompt_tokens", "completion_tokens", "gen_s", "prefill_s"):  # tokens and time, so speeds stay right
                    result.stats[key] = (result.stats.get(key) or 0) + (extra.stats.get(key) or 0)
            still = [f for f in missing if f in self._missing_deliverables(step.instructions + "\n" + wf.prompt)]
            if "fs.write" in groups and len(result.content) >= 40:
                # Small models often write the document as their answer instead of passing it to write_file.
                # Save that answer through the normal tool, so permissions, snapshots and activity still apply.
                for name in [f for f in still if f.lower().endswith((".md", ".txt"))]:
                    self._log(wf, "info", agent.name, f"Saving {agent.name}'s answer as {name}")
                    entry = await self._save_answer(name, result.content, context, on_tool)
                    result.tool_calls.append(entry)
                    if entry["status"] == "ok":
                        still.remove(name)
            if still:
                self._log(wf, "warn", agent.name, f"Still missing after follow-up: {', '.join(still)}")
                step.warning = f"{', '.join(still)} {'was' if len(still) == 1 else 'were'} not created."
        self.last_used[model_id] = time.time()
        # Learn from what really happened: model speeds, and how many tokens this agent's steps use.
        pt, ct = int(result.stats.get("prompt_tokens") or 0), int(result.stats.get("completion_tokens") or 0)
        self.stats.observe_generation(model_id, pt, ct, float(result.stats.get("prefill_s") or 0.0),
                                      float(result.stats.get("gen_s") or 0.0))
        self.stats.observe_step(agent.id, pt, ct)
        step.output = result.content or "(no output)"
        step.tool_calls = result.tool_calls
        step.tokens = int(result.stats.get("prompt_tokens") or 0) + int(result.stats.get("completion_tokens") or 0)
        for call in result.tool_calls:
            if call.get("status") == "ok":
                for f, fa in zip(call.get("files") or [], call.get("files_abs") or [], strict=False):
                    if fa not in step.files_abs:
                        step.files.append(f)
                        step.files_abs.append(fa)
        if agent.role == "Reviewer":
            checks = [c for c in result.tool_calls if c["name"] == "run_python"]
            if not checks or not any(c["status"] == "ok" for c in checks):
                step.warning = ("The reviewer couldn't run a successful check, so the results above are unverified."
                                if checks else "The reviewer didn't run any checks, so the results above are unverified.")
                self._log(wf, "warn", agent.name, step.warning)
        step.status, step.finished_at = "done", time.time()
        self._step_event(wf, step)
        took = step.finished_at - (step.started_at or step.finished_at)
        self._log(wf, "ok", agent.name, f"{step.short} done in {took:.0f}s ({len(result.tool_calls)} tool calls, {step.tokens} tokens)")

    async def _save_answer(self, name: str, content: str, context: dict[str, Any],
                           on_tool: Callable[[dict[str, Any]], None]) -> dict[str, Any]:
        args = {"path": name, "content": content.strip() + "\n"}
        title, _ = describe_call("write_file", args)
        entry: dict[str, Any] = {"id": f"save-{uuid.uuid4().hex[:8]}", "name": "write_file", "args": args, "title": title, "status": "running"}
        on_tool(dict(entry))
        res = await self.tools.execute("write_file", args, context=context)
        view = self.tools.activity_view(res)
        entry.update(status=res.status, error=res.error, duration_ms=res.duration_ms, preview=view["preview"],
                     files=res.files, files_abs=res.files_abs, snapshot=res.snapshot, approval=res.approval)
        on_tool(dict(entry))
        return entry

    _FILE_NAME = re.compile(r"\b[\w\-]+\.(?:md|txt|csv|tsv|json|png|jpg|jpeg|svg|html|xlsx|pdf|py)\b", re.IGNORECASE)

    _CREATE_WORDS = ("save", "write", "creat", "generat", "produc", "export", "output", " as ", " to ", " into ")
    _READ_WORDS = ("read", "load", "open", "inspect", "analy", "using", "from ", " in ", "use ")

    def _missing_deliverables(self, text: str) -> list[str]:
        """Files the text says to create/save/write that don't exist yet (inputs it merely reads are ignored)."""
        if not re.search(r"\b(save|saved|write|create|generate|produce|export|output)\b", text, re.IGNORECASE):
            return []
        guard = self.tools.guard()
        missing = []
        for name in dict.fromkeys(m.group(0) for m in self._FILE_NAME.finditer(text)):
            # Whichever verb comes closest before the file name decides: "read X" is an input, "save as Y" a deliverable.
            before = text[max(0, text.find(name) - 50): text.find(name)].lower()
            create_at = max(before.rfind(w) for w in self._CREATE_WORDS)
            read_at = max(before.rfind(w) for w in self._READ_WORDS)
            if create_at <= read_at:
                continue
            try:
                if not guard.resolve(name).exists():
                    missing.append(name)
            except Exception:  # noqa: BLE001, S112 - outside allowed folders: not something we can check
                continue
        return missing

    def _finish(self, wf: Workflow) -> None:
        sinks = [s for s in wf.sinks() if s.status == "done"] or [s for s in wf.steps if s.status == "done"][-1:]
        if len(sinks) == 1:
            wf.final = sinks[0].output
        else:
            wf.final = "\n\n".join(f"### {s.title}\n\n{s.output}" for s in sinks)
        warnings = [s.warning for s in wf.steps if s.warning]
        if warnings:
            wf.final += "\n\n> **Note:** " + " ".join(dict.fromkeys(warnings))
        wf.status, wf.finished_at = "done", time.time()
        files = sorted({f for s in wf.steps for f in s.files})
        stats = {"steps": len(wf.steps), "tokens": sum(s.tokens for s in wf.steps), "files": files,
                 "total_s": round(wf.finished_at - wf.created_at, 1)}
        self.store.update_message(wf.message_id, content=wf.final, status="complete", stats=stats)
        self._log(wf, "ok", "Orchestrator", f"Run complete: {len(wf.steps)} steps, {stats['tokens']} tokens, {stats['total_s']}s")

    async def _execute(self, wf: Workflow) -> None:
        current: WorkflowStep | None = None
        project = self._project(wf)
        self.tools.focus = project.get("folder") if project else None
        try:
            if not wf.steps:
                wf.status = "planning"
                self.bus.publish("run.status", {"run": wf.to_dict()})
                await self._plan(wf)
            elif not wf.estimate:
                wf.estimate = self._estimate(wf)
            wf.status = "running"
            self._save(wf)
            self.bus.publish("run.status", {"run": wf.to_dict()})
            while (current := self._next(wf)) is not None:
                approved = False
                if current.checkpoint and wf.approvals:
                    await self._checkpoint(wf, current)
                    approved = True
                await self._run_step(wf, current, preapproved=["fs.write"] if approved else [])
            if blocked(wf):
                raise _StepFailed("Some steps couldn't run because a step they depend on didn't finish")
            self._finish(wf)
        except asyncio.CancelledError:
            for s in wf.steps:
                if s.status in ("loading", "running", "awaiting"):
                    s.status = "cancelled"
            wf.status = "stopped"
            self.store.update_message(wf.message_id, status="cancelled")
            self._log(wf, "warn", "Orchestrator", "Run stopped by you; finished steps are kept")
        except _Rejected:
            wf.status = "stopped"
            self.store.update_message(wf.message_id, status="cancelled", content="Stopped at an approval checkpoint.")
        except (_StepFailed, PlanError, ProviderError, LookupError, KeyError) as e:
            wf.status, wf.error = "failed", str(e)
            self.store.update_message(wf.message_id, status="error", error=str(e))
            self._log(wf, "error", "Orchestrator", f"Run failed: {e}")
        except Exception as e:
            log.exception("Workflow crashed")
            wf.status, wf.error = "failed", f"Unexpected error: {e}"
            self.store.update_message(wf.message_id, status="error", error=wf.error)
        finally:
            await self._cancel_preload()
            wf.finished_at = wf.finished_at or time.time()
            self._save(wf)
            self.bus.publish("run.done", {"run": wf.to_dict()})
            self._run_id = None
            self.tools.focus = None
