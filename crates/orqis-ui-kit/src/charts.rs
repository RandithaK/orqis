use std::cell::Cell;
use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    canvas, div, fill, font, point, prelude::FluentBuilder as _, px, size, App, Bounds, FontWeight,
    Hsla, InteractiveElement as _, IntoElement, LineCap, LineJoin, ParentElement, PathBuilder,
    Pixels, Point, RenderOnce, SharedString, StatefulInteractiveElement as _, Styled, TextAlign,
    TextRun, Window,
};

use crate::primitives::{card_shadow, pop_shadow};
use crate::theme::{OrqisTheme, FONT_SANS};

fn active_theme(cx: &App) -> OrqisTheme {
    OrqisTheme::try_global(cx).cloned().unwrap_or_default()
}

#[derive(Clone, Copy)]
enum CanvasTextAlign {
    Left,
    Center,
    Right,
}

#[derive(Clone, Copy)]
struct CanvasTextStyle {
    size: Pixels,
    color: Hsla,
    weight: FontWeight,
    align: CanvasTextAlign,
}

fn paint_canvas_text(
    text: impl Into<SharedString>,
    origin: Point<Pixels>,
    style: CanvasTextStyle,
    window: &mut Window,
    cx: &mut App,
) {
    let s: SharedString = text.into();
    if s.is_empty() {
        return;
    }
    let mut f = font(FONT_SANS);
    f.weight = style.weight;
    let run = TextRun {
        len: s.len(),
        font: f,
        color: style.color,
        background_color: None,
        underline: None,
        strikethrough: None,
    };
    let shaped = window.text_system().shape_line(s, style.size, &[run], None);
    let mut draw_origin = origin;
    match style.align {
        CanvasTextAlign::Left => {}
        CanvasTextAlign::Center => draw_origin.x -= shaped.width * 0.5,
        CanvasTextAlign::Right => draw_origin.x -= shaped.width,
    }
    let _ = shaped.paint(
        draw_origin,
        style.size * 1.25,
        TextAlign::Left,
        None,
        window,
        cx,
    );
}

fn paint_circle(
    center: Point<Pixels>,
    radius: f32,
    fill_color: Hsla,
    stroke_color: Option<(Hsla, f32)>,
    window: &mut Window,
) {
    let steps = 20usize;
    let mut pb = PathBuilder::fill();
    for i in 0..=steps {
        let a = (i as f32 / steps as f32) * std::f32::consts::TAU;
        let pt = point(
            center.x + px(radius * a.cos()),
            center.y + px(radius * a.sin()),
        );
        if i == 0 {
            pb.move_to(pt);
        } else {
            pb.line_to(pt);
        }
    }
    pb.close();
    if let Ok(path) = pb.build() {
        window.paint_path(path, fill_color);
    }
    if let Some((sc, sw)) = stroke_color {
        let mut ring = PathBuilder::stroke(px(sw));
        for i in 0..=steps {
            let a = (i as f32 / steps as f32) * std::f32::consts::TAU;
            let pt = point(
                center.x + px(radius * a.cos()),
                center.y + px(radius * a.sin()),
            );
            if i == 0 {
                ring.move_to(pt);
            } else {
                ring.line_to(pt);
            }
        }
        ring.close();
        if let Ok(path) = ring.build() {
            window.paint_path(path, sc);
        }
    }
}

fn format_tick(v: f64) -> String {
    if (v - v.round()).abs() < 1e-6 {
        format!("{}", v.round() as i64)
    } else {
        format!("{v:.1}")
    }
}

fn chart_tooltip(
    x: f32,
    y: f32,
    chart_width: f32,
    primary: SharedString,
    secondary: SharedString,
    theme: &OrqisTheme,
) -> gpui::Div {
    let max_left = (chart_width - 150.0).max(0.0);
    let left = (x + 12.0).clamp(0.0, max_left);
    let top = (y - 10.0).max(0.0);
    div()
        .absolute()
        .left(px(left))
        .top(px(top))
        .min_w(px(120.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface)
        .px(px(10.0))
        .py(px(6.0))
        .text_size(px(12.0))
        .shadow(pop_shadow())
        .child(
            div()
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text)
                .child(primary),
        )
        .child(div().text_color(theme.muted).child(secondary))
}

// ===============================================================================================
// LineChart
// ===============================================================================================

