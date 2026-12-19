use std::time::{SystemTime, UNIX_EPOCH};

use gpui::{
    div, px, App, ElementId, FontWeight, IntoElement, ParentElement, RenderOnce, SharedString,
    Styled, Window,
};
use orqis_protocol::MicrophoneStatus;
use orqis_ui_kit::{
    icon, AssistantFace, AssistantVisualState, Badge, BadgeTone, OrqisIcon, OrqisTheme, Progress,
    ProgressTone,
};

pub const VOICE_OPTIONS: &[(u32, &str)] = &[
    (3, "Heart · American English"),
    (2, "Bella · American English"),
    (9, "Sarah · American English"),
    (16, "Michael · American English"),
    (21, "Emma · British English"),
    (26, "George · British English"),
];

pub fn voice_label(voice_id: u32) -> &'static str {
    VOICE_OPTIONS
        .iter()
        .find(|(id, _)| *id == voice_id)
        .map(|(_, label)| *label)
        .unwrap_or("Heart · American English")
}

pub fn now_epoch_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn assistant_state_label(state: &str, muted: bool) -> &'static str {
    if muted {
        return "Microphone muted";
    }
    match state {
        "off" => "Ready when you are",
        "armed" => "Waiting for your wake phrase",
        "listening" => "Listening",
        "thinking" => "Thinking",
        "acting" => "Working on your request",
        "awaiting" => "Waiting for your approval",
        "speaking" => "Speaking",
        "error" => "Needs attention",
        _ => "Ready when you are",
    }
}

pub fn state_badge(state: &str, muted: bool) -> (&'static str, BadgeTone) {
    if muted && state != "off" {
        return ("Muted", BadgeTone::Amber);
    }
    match state {
        "off" => ("Off", BadgeTone::Gray),
        "armed" => ("Armed", BadgeTone::Green),
        "listening" => ("Listening", BadgeTone::Green),
        "thinking" => ("Thinking", BadgeTone::Blue),
        "acting" => ("Acting", BadgeTone::Blue),
        "speaking" => ("Speaking", BadgeTone::Green),
        "awaiting" => ("Awaiting", BadgeTone::Amber),
        "error" => ("Error", BadgeTone::Red),
        _ => ("Off", BadgeTone::Gray),
    }
}

pub fn visual_state_from_str(state: &str) -> AssistantVisualState {
    match state {
        "armed" | "idle" => AssistantVisualState::Idle,
        _ => AssistantVisualState::from_status_str(state),
    }
}

pub fn is_mic_fresh(mic: Option<&MicrophoneStatus>, now_secs: f64) -> bool {
    mic.is_some_and(|m| m.last_frame_at > 0.0 && (now_secs - m.last_frame_at) < 2.5)
}

pub fn render_assistant_face(
    id: impl Into<ElementId>,
    state: &str,
    muted: bool,
    mic: Option<&MicrophoneStatus>,
    compact: bool,
    now_secs: f64,
) -> AssistantFace {
    AssistantFace::new(id)
        .state(visual_state_from_str(state))
        .muted(muted)
        .mic_level(mic.map(|m| m.level as f32).unwrap_or(0.0))
        .mic_fresh(is_mic_fresh(mic, now_secs))
        .compact(compact)
}

/// Live microphone level meter matching `AssistantMicrophone.tsx`.
#[derive(IntoElement)]
pub struct AssistantMicrophone {
    microphone: Option<MicrophoneStatus>,
    voice: bool,
    muted: bool,
    now_secs: f64,
    always_show: bool,
    compact: bool,
}

impl AssistantMicrophone {
    pub fn new(
        microphone: Option<MicrophoneStatus>,
        voice: bool,
        muted: bool,
        now_secs: f64,
    ) -> Self {
        Self {
            microphone,
            voice,
            muted,
            now_secs,
            always_show: false,
            compact: false,
        }
    }

    pub fn always_show(mut self, always_show: bool) -> Self {
        self.always_show = always_show;
        self
    }

    pub fn compact(mut self, compact: bool) -> Self {
        self.compact = compact;
        self
    }
}

impl RenderOnce for AssistantMicrophone {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        if !self.voice && !self.always_show {
            return div().into_any_element();
        }
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        let mic = self.microphone.as_ref();
        let connected = mic.is_some_and(|m| m.connected);
        let receiving = is_mic_fresh(mic, self.now_secs);
        let heard =
            mic.is_some_and(|m| m.last_sound_at > 0.0 && (self.now_secs - m.last_sound_at) < 5.0);

        let status_text = if self.muted {
            "Microphone muted"
        } else if !self.voice {
            if connected {
                "Microphone ready"
            } else {
                "No active microphone stream"
            }
        } else if !receiving {
            "Waiting for microphone audio"
        } else if heard {
            "Receiving microphone audio"
        } else {
            "No sound detected. Check your microphone input."
        };

        let level_pct = if self.voice && receiving && !self.muted {
            ((mic.map(|m| m.level).unwrap_or(0.0) * 800.0).clamp(0.0, 100.0)) as f32
        } else {
            0.0
        };

        let label: SharedString = mic
            .map(|m| m.label.trim())
            .filter(|s| !s.is_empty())
            .unwrap_or("Microphone")
            .to_string()
            .into();

        let tone = if self.muted {
            ProgressTone::Warn
        } else {
            ProgressTone::Brand
        };

        let mut root = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .text_size(px(12.0))
            .text_color(theme.muted);

        if !self.compact {
            root = root.mt_3();
        } else {
            root = root.mt_2();
        }

        root.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    div()
                        .flex()
                        .min_w_0()
                        .flex_1()
                        .items_center()
                        .gap(px(6.0))
                        .child(icon(
                            if self.muted {
                                OrqisIcon::MicOff
                            } else {
                                OrqisIcon::Mic
                            },
                            px(13.0),
                            if connected && !self.muted {
                                theme.brand_ink
                            } else {
                                theme.muted
                            },
                        ))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text)
                                .child(label),
                        ),
                )
                .child(
                    Badge::new(if connected { "Connected" } else { "Standby" }).tone(
                        if connected {
                            BadgeTone::Green
                        } else {
                            BadgeTone::Gray
                        },
                    ),
                ),
        )
        .child(Progress::new(level_pct).tone(tone).h(px(6.0)))
        .child(
            div()
                .text_size(px(11.5))
                .text_color(theme.muted)
                .child(status_text),
        )
        .into_any_element()
    }
}
