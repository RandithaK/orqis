"""Baseline router: every step runs on its agent's assigned model."""

from __future__ import annotations

from orqis_core.agents.base_agent import AgentSpec
from orqis_core.routing.base_router import RouteDecision

FALLBACK_ORDER = ["coding", "reasoning", "small"]


def route_static(agent: AgentSpec, installed: set[str]) -> RouteDecision:
    if agent.model in installed:
        return RouteDecision(agent.model, f"{agent.name}'s assigned model", preferred=agent.model, candidates=[agent.model])
    fallback = next((m for m in FALLBACK_ORDER if m in installed), None) or next(iter(sorted(installed)), None)
    if fallback is None:
        raise LookupError("No models are installed")
    return RouteDecision(fallback, f"{agent.name}'s model '{agent.model}' isn't installed; using {fallback}",
                         preferred=agent.model, candidates=sorted(installed))