#[derive(IntoElement)]
pub struct LineChart {
    id: gpui::ElementId,
    values: Vec<f64>,
    max: f64,
    height: Pixels,
    unit: SharedString,
    digits: usize,
    seconds_per_point: f64,
    label: SharedString,
}

impl LineChart {
    pub fn new(
        id: impl Into<gpui::ElementId>,
        values: Vec<f64>,
        max: f64,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            values,
            max: max.max(1e-6),
            height: px(120.0),
            unit: SharedString::default(),
            digits: 0,
            seconds_per_point: 1.0,
            label: label.into(),
        }
    }

    pub fn height(mut self, height: Pixels) -> Self {
        self.height = height;
        self
    }

    pub fn unit(mut self, unit: impl Into<SharedString>) -> Self {
        self.unit = unit.into();
        self
    }

    pub fn digits(mut self, digits: usize) -> Self {
        self.digits = digits;
        self
    }

    pub fn seconds_per_point(mut self, seconds_per_point: f64) -> Self {
        self.seconds_per_point = seconds_per_point;
        self
    }
}

impl RenderOnce for LineChart {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = active_theme(cx);
        let hover_state = window.use_keyed_state(
            gpui::ElementId::NamedChild(Arc::new(self.id.clone()), "hover".into()),
            cx,
            |_, _| Option::<usize>::None,
        );
        let bounds_cell = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let hover_idx = *hover_state.read(cx);

        let pad_l = 34.0_f32;
        let pad_b = 18.0_f32;
        let pad_t = 6.0_f32;
        let n = self.values.len();
        let max_v = self.max;
        let height_f = f32::from(self.height);
        let h = (height_f - pad_b - pad_t).max(1.0);
        let span = ((n.saturating_sub(1)) as f64 * self.seconds_per_point).round() as i64;

        let values_draw = self.values.clone();
        let bounds_for_canvas = bounds_cell.clone();
        let theme_draw = theme.clone();

        let chart_canvas = canvas(
            move |bounds, _, _| {
                bounds_for_canvas.set(bounds);
                bounds
            },
            move |bounds, _, window, cx| {
                let width = f32::from(bounds.size.width);
                if width <= pad_l + 2.0 {
                    return;
                }
                let ox = f32::from(bounds.origin.x);
                let oy = f32::from(bounds.origin.y);
                let w = (width - pad_l).max(1.0);

                let x_at = |i: usize| -> f32 {
                    ox + pad_l
                        + if n <= 1 {
                            0.0
                        } else {
                            (i as f32 / (n - 1) as f32) * w
                        }
                };
                let y_at = |v: f64| -> f32 {
                    let frac = (v.min(max_v).max(0.0) / max_v) as f32;
                    oy + pad_t + h - frac * h
                };

                for frac in [0.0_f64, 0.5, 1.0] {
                    let tick = frac * max_v;
                    let y = y_at(tick);
                    let line_color = if frac == 0.0 {
                        theme_draw.axis
                    } else {
                        theme_draw.grid
                    };
                    window.paint_quad(fill(
                        Bounds::new(point(px(ox + pad_l), px(y)), size(px(w), px(1.0))),
                        line_color,
                    ));
                    paint_canvas_text(
                        format_tick(tick),
                        point(px(ox + pad_l - 6.0), px(y - 6.0)),
                        CanvasTextStyle {
                            size: px(10.0),
                            color: theme_draw.faint,
                            weight: FontWeight::NORMAL,
                            align: CanvasTextAlign::Right,
                        },
                        window,
                        cx,
                    );
                }

                paint_canvas_text(
                    format!("-{span}s"),
                    point(px(ox + pad_l), px(oy + height_f - 14.0)),
                    CanvasTextStyle {
                        size: px(10.0),
                        color: theme_draw.faint,
                        weight: FontWeight::NORMAL,
                        align: CanvasTextAlign::Left,
                    },
                    window,
                    cx,
                );
                paint_canvas_text(
                    "now",
                    point(px(ox + width), px(oy + height_f - 14.0)),
                    CanvasTextStyle {
                        size: px(10.0),
                        color: theme_draw.faint,
                        weight: FontWeight::NORMAL,
                        align: CanvasTextAlign::Right,
                    },
                    window,
                    cx,
                );

                if n >= 2 {
                    let mut area = PathBuilder::fill();
                    for (i, &v) in values_draw.iter().enumerate() {
                        let pt = point(px(x_at(i)), px(y_at(v)));
                        if i == 0 {
                            area.move_to(pt);
                        } else {
                            area.line_to(pt);
                        }
                    }
                    area.line_to(point(px(x_at(n - 1)), px(oy + pad_t + h)));
                    area.line_to(point(px(x_at(0)), px(oy + pad_t + h)));
                    area.close();
                    if let Ok(path) = area.build() {
                        window.paint_path(path, theme_draw.brand.opacity(0.08));
                    }

                    let mut line = PathBuilder::stroke(px(2.0));
                    line.style = gpui::PathStyle::Stroke(gpui::StrokeOptions {
                        line_width: 2.0,
                        line_cap: LineCap::Round,
                        line_join: LineJoin::Round,
                        ..Default::default()
                    });
                    for (i, &v) in values_draw.iter().enumerate() {
                        let pt = point(px(x_at(i)), px(y_at(v)));
                        if i == 0 {
                            line.move_to(pt);
                        } else {
                            line.line_to(pt);
                        }
                    }
                    if let Ok(path) = line.build() {
                        window.paint_path(path, theme_draw.brand);
                    }
                } else if n == 1 {
                    paint_circle(
                        point(px(x_at(0)), px(y_at(values_draw[0]))),
                        3.0,
                        theme_draw.brand,
                        None,
                        window,
                    );
                }

                if let Some(hi) = hover_idx.filter(|&i| i < n) {
                    let hx = x_at(hi);
                    let hy = y_at(values_draw[hi]);
                    window.paint_quad(fill(
                        Bounds::new(point(px(hx), px(oy + pad_t)), size(px(1.0), px(h))),
                        theme_draw.axis,
                    ));
                    paint_circle(
                        point(px(hx), px(hy)),
                        4.0,
                        theme_draw.brand,
                        Some((theme_draw.surface, 2.0)),
                        window,
                    );
                }
            },
        )
        .size_full();

