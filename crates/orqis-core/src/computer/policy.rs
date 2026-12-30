//! Approval policy for computer actions. Checked when an action executes, not only in schemas.

use crate::traits::CoreError;
use regex::Regex;
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;
use std::sync::OnceLock;

/// Apps that open without approval when launched without a file argument.
pub const SAFE_APPS: &[&str] = &[
    "notepad",
    "calculator",
    "calc",
    "explorer",
    "word",
    "excel",
    "powerpoint",
    "chrome",
    "edge",
    "vscode",
];

/// Browsers that may be launched at a web address (`desktop_launch` `url`).
pub const BROWSERS: &[&str] = &["chrome", "edge", "chrome.exe", "msedge.exe", "msedge"];

/// Documents an app may be asked to open. Never executables/scripts.
pub const DOCUMENT_TYPES: &[&str] = &[
    ".txt", ".md", ".csv", ".tsv", ".json", ".log", ".docx", ".doc", ".xlsx", ".xls", ".pptx",
    ".ppt", ".pdf", ".png", ".jpg", ".jpeg", ".gif", ".bmp",
];

/// Keys that only move focus, select, or copy without modifying state.
pub const SAFE_KEYS: &[&str] = &[
    "TAB",
    "SHIFT+TAB",
    "ESC",
    "CTRL+A",
    "CTRL+C",
    "CTRL+F",
    "UP",
    "DOWN",
    "LEFT",
    "RIGHT",
];

/// Canonical modifier order; WIN/CMD is not offered in the cross-platform grammar.
pub const MODIFIERS: &[&str] = &["CTRL", "ALT", "SHIFT"];

pub const NAMED_KEYS: &[&str] = &[
    "ENTER",
    "TAB",
    "ESC",
    "SPACE",
    "BACKSPACE",
    "DELETE",
    "HOME",
    "END",
    "PGUP",
    "PGDN",
    "INSERT",
    "UP",
    "DOWN",
    "LEFT",
    "RIGHT",
    "F1",
    "F2",
    "F3",
    "F4",
    "F5",
    "F6",
    "F7",
    "F8",
    "F9",
    "F10",
    "F11",
    "F12",
];

pub const REFUSED_KEYS: &[&str] = &[
    "CTRL+ALT+DELETE",
    "CTRL+SHIFT+ESC",
    "ALT+TAB",
    "ALT+SHIFT+TAB",
    "CTRL+ESC",
    "ALT+ESC",
];

pub const EDITABLE_ROLES: &[&str] = &["textbox", "searchbox", "edit", "combobox"];
pub const TYPABLE_ROLES: &[&str] = &["textbox", "searchbox", "edit", "combobox", "document"];
pub const ELEMENT_ACTIONS: &[&str] = &["click", "type", "invoke", "select", "read_text"];
pub const READ_ONLY_ACTIONS: &[&str] = &["read_text"];

fn key_alias(token: &str) -> &str {
    match token {
        "CONTROL" => "CTRL",
        "ESCAPE" => "ESC",
        "RETURN" => "ENTER",
        "DEL" => "DELETE",
        "PAGEUP" => "PGUP",
        "PAGEDOWN" => "PGDN",
        "INS" => "INSERT",
        "BACK" => "BACKSPACE",
        other => other,
    }
}

fn web_url_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r#"(?i)^https?://[^\s"<>]+$"#).expect("valid web url regex"))
}

fn sensitive_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)\b(send|submit|buy|purchase|pay|checkout|delete|remove|erase|publish|post|transfer|install|uninstall|sign|confirm|approve|accept|save|apply|reset|allow|enable|disable|run|execute)\b",
        )
        .expect("valid sensitive regex")
    })
}

fn navigation_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^(open(?: menu)?|close menu|menu|back|next|previous|search|find|cancel|expand|collapse|file|edit|view|help|more(?: options)?|settings|home|new tab|refresh)$",
        )
        .expect("valid navigation regex")
    })
}

