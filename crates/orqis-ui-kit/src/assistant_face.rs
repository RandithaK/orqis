use std::f32::consts::{PI, TAU};
use std::sync::Arc;
use std::time::{Duration, Instant};

use gpui::{
    canvas, div, point, px, App, Bounds, ElementId, Hsla, InteractiveElement as _, IntoElement,
    LineCap, ParentElement, PathBuilder, Pixels, Point, RenderOnce, Styled, Task, Window,
};

use crate::theme::{rgba_u8, OrqisTheme};

pub type Point3 = [f32; 3];

#[derive(Debug, Clone, PartialEq)]
pub struct Wire {
    pub points: Vec<Point3>,
    pub emphasis: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum AssistantVisualState {
    #[default]
    Off,
    Idle,
    Listening,
    Thinking,
    Acting,
    Speaking,
    Awaiting,
    Error,
}

impl AssistantVisualState {
    pub fn from_status_str(s: &str) -> Self {
        match s {
            "idle" => Self::Idle,
            "listening" => Self::Listening,
            "thinking" => Self::Thinking,
            "acting" => Self::Acting,
            "speaking" => Self::Speaking,
            "awaiting" => Self::Awaiting,
            "error" => Self::Error,
            _ => Self::Off,
        }
    }

    pub const fn is_processing(self) -> bool {
        matches!(self, Self::Thinking | Self::Acting)
    }
}

#[inline]
pub fn gaussian(value: f32, width: f32) -> f32 {
    (-(value / width).powi(2)).exp()
}

/// Shaped 3D head surface with jaw taper, recessed eyes, cheekbones, and raised nose bridge.
pub fn surface_point(y: f32, angle: f32) -> Point3 {
    let radius = (1.0 - y * y).max(0.0).sqrt();
    let jaw = 1.0 - y.max(0.0) * 0.28;
    let x = angle.sin() * radius * 0.72 * jaw;
    let front = angle.cos().max(0.0);
    let mut z = angle.cos() * radius * 0.57;
    let eyes = gaussian(x.abs() - 0.29, 0.16) * gaussian(y + 0.13, 0.13);
    let nose =
        gaussian(x, 0.105) * (0.18 * gaussian(y - 0.02, 0.34) + 0.22 * gaussian(y - 0.23, 0.12));
    let cheeks = gaussian(x.abs() - 0.4, 0.2) * gaussian(y - 0.17, 0.2) * 0.08;
    z += front.powi(6) * (nose + cheeks - eyes * 0.12);
    [x, y, z]
}

/// Build the `22 + 32 = 54` wireframe head mesh matching `AssistantFace.tsx`.
pub fn create_head_mesh() -> Vec<Wire> {
    let mut wires = Vec::with_capacity(54);
    for row in 1..23 {
        let y = -1.0 + row as f32 / 12.0;
        let points = (0..49)
            .map(|i| surface_point(y, -PI + i as f32 * PI / 24.0))
            .collect();
        wires.push(Wire {
            points,
            emphasis: 0.48,
        });
    }
    for column in 0..32 {
        let angle = -PI + column as f32 * PI / 16.0;
        let points = (0..35)
            .map(|i| surface_point(-0.985 + i as f32 * 1.97 / 34.0, angle))
            .collect();
        wires.push(Wire {
            points,
            emphasis: 0.36,
        });
    }
    wires
}

/// Project a 3D head point into 2D canvas coordinates plus depth `z`.
pub fn project_point(
    [x, y, z]: Point3,
    yaw: f32,
    pitch: f32,
    size: f32,
    origin_x: f32,
    origin_y: f32,
) -> Point3 {
    let (sin_yaw, cos_yaw) = yaw.sin_cos();
    let (sin_pitch, cos_pitch) = pitch.sin_cos();
    let rx = x * cos_yaw + z * sin_yaw;
    let rz = z * cos_yaw - x * sin_yaw;
    let ry = y * cos_pitch - rz * sin_pitch;
    let depth = rz * cos_pitch + y * sin_pitch;
    let perspective = 3.8 / (3.8 - depth);
    let scale = size * 0.345;
    [
        origin_x + size * 0.5 + rx * scale * perspective,
        origin_y + size * 0.48 + ry * scale * perspective,
        depth,
    ]
}

fn head_mesh() -> &'static [Wire] {
    static MESH: std::sync::OnceLock<Vec<Wire>> = std::sync::OnceLock::new();
    MESH.get_or_init(create_head_mesh)
}

