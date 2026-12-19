"""The shared desktop controller: one owner at a time, actions only on that owner's latest observation."""

from __future__ import annotations

import pytest
from orqis_core.computer.controller import ComputerController, DesktopBusy
from orqis_core.computer.policy import needs_approval, normalize_keys


class FakeWorker:
    def __init__(self) -> None:
        self.calls: list[tuple[str, dict]] = []
        self.stopped = False

    async def call(self, op, args=None, timeout=30):
        self.calls.append((op, args or {}))
        if op == "inspect":
            return {"snapshot_id": "snap", "controls": [{"element_id": "1", "name": "OK", "role": "Button"}]}
        if op == "validate":
            return {"name": "OK", "role": "Button", "password": False}
        return {"message": "done"}

    async def stop(self):
        self.stopped = True


def controller():
    return ComputerController(FakeWorker(), protected=lambda: [1])


ACTION = {"window_id": "7", "snapshot_id": "snap", "action": "click", "element_id": "1"}


async def test_actions_need_the_owners_latest_observation_of_that_window():
    c = controller()
    with pytest.raises(ValueError, match="Inspect"):
        await c.check("desktop_action", ACTION, "a")
    await c.run("desktop_inspect", {"window_id": "7"}, "a")
    assert await c.check("desktop_action", ACTION, "a") == {"name": "OK", "role": "Button", "password": False}
    with pytest.raises(ValueError, match="Inspect"):
        await c.check("desktop_action", {**ACTION, "window_id": "8"}, "a")
    c.release("a")
    # Another task cannot act on what this one observed.
    with pytest.raises(ValueError, match="Inspect"):
        await c.check("desktop_action", ACTION, "b")
    await c.run("desktop_action", ACTION, "a")
    with pytest.raises(ValueError, match="Inspect"):
        await c.check("desktop_action", ACTION, "a")


async def test_one_owner_drives_the_desktop_at_a_time():
    c = controller()
    await c.run("desktop_windows", {}, "a")
    assert ("list", {}) in c.worker.calls
    assert ("configure", {"protected_pids": [1]}) in c.worker.calls
    with pytest.raises(DesktopBusy):
        await c.run("desktop_windows", {}, "b")
    c.release("b")  # a stranger cannot end the claim
    assert c.owner == "a"
    c.release("a")
    await c.run("desktop_windows", {}, "b")
    assert c.owner == "b"


async def test_clearing_for_one_owner_keeps_another_owners_observation():
    c = controller()
    await c.run("desktop_inspect", {"window_id": "7"}, "a")
    c.clear("b")
    assert c.snapshots
    c.clear("a")
    assert not c.snapshots


async def test_stop_kills_the_worker_and_forgets_everything():
    c = controller()
    await c.run("desktop_inspect", {"window_id": "7"}, "a")
    await c.stop()
    assert c.worker.stopped and not c.snapshots and c.owner is None



async def test_read_only_actions_keep_the_observation_and_keys_are_sent_canonical():
    c = controller()
    await c.run("desktop_inspect", {"window_id": "7"}, "a")
    await c.run("desktop_action", {**ACTION, "action": "read_text"}, "a")
    await c.run("desktop_wait", {"window_id": "7", "text": "Save as"}, "a")
    assert await c.check("desktop_action", ACTION, "a")
    await c.run("desktop_action", {"window_id": "7", "snapshot_id": "snap", "action": "hotkey", "keys": "ctrl + s"}, "a")
    assert ("hotkey", {"window_id": "7", "snapshot_id": "snap", "keys": "CTRL+S"}) in c.worker.calls
    assert not c.snapshots


@pytest.mark.parametrize(
    "args,error",
    [
        ({"action": "click"}, "element_id"),
        ({"action": "type", "element_id": "1"}, "text"),
        ({"action": "double_click"}, "element_id or x\\+y"),
        ({"action": "drag", "element_id": "1"}, "to_element_id"),
        ({"action": "hotkey", "keys": "WIN+R"}, "Modifiers"),
        ({"action": "hotkey", "keys": "ALT+TAB"}, "outside the target window"),
    ],
)
async def test_incomplete_or_refused_actions_fail_before_approval(args, error):
    c = controller()
    await c.run("desktop_inspect", {"window_id": "7"}, "a")
    calls = len(c.worker.calls)
    with pytest.raises(ValueError, match=error):
        await c.check("desktop_action", {"window_id": "7", "snapshot_id": "snap", **args}, "a")
    assert len(c.worker.calls) == calls  # nothing reached the worker


