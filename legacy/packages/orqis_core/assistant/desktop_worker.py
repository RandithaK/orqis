"""Windows UIA worker. No arbitrary code, shell, or script execution protocol."""

from __future__ import annotations

import base64
import ctypes
import io
import json
import os
import re
import shutil
import subprocess
import sys
import time
import uuid
import winreg
from pathlib import Path

# Mirrors orqis_core.computer.policy: the worker runs in its own isolated runtime and re-checks what it sends.
DOCUMENT_TYPES = {
    ".txt", ".md", ".csv", ".tsv", ".json", ".log", ".docx", ".doc", ".xlsx", ".xls", ".pptx", ".ppt", ".pdf",
    ".png", ".jpg", ".jpeg", ".gif", ".bmp",
}
NAMED_KEYS = {
    "ENTER", "TAB", "ESC", "SPACE", "BACKSPACE", "DELETE", "HOME", "END", "PGUP", "PGDN", "INSERT",
    "UP", "DOWN", "LEFT", "RIGHT", *(f"F{n}" for n in range(1, 13)),
}
REFUSED_KEYS = {"CTRL+ALT+DELETE", "CTRL+SHIFT+ESC", "ALT+TAB", "ALT+SHIFT+TAB", "CTRL+ESC", "ALT+ESC"}
MODIFIER_CODES = {"CTRL": "^", "ALT": "%", "SHIFT": "+"}


BROWSER_DATA = {"chrome.exe": ("Google", "Chrome"), "msedge.exe": ("Microsoft", "Edge")}


def browser_profile(exe_name: str, local_appdata: str | None = None) -> str | None:
    """The browser's last-used profile folder (e.g. "Default"), so a launch opens straight into it instead of
    stopping at the "Who's using Chrome?" picker. None when unknown."""
    vendor = BROWSER_DATA.get(exe_name.lower())
    root = local_appdata if local_appdata is not None else os.environ.get("LOCALAPPDATA", "")
    if not vendor or not root:
        return None
    try:
        state = json.loads((Path(root, *vendor, "User Data", "Local State")).read_text(encoding="utf-8"))
    except (OSError, ValueError):
        return None
    profile = state.get("profile") if isinstance(state, dict) else None
    name = profile.get("last_used") if isinstance(profile, dict) else None
    known = profile.get("info_cache", {}) if isinstance(profile, dict) else {}
    if isinstance(name, str) and isinstance(known, dict) and name in known and re.fullmatch(r"[\w ]{1,64}", name):
        return name
    return None


def key_sequence(keys: str) -> str:
    """pywinauto send_keys sequence for a canonical combination such as CTRL+SHIFT+S."""
    *mods, key = keys.split("+")
    if keys in REFUSED_KEYS or any(m not in MODIFIER_CODES for m in mods) or len(set(mods)) != len(mods):
        raise ValueError("Unsupported shortcut")
    if key in NAMED_KEYS:
        code = "{" + key + "}"
    elif re.fullmatch(r"[A-Z0-9]", key):
        code = key.lower()
    else:
        raise ValueError("Unsupported shortcut")
    return "".join(MODIFIER_CODES[m] for m in mods) + code


