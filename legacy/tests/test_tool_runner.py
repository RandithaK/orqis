import asyncio
import json

import pytest
from orqis_core.events import EventBus
from orqis_core.tools.registry import ToolRunner


@pytest.fixture
def runner(tmp_path):
    work = tmp_path / "work"
    work.mkdir()
    (work / "a.txt").write_text("hello", encoding="utf-8")
    bus = EventBus()
    r = ToolRunner(tmp_path / "data" / "tools.json", tmp_path / "data", bus)
    r.settings.roots = [{"path": str(work), "mode": "readwrite"}]
    r.settings.permissions.update({"fs.read": "allow", "fs.write": "ask", "fs.delete": "allow", "shell": "deny"})
    return r, bus, work


async def test_allowed_tool_runs_and_is_logged(runner) -> None:
    r, _, _ = runner
    res = await r.execute("read_file", {"path": "a.txt"})
    assert res.status == "ok" and res.output["content"] == "hello" and res.approval == "auto"
    assert r.activity[0].id == res.id
    assert json.loads(res.for_model(1000))["content"] == "hello"


async def test_denied_group_is_hidden_and_refused(runner) -> None:
    r, _, _ = runner
    assert "run_command" not in {s["function"]["name"] for s in r.schemas()}
    res = await r.execute("run_command", {"command": "dir"})
    assert res.status == "denied"


async def test_ask_waits_for_approval(runner) -> None:
    r, bus, work = runner
    q = bus.subscribe()
    task = asyncio.create_task(r.execute("write_file", {"path": "b.txt", "content": "x"}, context={"message_id": "m1"}))
    req = None
    while req is None:
        e = await asyncio.wait_for(q.get(), timeout=2)
        if e.type == "approval.requested":
            req = e.data
    assert req["title"] == "Write b.txt" and req["context"] == {"message_id": "m1"}
    assert not (work / "b.txt").exists()
    assert r.approvals.resolve(req["id"], approve=True, remember=True)
    res = await task
    assert res.status == "ok" and res.approval == "approved" and (work / "b.txt").read_text() == "x"
    assert r.settings.permissions["fs.write"] == "allow"  # "always allow" was remembered


async def test_declined_approval(runner) -> None:
    r, bus, work = runner
    q = bus.subscribe()
    task = asyncio.create_task(r.execute("write_file", {"path": "c.txt", "content": "x"}))
    while True:
        e = await asyncio.wait_for(q.get(), timeout=2)
        if e.type == "approval.requested":
            break
    r.approvals.resolve(e.data["id"], approve=False)
    res = await task
    assert res.status == "denied" and not (work / "c.txt").exists()


async def test_delete_always_asks_even_when_allowed(runner) -> None:
    r, bus, _ = runner
    assert r.effective_permission("fs.delete") == "ask"
    q = bus.subscribe()
    task = asyncio.create_task(r.execute("delete_file", {"path": "a.txt"}))
    while True:
        e = await asyncio.wait_for(q.get(), timeout=2)
        if e.type == "approval.requested":
            break
    r.approvals.resolve(e.data["id"], approve=True, remember=True)
    assert (await task).status == "ok"
    assert r.effective_permission("fs.delete") == "ask"  # remembering never makes deletes silent


async def test_disabled_group(runner) -> None:
    r, _, _ = runner
    r.settings.enabled["fs.read"] = False
    assert (await r.execute("read_file", {"path": "a.txt"})).status == "denied"


async def test_bad_arguments_and_unknown_tool(runner) -> None:
    r, _, _ = runner
    assert "Bad arguments" in (await r.execute("read_file", {"nope": 1})).error
    assert (await r.execute("format_disk", {})).status == "error"


async def test_approval_timeout_denies(runner) -> None:
    r, _, _ = runner
    r.settings.limits.approval_timeout_s = 0.05
    assert (await r.execute("write_file", {"path": "d.txt", "content": "x"})).status == "denied"


async def test_settings_persist(runner, tmp_path) -> None:
    r, _, work = runner
    r.save()
    again = ToolRunner(tmp_path / "data" / "tools.json", tmp_path / "data", None)
    assert again.settings.roots[0]["path"] == str(work) and again.settings.permissions["shell"] == "deny"


async def test_python_requires_sandbox(runner) -> None:
    r, _, _ = runner
    res = await r.execute("run_python", {"code": "print(1)"})
    assert res.status == "error" and "isn't set up" in res.error


def test_nonzero_exit_is_a_failure_that_keeps_output() -> None:
    from orqis_core.tools.registry import ToolResult, ToolRunner

    out = {"exit_code": 1, "timed_out": False, "stdout": "partial", "stderr": "Traceback...\nKeyError: 'revenue'"}
    assert ToolRunner._failure("run_python", out) == "Exited with code 1: KeyError: 'revenue'"
    assert ToolRunner._failure("run_python", {**out, "exit_code": 0}) is None
    assert ToolRunner._failure("run_python", {**out, "timed_out": True}) == "Timed out before finishing"
    assert ToolRunner._failure("read_file", out) is None
    res = ToolResult("1", "run_python", "python", {}, "error", out, "Exited with code 1", 5)
    sent = json.loads(res.for_model(10_000))
    assert sent["error"] == "Exited with code 1" and "KeyError" in sent["stderr"]


async def test_checkpoint_preapproves_writes_but_not_deletes(runner) -> None:
    r, _, work = runner
    res = await r.execute("write_file", {"path": "pre.txt", "content": "x"}, context={"preapproved": ["fs.write", "fs.delete"]})
    assert res.status == "ok" and res.approval == "checkpoint" and (work / "pre.txt").exists()
    r.settings.limits.approval_timeout_s = 0.05
    res = await r.execute("delete_file", {"path": "pre.txt"}, context={"preapproved": ["fs.delete"]})
    assert res.status == "denied"  # deletes always ask, even inside an approved step
