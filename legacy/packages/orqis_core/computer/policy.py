"""Approval policy for computer actions. It is checked when an action executes, not only in model schemas."""

from __future__ import annotations

import re
from pathlib import PureWindowsPath

# Apps that open without approval: common, and launched without arguments.
SAFE_APPS = frozenset(
    {"notepad", "calculator", "calc", "explorer", "word", "excel", "powerpoint", "chrome", "edge", "vscode"}
)
# Browsers that may be launched at a web address (desktop_launch url).
BROWSERS = frozenset({"chrome", "edge", "chrome.exe", "msedge.exe", "msedge"})
WEB_URL = re.compile(r"https?://[^\s\"<>]+", re.IGNORECASE)
# Documents an app may be asked to open. Never anything Windows would run (.exe, .bat, .lnk, .ps1, ...):
# explorer.exe, for one, executes such a file instead of showing it.
DOCUMENT_TYPES = frozenset(
    {".txt", ".md", ".csv", ".tsv", ".json", ".log", ".docx", ".doc", ".xlsx", ".xls", ".pptx", ".ppt", ".pdf",
     ".png", ".jpg", ".jpeg", ".gif", ".bmp"}
)
# Keys that only move focus, select or copy, so they cannot submit or change anything on their own.
SAFE_KEYS = frozenset({"TAB", "SHIFT+TAB", "ESC", "CTRL+A", "CTRL+C", "CTRL+F", "UP", "DOWN", "LEFT", "RIGHT"})
MODIFIERS = ("CTRL", "ALT", "SHIFT")  # canonical order; WIN is not offered: it acts on the shell, not the window
NAMED_KEYS = frozenset(
    {"ENTER", "TAB", "ESC", "SPACE", "BACKSPACE", "DELETE", "HOME", "END", "PGUP", "PGDN", "INSERT",
     "UP", "DOWN", "LEFT", "RIGHT"} | {f"F{n}" for n in range(1, 13)}
)
KEY_ALIASES = {"CONTROL": "CTRL", "ESCAPE": "ESC", "RETURN": "ENTER", "DEL": "DELETE", "PAGEUP": "PGUP",
               "PAGEDOWN": "PGDN", "INS": "INSERT", "BACK": "BACKSPACE"}
# Combinations that leave the target window (task manager, start menu, window switching) are never sent.
REFUSED_KEYS = frozenset({"CTRL+ALT+DELETE", "CTRL+SHIFT+ESC", "ALT+TAB", "ALT+SHIFT+TAB", "CTRL+ESC", "ALT+ESC"})
SENSITIVE = re.compile(
    r"\b(send|submit|buy|purchase|pay|checkout|delete|remove|erase|publish|post|transfer|install|"
    r"uninstall|sign|confirm|approve|accept|save|apply|reset|allow|enable|disable|run|execute)\b",
    re.IGNORECASE,
)
NAVIGATION = re.compile(
    r"^(open(?: menu)?|close menu|menu|back|next|previous|search|find|cancel|expand|collapse|"
    r"file|edit|view|help|more(?: options)?|settings|home|new tab|refresh)$",
    re.IGNORECASE,
)
EDITABLE_ROLES = frozenset({"textbox", "searchbox", "edit", "combobox"})
# Keystrokes may also go to a document canvas (Word, Notepad's RichEdit).
TYPABLE_ROLES = EDITABLE_ROLES | {"document"}
# Desktop actions that act on an inspected control (element_id is required for these).
ELEMENT_ACTIONS = frozenset({"click", "type", "invoke", "select", "read_text"})
# Actions that only read: they keep the current observation valid.
READ_ONLY_ACTIONS = frozenset({"read_text"})


