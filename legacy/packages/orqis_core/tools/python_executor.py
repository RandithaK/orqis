"""Run Python in a dedicated virtual environment (``.orqis/sandbox-venv``).

Isolation is at the process level: a separate interpreter in isolated mode (``-I``), a
minimal environment, a working directory inside a connected folder, a time limit and an
output cap. It is NOT a security sandbox: the code can still reach the network and any
file your Windows account can. That's why the Python tool can be set to "Ask" or "Deny".
"""

from __future__ import annotations

import asyncio
import contextlib
import os
import re
import subprocess
import sys
import time
import uuid
from collections.abc import Callable
from pathlib import Path
from typing import Any

from orqis_core.inference.winjob import KillOnCloseJob
from orqis_core.tools.filesystem import SKIP_DIRS, ToolError, WorkspaceGuard

_NO_WINDOW = subprocess.CREATE_NO_WINDOW if sys.platform == "win32" else 0

IMPORT_NAMES = {"pillow": "PIL", "scikit-learn": "sklearn", "matplotlib": "matplotlib.pyplot", "pyyaml": "yaml",
                "onnxruntime-directml": "onnxruntime", "huggingface-hub": "huggingface_hub"}
BLOCKED_MARKER = "Application Control policy has blocked"
BLOCKED_HINT = ("Windows Smart App Control blocked one of this package's compiled modules. Try an older, more widely "
                "used version of the package, or turn Smart App Control off.")


def import_name(requirement: str) -> str:
    """Module to test-import for a pip requirement: 'numpy==2.5.5' -> numpy, 'pillow' -> PIL."""
    name = re.split(r"[\s<>=!~;\[]", requirement.strip(), maxsplit=1)[0]
    return IMPORT_NAMES.get(name.lower(), name.replace("-", "_"))


def _scan(base: Path, limit: int = 5000) -> dict[str, float]:
    """mtime of files under base (bounded), to report what a run created or changed."""
    seen: dict[str, float] = {}
    for dirpath, dirnames, filenames in os.walk(base):
        dirnames[:] = [d for d in dirnames if d not in SKIP_DIRS]
        for f in filenames:
            p = os.path.join(dirpath, f)
            with contextlib.suppress(OSError):
                seen[p] = os.stat(p).st_mtime
            if len(seen) >= limit:
                return seen
    return seen