/// Canonical form of a key combination, e.g. `ctrl + shift + s` -> `CTRL+SHIFT+S`.
/// Rejects unsupported grammar, duplicate modifiers, WIN, or OS-escaping refused combos.
pub fn normalize_keys(keys: &str) -> Result<String, CoreError> {
    let raw_parts: Vec<String> = keys
        .split('+')
        .map(|p| key_alias(&p.trim().to_ascii_uppercase()).to_string())
        .collect();
    if raw_parts.is_empty() || raw_parts.iter().any(|p| p.is_empty()) {
        return Err(CoreError::BadRequest(
            "Write keys like CTRL+S, ALT+F, SHIFT+TAB or F5".to_string(),
        ));
    }
    let (mods, key_slice) = raw_parts.split_at(raw_parts.len() - 1);
    let key = &key_slice[0];

    let mut mod_set: HashSet<&str> = HashSet::new();
    for m in mods {
        if !MODIFIERS.contains(&m.as_str()) || !mod_set.insert(m.as_str()) {
            return Err(CoreError::BadRequest(
                "Modifiers are CTRL, ALT and SHIFT, each at most once".to_string(),
            ));
        }
    }

    let valid_key = NAMED_KEYS.contains(&key.as_str())
        || (key.len() == 1
            && key
                .chars()
                .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit()));
    if !valid_key {
        return Err(CoreError::BadRequest(
            "Unsupported key; use a letter, a digit, F1-F12, or a named key such as ENTER or DELETE"
                .to_string(),
        ));
    }

    let mut ordered: Vec<&str> = MODIFIERS
        .iter()
        .copied()
        .filter(|m| mod_set.contains(m))
        .collect();
    ordered.push(key.as_str());
    let combo = ordered.join("+");
    if REFUSED_KEYS.contains(&combo.as_str()) {
        return Err(CoreError::BadRequest(
            "This shortcut acts outside the target window; do it yourself".to_string(),
        ));
    }
    Ok(combo)
}

fn is_windows_abs_path(file: &str) -> bool {
    let bytes = file.as_bytes();
    (bytes.len() >= 3
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes[2] == b'\\' || bytes[2] == b'/'))
        || file.starts_with(r"\\")
}

/// Validate a file path passed to `desktop_launch`: must be an absolute path to an allowed
/// document type (or folder without extension) and never a flag/quote or executable.
pub fn check_launch_file(file: &str) -> Result<(), CoreError> {
    if file.is_empty() || file.starts_with('-') || file.contains('"') {
        return Err(CoreError::BadRequest(
            "Give the full path of an existing file, e.g. C:\\Users\\me\\notes.txt".to_string(),
        ));
    }
    let is_abs = if cfg!(windows) {
        !file.starts_with('/') && is_windows_abs_path(file)
    } else {
        is_windows_abs_path(file) || (file.starts_with('/') && !file.starts_with("//"))
    };
    if !is_abs {
        return Err(CoreError::BadRequest(
            "Give the full path of an existing file, e.g. C:\\Users\\me\\notes.txt".to_string(),
        ));
    }
    // Extract suffix cleanly for both Windows and Unix separators.
    let file_name = file.rsplit(['\\', '/']).next().unwrap_or("");
    if let Some(dot) = file_name.rfind('.') {
        if dot > 0 {
            let ext = file_name[dot..].to_ascii_lowercase();
            if !DOCUMENT_TYPES.contains(&ext.as_str()) {
                return Err(CoreError::BadRequest(
                    "Only documents and images can be opened this way".to_string(),
                ));
            }
        }
    }
    // Also cross-check standard Path extension if present.
    if let Some(ext) = Path::new(file).extension().and_then(|e| e.to_str()) {
        let dotted = format!(".{}", ext.to_ascii_lowercase());
        if !DOCUMENT_TYPES.contains(&dotted.as_str()) {
            return Err(CoreError::BadRequest(
                "Only documents and images can be opened this way".to_string(),
            ));
        }
    }
    Ok(())
}

/// Validate a web address passed to `desktop_launch`: only http(s) and only for Chrome/Edge.
pub fn check_launch_url(app: &str, url: &str) -> Result<(), CoreError> {
    let app_lower = app.to_ascii_lowercase();
    if !BROWSERS.contains(&app_lower.as_str()) {
        return Err(CoreError::BadRequest(
            "Only chrome or edge can open a web address".to_string(),
        ));
    }
    if !web_url_regex().is_match(url) || url.len() > 2000 {
        return Err(CoreError::BadRequest(
            "Give a full http:// or https:// address, e.g. https://www.facebook.com".to_string(),
        ));
    }
    Ok(())
}

