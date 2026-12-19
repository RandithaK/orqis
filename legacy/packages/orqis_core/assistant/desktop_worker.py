"""Windows UIA worker. No arbitrary code, shell, or script execution protocol."""

from __future__ import annotations

import base64
import ctypes
import io
import json
import re
import shutil
import subprocess
import sys
import time
import uuid
import winreg
from pathlib import Path


def main() -> None:
    # Set awareness before pywinauto initializes its own DPI defaults.
    ctypes.windll.user32.SetProcessDpiAwarenessContext(ctypes.c_void_p(-4))
    from PIL import ImageGrab
    from pywinauto import Desktop, keyboard, mouse

    # Coordinates, screenshots and UIA rectangles must all use physical pixels.
    desktop = Desktop(backend="uia")
    from ctypes import wintypes

    ctypes.windll.kernel32.OpenProcess.restype = wintypes.HANDLE
    ctypes.windll.kernel32.QueryFullProcessImageNameW.argtypes = [
        wintypes.HANDLE,
        wintypes.DWORD,
        wintypes.LPWSTR,
        ctypes.POINTER(wintypes.DWORD),
    ]
    ctypes.windll.kernel32.CloseHandle.argtypes = [wintypes.HANDLE]
    ctypes.windll.user32.WindowFromPoint.restype = wintypes.HWND
    ctypes.windll.user32.WindowFromPoint.argtypes = [wintypes.POINT]
    ctypes.windll.user32.GetAncestor.restype = wintypes.HWND
    ctypes.windll.user32.GetAncestor.argtypes = [wintypes.HWND, wintypes.UINT]
    ctypes.windll.user32.GetForegroundWindow.restype = wintypes.HWND
    snapshots = {}
    protected = set()

    def applications():
        found = {}
        for hive in (winreg.HKEY_CURRENT_USER, winreg.HKEY_LOCAL_MACHINE):
            for flags in (winreg.KEY_READ | winreg.KEY_WOW64_64KEY, winreg.KEY_READ | winreg.KEY_WOW64_32KEY):
                try:
                    with winreg.OpenKey(hive, r"SOFTWARE\Microsoft\Windows\CurrentVersion\App Paths", 0, flags) as key:
                        for index in range(winreg.QueryInfoKey(key)[0]):
                            name = winreg.EnumKey(key, index)
                            try:
                                with winreg.OpenKey(key, name) as entry:
                                    path = str(winreg.QueryValueEx(entry, "")[0]).strip('"')
                                    if Path(path).is_file() and Path(path).suffix.lower() == ".exe":
                                        found[name.lower()] = path
                            except OSError:
                                continue
                except OSError:
                    continue
        return found

    def window(handle, focus=False):
        w = desktop.window(handle=int(handle)).wrapper_object()
        if w.process_id() in protected or re.search(
            r"^Orqis|User Account Control|Windows Security", w.window_text(), re.IGNORECASE
        ):
            raise ValueError("This protected window needs your direct interaction")
        # Browser interaction must use the paired bridge, including visual actions.
        buf = ctypes.create_unicode_buffer(260)
        proc = ctypes.windll.kernel32.OpenProcess(0x1000, False, w.process_id())
        if proc:
            size = ctypes.c_ulong(260)
            ctypes.windll.kernel32.QueryFullProcessImageNameW(proc, 0, buf, ctypes.byref(size))
            ctypes.windll.kernel32.CloseHandle(proc)
            if Path(buf.value).name.lower() in {"chrome.exe", "msedge.exe"}:
                raise ValueError("Use the paired browser tools for Chrome or Edge")
        if not proc:
            raise ValueError("Cannot inspect this application's process; interact with it yourself")
        if focus and w.is_minimized():
            w.restore()
        if not w.is_visible() or w.is_minimized():
            raise ValueError("The target window must be visible and restored")
        return w

    def rect(w):
        r = w.rectangle()
        return [r.left, r.top, r.right, r.bottom]

    def capture(w):
        bounds = rect(w)
        image = ImageGrab.grab(bbox=tuple(bounds), all_screens=True)
        image.thumbnail((1280, 1280))
        buf = io.BytesIO()
        image.save(buf, format="PNG")
        return base64.b64encode(buf.getvalue()).decode(), image.width, image.height, bounds

    def dispatch(item):
        nonlocal protected
        op = item["op"]
        if op == "configure":
            protected = set(item["protected_pids"])
            return {}
        if op == "list":
            return {
                "windows": [
                    {"window_id": str(w.handle), "title": w.window_text()[:180], "pid": w.process_id()}
                    for w in desktop.windows()
                    if w.is_visible() and w.window_text() and w.process_id() not in protected
                ][:60]
            }
        if op == "apps":
            return {"applications": [{"app": key, "path": value} for key, value in sorted(applications().items())]}
        if op == "launch":
            app = item["app"]
            if not re.fullmatch(r"[\w .:\\\-]+", app):
                raise ValueError("Supply one application name or executable path, without arguments")
            aliases = {
                "notepad": "notepad.exe",
                "calculator": "calc.exe",
                "calc": "calc.exe",
                "explorer": "explorer.exe",
                "word": "winword.exe",
                "excel": "excel.exe",
                "powerpoint": "powerpnt.exe",
                "chrome": "chrome.exe",
                "edge": "msedge.exe",
                "vscode": "code.exe",
            }
            name = aliases.get(app.lower(), app)
            executable = applications().get(name.lower()) or shutil.which(name)
            if not executable or Path(executable).suffix.lower() != ".exe":
                raise ValueError("Application not found; use its full .exe path")
            # Apps belong to the user and must outlive the worker's kill-on-close job.
            process = subprocess.Popen([executable], close_fds=True, creationflags=subprocess.CREATE_BREAKAWAY_FROM_JOB)
            return {"pid": process.pid, "message": "Application launched; list windows to inspect it"}
        w = window(item["window_id"], op == "focus")
        if op == "focus":
            w.set_focus()
            return {"title": w.window_text()}
        if op == "inspect":
            controls, refs = [], {}
            for control in w.descendants()[:240]:
                try:
                    if not control.is_visible():
                        continue
                    is_password = bool(control.element_info.element.CurrentIsPassword)
                    if is_password:
                        continue
                    key = str(len(refs) + 1)
                    refs[key] = control
                    controls.append(
                        {
                            "element_id": key,
                            "name": control.window_text()[:160],
                            "role": control.element_info.control_type,
                            "bounds": rect(control),
                            "enabled": control.is_enabled(),
                        }
                    )
                except Exception:  # noqa: BLE001, S112 - individual COM controls can disappear during enumeration
                    continue
            image, width, height, bounds = capture(w)
            sid = uuid.uuid4().hex
            snapshots.clear()
            snapshots[sid] = {
                "handle": w.handle,
                "bounds": bounds,
                "title": w.window_text(),
                "width": width,
                "height": height,
                "controls": refs,
                "created": time.monotonic(),
            }
            return {
                "snapshot_id": sid,
                "title": w.window_text(),
                "controls": controls,
                "width": width,
                "height": height,
                "_images": [image],
            }
        snapshot = snapshots.get(item.get("snapshot_id"))
        if (
            not snapshot
            or snapshot["title"] != w.window_text()
            or snapshot["handle"] != w.handle
            or snapshot["bounds"] != rect(w)
            or time.monotonic() - snapshot["created"] > 300
        ):
            raise ValueError("Window observation is stale; inspect the window again")
        w.set_focus()
        if ctypes.windll.user32.GetForegroundWindow() != w.handle:
            raise ValueError("Could not focus the target window; no input was sent")

        def click_at(x, y):
            point = wintypes.POINT(x, y)
            hit = ctypes.windll.user32.WindowFromPoint(point)
            if ctypes.windll.user32.GetAncestor(hit, 2) != w.handle:
                raise ValueError("Another window covers the target; move it away and inspect again")
            mouse.click(coords=(x, y))

        control = snapshot["controls"].get(item.get("element_id"))
        if op == "validate":
            if not control:
                raise ValueError("Unknown control; inspect again")
            return {
                "name": control.window_text()[:160],
                "role": control.element_info.control_type,
                "password": bool(control.element_info.element.CurrentIsPassword),
            }
        if op in {"click", "type"} and not control:
            raise ValueError("Unknown control; inspect the window again")
        if op == "click":
            l, t, r, b = rect(control)
            click_at((l + r) // 2, (t + b) // 2)
        elif op == "type":
            if bool(control.element_info.element.CurrentIsPassword):
                raise ValueError("Enter passwords yourself")
            if hasattr(control, "set_edit_text"):
                control.set_edit_text(item["text"])
            else:
                raise ValueError("This control is not an editable field; use a grounded visual action")
        elif op == "click_coordinate":
            x, y = int(item["x"]), int(item["y"])
            if not (0 <= x < snapshot["width"] and 0 <= y < snapshot["height"]):
                raise ValueError("Coordinates are outside the screenshot")
            l, t, r, b = snapshot["bounds"]
            click_at(l + round(x * (r - l) / snapshot["width"]), t + round(y * (b - t) / snapshot["height"]))
        elif op == "hotkey":
            keys = item["keys"].upper()
            allowed = {
                "TAB": "{TAB}",
                "SHIFT+TAB": "+{TAB}",
                "ENTER": "{ENTER}",
                "ESC": "{ESC}",
                "CTRL+A": "^a",
                "CTRL+C": "^c",
                "CTRL+F": "^f",
                "CTRL+S": "^s",
                "DOWN": "{DOWN}",
                "UP": "{UP}",
                "LEFT": "{LEFT}",
                "RIGHT": "{RIGHT}",
            }
            if keys not in allowed:
                raise ValueError("Unsupported shortcut")
            keyboard.send_keys(allowed[keys])
        elif op == "scroll":
            l, t, r, b = rect(w)
            mouse.scroll(coords=((l + r) // 2, (t + b) // 2), wheel_dist=max(-10, min(10, int(item["amount"]))))
        else:
            raise ValueError("Unknown desktop operation")
        snapshots.clear()
        return {"message": "Action completed; inspect again to verify the result"}

    if "--check" in sys.argv:
        print("Desktop runtime ready")
        return
    for line in sys.stdin:
        item = {}
        try:
            item = json.loads(line)
            result = dispatch(item)
            output = {"id": item["id"], "result": result}
        except Exception as e:  # noqa: BLE001 - process protocol boundary: return the error to the caller
            output = {"id": item.get("id"), "error": str(e)}
        print(json.dumps(output), flush=True)


if __name__ == "__main__":
    main()
