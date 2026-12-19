"""Projects: a connected folder plus instructions and memory that every chat and agent in the project sees."""

from __future__ import annotations

import os
from pathlib import Path
from typing import Any, Literal

from fastapi import APIRouter, HTTPException, Request
from orqis_core.engine import Engine
from pydantic import BaseModel, Field

router = APIRouter(prefix="/api", tags=["projects"])

SKIP_DIRS = {".git", "node_modules", "__pycache__", ".venv", "venv", ".mypy_cache", ".pytest_cache", ".ruff_cache", ".idea", ".vscode"}
MAX_TREE_ENTRIES = 600
MAX_TREE_DEPTH = 5


def engine(request: Request) -> Engine:
    return request.app.state.engine


def _connected_mode(eng: Engine, folder: str | None) -> str | None:
    if not folder:
        return None
    want = Path(folder).resolve()
    for r in eng.tools.settings.roots:
        if Path(r["path"]).resolve() == want:
            return "readwrite" if r.get("mode") == "readwrite" else "read"
    return None


def _view(eng: Engine, p: dict[str, Any]) -> dict[str, Any]:
    folder = p.get("folder")
    return {**p, "folder_exists": bool(folder) and Path(folder).is_dir(), "folder_mode": _connected_mode(eng, folder)}


def _get(eng: Engine, project_id: str) -> dict[str, Any]:
    p = eng.history.project(project_id)
    if p is None:
        raise HTTPException(404, "Project not found")
    return p


def _connect(eng: Engine, folder: str, mode: str) -> str:
    """Connect the folder to the agents' tools (keeping its mode if it is already connected)."""
    p = Path(folder).expanduser()
    if not p.is_absolute() or not p.is_dir():
        raise HTTPException(400, "Choose an existing folder (a full path such as C:\\Users\\me\\Documents\\study)")
    resolved = str(p.resolve())
    if _connected_mode(eng, resolved) is None:
        eng.tools.settings.roots = [*eng.tools.settings.roots, {"path": resolved, "mode": mode}]
        eng.tools.save()
    return resolved


class ProjectCreate(BaseModel):
    name: str = Field(min_length=1, max_length=80)
    folder: str | None = Field(None, max_length=1000)
    mode: Literal["read", "readwrite"] = "readwrite"
    description: str = Field("", max_length=500)
    instructions: str = Field("", max_length=8000)


class ProjectUpdate(BaseModel):
    name: str | None = Field(None, min_length=1, max_length=80)
    folder: str | None = Field(None, max_length=1000)
    mode: Literal["read", "readwrite"] = "readwrite"
    description: str | None = Field(None, max_length=500)
    instructions: str | None = Field(None, max_length=8000)
    memory: list[str] | None = Field(None, max_length=200)


@router.get("/projects")
def list_projects(request: Request) -> dict:
    eng = engine(request)
    return {"projects": [_view(eng, p) for p in eng.history.projects()]}


@router.post("/projects", status_code=201)
def create_project(body: ProjectCreate, request: Request) -> dict:
    eng = engine(request)
    folder = _connect(eng, body.folder, body.mode) if body.folder and body.folder.strip() else None
    p = eng.history.create_project(body.name, folder, body.description, body.instructions)
    eng.bus.publish("projects.changed", {})
    return _view(eng, p)


@router.get("/projects/{project_id}")
def get_project(project_id: str, request: Request) -> dict:
    eng = engine(request)
    return _view(eng, _get(eng, project_id))


@router.put("/projects/{project_id}")
def update_project(project_id: str, body: ProjectUpdate, request: Request) -> dict:
    eng = engine(request)
    _get(eng, project_id)
    fields = body.model_dump(exclude_none=True, exclude={"mode"})
    if "memory" in fields:
        fields["memory"] = [m.strip()[:500] for m in fields["memory"] if m.strip()]
    if "folder" in fields:
        fields["folder"] = _connect(eng, fields["folder"], body.mode) if fields["folder"].strip() else None
    p = eng.history.update_project(project_id, **fields)
    eng.bus.publish("projects.changed", {})
    return _view(eng, p or {})


@router.delete("/projects/{project_id}")
def delete_project(project_id: str, request: Request) -> dict:
    """Delete the project. Its conversations stay in History and its folder stays connected."""
    eng = engine(request)
    if not eng.history.delete_project(project_id):
        raise HTTPException(404, "Project not found")
    eng.bus.publish("projects.changed", {})
    return {"deleted": project_id}


def _generated(eng: Engine, project_id: str) -> dict[str, dict[str, Any]]:
    """Files agents created or changed in this project's tasks, newest first, keyed by absolute path."""
    out: dict[str, dict[str, Any]] = {}
    for run in eng.history.project_runs(project_id):
        for step in run.get("steps", []):
            for path in step.get("files_abs") or []:
                key = str(Path(path).resolve())
                if key not in out:
                    out[key] = {"path": key, "run_id": run["id"], "conversation_id": run["conversation_id"],
                                "task": run.get("title") or run.get("prompt", "")[:80], "agent": step.get("agent"),
                                "created_at": step.get("finished_at") or run.get("updated_at")}
    return out


@router.get("/projects/{project_id}/files")
def project_files(project_id: str, request: Request) -> dict:
    """The project folder as a tree (hidden and build folders skipped), with agent-made files marked."""
    eng = engine(request)
    p = _get(eng, project_id)
    folder = p.get("folder")
    if not folder or not Path(folder).is_dir():
        return {"folder": folder, "tree": [], "truncated": False}
    root = Path(folder).resolve()
    generated = set(_generated(eng, project_id))
    count = 0
    truncated = False

    def walk(d: Path, depth: int) -> list[dict[str, Any]]:
        nonlocal count, truncated
        try:
            entries = sorted(os.scandir(d), key=lambda e: (not e.is_dir(follow_symlinks=False), e.name.lower()))
        except OSError:
            return []
        nodes = []
        for e in entries:
            if count >= MAX_TREE_ENTRIES:
                truncated = True
                break
            if e.name.startswith(".") or e.name in SKIP_DIRS or e.is_symlink():
                continue
            count += 1
            if e.is_dir(follow_symlinks=False):
                children = walk(Path(e.path), depth + 1) if depth < MAX_TREE_DEPTH else []
                nodes.append({"name": e.name, "type": "dir", "children": children})
            else:
                try:
                    size = e.stat().st_size
                except OSError:
                    size = None
                nodes.append({"name": e.name, "type": "file", "size": size, "path": e.path,
                              "generated": str(Path(e.path).resolve()) in generated})
        return nodes

    return {"folder": str(root), "tree": walk(root, 1), "truncated": truncated}


@router.get("/projects/{project_id}/artifacts")
def project_artifacts(project_id: str, request: Request) -> dict:
    eng = engine(request)
    _get(eng, project_id)
    items = []
    for path, info in _generated(eng, project_id).items():
        f = Path(path)
        items.append({**info, "name": f.name, "exists": f.is_file(), "size": f.stat().st_size if f.is_file() else None})
    return {"artifacts": items}
