"""Model choice for single-model chat (milestone 3).

A transparent rule-based router: classify the request, pick the role that fits, but keep
using an already-loaded model when it is at least as capable, because on an 8 GB GPU a
model switch costs seconds. Multi-agent runs use the workflow routers in ``registry.py``.
"""

from __future__ import annotations

import re

from orqis_core.routing.base_router import RouteDecision

# Rough capability order for general chat: a stronger model can stand in for a weaker one.
RANK = {"small": 0, "coding": 1, "reasoning": 2}

_CODE = re.compile(
    r"```|\b(code|coding|python|javascript|typescript|java|rust|golang|c\+\+|sql|regex|function|class|script|bug|"
    r"debug|stack ?trace|exception|compile|refactor|api|json|yaml|pandas|numpy|html|css)\b",
    re.IGNORECASE,
)
_REASONING = re.compile(
    r"\b(why|explain|prove|proof|analy[sz]e|analysis|compare|comparison|trade-?offs?|reason|derive|plan|strategy|"
    r"evaluate|critique|pros and cons|step[- ]by[- ]step|math|calculate|estimate|design)\b",
    re.IGNORECASE,
)


_TOOLS = re.compile(
    r"\b(files?|folders?|director(y|ies)|csv|tsv|xlsx|excel|spreadsheet|dataset|read|open|list|save|write|workspace|"
    r"create a file|run|execute|plot|chart|graph|visuali[sz]e|compute|calculate)\b"
    r"|\b[\w-]+\.(csv|tsv|xlsx|md|txt|json|py|png|pdf|docx)\b",
    re.IGNORECASE,
)


def classify(text: str, tools: bool = False) -> tuple[str, str]:
    """(role, why) for a user message."""
    if tools and _TOOLS.search(text):
        return "coding", "needs tools to work with files or run code"
    if _CODE.search(text):
        return "coding", "code-related request"
    if _REASONING.search(text) or len(text) > 600:
        return "reasoning", "needs multi-step reasoning" if len(text) <= 600 else "long, detailed request"
    return "small", "short conversational request"


def route_chat(text: str, available: set[str], loaded: set[str], tools: bool = False) -> RouteDecision:
    """Pick a model id among ``available`` (installed) models."""
    role, why = classify(text, tools)
    ranked = sorted((m for m in available if m in RANK), key=lambda m: RANK[m])
    if not ranked:
        # Unknown roles only (e.g. imported models): use whatever is loaded, else the first installed.
        pick = next(iter(sorted(loaded & available)), None) or next(iter(sorted(available)), None)
        if pick is None:
            raise LookupError("No models are installed")
        return RouteDecision(pick, "only model available", candidates=sorted(available))

    preferred = role if role in available else min(ranked, key=lambda m: abs(RANK[m] - RANK[role]))
    # Avoid a switch if something at least as capable is already resident.
    resident = [m for m in loaded if m in RANK and RANK[m] >= RANK[preferred]]
    if resident and preferred not in loaded:
        pick = min(resident, key=lambda m: RANK[m])
        return RouteDecision(pick, f"{why}; already-loaded model is capable enough, so no model switch",
                             preferred=preferred, avoided_switch=True, candidates=ranked)
    return RouteDecision(preferred, why, preferred=preferred, candidates=ranked)
