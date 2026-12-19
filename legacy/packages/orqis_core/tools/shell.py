"""Allowlisted terminal commands.

Only a single command whose first word is on the allowlist runs; chaining, piping and
redirection characters are rejected outright so an allowed command can't smuggle in
another one. ``python`` and ``pip`` run the sandbox interpreter, not your system Python.
"""

from __future__ import annotations

import asyncio
import shlex
import subprocess
import sys
import time
from typing import Any

from orqis_core.tools.filesystem import ToolError, WorkspaceGuard
from orqis_core.tools.python_executor import PythonSandbox

_NO_WINDOW = subprocess.CREATE_NO_WINDOW if sys.platform == "win32" else 0
FORBIDDEN = set("&|;<>^`\n\r") | {"$("}
CMD_BUILTINS = {"dir", "type", "echo", "tree"}


def parse(command: str, allowlist: list[str]) -> list[str]:
    if any(ch in command for ch in FORBIDDEN):
        raise ToolError("Command chaining, pipes and redirection aren't allowed; run one command at a time.")
    try:
        argv = shlex.split(command, posix=False)
    except ValueError as e:
        raise ToolError(f"Could not parse the command: {e}") from e
    if not argv:
        raise ToolError("Empty command")
    exe = argv[0].lower().removesuffix(".exe")
    if exe not in {a.lower() for a in allowlist}:
        raise ToolError(f"'{argv[0]}' is not on the allowed command list ({', '.join(allowlist)}).")
    return argv


async def run_command(guard: WorkspaceGuard, sandbox: PythonSandbox, command: str, allowlist: list[str],
                      timeout_s: float, max_output: int, cwd: str | None = None) -> dict[str, Any]:
    argv = parse(command, allowlist)
    exe = argv[0].lower().removesuffix(".exe")
    workdir = guard.resolve(cwd or ".") if cwd else guard.default_root.path
    if exe in ("python", "pip"):
        if not sandbox.ready():
            raise ToolError("The Python sandbox isn't set up yet")
        argv = [str(sandbox.python), *(["-m", "pip"] if exe == "pip" else []), *argv[1:]]
        env = sandbox.env()
    else:
        env = None
        if exe in CMD_BUILTINS and sys.platform == "win32":
            argv = ["cmd", "/d", "/c", *argv]
    started = time.perf_counter()
    try:
        proc = await asyncio.to_thread(subprocess.run, argv, cwd=workdir, env=env, capture_output=True,
                                       timeout=timeout_s, creationflags=_NO_WINDOW, stdin=subprocess.DEVNULL)
    except FileNotFoundError as e:
        raise ToolError(f"'{argv[0]}' is not installed or not on PATH") from e
    except subprocess.TimeoutExpired as e:
        raise ToolError(f"Command timed out after {timeout_s:.0f}s") from e
    text = (proc.stdout + proc.stderr).decode("utf-8", errors="replace")
    if len(text) > max_output:
        text = text[: max_output // 2] + "\n… [output truncated] …\n" + text[-max_output // 2 :]
    return {"command": command, "exit_code": proc.returncode, "output": text, "cwd": guard.display(workdir),
            "duration_s": round(time.perf_counter() - started, 2)}