        let tooltip = hover_idx.and_then(|hi| {
            let v = *self.values.get(hi)?;
            let b = bounds_cell.get();
            let width = f32::from(b.size.width).max(200.0);
            let w = (width - pad_l).max(1.0);
            let hx = pad_l
                + if n <= 1 {
                    0.0
                } else {
                    (hi as f32 / (n - 1) as f32) * w
                };
            let frac = (v.min(max_v).max(0.0) / max_v) as f32;
            let hy = pad_t + h - frac * h;
            let when = if hi + 1 == n {
                "now".to_string()
            } else {
                let ago = ((n - 1 - hi) as f64 * self.seconds_per_point).round() as i64;
                format!("{ago}s ago")
            };
            Some(chart_tooltip(
                hx,
                hy,
                width,
                format!("{v:.digits$}{unit}", digits = self.digits, unit = self.unit).into(),
                format!("{} · {when}", self.label).into(),
                &theme,
            ))
        });

        let hover_move = hover_state.clone();
        let hover_leave = hover_state;
        let bounds_for_move = bounds_cell;

        div()
            .id(self.id)
            .relative()
            .w_full()
            .h(self.height)
            .on_mouse_move(move |ev, _, cx| {
                let b = bounds_for_move.get();
                let w = (f32::from(b.size.width) - pad_l).max(0.0);
                let x = f32::from(ev.position.x) - f32::from(b.origin.x) - pad_l;
                let next = if x < 0.0 || w <= 0.0 || n == 0 {
                    None
                } else if n == 1 {
                    Some(0)
                } else {
                    let idx = ((x / w) * (n - 1) as f32).round() as isize;
                    Some(idx.clamp(0, (n - 1) as isize) as usize)
                };
                if *hover_move.read(cx) != next {
                    hover_move.update(cx, |s, cx| {
                        *s = next;
                        cx.notify();
                    });
                }
            })
            .on_hover(move |hovered, _, cx| {
                if !hovered && hover_leave.read(cx).is_some() {
                    hover_leave.update(cx, |s, cx| {
                        *s = None;
                        cx.notify();
                    });
                }
            })
            .child(chart_canvas)
            .when_some(tooltip, |el, tip| el.child(tip))
    }
}

// ===============================================================================================
// BarChart
// ===============================================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct BarDatum {
    pub label: SharedString,
    pub value: f64,
}

