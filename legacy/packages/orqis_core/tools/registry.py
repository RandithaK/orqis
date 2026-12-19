"""Tool registry, permissions, approvals and execution.

Tools are grouped (the rows on the Tools page). Each group has a permission:
- allow: run without asking
- ask:   pause and ask the user (an ``approval.requested`` event; the app replies)
- deny:  refuse; the model is told the tool is unavailable
Deleting files always asks, whatever the setting.
"""

from __future__ import annotations

import asyncio
import contextlib
import json
import logging
import time
import uuid
from collections import deque
from dataclasses import asdict, dataclass, field
from pathlib import Path
from typing import TYPE_CHECKING, Any, Literal

from orqis_core.config import load_yaml
from orqis_core.events import EventBus
from orqis_core.tools import filesystem as fs
from orqis_core.tools.filesystem import Root, ToolError, WorkspaceGuard
from orqis_core.tools.python_executor import PythonSandbox
from orqis_core.tools.shell import run_command
from orqis_core.tools.tables import inspect_table

if TYPE_CHECKING:
    from orqis_core.images.service import ImageService

log = logging.getLogger(__name__)

Permission = Literal["allow", "ask", "deny"]


@dataclass(frozen=True)
class ToolGroup:
    id: str
    name: str
    description: str
    destructive: bool = False
    sandboxed: bool = False
    always_ask: bool = False


GROUPS: list[ToolGroup] = [
    ToolGroup("browser", "Assistant browser", "Control paired Chrome or Edge tabs in Assistant mode."),
    ToolGroup("desktop", "Assistant desktop", "Inspect and control Windows apps in Assistant mode."),
    ToolGroup("fs.read", "Read files", "List, search and read files in connected folders."),
    ToolGroup("fs.write", "Create & edit files", "Create new files and edit existing ones (a snapshot is kept first)."),
    ToolGroup("fs.delete", "Delete files", "Delete files. Always asks first; a snapshot is kept.", destructive=True, always_ask=True),
    ToolGroup("python", "Python", "Run Python in a separate virtual environment for analysis, charts and reports.", sandboxed=True),
    ToolGroup("shell", "Terminal commands", "Run allowlisted commands in a connected folder.", destructive=True),
    ToolGroup("spreadsheet", "Spreadsheets", "Summarise CSV/TSV files: columns, types and statistics."),
    ToolGroup("image", "Generate images", "Create pictures from a text description with a local image model. "
                                          "New files only: an existing file is never replaced."),
]
GROUP_BY_ID = {g.id: g for g in GROUPS}


def _obj(props: dict[str, Any], required: list[str]) -> dict[str, Any]:
    return {"type": "object", "properties": props, "required": required}


_S = {"type": "string"}
_I = {"type": "integer"}
_B = {"type": "boolean"}


@dataclass(frozen=True)
class ToolSpec:
    name: str
    group: str
    description: str
    parameters: dict[str, Any]

    def schema(self) -> dict[str, Any]:
        return {"type": "function", "function": {"name": self.name, "description": self.description, "parameters": self.parameters}}


SPECS: list[ToolSpec] = [
    ToolSpec("list_directory", "fs.read", "List files and folders. Paths are relative to the workspace folder.",
             _obj({"path": {**_S, "description": "Folder, default '.'"}, "recursive": _B}, [])),
    ToolSpec("read_file", "fs.read", "Read a text file (up to 400 lines at a time; use start_line to page).",
             _obj({"path": _S, "start_line": _I, "max_lines": _I}, ["path"])),
    ToolSpec("search_files", "fs.read", "Find files by name pattern (e.g. '*.csv'), optionally containing some text.",
             _obj({"pattern": _S, "path": _S, "contains": _S}, ["pattern"])),
    ToolSpec("write_file", "fs.write", "Create or overwrite a text file with the given content.",
             _obj({"path": _S, "content": _S}, ["path", "content"])),
    ToolSpec("edit_file", "fs.write", "Replace one exact occurrence of old_text with new_text in a file.",
             _obj({"path": _S, "old_text": _S, "new_text": _S}, ["path", "old_text", "new_text"])),
    ToolSpec("delete_file", "fs.delete", "Delete a file (the user is always asked first).", _obj({"path": _S}, ["path"])),
    ToolSpec("run_python", "python",
             "Run a Python script and get stdout/stderr. numpy, pandas, matplotlib and openpyxl are available. "
             "The working directory is the workspace folder; save outputs (e.g. charts as PNG) there with relative paths. "
             "Use print() to see results.",
             _obj({"code": _S}, ["code"])),
    ToolSpec("run_command", "shell", "Run one allowlisted terminal command (no pipes or chaining).",
             _obj({"command": _S}, ["command"])),
    ToolSpec("generate_image", "image",
             "Generate a picture from a text description with the local image model and save it as a PNG. Describe the "
             "subject, style, lighting and composition in English, e.g. 'a red fox logo, flat vector, orange on white'. "
             "If the file name is taken, a free name like banner-2.png is used; the result says which.",
             _obj({"prompt": {**_S, "description": "What the image should show"},
                   "file": {**_S, "description": "PNG path relative to the working folder, e.g. 'images/banner.png'"},
                   "width": {**_I, "description": "Pixels, multiple of 64 (default 512)"},
                   "height": {**_I, "description": "Pixels, multiple of 64 (default 512)"},
                   "steps": {**_I, "description": "1-4, default 1"},
                   "seed": {**_I, "description": "Same seed + prompt gives the same image"},
                   "negative_prompt": _S}, ["prompt"])),
    ToolSpec("inspect_table", "spreadsheet", "Summarise a CSV/TSV file: row count, columns, types, min/max/mean and sample rows.",
             _obj({"path": _S, "sample_rows": _I}, ["path"])),
]
SPEC_BY_NAME = {s.name: s for s in SPECS}