struct FaceAnimState {
    last_tick: Instant,
    elapsed: f32,
    energy: f32,
    ticker: Option<Task<()>>,
}

impl Default for FaceAnimState {
    fn default() -> Self {
        Self {
            last_tick: Instant::now(),
            elapsed: 0.0,
            energy: 0.0,
            ticker: None,
        }
    }
}

/// 3D holographic wireframe head widget (`AssistantFace.tsx` port), decoupled
/// from `orqis-app` stores via explicit reactive props.
#[derive(IntoElement)]
pub struct AssistantFace {
    id: ElementId,
    state: AssistantVisualState,
    muted: bool,
    mic_level: f32,
    mic_fresh: bool,
    compact: bool,
    visible: bool,
    reduced_motion: Option<bool>,
}

impl AssistantFace {
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            state: AssistantVisualState::Off,
            muted: false,
            mic_level: 0.0,
            mic_fresh: false,
            compact: false,
            visible: true,
            reduced_motion: None,
        }
    }

    pub fn state(mut self, state: AssistantVisualState) -> Self {
        self.state = state;
        self
    }

    pub fn muted(mut self, muted: bool) -> Self {
        self.muted = muted;
        self
    }

    pub fn mic_level(mut self, level: f32) -> Self {
        self.mic_level = level;
        self
    }

    pub fn mic_fresh(mut self, fresh: bool) -> Self {
        self.mic_fresh = fresh;
        self
    }

    pub fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }

    pub fn visible(mut self, visible: bool) -> Self {
        self.visible = visible;
        self
    }

    pub fn reduced_motion(mut self, reduced: bool) -> Self {
        self.reduced_motion = Some(reduced);
        self
    }
}

impl RenderOnce for AssistantFace {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        let reduce_motion = self.reduced_motion.unwrap_or_else(|| cx.reduce_motion());
        let anim_entity = window.use_keyed_state(
            ElementId::NamedChild(Arc::new(self.id.clone()), "face-anim".into()),
            cx,
            |_, _| FaceAnimState::default(),
        );

        let now = Instant::now();
        let quiet = self.muted;
        let speaking = self.state == AssistantVisualState::Speaking && !quiet;
        let listening = self.state == AssistantVisualState::Listening && !quiet;
        let processing = self.state.is_processing() && !quiet;
        let target_energy = if listening && self.mic_fresh {
            (self.mic_level * 8.0).clamp(0.0, 1.0)
        } else {
            0.0
        };

        let mut need_spawn = false;
        let (elapsed, energy) = anim_entity.update(cx, |st, _| {
            let dt = (now.saturating_duration_since(st.last_tick).as_secs_f32()).min(0.08);
            st.last_tick = now;
            if !reduce_motion && self.visible {
                st.elapsed += dt;
            }
            st.energy += (target_energy - st.energy) * 0.18;

            if self.visible && !reduce_motion {
                if st.ticker.is_none() {
                    need_spawn = true;
                }
            } else {
                st.ticker = None;
            }

            (st.elapsed, st.energy)
        });

        if need_spawn {
            let weak = anim_entity.downgrade();
            let task = window.spawn(cx, async move |cx| loop {
                cx.background_executor()
                    .timer(Duration::from_millis(33))
                    .await;
                let alive = weak
                    .update(cx, |_, cx| {
                        cx.notify();
                    })
                    .is_ok();
                if !alive {
                    break;
                }
            });
            anim_entity.update(cx, |st, _| {
                st.ticker = Some(task);
            });
        }

