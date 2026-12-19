"""File tools, confined to the workspace folders the user connected.

Every path is resolved (``..`` and symlinks included) before use and must fall inside a
connected folder; writes additionally need that folder to be connected read & write.
Before a file is changed or deleted, a copy goes to ``.orqis/snapshots`` so it can be
restored from the Tools page.
"""

from __future__ import annotations

import fnmatch
import os
import shutil
import time
import uuid
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Literal

Mode = Literal["read", "readwrite"]

SKIP_DIRS = {".git", "node_modules", "__pycache__", ".venv", "venv", ".orqis", ".mypy_cache", ".pytest_cache"}


class ToolError(Exception):
    """An expected failure that is reported back to the model as the tool result."""


@dataclass
class Root:
    path: Path
    mode: Mode
    label: str
    builtin: bool = False


class WorkspaceGuard:
    def __init__(self, roots: list[Root], snapshots_dir: Path, snapshot: bool = True) -> None:
        self.roots = roots
        self.snapshots_dir = snapshots_dir
        self.snapshot_enabled = snapshot

    @property
    def default_root(self) -> Root:
        """Where relative paths point: the first folder the user connected, else the scratch folder."""
        user = [r for r in self.roots if not r.builtin]
        return user[0] if user else self.roots[0]

    def root_of(self, p: Path) -> Root | None:
        for r in sorted(self.roots, key=lambda r: len(str(r.path)), reverse=True):
            if p == r.path or r.path in p.parents:
                return r
        return None

    def _by_label(self, raw: str) -> Path | None:
        """'Orqis scratch/notes.txt' or 'Sales/data.csv': a path that starts with a connected folder's name."""
        head, _, rest = raw.replace("\\", "/").partition("/")
        for r in self.roots:
            if head.strip().lower() == r.label.lower():
                return (r.path / (rest or ".")).resolve(strict=False)
        return None

    def resolve(self, path: str, write: bool = False) -> Path:
        text = (path or ".").strip().strip('"') or "."
        raw = Path(text)
        if raw.is_absolute():
            p = raw.resolve(strict=False)
        else:
            p = (self.default_root.path / raw).resolve(strict=False)
            if not p.exists():
                p = self._by_label(text) or p
        root = self.root_of(p)
        if root is None:
            names = ", ".join(r.label for r in self.roots)
            raise ToolError(f"'{path}' is outside the folders Orqis may use ({names}).")
        if write and root.mode != "readwrite":
            raise ToolError(f"'{root.label}' is connected read-only, so '{path}' can't be changed.")
        return p

    def display(self, p: Path) -> str:
        root = self.root_of(p)
        if root is None:
            return str(p)
        rel = p.relative_to(root.path).as_posix()
        if root is self.default_root:
            return rel  # relative to the default folder, so it can be passed straight back to a tool
        return root.label if rel == "." else f"{root.label}/{rel}"

    def take_snapshot(self, p: Path) -> str | None:
        if not self.snapshot_enabled or not p.is_file():
            return None
        snap_id = f"{time.strftime('%Y%m%d-%H%M%S')}-{uuid.uuid4().hex[:6]}"
        dest = self.snapshots_dir / snap_id / p.name
        dest.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(p, dest)
        (dest.parent / "ORIGINAL_PATH.txt").write_text(str(p), encoding="utf-8")
        return snap_id

    def restore_snapshot(self, snap_id: str) -> Path:
        folder = (self.snapshots_dir / snap_id).resolve()
        if self.snapshots_dir.resolve() not in folder.parents:
            raise ToolError("Invalid snapshot id")
        original = Path((folder / "ORIGINAL_PATH.txt").read_text(encoding="utf-8"))
        target = self.resolve(str(original), write=True)  # still has to be inside a writable folder
        copy = next(f for f in folder.iterdir() if f.name != "ORIGINAL_PATH.txt")
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(copy, target)
        return target


# ---- tool implementations ------------------------------------------------------------------
def _is_binary(sample: bytes) -> bool:
    return b"\0" in sample


def list_directory(guard: WorkspaceGuard, path: str = ".", recursive: bool = False, max_entries: int = 200) -> dict[str, Any]:
    base = guard.resolve(path)
    if not base.is_dir():
        raise ToolError(f"'{path}' is not a folder")
    entries: list[dict[str, Any]] = []
    walker = os.walk(base) if recursive else [(str(base), [d.name for d in base.iterdir() if d.is_dir()],
                                                [f.name for f in base.iterdir() if f.is_file()])]
    truncated = False
    for dirpath, dirnames, filenames in walker:
        dirnames[:] = sorted(d for d in dirnames if d not in SKIP_DIRS)
        here = Path(dirpath)
        for d in dirnames:
            entries.append({"path": (here / d).relative_to(base).as_posix() + "/", "type": "dir"})
        for f in sorted(filenames):
            fp = here / f
            try:
                size = fp.stat().st_size
            except OSError:
                continue
            entries.append({"path": fp.relative_to(base).as_posix(), "type": "file", "size": size})
        if len(entries) >= max_entries:
            truncated = True
            break
    return {"folder": guard.display(base), "entries": entries[:max_entries], "truncated": truncated}


