use gpui::{
    div, prelude::FluentBuilder as _, px, App, CursorStyle, ElementId, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, Window, WindowControlArea,
};
use orqis_protocol::RunStatus;
use orqis_ui_kit::{card_shadow, icon, logo_mark, OrqisIcon, OrqisTheme, ScrollableElement as _};

use crate::stores::{AppStores, ConnectionStatus, PageId, WorkspaceMode};

struct NavItem {
    id: PageId,
    label: &'static str,
    icon: OrqisIcon,
}

const MAIN_NAV: [NavItem; 5] = [
    NavItem {
        id: PageId::Workspace,
        label: "Chat",
        icon: OrqisIcon::MessageSquareText,
    },
    NavItem {
        id: PageId::Assistant,
        label: "Assistant",
        icon: OrqisIcon::Mic,
    },
    NavItem {
        id: PageId::Images,
        label: "Images",
        icon: OrqisIcon::ImageIcon,
    },
    NavItem {
        id: PageId::Projects,
        label: "Projects",
        icon: OrqisIcon::FolderClosed,
    },
    NavItem {
        id: PageId::History,
        label: "History",
        icon: OrqisIcon::History,
    },
];

/// Configuration and monitoring pages: tucked into a collapsible Studio group until needed.
const STUDIO_NAV: [NavItem; 5] = [
    NavItem {
        id: PageId::Models,
        label: "Models",
        icon: OrqisIcon::Box,
    },
    NavItem {
        id: PageId::Agents,
        label: "Agents",
        icon: OrqisIcon::Bot,
    },
    NavItem {
        id: PageId::Tools,
        label: "Tools",
        icon: OrqisIcon::Wrench,
    },
    NavItem {
        id: PageId::Orchestration,
        label: "Orchestration",
        icon: OrqisIcon::Network,
    },
    NavItem {
        id: PageId::Resources,
        label: "Resources",
        icon: OrqisIcon::ChartColumn,
    },
];

const SETTINGS_NAV: NavItem = NavItem {
    id: PageId::Settings,
    label: "Settings",
    icon: OrqisIcon::Settings,
};

/// Primary left navigation rail (`224px`–`248px`) + collapsible Studio section + live engine status.
#[derive(Clone)]
pub struct Sidebar {
    stores: AppStores,
}

impl Sidebar {
    pub fn new(stores: AppStores) -> Self {
        Self { stores }
    }

