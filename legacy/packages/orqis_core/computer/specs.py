"""Tool schemas for Windows desktop control, shared by every mode that can use the desktop."""

from __future__ import annotations

from orqis_core.tools.registry import ToolSpec, _obj

S = {"type": "string"}
I = {"type": "integer"}
ACTIONS = [
    "click", "invoke", "double_click", "right_click", "select", "read_text", "type", "type_text",
    "drag", "scroll", "hotkey", "click_coordinate",
]
# Arguments shared by desktop_action and browser_action.
COMMON = {"snapshot_id": S, "element_id": S, "text": {**S, "maxLength": 4000}, "x": I, "y": I, "amount": I, "keys": S}

DESKTOP = {
    s.name: s
    for s in [
        ToolSpec(
            "desktop_apps", "desktop", "List registered Windows applications and their executable names.", _obj({}, [])
        ),
        ToolSpec("desktop_windows", "desktop", "List visible Windows application windows.", _obj({}, [])),
        ToolSpec(
            "desktop_launch",
            "desktop",
            "Launch one application, e.g. notepad or calculator. "
            "Optionally open a document in it: file is the document's full path. "
            "For chrome or edge, url opens that web page (http or https) in the user's own browser.",
            _obj({"app": S, "file": {**S, "maxLength": 260}, "url": {**S, "maxLength": 2000}}, ["app"]),
        ),
        ToolSpec(
            "desktop_focus", "desktop", "Focus a visible window by its window_id.", _obj({"window_id": S}, ["window_id"])
        ),
        ToolSpec(
            "desktop_inspect",
            "desktop",
            "Read accessible controls and capture a window screenshot. "
            "If no accessible control matches, use click_coordinate on this screenshot.",
            _obj({"window_id": S}, ["window_id"]),
        ),
        ToolSpec(
            "desktop_wait",
            "desktop",
            "Wait up to 15 seconds until text appears in a window of the same app (a control name or a window "
            "title, such as a dialog). Read-only. Returns the window_id where it appeared.",
            _obj({"window_id": S, "text": {**S, "maxLength": 200}, "seconds": I}, ["window_id", "text"]),
        ),
        ToolSpec(
            "desktop_action",
            "desktop",
            "Act on a fresh window snapshot; the result tells you to inspect again to verify. "
            "Element actions take element_id: click, invoke (press a button without the mouse), double_click, "
            "right_click, select (list/menu item, or text = option of a combobox), read_text, "
            "type (replace an edit field's text), type_text (type keystrokes; element_id is optional and "
            "clicked first). drag goes from element_id or x/y to to_element_id or to_x/to_y. "
            "hotkey keys: CTRL/ALT/SHIFT + one key, e.g. CTRL+S, ALT+F, F5, ENTER. "
            "Coordinates are pixels of the screenshot (click_coordinate, double_click, right_click).",
            _obj(
                {
                    **COMMON,
                    "window_id": S,
                    "to_element_id": S,
                    "to_x": I,
                    "to_y": I,
                    "action": {**S, "enum": ACTIONS},
                },
                ["window_id", "snapshot_id", "action"],
            ),
        ),
    ]
}