        let t = if reduce_motion { 0.0 } else { elapsed };
        let (r, g, b) = if quiet {
            (135, 159, 155)
        } else {
            match self.state {
                AssistantVisualState::Error => (255, 145, 131),
                AssistantVisualState::Awaiting => (247, 199, 118),
                _ if processing => (133, 197, 255),
                _ => (107, 239, 198),
            }
        };

        let size_px = if self.compact { 56.0_f32 } else { 112.0_f32 };
        let radius = if self.compact { px(16.0) } else { px(26.0) };
        let compact = self.compact;

        let face_canvas = canvas(
            |_, _, _| {},
            move |bounds: Bounds<Pixels>, _, window, _| {
                let ox = f32::from(bounds.origin.x);
                let oy = f32::from(bounds.origin.y);
                let size = f32::from(bounds.size.width)
                    .min(f32::from(bounds.size.height))
                    .max(16.0);
                let cx_pt = ox + size * 0.5;
                let cy_pt = oy + size * 0.5;

                // Radial halo approximation (concentric translucent discs).
                let halo_alpha = if quiet { 0.035 } else { 0.09 + energy * 0.07 };
                for step in (1..=6).rev() {
                    let frac = step as f32 / 6.0;
                    let a = halo_alpha * (1.0 - frac * 0.85) * 0.45;
                    paint_disc(
                        point(px(cx_pt), px(cy_pt)),
                        size * 0.5 * frac,
                        rgba_u8(r, g, b, a),
                        window,
                    );
                }

                // 3 broken orbital arcs around the silhouette.
                let arc_r = size * (0.455 + energy * 0.015);
                let arc_alpha = if quiet { 0.13 } else { 0.3 };
                let arc_color = rgba_u8(r, g, b, arc_alpha);
                for i in 0..3 {
                    let start = i as f32 * TAU / 3.0 + if processing { t * 0.45 } else { t * 0.08 };
                    let mut pb = PathBuilder::stroke(px(0.65));
                    for s in 0..=14 {
                        let a = start + (s as f32 / 14.0) * 1.18;
                        let pt = point(px(cx_pt + arc_r * a.cos()), px(cy_pt + arc_r * a.sin()));
                        if s == 0 {
                            pb.move_to(pt);
                        } else {
                            pb.line_to(pt);
                        }
                    }
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, arc_color);
                    }
                }

                let yaw = -0.16 + (t * 0.65).sin() * if processing { 0.23 } else { 0.14 };
                let pitch = (t * 0.8).sin() * 0.035;
                let reveal = if reduce_motion {
                    1.0
                } else {
                    (elapsed / 1.15).min(1.0)
                };
                let scan = (t * 1.4).sin() * 0.9;
                let wire_width = if compact { 0.45 } else { 0.6 };