class PythonSandbox:
    def __init__(self, venv: Path, runs_dir: Path, cache_dir: Path) -> None:
        self.venv = venv
        self.runs_dir = runs_dir
        self.cache_dir = cache_dir
        self._job = KillOnCloseJob()

    @property
    def python(self) -> Path:
        return self.venv / ("Scripts/python.exe" if sys.platform == "win32" else "bin/python")

    def ready(self) -> bool:
        return self.python.is_file()

    def env(self) -> dict[str, str]:
        keep = ("SYSTEMROOT", "SYSTEMDRIVE", "WINDIR", "TEMP", "TMP", "USERPROFILE", "HOMEDRIVE", "HOMEPATH", "LOCALAPPDATA",
                "APPDATA", "NUMBER_OF_PROCESSORS", "PROCESSOR_ARCHITECTURE", "COMSPEC", "PATHEXT", "LANG")
        env = {k: v for k, v in os.environ.items() if k in keep}
        scripts = self.python.parent
        system = Path(os.environ.get("SYSTEMROOT", r"C:\Windows")) / "System32"
        env.update(PATH=os.pathsep.join([str(scripts), str(system)]), PYTHONIOENCODING="utf-8", PYTHONUTF8="1",
                   MPLBACKEND="Agg", MPLCONFIGDIR=str(self.cache_dir / "matplotlib"), PYTHONDONTWRITEBYTECODE="1")
        return env

    def packages(self) -> list[str]:
        if not self.ready():
            return []
        out = subprocess.run([str(self.python), "-m", "pip", "list", "--format=freeze", "--disable-pip-version-check"], check=False,
                             capture_output=True, text=True, timeout=60, creationflags=_NO_WINDOW)
        return [line.split("==")[0] for line in out.stdout.splitlines() if "==" in line]

    def setup(self, packages: list[str], log: Callable[[str], None]) -> None:
        """Create the venv and install packages (blocking; run it in a thread)."""
        if not self.ready():
            log(f"Creating {self.venv} …")
            base = getattr(sys, "_base_executable", sys.executable)
            subprocess.run([base, "-m", "venv", str(self.venv)], check=True, capture_output=True, creationflags=_NO_WINDOW)
        log(f"Installing {', '.join(packages)} …")
        proc = subprocess.Popen([str(self.python), "-m", "pip", "install", "--disable-pip-version-check", "--progress-bar", "off", *packages],
                                stdout=subprocess.PIPE, stderr=subprocess.STDOUT, text=True, creationflags=_NO_WINDOW)
        assert proc.stdout is not None
        for line in proc.stdout:
            if line.strip():
                log(line.rstrip()[:200])
        if proc.wait() != 0:
            raise ToolError("pip install failed; see the setup log")
        # Installing isn't enough on Windows: Smart App Control may refuse to load compiled modules.
        failed = []
        for pkg in packages:
            module = import_name(pkg)
            check = subprocess.run([str(self.python), "-I", "-c", f"import {module}"], capture_output=True, text=True,
                                   env=self.env(), timeout=120, check=False, creationflags=_NO_WINDOW)
            if check.returncode != 0:
                reason = BLOCKED_HINT if BLOCKED_MARKER in check.stderr else check.stderr.strip().splitlines()[-1][:200]
                failed.append(f"{module}: {reason}")
                log(f"✗ {module} doesn't import: {reason}")
            else:
                log(f"✓ {module}")
        if failed:
            raise ToolError("Some packages don't load: " + "; ".join(failed))
        log("Python sandbox ready")

    async def run(self, guard: WorkspaceGuard, code: str, timeout_s: float, max_output: int, cwd: str | None = None) -> dict[str, Any]:
        if not self.ready():
            raise ToolError("The Python sandbox isn't set up yet. Open Tools and click 'Set up Python sandbox'.")
        workdir = guard.resolve(cwd or ".", write=True) if cwd else guard.default_root.path
        if not workdir.is_dir():
            raise ToolError(f"'{cwd}' is not a folder")
        run_id = uuid.uuid4().hex[:10]
        script = self.runs_dir / run_id / "script.py"
        script.parent.mkdir(parents=True, exist_ok=True)
        script.write_text(code, encoding="utf-8")
        before = await asyncio.to_thread(_scan, workdir)
        started = time.perf_counter()
        proc = subprocess.Popen([str(self.python), "-I", str(script)], cwd=workdir, env=self.env(), stdout=subprocess.PIPE,  # noqa: ASYNC220
                                stderr=subprocess.PIPE, stdin=subprocess.DEVNULL, creationflags=_NO_WINDOW)
        self._job.assign(proc.pid)

        def wait() -> tuple[bytes, bytes, bool]:
            # One communicate() call owns the pipes; on timeout kill and drain what was printed.
            try:
                o, e = proc.communicate(timeout=timeout_s)
                return o, e, False
            except subprocess.TimeoutExpired:
                proc.kill()
                o, e = proc.communicate()
                return o, e, True

        try:
            out, err, timed_out = await asyncio.to_thread(wait)
        except asyncio.CancelledError:
            proc.kill()  # the waiting thread returns once the process is gone
            raise
        after = await asyncio.to_thread(_scan, workdir)
        changed = [p for p, m in after.items() if before.get(p) != m]

        def cap(b: bytes) -> str:
            s = b.decode("utf-8", errors="replace")
            return s if len(s) <= max_output else s[: max_output // 2] + "\n… [output truncated] …\n" + s[-max_output // 2 :]

        result: dict[str, Any] = {}
        if BLOCKED_MARKER.encode() in err:
            result["note"] = BLOCKED_HINT
        return {
            **result,
            "exit_code": proc.returncode,
            "timed_out": timed_out,
            "duration_s": round(time.perf_counter() - started, 2),
            "stdout": cap(out),
            "stderr": cap(err),
            "cwd": guard.display(workdir),
            "files_changed": [guard.display(Path(p)) for p in sorted(changed)[:50]],
            "files_changed_abs": sorted(changed)[:50],
        }