impl BarDatum {
    pub fn new(label: impl Into<SharedString>, value: f64) -> Self {
        Self {
            label: label.into(),
            value,
        }
    }
}

#[derive(IntoElement)]
pub struct BarChart {
    id: gpui::ElementId,
    data: Vec<BarDatum>,
    height: Pixels,
    unit: SharedString,
    label: SharedString,
}

impl BarChart {
    pub fn new(
        id: impl Into<gpui::ElementId>,
        data: Vec<BarDatum>,
        label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            data,
            height: px(220.0),
            unit: SharedString::default(),
            label: label.into(),
        }
    }

    pub fn height(mut self, height: Pixels) -> Self {
        self.height = height;
        self
    }

    pub fn unit(mut self, unit: impl Into<SharedString>) -> Self {
        self.unit = unit.into();
        self
    }
}

impl RenderOnce for BarChart {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = active_theme(cx);
        let hover_state = window.use_keyed_state(
            gpui::ElementId::NamedChild(Arc::new(self.id.clone()), "hover".into()),
            cx,
            |_, _| Option::<usize>::None,
        );
        let bounds_cell = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let hover_idx = *hover_state.read(cx);

        let pad_l = 36.0_f32;
        let pad_b = 22.0_f32;
        let pad_t = 14.0_f32;
        let height_f = f32::from(self.height);
        let h = (height_f - pad_b - pad_t).max(1.0);
        let raw_max = self.data.iter().map(|d| d.value).fold(0.0_f64, f64::max);
        let max_v = ((raw_max / 50.0).ceil() * 50.0).max(50.0);
        let top_idx = self
            .data
            .iter()
            .enumerate()
            .max_by(|(_, a), (_, b)| a.value.total_cmp(&b.value))
            .map(|(i, _)| i);

        let data_draw = self.data.clone();
        let unit_draw = self.unit.clone();
        let bounds_for_canvas = bounds_cell.clone();
        let theme_draw = theme.clone();

        let chart_canvas = canvas(
            move |bounds, _, _| {
                bounds_for_canvas.set(bounds);
                bounds
            },
            move |bounds, _, window, cx| {
                let width = f32::from(bounds.size.width);
                if width <= pad_l + 2.0 || data_draw.is_empty() {
                    return;
                }
                let ox = f32::from(bounds.origin.x);
                let oy = f32::from(bounds.origin.y);
                let w = (width - pad_l).max(1.0);
                let y_at = |v: f64| -> f32 {
                    let frac = (v / max_v).clamp(0.0, 1.0) as f32;
                    oy + pad_t + h - frac * h
                };

                for frac in [0.0_f64, 0.5, 1.0] {
                    let tick = frac * max_v;
                    let y = y_at(tick);
                    let line_color = if frac == 0.0 {
                        theme_draw.axis
                    } else {
                        theme_draw.grid
                    };
                    window.paint_quad(fill(
                        Bounds::new(point(px(ox + pad_l), px(y)), size(px(w), px(1.0))),
                        line_color,
                    ));
                    paint_canvas_text(
                        format_tick(tick),
                        point(px(ox + pad_l - 6.0), px(y - 6.0)),
                        CanvasTextStyle {
                            size: px(10.0),
                            color: theme_draw.faint,
                            weight: FontWeight::NORMAL,
                            align: CanvasTextAlign::Right,
                        },
                        window,
                        cx,
                    );
                }

                let slot = w / data_draw.len() as f32;
                let bar_w = (slot * 0.6).clamp(2.0, 36.0);
                let bottom_y = oy + pad_t + h;

                for (i, d) in data_draw.iter().enumerate() {
                    let x = ox + pad_l + slot * i as f32 + (slot - bar_w) * 0.5;
                    let y = y_at(d.value);
                    let bh = (bottom_y - y).max(0.0);
                    let r = bh.min(4.0);
                    let alpha = if hover_idx.is_none() || hover_idx == Some(i) {
                        1.0
                    } else {
                        0.55
                    };

                    if bh > 0.5 {
                        let mut pb = PathBuilder::fill();
                        pb.move_to(point(px(x), px(bottom_y)));
                        pb.line_to(point(px(x), px(y + r)));
                        pb.curve_to(point(px(x + r), px(y)), point(px(x), px(y)));
                        pb.line_to(point(px(x + bar_w - r), px(y)));
                        pb.curve_to(point(px(x + bar_w), px(y + r)), point(px(x + bar_w), px(y)));
                        pb.line_to(point(px(x + bar_w), px(bottom_y)));
                        pb.close();
                        if let Ok(path) = pb.build() {
                            window.paint_path(path, theme_draw.brand.opacity(alpha));
                        }
                    }

                    paint_canvas_text(
                        d.label.clone(),
                        point(px(x + bar_w * 0.5), px(oy + height_f - 16.0)),
                        CanvasTextStyle {
                            size: px(10.5),
                            color: theme_draw.muted,
                            weight: FontWeight::NORMAL,
                            align: CanvasTextAlign::Center,
                        },
                        window,
                        cx,
                    );

                    if top_idx == Some(i) {
                        paint_canvas_text(
                            format!("{}{}", format_tick(d.value), unit_draw),
                            point(px(x + bar_w * 0.5), px(y - 16.0)),
                            CanvasTextStyle {
                                size: px(10.5),
                                color: theme_draw.text,
                                weight: FontWeight::MEDIUM,
                                align: CanvasTextAlign::Center,
                            },
                            window,
                            cx,
                        );
                    }
                }
            },
        )
        .size_full();