                for wire in head_mesh() {
                    let count = ((wire.points.len() as f32 * reveal).ceil() as usize).max(2);
                    let mut pb = PathBuilder::stroke(px(wire_width));
                    let mut depth = 0.0_f32;
                    for (i, &p3) in wire.points.iter().take(count).enumerate() {
                        let [px_x, px_y, z] = project_point(p3, yaw, pitch, size, ox, oy);
                        let pt = point(px(px_x), px(px_y));
                        if i == 0 {
                            pb.move_to(pt);
                        } else {
                            pb.line_to(pt);
                        }
                        depth += z;
                    }
                    depth /= count as f32;
                    let highlight = if !quiet && !reduce_motion {
                        gaussian(wire.points[0][1] - scan, 0.12) * 0.16
                    } else {
                        0.0
                    };
                    let alpha = (if depth > 0.0 { wire.emphasis } else { 0.075 } + highlight)
                        * if quiet { 0.5 } else { 1.0 };
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, rgba_u8(r, g, b, alpha));
                    }
                }

                let stroke_feature =
                    |points: &[Point3], alpha: f32, width: f32, window: &mut Window| {
                        if points.len() < 2 {
                            return;
                        }
                        let mut pb =
                            PathBuilder::stroke(px(width * if compact { 0.7 } else { 1.0 }));
                        pb.style = gpui::PathStyle::Stroke(gpui::StrokeOptions {
                            line_width: width * if compact { 0.7 } else { 1.0 },
                            line_cap: LineCap::Round,
                            ..Default::default()
                        });
                        for (i, &p3) in points.iter().enumerate() {
                            let [px_x, px_y, _] = project_point(p3, yaw, pitch, size, ox, oy);
                            let pt = point(px(px_x), px(px_y));
                            if i == 0 {
                                pb.move_to(pt);
                            } else {
                                pb.line_to(pt);
                            }
                        }
                        let final_alpha = alpha * reveal * if quiet { 0.55 } else { 1.0 };
                        if let Ok(path) = pb.build() {
                            window.paint_path(path, rgba_u8(r, g, b, final_alpha));
                        }
                    };

                let blink = if !reduce_motion && (t % 6.2) > 5.95 {
                    0.12
                } else {
                    1.0
                };
                for side in [-1.0_f32, 1.0_f32] {
                    let eye: Vec<Point3> = (0..25)
                        .map(|i| {
                            let a = i as f32 * PI / 12.0;
                            [
                                side * 0.285 + a.cos() * 0.13,
                                -0.135 + a.sin() * 0.047 * blink,
                                0.54,
                            ]
                        })
                        .collect();
                    stroke_feature(&eye, 0.95, 1.1, window);
                    stroke_feature(
                        &[
                            [side * 0.13, -0.26, 0.56],
                            [side * 0.3, -0.3, 0.55],
                            [side * 0.46, -0.25, 0.48],
                        ],
                        0.65,
                        0.8,
                        window,
                    );
                }

                stroke_feature(
                    &[
                        [-0.065, -0.03, 0.72],
                        [-0.085, 0.22, 0.85],
                        [0.0, 0.28, 0.92],
                        [0.085, 0.22, 0.85],
                    ],
                    0.55,
                    0.7,
                    window,
                );

                let opening = if speaking && !reduce_motion {
                    0.025 + ((t * 10.0).sin() * (t * 6.3).sin()).abs() * 0.1
                } else {
                    0.008
                };
                let mouth: Vec<Point3> = (0..33)
                    .map(|i| {
                        let a = i as f32 * PI / 16.0;
                        [a.cos() * 0.19, 0.49 + a.sin() * opening, 0.58]
                    })
                    .collect();
                stroke_feature(&mouth, 0.85, 0.9, window);

                // Activity light anchoring the hologram.
                let dot_alpha = if quiet {
                    0.35
                } else {
                    0.65 + (t * 2.0).sin() * 0.2
                };
                paint_disc(
                    point(px(cx_pt), px(oy + size * 0.93)),
                    if compact { 1.0 } else { 1.4 },
                    rgba_u8(r, g, b, dot_alpha),
                    window,
                );
            },
        )
        .size_full();

        div()
            .id(self.id)
            .relative()
            .size(px(size_px))
            .flex_shrink_0()
            .overflow_hidden()
            .rounded(radius)
            .border_1()
            .border_color(rgba_u8(107, 239, 198, 0.2))
            .bg(gpui::linear_gradient(
                180.0,
                gpui::linear_color_stop(theme.face_bg_inner, 0.0),
                gpui::linear_color_stop(theme.face_bg_outer, 0.85),
            ))
            .child(face_canvas)
    }
}

fn paint_disc(center: Point<Pixels>, radius: f32, color: Hsla, window: &mut Window) {
    let steps = 18usize;
    let mut pb = PathBuilder::fill();
    for i in 0..=steps {
        let a = (i as f32 / steps as f32) * TAU;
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
        window.paint_path(path, color);
    }
}