# ---- settings ------------------------------------------------------------------------------
@dataclass
class ToolLimits:
    python_timeout_s: float = 120
    shell_timeout_s: float = 30
    max_output_chars: int = 12000
    max_read_bytes: int = 5_000_000
    max_tool_steps: int = 8
    approval_timeout_s: float = 300


@dataclass
class ToolSettings:
    permissions: dict[str, Permission]
    enabled: dict[str, bool]
    roots: list[dict[str, str]]  # {"path", "mode"}
    snapshot: bool = True
    limits: ToolLimits = field(default_factory=ToolLimits)
    shell_allowlist: list[str] = field(default_factory=list)
    sandbox_packages: list[str] = field(default_factory=list)

    @classmethod
    def load(cls, path: Path) -> ToolSettings:
        cfg = load_yaml("tools.yaml")
        perms = {g.id: "ask" for g in GROUPS} | dict(cfg.get("permissions", {}))
        s = cls(
            permissions=perms,
            enabled={g.id: True for g in GROUPS},
            roots=[],
            limits=ToolLimits(**cfg.get("limits", {})),
            shell_allowlist=list(cfg.get("shell_allowlist", [])),
            sandbox_packages=list(cfg.get("sandbox_packages", [])),
        )
        with contextlib.suppress(OSError, ValueError):
            saved = json.loads(path.read_text(encoding="utf-8"))
            s.permissions.update({k: v for k, v in saved.get("permissions", {}).items() if k in GROUP_BY_ID})
            s.enabled.update({k: bool(v) for k, v in saved.get("enabled", {}).items() if k in GROUP_BY_ID})
            s.roots = [r for r in saved.get("roots", []) if isinstance(r, dict) and r.get("path")]
            s.snapshot = bool(saved.get("snapshot", True))
        return s

    def save(self, path: Path) -> None:
        path.parent.mkdir(parents=True, exist_ok=True)
        path.write_text(json.dumps({"permissions": self.permissions, "enabled": self.enabled, "roots": self.roots,
                                    "snapshot": self.snapshot}, indent=2), encoding="utf-8")


# ---- approvals -------------------------------------------------------------------------------
@dataclass
class ApprovalRequest:
    id: str
    tool: str
    group: str
    title: str
    detail: str
    context: dict[str, Any]
    created_at: float


class ApprovalManager:
    def __init__(self, bus: EventBus | None) -> None:
        self.bus = bus
        self._pending: dict[str, tuple[ApprovalRequest, asyncio.Future[tuple[bool, bool]]]] = {}

    def pending(self) -> list[dict[str, Any]]:
        return [asdict(r) for r, _ in self._pending.values()]

    async def request(self, req: ApprovalRequest, timeout_s: float) -> tuple[bool, bool]:
        """Returns (approved, remember)."""
        fut: asyncio.Future[tuple[bool, bool]] = asyncio.get_running_loop().create_future()
        self._pending[req.id] = (req, fut)
        if self.bus:
            self.bus.publish("approval.requested", asdict(req))
        try:
            return await asyncio.wait_for(fut, timeout=timeout_s)
        except TimeoutError:
            return False, False
        finally:
            self._pending.pop(req.id, None)
            if self.bus:
                self.bus.publish("approval.resolved", {"id": req.id})

    def resolve(self, approval_id: str, approve: bool, remember: bool = False) -> bool:
        entry = self._pending.get(approval_id)
        if not entry or entry[1].done():
            return False
        entry[1].set_result((approve, remember))
        return True