        let tooltip = hover_idx.and_then(|hi| {
            let d = self.data.get(hi)?;
            let b = bounds_cell.get();
            let width = f32::from(b.size.width).max(200.0);
            let slot = (width - pad_l).max(1.0) / self.data.len().max(1) as f32;
            let hx = pad_l + slot * hi as f32 + slot * 0.5;
            let hy = pad_t + h - (d.value / max_v).clamp(0.0, 1.0) as f32 * h;
            let subtitle: SharedString = if self.label.is_empty() {
                d.label.clone()
            } else {
                format!("{} · {}", self.label, d.label).into()
            };
            Some(chart_tooltip(
                hx,
                hy,
                width,
                format!("{}{}", format_tick(d.value), self.unit).into(),
                subtitle,
                &theme,
            ))
        });

        let count = self.data.len();
        let hover_move = hover_state.clone();
        let hover_leave = hover_state;
        let bounds_for_move = bounds_cell;

        div()
            .id(self.id)
            .relative()
            .w_full()
            .h(self.height)
            .on_mouse_move(move |ev, _, cx| {
                let b = bounds_for_move.get();
                let w = (f32::from(b.size.width) - pad_l).max(0.0);
                let x = f32::from(ev.position.x) - f32::from(b.origin.x) - pad_l;
                let next = if x < 0.0 || w <= 0.0 || count == 0 {
                    None
                } else {
                    let slot = w / count as f32;
                    let idx = (x / slot).floor() as isize;
                    Some(idx.clamp(0, (count - 1) as isize) as usize)
                };
                if *hover_move.read(cx) != next {
                    hover_move.update(cx, |s, cx| {
                        *s = next;
                        cx.notify();
                    });
                }
            })
            .on_hover(move |hovered, _, cx| {
                if !hovered && hover_leave.read(cx).is_some() {
                    hover_leave.update(cx, |s, cx| {
                        *s = None;
                        cx.notify();
                    });
                }
            })
            .child(chart_canvas)
            .when_some(tooltip, |el, tip| el.child(tip))
    }
}

// ===============================================================================================
// ScatterChart
// ===============================================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct ScatterPoint {
    pub x: f64,
    pub y: f64,
    pub label: SharedString,
}

