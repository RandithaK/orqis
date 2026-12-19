"""Which workflow routers are available: the built-ins plus any installed plugins.

``static`` runs every step on its agent's own model and has no cost model. Every other
router is a ``CostRouter`` subclass. Plugins register under the ``orqis.routers`` entry-point
group (see ``orqis_core.plugins``).
"""

from __future__ import annotations

import logging

from orqis_core.plugins import ROUTERS_GROUP, discover
from orqis_core.routing.cost_model import CostRouter, GreedyRouter

log = logging.getLogger(__name__)

STATIC = "static"
DEFAULT = "greedy"
BUILTIN: dict[str, type[CostRouter]] = {"greedy": GreedyRouter}


def cost_routers() -> dict[str, type[CostRouter]]:
    out = dict(BUILTIN)
    for name, obj in discover(ROUTERS_GROUP).items():
        if name in out or name == STATIC:
            log.warning("Ignoring router plugin %r: the name is built in", name)
        elif isinstance(obj, type) and issubclass(obj, CostRouter):
            out[name] = obj
        else:
            log.warning("Ignoring router plugin %r: not a CostRouter subclass", name)
    return out


def names() -> list[str]:
    return [STATIC, *cost_routers()]


def describe() -> list[dict[str, str]]:
    """Name, label and one-line description of every available router, for the settings UI."""
    out = [{"id": STATIC, "label": "Agent's own model", "description": "Every step runs on its agent's own model."}]
    for name, cls in cost_routers().items():
        out.append({"id": name, "label": cls.label or name.replace("-", " ").capitalize(), "description": cls.description})
    return out


def get(name: str) -> type[CostRouter] | None:
    """The router class for ``name``; None for ``static``. Unknown names fall back to the default."""
    if name == STATIC:
        return None
    routers = cost_routers()
    if name not in routers:
        log.warning("Router %r is not installed; using %r", name, DEFAULT)
        return routers[DEFAULT]
    return routers[name]


def resolve(name: str) -> str:
    """The name that will actually be used for ``name``."""
    return name if name == STATIC or name in cost_routers() else DEFAULT
