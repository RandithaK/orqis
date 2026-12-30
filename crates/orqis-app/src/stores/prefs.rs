use std::fs;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use super::app::ThemePref;

#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq, Eq)]
#[serde(default)]
pub struct UiPrefs {
    pub theme: ThemePref,
    pub active_project_id: Option<String>,
    pub side_panel: bool,
    pub studio_nav_open: bool,
}

pub fn ui_prefs_path() -> PathBuf {
    if let Ok(explicit) = std::env::var("ORQIS_UI_PREFS_PATH") {
        let trimmed = explicit.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    if let Ok(data_dir) = std::env::var("ORQIS_DATA_DIR") {
        let trimmed = data_dir.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed).join("orqis-ui-prefs.json");
        }
    }
    let base = dirs::config_dir()
        .or_else(dirs::data_local_dir)
        .unwrap_or_else(|| PathBuf::from("."));
    base.join("orqis").join("orqis-ui-prefs.json")
}

pub fn load_ui_prefs() -> UiPrefs {
    let path = ui_prefs_path();
    let Ok(raw) = fs::read_to_string(&path) else {
        return UiPrefs::default();
    };
    serde_json::from_str(&raw).unwrap_or_default()
}

pub fn save_ui_prefs(prefs: &UiPrefs) {
    let path = ui_prefs_path();
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = fs::create_dir_all(parent);
        }
    }
    if let Ok(json) = serde_json::to_string_pretty(prefs) {
        let _ = fs::write(path, json);
    }
}

pub fn update_ui_prefs(mut f: impl FnMut(&mut UiPrefs)) {
    let mut prefs = load_ui_prefs();
    f(&mut prefs);
    save_ui_prefs(&prefs);
}