impl ScatterPoint {
    pub fn new(x: f64, y: f64, label: impl Into<SharedString>) -> Self {
        Self {
            x,
            y,
            label: label.into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct ScatterSeries {
    pub name: SharedString,
    pub color: Hsla,
    pub points: Vec<ScatterPoint>,
}

impl ScatterSeries {
    pub fn new(name: impl Into<SharedString>, color: Hsla, points: Vec<ScatterPoint>) -> Self {
        Self {
            name: name.into(),
            color,
            points,
        }
    }
}

#[derive(IntoElement)]
pub struct ScatterChart {
    id: gpui::ElementId,
    series: Vec<ScatterSeries>,
    x_label: SharedString,
    y_label: SharedString,
    height: Pixels,
    x_unit: SharedString,
    y_unit: SharedString,
}

impl ScatterChart {
    pub fn new(
        id: impl Into<gpui::ElementId>,
        series: Vec<ScatterSeries>,
        x_label: impl Into<SharedString>,
        y_label: impl Into<SharedString>,
    ) -> Self {
        Self {
            id: id.into(),
            series,
            x_label: x_label.into(),
            y_label: y_label.into(),
            height: px(280.0),
            x_unit: SharedString::default(),
            y_unit: SharedString::default(),
        }
    }

    pub fn height(mut self, height: Pixels) -> Self {
        self.height = height;
        self
    }

    pub fn x_unit(mut self, unit: impl Into<SharedString>) -> Self {
        self.x_unit = unit.into();
        self
    }

    pub fn y_unit(mut self, unit: impl Into<SharedString>) -> Self {
        self.y_unit = unit.into();
        self
    }
}

impl RenderOnce for ScatterChart {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = active_theme(cx);
        let hover_state = window.use_keyed_state(
            gpui::ElementId::NamedChild(Arc::new(self.id.clone()), "hover".into()),
            cx,
            |_, _| Option::<(usize, usize)>::None,
        );
        let bounds_cell = Rc::new(Cell::new(Bounds::<Pixels>::default()));
        let hover_pt = *hover_state.read(cx);

        let pad_l = 44.0_f32;
        let pad_b = 34.0_f32;
        let pad_t = 10.0_f32;
        let pad_r = 112.0_f32;
        let height_f = f32::from(self.height);
        let h = (height_f - pad_b - pad_t).max(1.0);

        let all_pts: Vec<&ScatterPoint> = self.series.iter().flat_map(|s| &s.points).collect();
        let x_max = (all_pts.iter().map(|p| p.x).fold(1.0_f64, f64::max) * 1.1)
            .ceil()
            .max(1.0);
        let y_max = 100.0_f64;
        let raw_y_min = all_pts.iter().map(|p| p.y).fold(0.0_f64, f64::min);
        let y_min = ((raw_y_min / 10.0).floor() * 10.0).min(y_max - 10.0);

        let legend = div()
            .mb_2()
            .flex()
            .flex_wrap()
            .gap_4()
            .text_size(px(12.0))
            .text_color(theme.muted)
            .children(self.series.iter().map(|s| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().size(px(10.0)).rounded_full().bg(s.color))
                    .child(s.name.clone())
            }));

        let series_draw = self.series.clone();
        let x_label_draw = self.x_label.clone();
        let y_label_draw = self.y_label.clone();
        let x_unit_draw = self.x_unit.clone();
        let y_unit_draw = self.y_unit.clone();
        let bounds_for_canvas = bounds_cell.clone();
        let theme_draw = theme.clone();

        let chart_canvas = canvas(
            move |bounds, _, _| {
                bounds_for_canvas.set(bounds);
                bounds
            },
            move |bounds, _, window, cx| {
                let width = f32::from(bounds.size.width);
                let w = (width - pad_l - pad_r).max(1.0);
                let ox = f32::from(bounds.origin.x);
                let oy = f32::from(bounds.origin.y);

                let x_at = |v: f64| -> f32 { ox + pad_l + (v / x_max).clamp(0.0, 1.0) as f32 * w };
                let y_at = |v: f64| -> f32 {
                    let frac = ((v - y_min) / (y_max - y_min)).clamp(0.0, 1.0) as f32;
                    oy + pad_t + h - frac * h
                };

                for (idx, t) in [y_min, (y_min + y_max) * 0.5, y_max]
                    .into_iter()
                    .enumerate()
                {
                    let y = y_at(t);
                    window.paint_quad(fill(
                        Bounds::new(point(px(ox + pad_l), px(y)), size(px(w), px(1.0))),
                        if idx == 0 {
                            theme_draw.axis
                        } else {
                            theme_draw.grid
                        },
                    ));
                    paint_canvas_text(
                        format!("{}{}", format_tick(t), y_unit_draw),
                        point(px(ox + pad_l - 6.0), px(y - 6.0)),
                        CanvasTextStyle {
                            size: px(10.0),
                            color: theme_draw.faint,
                            weight: FontWeight::NORMAL,
                            align: CanvasTextAlign::Right,
                        },
                        window,
                        cx,
                    );
                }

                for t in [0.0, x_max * 0.5, x_max] {
                    paint_canvas_text(
                        format!("{}{}", format_tick(t), x_unit_draw),
                        point(px(x_at(t)), px(oy + pad_t + h + 4.0)),
                        CanvasTextStyle {
                            size: px(10.0),
                            color: theme_draw.faint,
                            weight: FontWeight::NORMAL,
                            align: CanvasTextAlign::Center,
                        },
                        window,
                        cx,
                    );
                }

                paint_canvas_text(
                    x_label_draw.clone(),
                    point(px(ox + pad_l + w * 0.5), px(oy + height_f - 14.0)),
                    CanvasTextStyle {
                        size: px(11.0),
                        color: theme_draw.muted,
                        weight: FontWeight::NORMAL,
                        align: CanvasTextAlign::Center,
                    },
                    window,
                    cx,
                );
                paint_canvas_text(
                    y_label_draw.clone(),
                    point(px(ox + 4.0), px(oy + pad_t + 2.0)),
                    CanvasTextStyle {
                        size: px(10.5),
                        color: theme_draw.muted,
                        weight: FontWeight::NORMAL,
                        align: CanvasTextAlign::Left,
                    },
                    window,
                    cx,
                );

                for (si, s) in series_draw.iter().enumerate() {
                    let dimmed = hover_pt.is_some_and(|(hs, _)| hs != si);
                    let alpha = if dimmed { 0.35 } else { 1.0 };
                    for (pi, p) in s.points.iter().enumerate() {
                        let is_hovered = hover_pt == Some((si, pi));
                        let r = if is_hovered { 7.0 } else { 5.0 };
                        paint_circle(
                            point(px(x_at(p.x)), px(y_at(p.y))),
                            r,
                            s.color.opacity(alpha),
                            Some((theme_draw.surface, 2.0)),
                            window,
                        );
                    }
                    if let Some(last) = s.points.iter().max_by(|a, b| a.x.total_cmp(&b.x)) {
                        paint_canvas_text(
                            s.name.clone(),
                            point(px(x_at(last.x) + 10.0), px(y_at(last.y) - 6.0)),
                            CanvasTextStyle {
                                size: px(10.5),
                                color: theme_draw.text.opacity(alpha),
                                weight: FontWeight::MEDIUM,
                                align: CanvasTextAlign::Left,
                            },
                            window,
                            cx,
                        );
                    }
                }
            },
        )
        .size_full();

        let tooltip = hover_pt.and_then(|(si, pi)| {
            let s = self.series.get(si)?;
            let p = s.points.get(pi)?;
            let b = bounds_cell.get();
            let width = f32::from(b.size.width).max(260.0);
            let w = (width - pad_l - pad_r).max(1.0);
            let px_x = pad_l + (p.x / x_max).clamp(0.0, 1.0) as f32 * w;
            let px_y = pad_t + h - ((p.y - y_min) / (y_max - y_min)).clamp(0.0, 1.0) as f32 * h;
            Some(chart_tooltip(
                px_x,
                px_y,
                width,
                format!(
                    "{}{} · {}{}",
                    format_tick(p.y),
                    self.y_unit,
                    format_tick(p.x),
                    self.x_unit
                )
                .into(),
                format!("{} · {}", s.name, p.label).into(),
                &theme,
            ))
        });

        let series_for_move = self.series.clone();
        let hover_move = hover_state.clone();
        let hover_leave = hover_state;
        let bounds_for_move = bounds_cell;

        div().flex().flex_col().child(legend).child(
            div()
                .id(self.id)
                .relative()
                .w_full()
                .h(self.height)
                .on_mouse_move(move |ev, _, cx| {
                    let b = bounds_for_move.get();
                    let width = f32::from(b.size.width);
                    let w = (width - pad_l - pad_r).max(1.0);
                    let lx = f32::from(ev.position.x) - f32::from(b.origin.x);
                    let ly = f32::from(ev.position.y) - f32::from(b.origin.y);
                    let mut best: Option<(usize, usize, f32)> = None;
                    for (si, s) in series_for_move.iter().enumerate() {
                        for (pi, p) in s.points.iter().enumerate() {
                            let px_x = pad_l + (p.x / x_max).clamp(0.0, 1.0) as f32 * w;
                            let px_y = pad_t + h
                                - ((p.y - y_min) / (y_max - y_min)).clamp(0.0, 1.0) as f32 * h;
                            let d2 = (lx - px_x).powi(2) + (ly - px_y).powi(2);
                            if d2 <= 14.0 * 14.0 && best.is_none_or(|(_, _, bd)| d2 < bd) {
                                best = Some((si, pi, d2));
                            }
                        }
                    }
                    let next = best.map(|(si, pi, _)| (si, pi));
                    if *hover_move.read(cx) != next {
                        hover_move.update(cx, |s, cx| {
                            *s = next;
                            cx.notify();
                        });
                    }
                })
                .on_hover(move |hovered, _, cx| {
                    if !hovered && hover_leave.read(cx).is_some() {
                        hover_leave.update(cx, |s, cx| {
                            *s = None;
                            cx.notify();
                        });
                    }
                })
                .child(chart_canvas)
                .when_some(tooltip, |el, tip| el.child(tip)),
        )
    }
}

