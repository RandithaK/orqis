from __future__ import annotations

import asyncio
import logging
from pathlib import Path
from typing import Any, Literal

from fastapi import APIRouter, HTTPException, Request
from orqis_core.engine import Engine
from orqis_core.tools.filesystem import ToolError
from orqis_core.tools.registry import GROUP_BY_ID, GROUPS, SPECS
from pydantic import BaseModel, Field

router = APIRouter(prefix="/api", tags=["tools"])
log = logging.getLogger(__name__)


def engine(request: Request) -> Engine:
    return request.app.state.engine


def tools_view(eng: Engine) -> dict[str, Any]:
    t = eng.tools
    guard = t.guard()
    return {
        "groups": [
            {
                **{k: getattr(g, k) for k in ("id", "name", "description", "destructive", "sandboxed", "always_ask")},
                "permission": t.settings.permissions.get(g.id, "ask"),
                "effective": t.effective_permission(g.id),
                "enabled": t.settings.enabled.get(g.id, True),
                "tools": [s.name for s in SPECS if s.group == g.id],
            }
            for g in GROUPS
        ],
        "roots": [{"path": str(r.path), "mode": r.mode, "label": r.label, "builtin": r.builtin,
                   "exists": r.path.is_dir(), "default": r is guard.default_root} for r in guard.roots],
        "snapshot": t.settings.snapshot,
        "shell_allowlist": t.settings.shell_allowlist,
        "limits": t.settings.limits.__dict__,
        "sandbox": {"ready": t.sandbox.ready(), "path": str(t.sandbox.venv), "packages_wanted": t.settings.sandbox_packages,
                    "setting_up": getattr(eng, "_sandbox_task", None) is not None and not eng._sandbox_task.done()},
        "approvals": t.approvals.pending(),
    }


@router.get("/tools")
def get_tools(request: Request) -> dict:
    return tools_view(engine(request))


class GroupBody(BaseModel):
    permission: Literal["allow", "ask", "deny"] | None = None
    enabled: bool | None = None


@router.put("/tools/groups/{group_id}")
def update_group(group_id: str, body: GroupBody, request: Request) -> dict:
    eng = engine(request)
    if group_id not in GROUP_BY_ID:
        raise HTTPException(404, f"Unknown tool group '{group_id}'")
    if body.permission is not None:
        eng.tools.settings.permissions[group_id] = body.permission
    if body.enabled is not None:
        eng.tools.settings.enabled[group_id] = body.enabled
    eng.tools.save()
    return tools_view(eng)


class RootBody(BaseModel):
    path: str = Field(min_length=1)
    mode: Literal["read", "readwrite"] = "read"


@router.post("/tools/roots")
def add_root(body: RootBody, request: Request) -> dict:
    eng = engine(request)
    p = Path(body.path).expanduser()
    if not p.is_absolute() or not p.is_dir():
        raise HTTPException(400, "Choose an existing folder")
    resolved = str(p.resolve())
    roots = [r for r in eng.tools.settings.roots if Path(r["path"]).resolve() != Path(resolved)]
    roots.append({"path": resolved, "mode": body.mode})
    eng.tools.settings.roots = roots
    eng.tools.save()
    return tools_view(eng)


@router.delete("/tools/roots")
def remove_root(path: str, request: Request) -> dict:
    eng = engine(request)
    target = Path(path).resolve()
    eng.tools.settings.roots = [r for r in eng.tools.settings.roots if Path(r["path"]).resolve() != target]
    eng.tools.save()
    return tools_view(eng)


class SettingsBody(BaseModel):
    snapshot: bool | None = None


@router.put("/tools/settings")
def update_settings(body: SettingsBody, request: Request) -> dict:
    eng = engine(request)
    if body.snapshot is not None:
        eng.tools.settings.snapshot = body.snapshot
    eng.tools.save()
    return tools_view(eng)


@router.post("/tools/sandbox/setup", status_code=202)
async def setup_sandbox(request: Request) -> dict:
    """Create .orqis/sandbox-venv and install the configured packages; progress arrives as ``tools.sandbox`` events."""
    eng = engine(request)
    task = getattr(eng, "_sandbox_task", None)
    if task is not None and not task.done():
        raise HTTPException(409, "Setup is already running")
    loop = asyncio.get_running_loop()

    def log_line(line: str) -> None:
        loop.call_soon_threadsafe(eng.bus.publish, "tools.sandbox", {"line": line})

    async def run() -> None:
        try:
            await asyncio.to_thread(eng.tools.sandbox.setup, eng.tools.settings.sandbox_packages, log_line)
            eng.bus.publish("tools.sandbox", {"line": "done", "done": True, "ok": True})
        except Exception as e:  # noqa: BLE001 - reported to the UI
            log.warning("Sandbox setup failed: %s", e)
            eng.bus.publish("tools.sandbox", {"line": str(e), "done": True, "ok": False})
        eng.bus.publish("tools.changed", {})

    eng._sandbox_task = asyncio.create_task(run())  # type: ignore[attr-defined]
    return {"status": "started"}


@router.get("/tools/activity")
def activity(request: Request) -> dict:
    eng = engine(request)
    return {"activity": [eng.tools.activity_view(r) for r in eng.tools.activity]}


class RunBody(BaseModel):
    name: str
    args: dict[str, Any] = Field(default_factory=dict)


@router.post("/tools/run")
async def run_tool(body: RunBody, request: Request) -> dict:
    """Run a tool directly from the Tools page (e.g. the terminal). The user typed it, so no approval prompt,
    but folder limits, allowlists and disabled/denied tools still apply."""
    eng = engine(request)
    result = await eng.tools.execute(body.name, body.args, user_initiated=True)
    return {**eng.tools.activity_view(result), "output": result.output}


class RestoreBody(BaseModel):
    snapshot: str


@router.post("/tools/snapshots/restore")
def restore(body: RestoreBody, request: Request) -> dict:
    eng = engine(request)
    try:
        target = eng.tools.guard().restore_snapshot(body.snapshot)
    except (ToolError, OSError, StopIteration) as e:
        raise HTTPException(400, f"Could not restore: {e}") from e
    return {"restored": str(target)}


@router.get("/approvals")
def approvals(request: Request) -> dict:
    return {"approvals": engine(request).tools.approvals.pending()}


class ApprovalBody(BaseModel):
    approve: bool
    remember: bool = False


@router.post("/approvals/{approval_id}")
def resolve_approval(approval_id: str, body: ApprovalBody, request: Request) -> dict:
    if not engine(request).tools.approvals.resolve(approval_id, body.approve, body.remember):
        raise HTTPException(404, "This request has already been answered or expired")
    return {"id": approval_id, "approved": body.approve}


PREVIEW_TYPES = {".png": "image/png", ".jpg": "image/jpeg", ".jpeg": "image/jpeg", ".gif": "image/gif", ".svg": "image/svg+xml",
                 ".webp": "image/webp"}


@router.get("/tools/file")
def preview_file(path: str, request: Request):
    """Serve an image from a connected folder so the app can preview generated charts."""
    from fastapi.responses import FileResponse

    eng = engine(request)
    try:
        p = eng.tools.guard().resolve(path)
    except ToolError as e:
        raise HTTPException(403, str(e)) from e
    media = PREVIEW_TYPES.get(p.suffix.lower())
    if media is None or not p.is_file():
        raise HTTPException(404, "Not a previewable image")
    return FileResponse(p, media_type=media, headers={"Cache-Control": "no-store"})
