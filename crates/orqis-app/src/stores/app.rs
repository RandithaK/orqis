use std::time::Duration;

use gpui::{App, Context, SharedString};
use orqis_ui_kit::{OrqisTheme, ThemeMode, ToastItem, ToastTone};
use serde::{Deserialize, Serialize};

use super::prefs;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PageId {
    #[default]
    Workspace,
    Assistant,
    Images,
    Projects,
    History,
    Models,
    Agents,
    Tools,
    Orchestration,
    Resources,
    Settings,
}

impl PageId {
    pub const ALL: [Self; 11] = [
        Self::Workspace,
        Self::Assistant,
        Self::Images,
        Self::Projects,
        Self::History,
        Self::Models,
        Self::Agents,
        Self::Tools,
        Self::Orchestration,
        Self::Resources,
        Self::Settings,
    ];

    pub const fn slug(self) -> &'static str {
        match self {
            Self::Workspace => "workspace",
            Self::Assistant => "assistant",
            Self::Images => "images",
            Self::Projects => "projects",
            Self::History => "history",
            Self::Models => "models",
            Self::Agents => "agents",
            Self::Tools => "tools",
            Self::Orchestration => "orchestration",
            Self::Resources => "resources",
            Self::Settings => "settings",
        }
    }

    pub fn from_slug(slug: &str) -> Option<Self> {
        match slug {
            "workspace" | "chat" => Some(Self::Workspace),
            "assistant" => Some(Self::Assistant),
            "images" => Some(Self::Images),
            "projects" => Some(Self::Projects),
            "history" => Some(Self::History),
            "models" => Some(Self::Models),
            "agents" => Some(Self::Agents),
            "tools" => Some(Self::Tools),
            "orchestration" => Some(Self::Orchestration),
            "resources" => Some(Self::Resources),
            "settings" => Some(Self::Settings),
            _ => None,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Workspace => "Chat",
            Self::Assistant => "Assistant",
            Self::Images => "Images",
            Self::Projects => "Projects",
            Self::History => "History",
            Self::Models => "Models",
            Self::Agents => "Agents",
            Self::Tools => "Tools",
            Self::Orchestration => "Orchestration",
            Self::Resources => "Resources",
            Self::Settings => "Settings",
        }
    }

    pub const fn is_studio_page(self) -> bool {
        matches!(
            self,
            Self::Models | Self::Agents | Self::Tools | Self::Orchestration | Self::Resources
        )
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ThemePref {
    #[default]
    Light,
    Dark,
    System,
}

impl ThemePref {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::System => "system",
        }
    }

    pub fn resolve_mode(self, cx: &App) -> ThemeMode {
        match self {
            Self::Light => ThemeMode::Light,
            Self::Dark => ThemeMode::Dark,
            Self::System => match cx.window_appearance() {
                gpui::WindowAppearance::Dark | gpui::WindowAppearance::VibrantDark => {
                    ThemeMode::Dark
                }
                _ => ThemeMode::Light,
            },
        }
    }
}

pub struct AppStore {
    pub page: PageId,
    pub theme: ThemePref,
    pub toasts: Vec<ToastItem>,
    pub sidebar_collapsed: bool,
    pub side_panel: bool,
    pub studio_nav_open: bool,
    pub vram_limit_gb: f64,
    pub ram_limit_gb: f64,
    next_toast_seq: u64,
}

impl Default for AppStore {
    fn default() -> Self {
        Self::new()
    }
}

impl AppStore {
    pub fn new() -> Self {
        let loaded = prefs::load_ui_prefs();
        Self {
            page: PageId::Workspace,
            theme: loaded.theme,
            toasts: Vec::new(),
            sidebar_collapsed: false,
            side_panel: loaded.side_panel,
            studio_nav_open: loaded.studio_nav_open,
            vram_limit_gb: 8.0,
            ram_limit_gb: 32.0,
            next_toast_seq: 1,
        }
    }

    pub fn apply_theme(pref: ThemePref, cx: &mut App) {
        let mode = pref.resolve_mode(cx);
        if OrqisTheme::try_global(cx).is_some() {
            OrqisTheme::set_mode(mode, cx);
        } else {
            OrqisTheme::install(mode, cx);
        }
    }

    pub fn set_page(&mut self, page: PageId, cx: &mut Context<Self>) {
        if self.page != page {
            self.page = page;
            cx.notify();
        }
    }

    pub fn set_sidebar_collapsed(&mut self, collapsed: bool, cx: &mut Context<Self>) {
        if self.sidebar_collapsed != collapsed {
            self.sidebar_collapsed = collapsed;
            cx.notify();
        }
    }

    pub fn toggle_side_panel(&mut self, cx: &mut Context<Self>) {
        self.side_panel = !self.side_panel;
        let val = self.side_panel;
        prefs::update_ui_prefs(|p| p.side_panel = val);
        cx.notify();
    }

    pub fn toggle_studio_nav(&mut self, cx: &mut Context<Self>) {
        let effective = self.studio_nav_open || self.page.is_studio_page();
        self.studio_nav_open = !effective;
        let val = self.studio_nav_open;
        prefs::update_ui_prefs(|p| p.studio_nav_open = val);
        cx.notify();
    }

    pub fn set_theme(&mut self, theme: ThemePref, cx: &mut Context<Self>) {
        self.theme = theme;
        prefs::update_ui_prefs(|p| p.theme = theme);
        let mode = theme.resolve_mode(cx);
        if OrqisTheme::try_global(cx).is_some() {
            OrqisTheme::set_mode(mode, cx);
        } else {
            OrqisTheme::install(mode, cx);
        }
        cx.notify();
    }

    pub fn set_budgets(&mut self, vram_gb: f64, ram_gb: f64, cx: &mut Context<Self>) {
        self.vram_limit_gb = vram_gb;
        self.ram_limit_gb = ram_gb;
        cx.notify();
    }

    pub fn toast(&mut self, msg: impl Into<String>, tone: ToastTone, cx: &mut Context<Self>) {
        let id_str = format!("toast-{}", self.next_toast_seq);
        self.next_toast_seq = self.next_toast_seq.wrapping_add(1);
        let id: SharedString = id_str.clone().into();
        let message: SharedString = msg.into().into();
        self.toasts.push(ToastItem {
            id: id.clone(),
            message,
            tone,
        });
        cx.notify();

        let delay = match tone {
            ToastTone::Ok => Duration::from_millis(3200),
            ToastTone::Error => Duration::from_millis(7000),
        };
        cx.spawn(async move |this, cx| {
            cx.background_executor().timer(delay).await;
            let _ = this.update(cx, |store, cx| {
                store.dismiss_toast(id.as_ref(), cx);
            });
        })
        .detach();
    }

    pub fn toast_ok(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        self.toast(msg, ToastTone::Ok, cx);
    }

    pub fn toast_error(&mut self, msg: impl Into<String>, cx: &mut Context<Self>) {
        self.toast(msg, ToastTone::Error, cx);
    }

    pub fn dismiss_toast(&mut self, id: &str, cx: &mut Context<Self>) {
        let before = self.toasts.len();
        self.toasts.retain(|t| t.id.as_ref() != id);
        if self.toasts.len() != before {
            cx.notify();
        }
    }
}