// ===============================================================================================
// StackedBar
// ===============================================================================================

#[derive(Debug, Clone, PartialEq)]
pub struct StackedSegment {
    pub name: SharedString,
    pub value: f64,
    pub color: Hsla,
}

impl StackedSegment {
    pub fn new(name: impl Into<SharedString>, value: f64, color: Hsla) -> Self {
        Self {
            name: name.into(),
            value,
            color,
        }
    }
}

#[derive(IntoElement)]
pub struct StackedBar {
    id: gpui::ElementId,
    segments: Vec<StackedSegment>,
    total: f64,
    unit: SharedString,
    show_free: bool,
}

impl StackedBar {
    pub fn new(id: impl Into<gpui::ElementId>, segments: Vec<StackedSegment>, total: f64) -> Self {
        Self {
            id: id.into(),
            segments,
            total: total.max(1e-6),
            unit: SharedString::from(" GB"),
            show_free: true,
        }
    }

    pub fn unit(mut self, unit: impl Into<SharedString>) -> Self {
        self.unit = unit.into();
        self
    }

    pub fn show_free(mut self, show_free: bool) -> Self {
        self.show_free = show_free;
        self
    }
}

impl RenderOnce for StackedBar {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = active_theme(cx);
        let hover_state = window.use_keyed_state(
            gpui::ElementId::NamedChild(Arc::new(self.id.clone()), "hover".into()),
            cx,
            |_, _| Option::<usize>::None,
        );
        let hover_idx = *hover_state.read(cx);
        let used: f64 = self.segments.iter().map(|s| s.value).sum();
        let free = (self.total - used).max(0.0);

