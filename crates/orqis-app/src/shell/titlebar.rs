use gpui::{
    div, prelude::FluentBuilder as _, px, App, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement, SharedString, Styled, Window, WindowControlArea,
};
#[cfg(not(target_os = "macos"))]
use gpui::{CursorStyle, StatefulInteractiveElement as _};
#[cfg(not(target_os = "macos"))]
use orqis_ui_kit::rgb_u8;
use orqis_ui_kit::{icon, OrqisIcon, OrqisTheme};

use crate::stores::{AppStores, PageId, WorkspaceMode};

/// Frameless 48px draggable titlebar with page breadcrumb and platform window controls.
#[derive(Clone)]
pub struct TitleBar {
    stores: AppStores,
}

impl TitleBar {
    pub fn new(stores: AppStores) -> Self {
        Self { stores }
    }

    pub fn breadcrumb_parts(&self, cx: &App) -> (SharedString, Option<SharedString>) {
        let page = self.stores.app.read(cx).page;
        if page != PageId::Workspace {
            return (page.label().into(), None);
        }

        let live = self.stores.connection.read(cx).is_live();
        let run_store = self.stores.run.read(cx);
        let crumb = if live && run_store.mode != WorkspaceMode::Autonomous {
            let title = self.stores.chat.read(cx).title.trim().to_string();
            if title.is_empty() {
                None
            } else {
                Some(SharedString::from(title))
            }
        } else {
            run_store
                .active_run()
                .map(|r| r.title.trim())
                .filter(|t| !t.is_empty())
                .map(|t| SharedString::from(t.to_string()))
        };
        (page.label().into(), crumb)
    }

    pub fn render(
        &self,
        #[cfg_attr(target_os = "macos", allow(unused_variables))] window: &mut Window,
        cx: &mut App,
    ) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        let page = self.stores.app.read(cx).page;
        let (root_label, sub_crumb) = self.breadcrumb_parts(cx);
        let is_workspace = page == PageId::Workspace;

        let nav = div()
            .flex()
            .min_w_0()
            .items_center()
            .gap_2()
            .text_size(px(13.5))
            .child(
                div()
                    .when(is_workspace, |el| el.text_color(theme.muted))
                    .when(!is_workspace, |el| {
                        el.font_weight(FontWeight::MEDIUM).text_color(theme.text)
                    })
                    .child(root_label),
            )
            .when_some(sub_crumb, |el, crumb| {
                el.child(icon(OrqisIcon::ChevronRight, px(14.0), theme.faint))
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .child(crumb),
                    )
            });

        let header = div()
            .id("orqis-titlebar")
            .window_control_area(WindowControlArea::Drag)
            .flex()
            .h(px(48.0))
            .w_full()
            .flex_shrink_0()
            .items_center()
            .pl_8()
            .child(nav)
            .child(div().flex_1());

        #[cfg(not(target_os = "macos"))]
        let header = {
            let maximized = window.is_maximized();
            let hover_bg = theme.surface_3;
            let close_hover = rgb_u8(0xe8, 0x11, 0x23);
            let fg = theme.text.opacity(0.8);

            let controls = div()
                .flex()
                .h_full()
                .flex_shrink_0()
                .child(
                    div()
                        .id("titlebar-min-btn")
                        .window_control_area(WindowControlArea::Min)
                        .flex()
                        .h_full()
                        .w(px(48.0))
                        .items_center()
                        .justify_center()
                        .cursor(CursorStyle::PointingHand)
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(|_, window, _| {
                            window.minimize_window();
                        })
                        .child(icon(OrqisIcon::Minus, px(16.0), fg)),
                )
                .child(
                    div()
                        .id("titlebar-max-btn")
                        .window_control_area(WindowControlArea::Max)
                        .flex()
                        .h_full()
                        .w(px(48.0))
                        .items_center()
                        .justify_center()
                        .cursor(CursorStyle::PointingHand)
                        .hover(move |s| s.bg(hover_bg))
                        .on_click(|_, window, _| {
                            window.zoom_window();
                        })
                        .child(icon(
                            if maximized {
                                OrqisIcon::Copy
                            } else {
                                OrqisIcon::Square
                            },
                            px(14.0),
                            fg,
                        )),
                )
                .child(
                    div()
                        .id("titlebar-close-btn")
                        .window_control_area(WindowControlArea::Close)
                        .flex()
                        .h_full()
                        .w(px(48.0))
                        .items_center()
                        .justify_center()
                        .cursor(CursorStyle::PointingHand)
                        .hover(move |s| s.bg(close_hover).text_color(gpui::white()))
                        .on_click(|_, window, _| {
                            window.remove_window();
                        })
                        .child(icon(OrqisIcon::X, px(17.0), fg)),
                );

            header.child(controls)
        };

        header
    }
}
