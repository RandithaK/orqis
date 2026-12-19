import subprocess
import sys

from apps.api.lifecycle import parent_pid_from_env, watch_parent


def test_parent_pid_from_env(monkeypatch) -> None:
    monkeypatch.setenv("ORQIS_PARENT_PID", "4321")
    assert parent_pid_from_env() == 4321
    monkeypatch.setenv("ORQIS_PARENT_PID", "nope")
    assert parent_pid_from_env() is None
    monkeypatch.delenv("ORQIS_PARENT_PID")
    assert parent_pid_from_env() is None


async def test_watch_parent_fires_when_parent_exits() -> None:
    proc = subprocess.Popen([sys.executable, "-c", "pass"])  # noqa: ASYNC220 - test setup
    proc.wait()
    fired: list[bool] = []
    await watch_parent(proc.pid, lambda: fired.append(True), interval_s=0.01)
    assert fired == [True]