@pytest.mark.parametrize("file", ["notes.txt", "C:\\tools\\setup.exe", "C:\\x\\run.bat", "C:\\x\\link.lnk", "-c"])
async def test_launch_opens_only_documents_by_full_path(file):
    with pytest.raises(ValueError):
        await controller().check("desktop_launch", {"app": "notepad", "file": file}, "a")


@pytest.mark.parametrize(
    "args",
    [
        {"app": "notepad", "url": "https://example.com"},  # only browsers open addresses
        {"app": "chrome", "url": "file:///C:/secret.txt"},
        {"app": "chrome", "url": "javascript:alert(1)"},
        {"app": "chrome", "url": "--remote-debugging-port=9222"},
        {"app": "chrome", "url": "https://a.com --incognito"},
        {"app": "chrome", "url": "https://a.com", "file": "C:\\notes.txt"},
    ],
)
async def test_launch_url_is_a_plain_web_address_for_a_browser(args):
    with pytest.raises(ValueError):
        await controller().check("desktop_launch", args, "a")


async def test_launch_url_opens_in_a_browser():
    assert await controller().check("desktop_launch", {"app": "edge", "url": "https://www.facebook.com/"}, "a") is None


@pytest.mark.parametrize(
    "keys,canonical",
    [("ctrl+s", "CTRL+S"), ("shift + ctrl + tab", "CTRL+SHIFT+TAB"), ("Escape", "ESC"), ("alt+f4", "ALT+F4"),
     ("F5", "F5"), ("ctrl+pagedown", "CTRL+PGDN")],
)
def test_key_combinations_are_normalized(keys, canonical):
    assert normalize_keys(keys) == canonical


@pytest.mark.parametrize(
    "args,element,expected",
    [
        ({"action": "hotkey", "keys": "ctrl+a"}, None, False),
        ({"action": "hotkey", "keys": "ctrl+s"}, None, True),
        ({"action": "hotkey", "keys": "alt+f4"}, None, True),
        ({"action": "read_text"}, {"name": "Result", "role": "Text"}, False),
        ({"action": "right_click"}, None, False),
        ({"action": "double_click"}, None, True),
        ({"action": "double_click"}, {"name": "report.txt", "role": "ListItem"}, True),
        ({"action": "invoke"}, {"name": "Open", "role": "Button"}, False),
        ({"action": "invoke"}, {"name": "Send", "role": "Button"}, True),
        ({"action": "select"}, {"name": "Font size", "role": "ComboBox"}, True),
        ({"action": "select", "text": "Delete all"}, {"name": "Action", "role": "ComboBox"}, True),
        ({"action": "select"}, {"name": "Edit", "role": "MenuItem"}, False),
        ({"action": "drag"}, {"name": "file.txt", "role": "ListItem"}, True),
        ({"action": "type_text", "text": "hello"}, {"name": "Text editor", "role": "Document"}, False),
        ({"action": "type_text", "text": "hello\n"}, {"name": "Message", "role": "Edit"}, True),
        ({"action": "type_text", "text": "hello"}, None, True),
        ({"action": "type_text", "text": "hello"}, {"name": "OK", "role": "Button"}, True),
    ],
)
def test_desktop_action_policy(args, element, expected):
    assert needs_approval("desktop_action", args, element) is expected


def test_password_fields_are_never_typed_or_launched_with_files():
    with pytest.raises(ValueError, match="passwords"):
        needs_approval("desktop_action", {"action": "type_text", "text": "x"}, {"role": "Edit", "password": True})
    assert needs_approval("desktop_launch", {"app": "notepad", "file": "C:\\notes.txt"})


def test_browser_launch_uses_the_last_used_profile(tmp_path):
    pytest.importorskip("winreg")
    from orqis_core.assistant.desktop_worker import browser_profile

    state = tmp_path / "Google" / "Chrome" / "User Data" / "Local State"
    state.parent.mkdir(parents=True)
    state.write_text('{"profile": {"last_used": "Profile 3", "info_cache": {"Default": {}, "Profile 3": {}}}}')
    assert browser_profile("chrome.exe", str(tmp_path)) == "Profile 3"
    assert browser_profile("msedge.exe", str(tmp_path)) is None  # no Edge data
    assert browser_profile("notepad.exe", str(tmp_path)) is None
    state.write_text('{"profile": {"last_used": "--headless", "info_cache": {"--headless": {}}}}')
    assert browser_profile("chrome.exe", str(tmp_path)) is None  # never passes a flag through
    state.write_text("not json")
    assert browser_profile("chrome.exe", str(tmp_path)) is None