/// Reject unknown, missing, or ill-typed arguments against a JSON Schema parameter object.
pub fn validate_args(parameters: &Value, args: &Value) -> Result<(), CoreError> {
    let map = args
        .as_object()
        .ok_or_else(|| CoreError::BadRequest("Missing or unknown tool arguments".to_string()))?;
    let props = parameters
        .get("properties")
        .and_then(|v| v.as_object())
        .ok_or_else(|| CoreError::Other("Invalid tool schema".to_string()))?;
    let required = parameters
        .get("required")
        .and_then(|v| v.as_array())
        .map(|arr| arr.iter().filter_map(|v| v.as_str()).collect::<Vec<_>>())
        .unwrap_or_default();

    for key in map.keys() {
        if !props.contains_key(key) {
            return Err(CoreError::BadRequest(
                "Missing or unknown tool arguments".to_string(),
            ));
        }
    }
    for req in required {
        if !map.contains_key(req) {
            return Err(CoreError::BadRequest(
                "Missing or unknown tool arguments".to_string(),
            ));
        }
    }

    for (key, value) in map {
        let p = &props[key];
        let ptype = p.get("type").and_then(|v| v.as_str()).unwrap_or("");
        if ptype == "string" {
            let Some(s) = value.as_str() else {
                return Err(CoreError::BadRequest(format!("Invalid {key}")));
            };
            let max_len = p.get("maxLength").and_then(|v| v.as_u64()).unwrap_or(4000) as usize;
            if s.chars().count() > max_len {
                return Err(CoreError::BadRequest(format!("Invalid {key}")));
            }
        } else if ptype == "integer" && (value.is_boolean() || value.as_i64().is_none()) {
            return Err(CoreError::BadRequest(format!("Invalid {key}")));
        }
        if let Some(allowed) = p.get("enum").and_then(|v| v.as_array()) {
            if !allowed.contains(value) {
                return Err(CoreError::BadRequest(format!("Invalid {key}")));
            }
        }
    }
    Ok(())
}

/// Whether the user must approve this call. `element` is the freshly validated target control, if any.
pub fn needs_approval(
    name: &str,
    args: &Value,
    element: Option<&Value>,
) -> Result<bool, CoreError> {
    if name == "run_python" || name == "run_command" {
        return Ok(true);
    }
    if name == "desktop_launch" {
        let app = args
            .get("app")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let has_file = args
            .get("file")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty());
        return Ok(!SAFE_APPS.contains(&app.as_str()) || has_file);
    }
    if name != "browser_action" && name != "desktop_action" {
        return Ok(false);
    }

    let action = args.get("action").and_then(|v| v.as_str()).unwrap_or("");
    if matches!(action, "scroll" | "read_text" | "right_click") {
        return Ok(false);
    }
    if action == "hotkey" {
        let raw = args.get("keys").and_then(|v| v.as_str()).unwrap_or("");
        let keys = if name == "desktop_action" {
            normalize_keys(raw)?
        } else {
            raw.to_ascii_uppercase()
        };
        return Ok(!SAFE_KEYS.contains(&keys.as_str()));
    }
    if matches!(action, "drag" | "click_coordinate") || element.is_none() {
        return Ok(true);
    }
    element_needs_approval(action, args, element.unwrap())
}

fn element_needs_approval(action: &str, args: &Value, elem: &Value) -> Result<bool, CoreError> {
    if elem
        .get("password")
        .and_then(|v| v.as_bool())
        .unwrap_or(false)
    {
        return Err(CoreError::BadRequest(
            "Enter passwords yourself".to_string(),
        ));
    }
    let role = elem
        .get("role")
        .and_then(|v| v.as_str())
        .unwrap_or("")
        .to_ascii_lowercase();
    if matches!(action, "fill" | "type") {
        return Ok(!EDITABLE_ROLES.contains(&role.as_str()));
    }
    if action == "type_text" {
        let text = args.get("text").and_then(|v| v.as_str()).unwrap_or("");
        let has_newline = text.contains('\r') || text.contains('\n');
        return Ok(!TYPABLE_ROLES.contains(&role.as_str()) || has_newline);
    }
    let raw_name = elem.get("name").and_then(|v| v.as_str()).unwrap_or("");
    let label = if action == "select" {
        let extra = args.get("text").and_then(|v| v.as_str()).unwrap_or("");
        format!("{raw_name} {extra}").trim().to_string()
    } else {
        raw_name.to_string()
    };
    let is_submit = elem
        .get("submit")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    if sensitive_regex().is_match(&label) || is_submit {
        return Ok(true);
    }
    if matches!(role.as_str(), "link" | "tab" | "tabitem" | "treeitem") {
        return Ok(false);
    }
    Ok(!navigation_regex().is_match(label.trim()))
}