        let mut bar = div()
            .flex()
            .h(px(28.0))
            .w_full()
            .gap(px(2.0))
            .overflow_hidden()
            .rounded(px(8.0))
            .bg(theme.surface_3);

        for (ix, seg) in self.segments.iter().enumerate() {
            let frac = (seg.value / self.total).clamp(0.0, 1.0) as f32;
            let alpha = if hover_idx.is_none() || hover_idx == Some(ix) {
                1.0
            } else {
                0.6
            };
            let hs = hover_state.clone();
            let seg_id =
                gpui::ElementId::NamedChild(Arc::new(self.id.clone()), ix.to_string().into());
            bar = bar.child(
                div()
                    .id(seg_id)
                    .h_full()
                    .w(gpui::relative(frac))
                    .bg(seg.color.opacity(alpha))
                    .on_hover(move |hovered, _, cx| {
                        let next = if *hovered { Some(ix) } else { None };
                        if *hs.read(cx) != next {
                            hs.update(cx, |s, cx| {
                                *s = next;
                                cx.notify();
                            });
                        }
                    }),
            );
        }

        let legend = div()
            .mt(px(10.0))
            .flex()
            .flex_wrap()
            .items_center()
            .gap_x_4()
            .gap_y_1()
            .text_size(px(12.0))
            .children(self.segments.iter().map(|s| {
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().size(px(10.0)).rounded(px(2.0)).bg(s.color))
                    .child(div().text_color(theme.text).child(s.name.clone()))
                    .child(
                        div()
                            .text_color(theme.muted)
                            .child(format!("{:.1}{}", s.value, self.unit)),
                    )
            }))
            .when(self.show_free, |el| {
                el.child(
                    div()
                        .ml_auto()
                        .text_color(theme.muted)
                        .child(format!("Free {free:.1}{}", self.unit)),
                )
            });

        let _ = card_shadow();

        div()
            .id(self.id)
            .relative()
            .w_full()
            .child(bar)
            .child(legend)
    }
}