def keystrokes(text: str) -> str:
    """Literal text as a send_keys sequence: special characters escaped, newlines and tabs as keys."""
    out = []
    for ch in text:
        if ch in "{}+^%~()":
            out.append("{" + ch + "}")
        elif ch == "\n":
            out.append("{ENTER}")
        elif ch == "\t":
            out.append("{TAB}")
        elif ch != "\r":
            out.append(ch)
    return "".join(out)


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
        # Browsers are driven like any other app here; the paired extension is the preferred route when connected.
        proc = ctypes.windll.kernel32.OpenProcess(0x1000, False, w.process_id())
        if not proc:
            raise ValueError("Cannot inspect this application's process; interact with it yourself")
        ctypes.windll.kernel32.CloseHandle(proc)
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

    def focused_is_password():
        from pywinauto.uia_defines import IUIA

        element = IUIA().iuia.GetFocusedElement()
        return bool(element and element.CurrentIsPassword)

    def read_text(control):
        if bool(control.element_info.element.CurrentIsPassword):
            raise ValueError("Password fields are never read")
        for read in (
            lambda: control.iface_value.CurrentValue,
            lambda: control.iface_text.DocumentRange.GetText(-1),
            control.window_text,
        ):
            try:
                text = read()
            except Exception:  # noqa: BLE001, S112 - try the next UIA pattern
                continue
            if text:
                return str(text)[:4000]
        return ""

    def select(control, text):
        role = control.element_info.control_type
        try:
            if role == "ComboBox" and text:
                control.select(text)
            elif role == "ComboBox":
                control.expand()
            else:
                control.select()
        except Exception as e:  # surface pattern/option errors to the model
            raise ValueError(f"Could not select: {e}"[:300]) from e

    def wait_for(w, text, seconds):
        needle = text.strip().lower()
        if not needle:
            raise ValueError("Say what text to wait for")
        pid = w.process_id()
        deadline = time.monotonic() + max(1, min(15, int(seconds or 10)))
        while True:
            for other in desktop.windows(process=pid):
                title = other.window_text()
                if other.is_visible() and needle in title.lower():
                    return {"found": True, "window_id": str(other.handle), "title": title[:180]}
            try:
                for control in w.descendants()[:400]:
                    if needle in control.window_text().lower():
                        return {"found": True, "window_id": str(w.handle), "title": w.window_text()[:180]}
            except Exception:  # noqa: BLE001, S110 - the window may change or close while waiting
                pass
            if time.monotonic() > deadline:
                return {"found": False, "message": "Not found yet; inspect the window to see its current state"}
            time.sleep(0.4)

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
            command = [executable]
            browser = Path(executable).name.lower() in BROWSER_DATA
            if browser and (profile := browser_profile(Path(executable).name)):
                command.append(f"--profile-directory={profile}")
            url = item.get("url")
            if url:
                if not browser or not re.fullmatch(r"https?://[^\s\"<>]+", url, re.IGNORECASE):
                    raise ValueError("Only chrome or edge can open a web address, and it must be http(s)")
                command.append(url)
            if item.get("file"):
                target = Path(item["file"])
                if not target.is_absolute() or not target.exists():
                    raise ValueError("File not found; give its full path")
                target = target.resolve()
                if target.is_dir() and Path(executable).name.lower() != "explorer.exe":
                    raise ValueError("Only Explorer opens folders")
                if target.is_file() and target.suffix.lower() not in DOCUMENT_TYPES:
                    raise ValueError("Only documents and images can be opened this way")
                command.append(str(target))
            # Apps belong to the user and must outlive the worker's kill-on-close job.
            process = subprocess.Popen(command, close_fds=True, creationflags=subprocess.CREATE_BREAKAWAY_FROM_JOB)
            if browser and url:
                message = (f"Asked the browser to open {url}. Nothing is confirmed yet: list windows, desktop_wait for "
                           "the page title, then inspect to check the page actually loaded")
            elif browser:
                message = ("Browser opened on a new tab; no web page is loaded. Inspect its window before telling "
                           "the user what is on screen. To visit a site, launch again with url or type the address "
                           "into the address bar")
            else:
                message = "Application launched; list windows to inspect it"
            return {"pid": process.pid, "message": message}
        w = window(item["window_id"], op == "focus")
        if op == "focus":
            w.set_focus()
            return {"title": w.window_text()}
        if op == "wait":
            return wait_for(w, item["text"], item.get("seconds"))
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
        control = snapshot["controls"].get(item.get("element_id"))
        if op == "validate":
            if not control:
                raise ValueError("Unknown control; inspect again")
            return {
                "name": control.window_text()[:160],
                "role": control.element_info.control_type,
                "password": bool(control.element_info.element.CurrentIsPassword),
            }
        if item.get("element_id") and not control:
            raise ValueError("Unknown control; inspect the window again")
        if op == "read_text":
            # Read-only: no focus change, and the observation stays valid.
            return {"text": read_text(control)}
        w.set_focus()
        if ctypes.windll.user32.GetForegroundWindow() != w.handle:
            raise ValueError("Could not focus the target window; no input was sent")

        def target(element_key, x_key, y_key):
            """Screen point of an inspected control's centre, or of screenshot coordinates."""
            ctl = snapshot["controls"].get(item.get(element_key)) if item.get(element_key) else None
            if item.get(element_key) and ctl is None:
                raise ValueError("Unknown control; inspect the window again")
            if ctl is not None:
                l, t, r, b = rect(ctl)
                point = ((l + r) // 2, (t + b) // 2)
            elif item.get(x_key) is not None and item.get(y_key) is not None:
                x, y = int(item[x_key]), int(item[y_key])
                if not (0 <= x < snapshot["width"] and 0 <= y < snapshot["height"]):
                    raise ValueError("Coordinates are outside the screenshot")
                l, t, r, b = snapshot["bounds"]
                point = (l + round(x * (r - l) / snapshot["width"]), t + round(y * (b - t) / snapshot["height"]))
            else:
                raise ValueError("Give an element_id or screenshot coordinates")
            hit = ctypes.windll.user32.WindowFromPoint(wintypes.POINT(*point))
            if ctypes.windll.user32.GetAncestor(hit, 2) != w.handle:
                raise ValueError("Another window covers the target; move it away and inspect again")
            return point

        if op in {"click", "click_coordinate"}:
            mouse.click(coords=target("element_id", "x", "y"))
        elif op == "double_click":
            mouse.double_click(coords=target("element_id", "x", "y"))
        elif op == "right_click":
            mouse.right_click(coords=target("element_id", "x", "y"))
        elif op == "invoke":
            try:
                control.invoke()
            except Exception as e:  # not every control supports InvokePattern
                raise ValueError("This control cannot be invoked; use click") from e
        elif op == "select":
            select(control, item.get("text"))
        elif op == "type":
            if bool(control.element_info.element.CurrentIsPassword):
                raise ValueError("Enter passwords yourself")
            if hasattr(control, "set_edit_text"):
                control.set_edit_text(item["text"])
            else:
                raise ValueError("This control is not an editable field; use type_text")
        elif op == "type_text":
            if control is not None:
                control.set_focus()
            if focused_is_password():
                raise ValueError("Enter passwords yourself")
            if ctypes.windll.user32.GetForegroundWindow() != w.handle:
                raise ValueError("The target window lost focus; no input was sent")
            keyboard.send_keys(keystrokes(item["text"]), with_spaces=True, with_tabs=True, with_newlines=True)
        elif op == "drag":
            start, end = target("element_id", "x", "y"), target("to_element_id", "to_x", "to_y")
            mouse.press(coords=start)
            try:
                for step in range(1, 11):  # move in steps so the app sees a drag, not a jump
                    time.sleep(0.03)
                    mouse.move(coords=(
                        start[0] + (end[0] - start[0]) * step // 10, start[1] + (end[1] - start[1]) * step // 10
                    ))
            finally:
                mouse.release(coords=end)
        elif op == "hotkey":
            keyboard.send_keys(key_sequence(item["keys"]))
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
