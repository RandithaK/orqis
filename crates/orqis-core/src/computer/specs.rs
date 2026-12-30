//! Tool schemas for desktop control, shared by every mode that can use the desktop.

use serde_json::{json, Value};
use std::sync::OnceLock;

pub const DESKTOP_ACTIONS: &[&str] = &[
    "click",
    "invoke",
    "double_click",
    "right_click",
    "select",
    "read_text",
    "type",
    "type_text",
    "drag",
    "scroll",
    "hotkey",
    "click_coordinate",
];

#[derive(Debug, Clone)]
pub struct DesktopToolSpec {
    pub name: &'static str,
    pub group: &'static str,
    pub description: &'static str,
    pub parameters: Value,
}

pub fn schema_obj(props: Value, required: &[&str]) -> Value {
    json!({
        "type": "object",
        "properties": props,
        "required": required,
        "additionalProperties": false,
    })
}

pub fn common_action_props() -> serde_json::Map<String, Value> {
    json!({
        "snapshot_id": { "type": "string" },
        "element_id": { "type": "string" },
        "text": { "type": "string", "maxLength": 4000 },
        "x": { "type": "integer" },
        "y": { "type": "integer" },
        "amount": { "type": "integer" },
        "keys": { "type": "string" },
    })
    .as_object()
    .cloned()
    .unwrap_or_default()
}

pub fn desktop_tool_specs() -> &'static [DesktopToolSpec] {
    static SPECS: OnceLock<Vec<DesktopToolSpec>> = OnceLock::new();
    SPECS.get_or_init(|| {
        let mut desktop_props = common_action_props();
        desktop_props.insert("window_id".to_string(), json!({ "type": "string" }));
        desktop_props.insert("to_element_id".to_string(), json!({ "type": "string" }));
        desktop_props.insert("to_x".to_string(), json!({ "type": "integer" }));
        desktop_props.insert("to_y".to_string(), json!({ "type": "integer" }));
        desktop_props.insert(
            "action".to_string(),
            json!({ "type": "string", "enum": DESKTOP_ACTIONS }),
        );

        vec![
            DesktopToolSpec {
                name: "desktop_apps",
                group: "desktop",
                description: "List registered desktop applications and their executable names.",
                parameters: schema_obj(json!({}), &[]),
            },
            DesktopToolSpec {
                name: "desktop_windows",
                group: "desktop",
                description: "List visible desktop application windows.",
                parameters: schema_obj(json!({}), &[]),
            },
            DesktopToolSpec {
                name: "desktop_launch",
                group: "desktop",
                description: "Launch one application, e.g. notepad or calculator. \
Optionally open a document in it: file is the document's full path. \
For chrome or edge, url opens that web page (http or https) in the user's own browser.",
                parameters: schema_obj(
                    json!({
                        "app": { "type": "string" },
                        "file": { "type": "string", "maxLength": 260 },
                        "url": { "type": "string", "maxLength": 2000 },
                    }),
                    &["app"],
                ),
            },
            DesktopToolSpec {
                name: "desktop_focus",
                group: "desktop",
                description: "Focus a visible window by its window_id.",
                parameters: schema_obj(json!({ "window_id": { "type": "string" } }), &["window_id"]),
            },
            DesktopToolSpec {
                name: "desktop_inspect",
                group: "desktop",
                description: "Read accessible controls and capture a window screenshot. \
If no accessible control matches, use click_coordinate on this screenshot.",
                parameters: schema_obj(json!({ "window_id": { "type": "string" } }), &["window_id"]),
            },
            DesktopToolSpec {
                name: "desktop_wait",
                group: "desktop",
                description: "Wait up to 15 seconds until text appears in a window of the same app (a control name or a window title, such as a dialog). Read-only. Returns the window_id where it appeared.",
                parameters: schema_obj(
                    json!({
                        "window_id": { "type": "string" },
                        "text": { "type": "string", "maxLength": 200 },
                        "seconds": { "type": "integer" },
                    }),
                    &["window_id", "text"],
                ),
            },
            DesktopToolSpec {
                name: "desktop_action",
                group: "desktop",
                description: "Act on a fresh window snapshot; the result tells you to inspect again to verify. \
Element actions take element_id: click, invoke (press a button without the mouse), double_click, \
right_click, select (list/menu item, or text = option of a combobox), read_text, \
type (replace an edit field's text), type_text (type keystrokes; element_id is optional and \
clicked first). drag goes from element_id or x/y to to_element_id or to_x/to_y. \
hotkey keys: CTRL/ALT/SHIFT + one key, e.g. CTRL+S, ALT+F, F5, ENTER. \
Coordinates are pixels of the screenshot (click_coordinate, double_click, right_click).",
                parameters: schema_obj(
                    Value::Object(desktop_props),
                    &["window_id", "snapshot_id", "action"],
                ),
            },
        ]
    })
}
