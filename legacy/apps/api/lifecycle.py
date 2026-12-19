"""Tie the engine's lifetime to the desktop app that started it.

Electron passes its PID in ``ORQIS_PARENT_PID``. If that process disappears (normal quit,
crash, or force-kill), the engine exits too, so it never lingers in the background
holding the port or GPU memory.
"""

from __future__ import annotations

import asyncio
import logging
import os
from collections.abc import Callable

import psutil

log = logging.getLogger(__name__)


def parent_pid_from_env() -> int | None:
    value = os.environ.get("ORQIS_PARENT_PID")
    return int(value) if value and value.isdigit() else None


async def watch_parent(pid: int, on_gone: Callable[[], None], interval_s: float = 2.0) -> None:
    while psutil.pid_exists(pid):
        await asyncio.sleep(interval_s)
    log.info("Parent process %s exited; shutting down the engine", pid)
    on_gone()


def hard_exit() -> None:
    # The lifespan's cleanup can't run once the parent is gone and uvicorn isn't signalled,
    # so exit directly. Child processes (e.g. llama-server, milestone 2) must be stopped first.
    os._exit(0)
