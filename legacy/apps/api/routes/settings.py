"""Engine settings edited on the Settings page (hardware budgets and runtime options)."""

from __future__ import annotations

from fastapi import APIRouter, Request
from orqis_core.engine import Engine
from orqis_core.settings import SettingsPatch

router = APIRouter(prefix="/api", tags=["settings"])


def engine(request: Request) -> Engine:
    return request.app.state.engine


@router.get("/settings")
def get_settings(request: Request) -> dict:
    return engine(request).settings.view()


@router.put("/settings")
def update_settings(body: SettingsPatch, request: Request) -> dict:
    eng = engine(request)
    view = eng.settings.update(body)
    eng.bus.publish("settings.changed", view)
    return view
