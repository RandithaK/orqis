use gpui::{div, px, App, InteractiveElement as _, IntoElement, Styled, Window, WindowControlArea};
#[cfg(not(target_os = "macos"))]
use gpui::{CursorStyle, ParentElement, StatefulInteractiveElement as _};
#[cfg(not(target_os = "macos"))]
use orqis_ui_kit::{icon, rgb_u8, OrqisIcon, OrqisTheme};

use crate::stores::AppStores;

/// Frameless 40px drag strip with platform window controls. Pages carry their own titles.
#[derive(Clone)]
pub struct TitleBar {
    _stores: AppStores,
}

impl TitleBar {
    pub fn new(stores: AppStores) -> Self {
        Self { _stores: stores }
    }

    pub fn render(
        &self,
        #[cfg_attr(target_os = "macos", allow(unused_variables))] window: &mut Window,
        #[cfg_attr(target_os = "macos", allow(unused_variables))] cx: &mut App,
    ) -> impl IntoElement {
        let header = div()
            .id("orqis-titlebar")
            .window_control_area(WindowControlArea::Drag)
            .flex()
            .h(px(40.0))
            .w_full()
            .flex_shrink_0()
            .items_center()
            .justify_end();

        #[cfg(not(target_os = "macos"))]
        let header = {
            let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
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