    pub fn render(&self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        let app_state = self.stores.app.read(cx);
        let active_page = app_state.page;
        let show_studio = app_state.studio_nav_open || active_page.is_studio_page();
        let run_status = self.stores.run.read(cx).active_run().map(|r| r.status);
        let live = self.stores.connection.read(cx).is_live();
        let streaming = self.stores.chat.read(cx).active_message_id.is_some();
        let conn = self.stores.connection.read(cx);
        let conn_status = conn.status;
        let conn_version = conn.version.clone();

        let width = if window.viewport_size().width >= px(1280.0) {
            px(248.0)
        } else {
            px(224.0)
        };

        let stores_new_chat = self.stores.clone();
        let new_chat_hover = theme.surface_2;
        let new_chat_btn = div()
            .id("sidebar-new-chat")
            .mb_2()
            .flex()
            .h(px(36.0))
            .w_full()
            .items_center()
            .gap_3()
            .rounded(px(12.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .px_3()
            .text_size(px(13.5))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.text)
            .when(streaming, |el| el.opacity(0.45))
            .when(!streaming, |el| {
                el.cursor(CursorStyle::PointingHand)
                    .hover(move |s| s.bg(new_chat_hover))
                    .on_click(move |_, _, cx| {
                        stores_new_chat.run.update(cx, |run, cx| {
                            run.set_mode(WorkspaceMode::Chat, cx);
                        });
                        if live {
                            let st_chat = stores_new_chat.clone();
                            stores_new_chat.chat.update(cx, |chat, cx| {
                                chat.new_chat(&st_chat, cx);
                            });
                        }
                        stores_new_chat.app.update(cx, |app, cx| {
                            app.set_page(PageId::Workspace, cx);
                        });
                    })
            })
            .child(icon(
                OrqisIcon::MessageSquarePlus,
                px(17.0),
                theme.brand_ink,
            ))
            .child("New chat");

        let stores_toggle = self.stores.clone();
        let studio_toggle_hover = theme.surface_2;
        let studio_toggle = div()
            .id("sidebar-studio-toggle")
            .mt_3()
            .flex()
            .h(px(30.0))
            .w_full()
            .cursor(CursorStyle::PointingHand)
            .items_center()
            .justify_between()
            .rounded(px(10.0))
            .px_3()
            .text_size(px(11.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.faint)
            .hover(move |s| s.bg(studio_toggle_hover).text_color(theme.muted))
            .on_click(move |_, _, cx| {
                stores_toggle.app.update(cx, |app, cx| {
                    app.toggle_studio_nav(cx);
                });
            })
            .child("STUDIO")
            .child(icon(
                if show_studio {
                    OrqisIcon::ChevronDown
                } else {
                    OrqisIcon::ChevronRight
                },
                px(14.0),
                theme.faint,
            ));

        let mut nav = div()
            .id("sidebar-nav")
            .flex_1()
            .min_h_0()
            .overflow_y_scrollbar()
            .flex()
            .flex_col()
            .gap(px(1.0))
            .px_3()
            .py_2()
            .child(new_chat_btn);

        for item in &MAIN_NAV {
            nav = nav.child(self.render_nav_item(item, active_page == item.id, run_status, &theme));
        }

        nav = nav.child(studio_toggle);

        if show_studio {
            for item in &STUDIO_NAV {
                nav = nav.child(self.render_nav_item(
                    item,
                    active_page == item.id,
                    run_status,
                    &theme,
                ));
            }
        }

        let brand_header = div()
            .id("sidebar-brand-header")
            .window_control_area(WindowControlArea::Drag)
            .flex()
            .items_center()
            .gap(px(10.0))
            .px_5()
            .pb_4()
            .pt_4()
            .child(logo_mark(px(36.0), theme.brand))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .text_size(px(17.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child("Orqis Studio"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.muted)
                            .child("Local Multi-Agent AI"),
                    ),
            );

        div()
            .id("orqis-sidebar")
            .w(width)
            .h_full()
            .flex_shrink_0()
            .flex()
            .flex_col()
            .border_r_1()
            .border_color(theme.border)
            .bg(theme.surface.opacity(0.6))
            .child(brand_header)
            .child(div().mx_4().border_t_1().border_color(theme.border))
            .child(nav)
            .child(div().px_3().pb_1().child(self.render_nav_item(
                &SETTINGS_NAV,
                active_page == PageId::Settings,
                run_status,
                &theme,
            )))
            .child(div().p_3().child(render_engine_status(
                conn_status,
                conn_version.as_deref(),
                &theme,
            )))
    }

    fn render_nav_item(
        &self,
        item: &NavItem,
        active: bool,
        run_status: Option<RunStatus>,
        theme: &OrqisTheme,
    ) -> impl IntoElement {
        let stores = self.stores.clone();
        let target = item.id;
        let icon_color = if active { theme.brand_ink } else { theme.muted };
        let label_color = if active {
            theme.text
        } else {
            theme.text.opacity(0.85)
        };
        let hover_bg = theme.surface_2;
        let show_run_dot = item.id == PageId::Workspace
            && matches!(
                run_status,
                Some(RunStatus::Running | RunStatus::Awaiting | RunStatus::Planning)
            );
        let dot_color = match run_status {
            Some(RunStatus::Awaiting) => theme.warn,
            _ => theme.brand,
        };

        let mut btn = div()
            .id(ElementId::Name(
                format!("sidebar-nav-{}", item.id.slug()).into(),
            ))
            .flex()
            .h(px(36.0))
            .w_full()
            .items_center()
            .gap_3()
            .rounded(px(12.0))
            .px_3()
            .text_size(px(13.5))
            .cursor(CursorStyle::PointingHand)
            .on_click(move |_, _, cx| {
                stores.app.update(cx, |app, cx| {
                    app.set_page(target, cx);
                });
            })
            .child(icon(item.icon, px(19.0), icon_color))
            .child(
                div()
                    .flex_1()
                    .truncate()
                    .text_color(label_color)
                    .when(active, |el| el.font_weight(FontWeight::MEDIUM))
                    .child(item.label),
            );

        if active {
            btn = btn.bg(theme.brand_soft);
        } else {
            btn = btn.hover(move |s| s.bg(hover_bg));
        }

        if show_run_dot {
            btn = btn.child(div().size(px(8.0)).rounded_full().bg(dot_color));
        }

        btn
    }
}

pub fn engine_status_copy(
    status: ConnectionStatus,
    version: Option<&str>,
) -> (SharedString, SharedString) {
    match status {
        ConnectionStatus::Live => {
            let label = match version.filter(|v| !v.trim().is_empty()) {
                Some(v) => format!("Live · v{v}"),
                None => "Engine connected".to_string(),
            };
            (label.into(), "Everything runs on this computer".into())
        }
        ConnectionStatus::Connecting => ("Connecting…".into(), "Starting the local engine".into()),
        ConnectionStatus::Disconnected => (
            "Engine offline".into(),
            "Waiting for the local engine".into(),
        ),
    }
}

fn render_engine_status(
    status: ConnectionStatus,
    version: Option<&str>,
    theme: &OrqisTheme,
) -> impl IntoElement {
    let (label, hint) = engine_status_copy(status, version);
    let dot_color = match status {
        ConnectionStatus::Live => theme.brand,
        ConnectionStatus::Connecting => theme.faint,
        ConnectionStatus::Disconnected => theme.warn,
    };

    div()
        .id("sidebar-engine-status")
        .rounded(px(16.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface)
        .px(px(14.0))
        .py(px(10.0))
        .shadow(card_shadow())
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(13.5))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text)
                .child(
                    div()
                        .size(px(10.0))
                        .flex_shrink_0()
                        .rounded_full()
                        .bg(dot_color),
                )
                .child(div().truncate().child(label)),
        )
        .child(
            div()
                .mt(px(2.0))
                .pl(px(18.0))
                .text_size(px(12.0))
                .text_color(theme.muted)
                .child(hint),
        )
}
