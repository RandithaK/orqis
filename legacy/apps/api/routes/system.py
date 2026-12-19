from __future__ import annotations

import os
from dataclasses import asdict
from importlib.metadata import PackageNotFoundError, version

from fastapi import APIRouter, Request

router = APIRouter(prefix="/api", tags=["system"])

try:
    VERSION = version("orqis")
except PackageNotFoundError:  # the installed app runs the engine from source; Orqis Studio passes its version
    VERSION = os.environ.get("ORQIS_VERSION", "0.0.0")


@router.get("/health")
def health() -> dict:
    return {"status": "ok", "version": VERSION}


def system_payload(monitor) -> dict:
    cfg = monitor.config
    return {
        **asdict(monitor.system_info()),
        "budgets": {"vram_gb": cfg.vram_budget_gb, "ram_gb": cfg.ram_budget_gb},
        "sample_interval_s": cfg.sample_interval_s,
    }


@router.get("/system")
def system(request: Request) -> dict:
    return system_payload(request.app.state.monitor)


@router.get("/resources")
def resources(request: Request) -> dict:
    monitor = request.app.state.monitor
    latest = monitor.latest or monitor.sample()
    return {"latest": latest.to_dict(), "history": [s.to_dict() for s in monitor.history]}
