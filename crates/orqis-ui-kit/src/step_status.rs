use std::f32::consts::FRAC_PI_2;
use std::time::Duration;

use gpui::{
    canvas, div, point, px, App, IntoElement, ParentElement, PathBuilder, Pixels, RenderOnce,
    Styled, TimedTransformation, Transformation, Window,
};
use orqis_protocol::StepStatus;

use crate::icons::{icon, OrqisIcon};
use crate::theme::OrqisTheme;

/// Circular step status marker used in the execution plan and live workflow list.
#[derive(IntoElement)]
pub struct StepStatusMark {
    status: StepStatus,
    progress: f32,
    size: Pixels,
}

impl StepStatusMark {
    pub fn new(status: StepStatus) -> Self {
        Self {
            status,
            progress: 0.0,
            size: px(22.0),
        }
    }

    pub fn progress(mut self, progress: f32) -> Self {
        self.progress = progress;
        self
    }

    pub fn size(mut self, size: Pixels) -> Self {
        self.size = size;
        self
    }
}

impl RenderOnce for StepStatusMark {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        let size = self.size;
        let size_f = f32::from(size);
        let icon_size = px(size_f * 0.58);

        match self.status {
            StepStatus::Done => div()
                .flex()
                .size(size)
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(theme.brand)
                .child(icon(OrqisIcon::Check, icon_size, theme.on_brand))
                .into_any_element(),
            StepStatus::Loading => div()
                .flex()
                .size(size)
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .child(
                    icon(OrqisIcon::Loader2, size, theme.brand).with_timed_transformation(
                        TimedTransformation::rotation(
                            Duration::from_millis(900),
                            Transformation::default(),
                        ),
                    ),
                )
                .into_any_element(),
            StepStatus::Awaiting => div()
                .flex()
                .size(size)
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_2()
                .border_color(theme.warn.opacity(0.5))
                .bg(theme.warn_soft)
                .child(icon(OrqisIcon::Hand, px(size_f * 0.55), theme.warn))
                .into_any_element(),
            StepStatus::Failed => div()
                .flex()
                .size(size)
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(theme.danger)
                .child(icon(OrqisIcon::X, icon_size, gpui::white()))
                .into_any_element(),
            StepStatus::Skipped => div()
                .flex()
                .size(size)
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded_full()
                .border_2()
                .border_color(theme.border)
                .bg(theme.surface_2)
                .child(icon(OrqisIcon::Minus, px(size_f * 0.55), theme.faint))
                .into_any_element(),
            StepStatus::Cancelled => div()
                .flex()
                .size(size)
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(theme.danger_soft)
                .child(icon(OrqisIcon::X, icon_size, theme.danger))
                .into_any_element(),
            StepStatus::Running => {
                let frac = (self.progress / 100.0).clamp(0.06, 1.0);
                let brand = theme.brand;
                let track = theme.brand.opacity(0.25);
                canvas(
                    |_, _, _| {},
                    move |bounds, _, window, _| {
                        let center = bounds.center();
                        let r = (f32::from(bounds.size.width).min(f32::from(bounds.size.height))
                            / 2.0
                            - 2.0)
                            .max(2.0);
                        let segments = 32usize;

                        let mut bg_ring = PathBuilder::stroke(px(2.5));
                        for i in 0..=segments {
                            let a = (i as f32 / segments as f32) * std::f32::consts::TAU;
                            let pt = point(center.x + px(r * a.cos()), center.y + px(r * a.sin()));
                            if i == 0 {
                                bg_ring.move_to(pt);
                            } else {
                                bg_ring.line_to(pt);
                            }
                        }
                        if let Ok(path) = bg_ring.build() {
                            window.paint_path(path, track);
                        }

                        let arc_steps = ((segments as f32 * frac).ceil() as usize).max(2);
                        let mut fg_arc = PathBuilder::stroke(px(2.5));
                        for i in 0..=arc_steps {
                            let a = -FRAC_PI_2
                                + (i as f32 / arc_steps as f32) * std::f32::consts::TAU * frac;
                            let pt = point(center.x + px(r * a.cos()), center.y + px(r * a.sin()));
                            if i == 0 {
                                fg_arc.move_to(pt);
                            } else {
                                fg_arc.line_to(pt);
                            }
                        }
                        if let Ok(path) = fg_arc.build() {
                            window.paint_path(path, brand);
                        }
                    },
                )
                .size(size)
                .flex_shrink_0()
                .into_any_element()
            }
            StepStatus::Pending => div()
                .size(size)
                .flex_shrink_0()
                .rounded_full()
                .border_2()
                .border_color(theme.border)
                .bg(theme.surface)
                .into_any_element(),
        }
    }
}
