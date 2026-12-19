"""One shared controller for the Windows desktop.

Assistant, Chat and workflow agents all act on the desktop through this object, so there is one worker
process, one current observation and one owner at a time. Callers decide approval with
``policy.needs_approval``; the controller enforces the rules that make an approved action safe to send:
the action must target the latest observation, made by the same owner, of the same window.
"""

from __future__ import annotations

import os

from orqis_core.computer.policy import (
    ELEMENT_ACTIONS,
    READ_ONLY_ACTIONS,
    check_launch_file,
    check_launch_url,
    normalize_keys,
)

# What each action needs besides window_id/snapshot_id. A tuple of alternatives means "one of these sets".
_TARGET = (("element_id",), ("x", "y"))
REQUIRED = {
    **{a: (("element_id",),) for a in ELEMENT_ACTIONS},
    "type": (("element_id", "text"),),
    "type_text": (("text",),),
    "hotkey": (("keys",),),
    "scroll": (("amount",),),
    "click_coordinate": (("x", "y"),),
    "double_click": _TARGET,
    "right_click": _TARGET,
}
# Element actions validate their control before approval (and again after it, to detect a change).
VALIDATED = ELEMENT_ACTIONS | {"double_click", "right_click", "type_text", "drag"}


def check_args(action: str, args: dict) -> None:
    """Reject an action whose target or input is missing, before anyone is asked to approve it."""
    if action == "drag":
        ok = any(all(k in args for k in keys) for keys in _TARGET) and (
            "to_element_id" in args or ("to_x" in args and "to_y" in args)
        )
    else:
        ok = any(all(k in args for k in keys) for keys in REQUIRED.get(action, ((),)))
    if not ok:
        needs = " or ".join("+".join(keys) for keys in REQUIRED.get(action, _TARGET))
        raise ValueError(f"{action} needs {needs}" + (" and to_element_id or to_x+to_y" if action == "drag" else ""))


class DesktopBusy(RuntimeError):
    """Another task is driving the mouse and keyboard."""


def protected_pids() -> list[int]:
    """Orqis's own processes: the worker refuses to touch their windows (including the approval UI)."""
    return [os.getpid(), os.getppid(), int(os.environ.get("ORQIS_PARENT_PID", "0"))]


class ComputerController:
    def __init__(self, worker, protected=protected_pids) -> None:
        self.worker = worker  # WorkerClient for desktop_worker.py
        self.protected = protected
        self.owner: str | None = None
        # The latest observation only: an inspect, focus or action makes every earlier snapshot stale.
        self.snapshots: dict[str, dict] = {}

    # ---- ownership -----------------------------------------------------------------------------
    def claim(self, owner: str) -> None:
        if self.owner not in (None, owner):
            raise DesktopBusy("Another task is using the desktop; wait for it to finish")
        self.owner = owner

    def release(self, owner: str | None = None) -> None:
        """End ``owner``'s claim (any claim when None). Its snapshot stays valid only for that owner."""
        if owner is None or owner == self.owner:
            self.owner = None

    def clear(self, owner: str | None = None) -> None:
        """Forget the current observation (only if it belongs to ``owner``, when given)."""
        if owner is None or all(s.get("owner") == owner for s in self.snapshots.values()):
            self.snapshots.clear()

    # ---- actions --------------------------------------------------------------------------------
    async def check(self, name: str, args: dict, owner: str) -> dict | None:
        """Validate a desktop call before approval. For an action on a control, returns that control, so the
        caller can decide approval and later detect a change."""
        if name == "desktop_launch" and args.get("file") and args.get("url"):
            raise ValueError("Open either a file or a url, not both")
        if name == "desktop_launch" and args.get("file"):
            check_launch_file(args["file"])
        if name == "desktop_launch" and args.get("url"):
            check_launch_url(args["app"], args["url"])
        if name != "desktop_action":
            return None
        snapshot = self.snapshots.get(args["snapshot_id"])
        if not snapshot or snapshot.get("window_id") != args["window_id"] or snapshot.get("owner") != owner:
            raise ValueError("Inspect the target again before acting")
        action = args["action"]
        check_args(action, args)
        if action == "hotkey":
            normalize_keys(args["keys"])
        if action in VALIDATED and args.get("element_id"):
            return await self.validate(args)
        return None

    async def validate(self, args: dict) -> dict:
        wire = {k: args[k] for k in ("snapshot_id", "element_id", "window_id") if k in args}
        return await self.worker.call("validate", wire)

    async def run(self, name: str, args: dict, owner: str) -> dict:
        """Send one desktop tool call to the worker. Approval must already have been decided."""
        self.claim(owner)
        operation = name.split("_", 1)[1]
        op = {"windows": "list", "action": args.get("action")}.get(operation, operation)
        wire = {k: v for k, v in args.items() if k != "action"}
        if op == "hotkey":
            wire["keys"] = normalize_keys(args["keys"])
        await self.worker.call("configure", {"protected_pids": self.protected()})
        output = await self.worker.call(op, wire)
        if operation == "inspect":
            self.snapshots.clear()
            self.snapshots[output["snapshot_id"]] = {**wire, "owner": owner, "controls": output.get("controls", [])}
        elif invalidates(name, args):
            self.snapshots.clear()
        return output

    async def stop(self) -> None:
        """Emergency stop: kill the worker mid-action, from any mode."""
        await self.worker.stop()
        self.snapshots.clear()
        self.release()


def invalidates(name: str, args: dict) -> bool:
    """Whether a successful call changes the screen, making the current observation stale."""
    if name == "desktop_action":
        return args.get("action") not in READ_ONLY_ACTIONS
    return name == "desktop_focus"