# ---- runner ------------------------------------------------------------------------------------
@dataclass
class ToolResult:
    id: str
    name: str
    group: str
    args: dict[str, Any]
    status: Literal["ok", "error", "denied"]
    output: dict[str, Any] | None
    error: str | None
    duration_ms: int
    snapshot: str | None = None
    files: list[str] = field(default_factory=list)
    files_abs: list[str] = field(default_factory=list)
    approval: str | None = None  # "approved" | "auto" | "user-initiated"
    started_at: float = 0.0

    def for_model(self, max_chars: int) -> str:
        out = {k: v for k, v in (self.output or {}).items() if not k.endswith("_abs") and not k.startswith("_")}
        if self.status != "ok":
            out = {"error": self.error, **out}  # keep stdout/stderr so the model can fix the problem
        text = json.dumps(out, ensure_ascii=False, default=str)
        return text if len(text) <= max_chars else text[:max_chars] + "… [truncated]"


def describe_call(name: str, args: dict[str, Any]) -> tuple[str, str]:
    """Human-readable (title, detail) for approval prompts and activity logs."""
    if name == "desktop_launch":
        return f"Open {args.get('app', 'application')}", "Launches the application without command-line arguments."
    if name.startswith(("desktop_", "browser_")):
        return name.replace("_", " ").capitalize(), json.dumps(args, ensure_ascii=False, indent=2)[:1500]
    path = args.get("path", ".")
    match name:
        case "write_file":
            content = str(args.get("content", ""))
            more = f"\n… ({len(content) - 3000} more characters)" if len(content) > 3000 else ""
            return f"Write {path}", content[:3000] + more
        case "edit_file":
            return f"Edit {path}", f"Replace:\n{str(args.get('old_text', ''))[:1500]}\n\nWith:\n{str(args.get('new_text', ''))[:1500]}"
        case "delete_file":
            return f"Delete {path}", "The file is copied to a snapshot first and can be restored from the Tools page."
        case "run_python":
            return "Run Python code", str(args.get("code", ""))[:2000]
        case "run_command":
            return f"Run: {args.get('command', '')}", "Runs in the workspace folder."
        case "read_file" | "list_directory" | "inspect_table":
            return f"{name.replace('_', ' ').capitalize()}: {path}", ""
        case "generate_image":
            return f"Generate image: {str(args.get('prompt', ''))[:80]}", str(args.get("prompt", ""))[:1000]
        case "search_files":
            return f"Search for {args.get('pattern', '*')}", f"in {path}" + (f" containing '{args['contains']}'" if args.get("contains") else "")
    return name, json.dumps(args)[:500]


