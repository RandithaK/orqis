"""Orqis engine API.

Run from the repository root:
    .venv/Scripts/python -m uvicorn apps.api.main:app --host 127.0.0.1 --port 8765
"""

from __future__ import annotations

import asyncio
import logging
from collections.abc import AsyncIterator
from contextlib import asynccontextmanager

from fastapi import FastAPI
from fastapi.middleware.cors import CORSMiddleware
from orqis_core.engine import Engine

from apps.api.lifecycle import hard_exit, parent_pid_from_env, watch_parent
from apps.api.routes import assistant, chat, events, images, models, projects, runs, settings, system, tools
from apps.api.security import ALLOWED_ORIGINS, CLIENT_HEADER, RequireClientHeader

logging.basicConfig(level=logging.INFO, format="%(asctime)s %(levelname)s %(name)s: %(message)s")


def create_app(engine_factory=None) -> FastAPI:
    """Build the app. Tests pass a factory that builds an engine with fakes."""

    @asynccontextmanager
    async def lifespan(app: FastAPI) -> AsyncIterator[None]:
        eng: Engine = (engine_factory or Engine.create)()
        app.state.engine = eng
        app.state.bus = eng.bus
        app.state.monitor = eng.monitor
        app.state.background = set()
        await eng.start()
        watchdog = None
        if (parent := parent_pid_from_env()) is not None:
            def on_parent_gone() -> None:
                eng.kill_sync()  # don't leave llama-server processes holding VRAM
                hard_exit()

            watchdog = asyncio.create_task(watch_parent(parent, on_parent_gone), name="parent-watchdog")
        try:
            yield
        finally:
            if watchdog:
                watchdog.cancel()
            for task in list(app.state.background):
                task.cancel()
            await eng.stop()

    app = FastAPI(title="Orqis Engine", lifespan=lifespan)
    app.add_middleware(RequireClientHeader)
    app.add_middleware(
        CORSMiddleware,
        allow_origins=ALLOWED_ORIGINS,
        allow_methods=["*"],
        allow_headers=["Content-Type", CLIENT_HEADER],
    )
    app.include_router(system.router)
    app.include_router(models.router)
    app.include_router(chat.router)
    app.include_router(tools.router)
    app.include_router(runs.router)
    app.include_router(images.router)
    app.include_router(projects.router)
    app.include_router(settings.router)
    app.include_router(events.router)
    app.include_router(assistant.router)
    return app


app = create_app()