def read_file(guard: WorkspaceGuard, path: str, start_line: int = 1, max_lines: int = 400, max_bytes: int = 5_000_000) -> dict[str, Any]:
    p = guard.resolve(path)
    if not p.is_file():
        raise ToolError(f"'{path}' does not exist or is not a file")
    if p.stat().st_size > max_bytes:
        raise ToolError(f"'{path}' is {p.stat().st_size // 1_000_000} MB; use run_python to process large files")
    data = p.read_bytes()
    if _is_binary(data[:4096]):
        raise ToolError(f"'{path}' is a binary file; use inspect_table or run_python instead")
    lines = data.decode("utf-8", errors="replace").splitlines()
    start = max(1, int(start_line))
    chunk = lines[start - 1 : start - 1 + int(max_lines)]
    return {
        "file": guard.display(p),
        "start_line": start,
        "end_line": start + len(chunk) - 1,
        "total_lines": len(lines),
        "content": "\n".join(chunk),
        "truncated": start - 1 + len(chunk) < len(lines),
    }


def search_files(guard: WorkspaceGuard, pattern: str = "*", path: str = ".", contains: str | None = None, max_results: int = 100) -> dict[str, Any]:
    base = guard.resolve(path)
    if not base.is_dir():
        raise ToolError(f"'{path}' is not a folder")
    matches: list[dict[str, Any]] = []
    needle = contains.lower() if contains else None
    for dirpath, dirnames, filenames in os.walk(base):
        dirnames[:] = [d for d in dirnames if d not in SKIP_DIRS]
        for f in filenames:
            if not fnmatch.fnmatch(f.lower(), pattern.lower()):
                continue
            fp = Path(dirpath) / f
            hit: dict[str, Any] = {"path": fp.relative_to(base).as_posix()}
            if needle:
                try:
                    if fp.stat().st_size > 2_000_000:
                        continue
                    text = fp.read_text(encoding="utf-8", errors="ignore")
                except OSError:
                    continue
                idx = text.lower().find(needle)
                if idx < 0:
                    continue
                line_no = text.count("\n", 0, idx) + 1
                hit.update(line=line_no, snippet=text.splitlines()[line_no - 1].strip()[:200])
            matches.append(hit)
            if len(matches) >= max_results:
                return {"folder": guard.display(base), "matches": matches, "truncated": True}
    return {"folder": guard.display(base), "matches": matches, "truncated": False}


def write_file(guard: WorkspaceGuard, path: str, content: str) -> dict[str, Any]:
    p = guard.resolve(path, write=True)
    if p.is_dir():
        raise ToolError(f"'{path}' is a folder")
    existed = p.exists()
    snap = guard.take_snapshot(p) if existed else None
    p.parent.mkdir(parents=True, exist_ok=True)
    p.write_text(content, encoding="utf-8", newline="")
    return {"file": guard.display(p), "created": not existed, "bytes": len(content.encode()), "snapshot": snap}


def edit_file(guard: WorkspaceGuard, path: str, old_text: str, new_text: str) -> dict[str, Any]:
    p = guard.resolve(path, write=True)
    if not p.is_file():
        raise ToolError(f"'{path}' does not exist")
    text = p.read_text(encoding="utf-8")
    count = text.count(old_text) if old_text else 0
    if count == 0:
        raise ToolError("old_text was not found in the file; read the file first and copy the text exactly")
    if count > 1:
        raise ToolError(f"old_text appears {count} times; include more surrounding text so it is unique")
    snap = guard.take_snapshot(p)
    p.write_text(text.replace(old_text, new_text, 1), encoding="utf-8", newline="")
    return {"file": guard.display(p), "replaced": 1, "snapshot": snap}


def delete_file(guard: WorkspaceGuard, path: str) -> dict[str, Any]:
    p = guard.resolve(path, write=True)
    if p.is_dir():
        raise ToolError("Deleting folders isn't supported; delete files one at a time")
    if not p.is_file():
        raise ToolError(f"'{path}' does not exist")
    snap = guard.take_snapshot(p)
    p.unlink()
    return {"file": guard.display(p), "deleted": True, "snapshot": snap}