class ToolRunner:
    def __init__(self, settings_path: Path, data: Path, bus: EventBus | None) -> None:
        self.settings_path = settings_path
        self.settings = ToolSettings.load(settings_path)
        self.bus = bus
        data = data.resolve()  # subprocesses run in other folders, so every path must be absolute
        self.scratch = data / "scratch"
        self.scratch.mkdir(parents=True, exist_ok=True)
        self.snapshots = data / "snapshots"
        self.sandbox = PythonSandbox(data / "sandbox-venv", data / "runs", data / "cache")
        self.approvals = ApprovalManager(bus)
        self.activity: deque[ToolResult] = deque(maxlen=200)
        # A project's folder, while one of its chats or tasks runs: it becomes the default working folder.
        self.focus: str | None = None
        self.images: ImageService | None = None  # set by the engine; generate_image is offered only when it's ready

    # ---- configuration -------------------------------------------------------------------
    def guard(self) -> WorkspaceGuard:
        roots = [Root(self.scratch.resolve(), "readwrite", "Orqis scratch", builtin=True)]
        for r in self.settings.roots:
            p = Path(r["path"]).resolve()
            roots.append(Root(p, "readwrite" if r.get("mode") == "readwrite" else "read", p.name or str(p)))
        if self.focus:
            want = Path(self.focus).resolve()
            hit = next((r for r in roots[1:] if r.path == want), None)
            if hit is not None:  # default_root is the first connected folder
                roots.remove(hit)
                roots.insert(1, hit)
        return WorkspaceGuard(roots, self.snapshots, self.settings.snapshot)

    def save(self) -> None:
        self.settings.save(self.settings_path)
        if self.bus:
            self.bus.publish("tools.changed", {})

    def effective_permission(self, group: str) -> Permission:
        g = GROUP_BY_ID[group]
        if not self.settings.enabled.get(group, True):
            return "deny"
        perm = self.settings.permissions.get(group, "ask")
        return "ask" if g.always_ask and perm == "allow" else perm

    def schemas(self, groups: set[str] | None = None) -> list[dict[str, Any]]:
        """Tools offered to the model: everything not denied or disabled (optionally only some groups)."""
        return [s.schema() for s in SPECS
                if self.effective_permission(s.group) != "deny" and (groups is None or s.group in groups)
                and (s.group != "image" or (self.images is not None and self.images.ready()))]

    def system_note(self) -> str:
        g = self.guard()
        others = [r for r in g.roots if r is not g.default_root]
        other_text = "; ".join(f"'{r.label}' ({'read & write' if r.mode == 'readwrite' else 'read only'})" for r in others)
        return (
            f"You can use tools to work with files on this computer. Your working folder is '{g.default_root.label}' "
            f"({'read & write' if g.default_root.mode == 'readwrite' else 'read only'}): use paths relative to it, like "
            "'sales.csv' or 'reports/summary.md', and run_python runs inside it, so open files by those same relative paths. "
            + (f"Other folders: {other_text}; reach them with their name as a prefix, like '{others[0].label}/file.txt'. " if others else "")
            + "Use the tools instead of guessing file "
            "contents; use run_python for calculations, data analysis and charts (save charts as PNG files). "
            "If a tool call fails, read the error, fix the cause and call the tool again yourself; never ask the user "
            "to run code for you. After using tools, answer in plain language with the actual results (numbers, "
            "findings) and mention any files you created."
        )

    # ---- execution -------------------------------------------------------------------------
    async def execute(self, name: str, args: dict[str, Any], context: dict[str, Any] | None = None,
                      user_initiated: bool = False) -> ToolResult:
        started = time.time()
        t0 = time.perf_counter()  # reset after an approval so durations measure the work itself
        call_id = uuid.uuid4().hex[:12]
        spec = SPEC_BY_NAME.get(name)
        args = args if isinstance(args, dict) else {}

        def done(status: str, output: dict[str, Any] | None = None, error: str | None = None, approval: str | None = None) -> ToolResult:
            out = output or {}
            files: list[str] = []
            files_abs: list[str] = []
            if status == "ok" and spec and spec.group == "python":
                files, files_abs = list(out.get("files_changed") or []), list(out.get("files_changed_abs") or [])
            elif status == "ok" and spec and spec.group == "image" and out.get("path"):
                files, files_abs = [out["file"]], [out["path"]]
            elif status == "ok" and spec and spec.group == "fs.write" and out.get("file"):
                files = [out["file"]]
                with contextlib.suppress(ToolError):
                    files_abs = [str(self.guard().resolve(str(args.get("path", "")), write=True))]
            r = ToolResult(call_id, name, spec.group if spec else "?", args, status, output, error,  # type: ignore[arg-type]
                           int((time.perf_counter() - t0) * 1000), snapshot=out.get("snapshot"), files=files,
                           files_abs=files_abs, approval=approval, started_at=started)
            self.activity.appendleft(r)
            if self.bus:
                self.bus.publish("tool.activity", self.activity_view(r))
            return r

        if spec is None:
            return done("error", error=f"Unknown tool '{name}'. Available: {', '.join(SPEC_BY_NAME)}")
        perm = self.effective_permission(spec.group)
        if perm == "deny":
            return done("denied", error=f"The user has turned off '{GROUP_BY_ID[spec.group].name}'. Don't try this tool again.")

        approval = "user-initiated" if user_initiated else "auto"
        preapproved = set((context or {}).get("preapproved") or [])
        if perm == "ask" and spec.group in preapproved and not GROUP_BY_ID[spec.group].always_ask:
            perm, approval = "allow", "checkpoint"
        if perm == "ask" and not user_initiated:
            title, detail = describe_call(name, args)
            req = ApprovalRequest(uuid.uuid4().hex[:12], name, spec.group, title, detail, context or {}, time.time())
            approved, remember = await self.approvals.request(req, self.settings.limits.approval_timeout_s)
            if not approved:
                return done("denied", error="The user declined this action. Ask them how to proceed instead of retrying.")
            approval = "approved"
            t0 = time.perf_counter()
            if remember and not GROUP_BY_ID[spec.group].always_ask:
                self.settings.permissions[spec.group] = "allow"
                self.save()

        try:
            output = await self._dispatch(name, args)
            failure = self._failure(name, output)
            if failure:
                return done("error", output, error=failure, approval=approval)
            return done("ok", output, approval=approval)
        except ToolError as e:
            return done("error", error=str(e), approval=approval)
        except TypeError as e:
            return done("error", error=f"Bad arguments for {name}: {e}", approval=approval)
        except OSError as e:
            return done("error", error=f"{type(e).__name__}: {e}", approval=approval)

    @staticmethod
    def _failure(name: str, output: dict[str, Any]) -> str | None:
        if name not in ("run_python", "run_command"):
            return None
        if output.get("timed_out"):
            return "Timed out before finishing"
        code = output.get("exit_code")
        if code in (0, None):
            return None
        err = (output.get("stderr") or output.get("output") or "").strip().splitlines()
        return f"Exited with code {code}" + (f": {err[-1][:300]}" if err else "")

    async def _dispatch(self, name: str, args: dict[str, Any]) -> dict[str, Any]:
        g = self.guard()
        lim = self.settings.limits
        sync = {
            "list_directory": lambda: fs.list_directory(g, **args),
            "read_file": lambda: fs.read_file(g, **args, max_bytes=lim.max_read_bytes),
            "search_files": lambda: fs.search_files(g, **args),
            "write_file": lambda: fs.write_file(g, **args),
            "edit_file": lambda: fs.edit_file(g, **args),
            "delete_file": lambda: fs.delete_file(g, **args),
            "inspect_table": lambda: inspect_table(g, **args),
        }
        if name in sync:
            return await asyncio.to_thread(sync[name])
        if name == "run_python":
            return await self.sandbox.run(g, str(args.get("code", "")), lim.python_timeout_s, lim.max_output_chars)
        if name == "generate_image":
            return await self._generate_image(g, args)
        if name == "run_command":
            return await run_command(g, self.sandbox, str(args.get("command", "")), self.settings.shell_allowlist,
                                     lim.shell_timeout_s, lim.max_output_chars)
        raise ToolError(f"Unknown tool '{name}'")

    async def _generate_image(self, g: WorkspaceGuard, args: dict[str, Any]) -> dict[str, Any]:
        from orqis_core.images.service import ImageError, ImageRequest, slugify, unique_path

        if self.images is None or not self.images.ready():
            raise ToolError("Image generation isn't set up. The user can set it up on the Images page.")
        prompt = str(args.get("prompt") or "").strip()
        if not prompt:
            raise ToolError("prompt is required")
        target = str(args.get("file") or "").strip() or f"images/{slugify(prompt)}.png"
        if not target.lower().endswith(".png"):
            target = target.rsplit(".", 1)[0] + ".png" if "." in Path(target).name else target + ".png"
        wanted = g.resolve(target, write=True)
        path = unique_path(wanted)
        req = ImageRequest(prompt=prompt, negative_prompt=str(args.get("negative_prompt") or ""),
                           width=_int_or_none(args.get("width")), height=_int_or_none(args.get("height")),
                           steps=_int_or_none(args.get("steps")), seed=_int_or_none(args.get("seed")))
        try:
            [img] = await self.images.generate(req, [path], owner="tool", extra={"folder": str(g.default_root.path)})
        except (ImageError, ValueError) as e:
            raise ToolError(str(e)) from e
        note = f" ({g.display(wanted)} already existed, so a new name was used)" if path != wanted else ""
        return {"file": g.display(path), "path": str(path), "width": img["width"], "height": img["height"],
                "seed": img["seed"], "model": img["model_name"], "seconds": img.get("generate_s"),
                "message": f"Saved {g.display(path)}{note}."}

    def activity_view(self, r: ToolResult) -> dict[str, Any]:
        title, _ = describe_call(r.name, r.args)
        preview = ""
        if r.output:
            o = r.output
            # A failed script's stderr explains the failure better than the one-line error.
            preview = (o.get("stdout") or o.get("stderr") or o.get("output") or o.get("content") or "")[-600:] or json.dumps(
                {k: v for k, v in o.items() if not k.endswith("_abs") and not k.startswith("_")}, default=str)[:400]
        if not preview:
            preview = r.error or ""
        return {"id": r.id, "name": r.name, "group": r.group, "title": title, "status": r.status, "error": r.error,
                "preview": preview, "duration_ms": r.duration_ms, "snapshot": r.snapshot, "files": r.files, "files_abs": r.files_abs,
                "approval": r.approval, "started_at": r.started_at}


def _int_or_none(v: Any) -> int | None:
    try:
        return int(v) if v is not None and str(v).strip() != "" else None
    except (TypeError, ValueError):
        return None