def normalize_keys(keys: str) -> str:
    """Canonical form of a key combination, e.g. ``ctrl + shift + s`` -> ``CTRL+SHIFT+S``.
    Raises ValueError for anything outside the supported grammar or on the refused list."""
    parts = [KEY_ALIASES.get(p, p) for p in (p.strip().upper() for p in keys.split("+"))]
    if not parts or not all(parts):
        raise ValueError("Write keys like CTRL+S, ALT+F, SHIFT+TAB or F5")
    *mods, key = parts
    if len(set(mods)) != len(mods) or any(m not in MODIFIERS for m in mods):
        raise ValueError("Modifiers are CTRL, ALT and SHIFT, each at most once")
    if not (key in NAMED_KEYS or re.fullmatch(r"[A-Z0-9]", key)):
        raise ValueError("Unsupported key; use a letter, a digit, F1-F12, or a named key such as ENTER or DELETE")
    combo = "+".join([m for m in MODIFIERS if m in mods] + [key])
    if combo in REFUSED_KEYS:
        raise ValueError("This shortcut acts outside the target window; do it yourself")
    return combo


def check_launch_file(file: str) -> None:
    """A file to open must be an absolute path to a document (or, for Explorer, a folder)."""
    path = PureWindowsPath(file)
    if not path.is_absolute() or file.startswith(("-", "/")) or '"' in file:
        raise ValueError("Give the full path of an existing file, e.g. C:\\Users\\me\\notes.txt")
    if path.suffix and path.suffix.lower() not in DOCUMENT_TYPES:
        raise ValueError("Only documents and images can be opened this way")


def check_launch_url(app: str, url: str) -> None:
    """A web address to open must be plain http(s), and only a browser opens one."""
    if app.lower() not in BROWSERS:
        raise ValueError("Only chrome or edge can open a web address")
    if not WEB_URL.fullmatch(url) or len(url) > 2000:
        raise ValueError("Give a full http:// or https:// address, e.g. https://www.facebook.com")


def validate_args(spec, args: dict) -> None:
    """Reject unknown, missing or ill-typed arguments before anything else looks at them."""
    props = spec.parameters["properties"]
    if set(args) - set(props) or any(k not in args for k in spec.parameters["required"]):
        raise ValueError("Missing or unknown tool arguments")
    for key, value in args.items():
        p = props[key]
        if p["type"] == "string" and (not isinstance(value, str) or len(value) > p.get("maxLength", 4000)):
            raise ValueError(f"Invalid {key}")
        if p["type"] == "integer" and (not isinstance(value, int) or isinstance(value, bool)):
            raise ValueError(f"Invalid {key}")
        if "enum" in p and value not in p["enum"]:
            raise ValueError(f"Invalid {key}")


def needs_approval(name: str, args: dict, element: dict | None = None) -> bool:
    """Whether the user must approve this call. ``element`` is the freshly validated target control, if any."""
    if name in {"run_python", "run_command"}:
        return True
    if name == "desktop_launch":
        return args["app"].lower() not in SAFE_APPS or bool(args.get("file"))
    if name not in {"browser_action", "desktop_action"}:
        return False
    action = args["action"]
    if action in {"scroll", "read_text", "right_click"}:  # right-click only opens a context menu
        return False
    if action == "hotkey":
        keys = normalize_keys(args.get("keys", "")) if name == "desktop_action" else args.get("keys", "").upper()
        return keys not in SAFE_KEYS
    if action in {"drag", "click_coordinate"} or not element:
        return True
    return _element_needs_approval(action, args, element)


def _element_needs_approval(action: str, args: dict, element: dict) -> bool:
    if element.get("password"):
        raise ValueError("Enter passwords yourself")
    role = str(element.get("role", "")).lower()
    if action in {"fill", "type"}:
        # Only inspected editable controls qualify as preparation.
        return role not in EDITABLE_ROLES
    if action == "type_text":
        # A typed newline can submit a form or send a message.
        return role not in TYPABLE_ROLES or bool(re.search(r"[\r\n]", args.get("text", "")))
    label = str(element.get("name", ""))
    if action == "select":
        label = f"{label} {args.get('text', '')}".strip()
    if SENSITIVE.search(label) or element.get("submit"):
        return True
    if role in {"link", "tab", "tabitem", "treeitem"}:
        return False
    return not bool(NAVIGATION.fullmatch(label.strip()))
