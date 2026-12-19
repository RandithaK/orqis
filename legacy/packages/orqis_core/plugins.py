"""Optional extensions discovered through Python entry points.

A separately installed package can add workflow routers and residency policies without
changing Orqis. Declare them in that package's ``pyproject.toml``::

    [project.entry-points."orqis.routers"]
    my-router = "my_package.routing:MyRouter"            # a CostRouter subclass

    [project.entry-points."orqis.residency_policies"]
    my-policy = "my_package.residency:MyPolicy"          # a ResidencyPolicy subclass

The entry point name is what ``configs/orchestration.yaml`` and the Orchestration page use.
Built-in names cannot be replaced. A plugin that fails to import is logged and skipped.
"""

from __future__ import annotations

import logging
from functools import cache
from importlib.metadata import entry_points
from typing import Any

log = logging.getLogger(__name__)

ROUTERS_GROUP = "orqis.routers"
POLICIES_GROUP = "orqis.residency_policies"


@cache
def discover(group: str) -> dict[str, Any]:
    """Objects registered under an entry-point group, by name (loaded once per process)."""
    found: dict[str, Any] = {}
    for ep in entry_points(group=group):
        try:
            found[ep.name] = ep.load()
        except Exception as e:  # noqa: BLE001 - a broken plugin must not stop the app
            log.warning("Skipping plugin %s from %s: %s", ep.name, ep.value, e)
    return found


def refresh() -> None:
    """Forget discovered plugins (after installing one at runtime, and in tests)."""
    discover.cache_clear()
