pub mod microphone;
pub mod overlay;

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::time::{Duration, Instant};

use gpui::{
    div, prelude::FluentBuilder as _, px, AppContext as _, Context, CursorStyle, ElementId, Entity,
    FontWeight, ImageSource, InteractiveElement as _, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement as _, Styled, Task, Window,
};
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use orqis_protocol::{AssistantSettings, AssistantStatusView};
use orqis_ui_kit::{
    icon, Badge, BadgeTone, Button, ButtonSize, Card, CardHeader, Field, Input, InputEvent,
    InputState, MarkdownView, OrqisIcon, OrqisTheme, PageContainer, PageHeader, Progress,
    ProgressTone, ScrollableElement as _, Toggle, ToolCallsList, FONT_MONO,
};
use serde_json::json;

use crate::stores::{file_preview_url, AppStores};
use microphone::{
    assistant_state_label, now_epoch_secs, render_assistant_face, state_badge, voice_label,
    AssistantMicrophone, VOICE_OPTIONS,
};

pub use overlay::AssistantOverlayView;

pub struct AssistantView {
    stores: AppStores,
    show_settings: bool,
    show_history: bool,
    show_project_menu: bool,
    show_voice_menu: bool,
    previewing_voice: bool,
    composer_input: Option<Entity<InputState>>,
    wake_phrase_input: Option<Entity<InputState>>,
    speed_slider: Entity<SliderState>,
    threshold_slider: Entity<SliderState>,
    followup_slider: Entity<SliderState>,
    memory_inputs: HashMap<String, (String, Entity<InputState>)>,
    last_synced_settings: Option<AssistantSettings>,
    last_pair_code_seen: Option<(String, u64)>,
    pair_code_issued_at: Option<Instant>,
    ticker: Option<Task<()>>,
}

impl AssistantView {
    pub fn new(stores: AppStores, cx: &mut Context<Self>) -> Self {
        let initial_settings = stores
            .assistant
            .read(cx)
            .status
            .as_ref()
            .map(|s| s.settings.clone())
            .unwrap_or_default();

        let speed_slider = cx.new(|_| {
            SliderState::new()
                .min(0.7)
                .max(1.4)
                .step(0.1)
                .default_value(initial_settings.speed as f32)
        });
        let threshold_slider = cx.new(|_| {
            SliderState::new()
                .min(0.1)
                .max(0.9)
                .step(0.05)
                .default_value(initial_settings.wake_threshold as f32)
        });
        let followup_slider = cx.new(|_| {
            SliderState::new()
                .min(5.0)
                .max(120.0)
                .step(5.0)
                .default_value(initial_settings.followup_seconds as f32)
        });

        cx.subscribe(&speed_slider, |this, _, event: &SliderEvent, cx| {
            if let SliderEvent::Release(val) = event {
                let speed = ((val.end() as f64) * 10.0).round() / 10.0;
                let speed = speed.clamp(0.7, 1.4);
                let cur = this
                    .stores
                    .assistant
                    .read(cx)
                    .status
                    .as_ref()
                    .map(|s| s.settings.speed);
                if cur.is_none_or(|c| (c - speed).abs() > 0.01) {
                    let stores = this.stores.clone();
                    this.stores.assistant.update(cx, |a, cx| {
                        a.update(json!({ "speed": speed }), &stores, cx);
                    });
                }
            }
        })
        .detach();

        cx.subscribe(&threshold_slider, |this, _, event: &SliderEvent, cx| {
            if let SliderEvent::Release(val) = event {
                let thresh = ((val.end() as f64) * 20.0).round() / 20.0;
                let thresh = thresh.clamp(0.1, 0.9);
                let cur = this
                    .stores
                    .assistant
                    .read(cx)
                    .status
                    .as_ref()
                    .map(|s| s.settings.wake_threshold);
                if cur.is_none_or(|c| (c - thresh).abs() > 0.01) {
                    let stores = this.stores.clone();
                    this.stores.assistant.update(cx, |a, cx| {
                        a.update(json!({ "wake_threshold": thresh }), &stores, cx);
                    });
                }
            }
        })
        .detach();

        cx.subscribe(&followup_slider, |this, _, event: &SliderEvent, cx| {
            if let SliderEvent::Release(val) = event {
                let secs = ((val.end() / 5.0).round() * 5.0).clamp(5.0, 120.0) as u32;
                let cur = this
                    .stores
                    .assistant
                    .read(cx)
                    .status
                    .as_ref()
                    .map(|s| s.settings.followup_seconds);
                if cur != Some(secs) {
                    let stores = this.stores.clone();
                    this.stores.assistant.update(cx, |a, cx| {
                        a.update(json!({ "followup_seconds": secs }), &stores, cx);
                    });
                }
            }
        })
        .detach();

        cx.observe(&stores.assistant, |this, assistant, cx| {
            let (voice, pair_code) = {
                let a = assistant.read(cx);
                (
                    a.status.as_ref().is_some_and(|s| s.voice),
                    a.last_pair_code.clone(),
                )
            };
            if pair_code != this.last_pair_code_seen {
                this.pair_code_issued_at = pair_code.as_ref().map(|_| Instant::now());
                this.last_pair_code_seen = pair_code.clone();
            }
            this.sync_ticker(voice || pair_code.is_some(), cx);
            cx.notify();
        })
        .detach();
        cx.observe(&stores.connection, |_, _, cx| cx.notify())
            .detach();
        cx.observe(&stores.projects, |_, _, cx| cx.notify())
            .detach();
        cx.observe(&stores.chat, |_, _, cx| cx.notify()).detach();
        cx.observe(&stores.tools, |_, _, cx| cx.notify()).detach();

        let (voice, pair_code) = {
            let a = stores.assistant.read(cx);
            (
                a.status.as_ref().is_some_and(|s| s.voice),
                a.last_pair_code.clone(),
            )
        };
        let mut view = Self {
            stores,
            show_settings: false,
            show_history: false,
            show_project_menu: false,
            show_voice_menu: false,
            previewing_voice: false,
            composer_input: None,
            wake_phrase_input: None,
            speed_slider,
            threshold_slider,
            followup_slider,
            memory_inputs: HashMap::new(),
            last_synced_settings: None,
            last_pair_code_seen: pair_code.clone(),
            pair_code_issued_at: pair_code.as_ref().map(|_| Instant::now()),
            ticker: None,
        };
        view.sync_ticker(voice || pair_code.is_some(), cx);
        view
    }

    fn sync_ticker(&mut self, active: bool, cx: &mut Context<Self>) {
        if active {
            if self.ticker.is_none() {
                let task = cx.spawn(async move |this, cx| loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    let keep = this
                        .update(cx, |view, cx| {
                            let a = view.stores.assistant.read(cx);
                            let still_active = a.status.as_ref().is_some_and(|s| s.voice)
                                || a.last_pair_code.is_some();
                            if still_active {
                                cx.notify();
                            } else {
                                view.ticker = None;
                            }
                            still_active
                        })
                        .unwrap_or(false);
                    if !keep {
                        break;
                    }
                });
                self.ticker = Some(task);
            }
        } else {
            self.ticker = None;
        }
    }

    fn ensure_composer(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(existing) = &self.composer_input {
            return existing.clone();
        }
        let state = cx.new(|cx| InputState::new(window, cx).placeholder("Or type a request…"));
        cx.subscribe_in(
            &state,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { shift, .. } if !shift => {
                    this.submit_turn(window, cx);
                }
                InputEvent::Change => {
                    cx.notify();
                }
                _ => {}
            },
        )
        .detach();
        self.composer_input = Some(state.clone());
        state
    }

    fn ensure_wake_input(
        &mut self,
        initial: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(existing) = &self.wake_phrase_input {
            return existing.clone();
        }
        let init_val = initial.to_string();
        let state = cx.new(|cx| {
            let mut s = InputState::new(window, cx).placeholder("Hey Orquis");
            s.set_value(init_val, window, cx);
            s
        });
        cx.subscribe_in(&state, window, |this, _, ev: &InputEvent, _, cx| match ev {
            InputEvent::PressEnter { .. } | InputEvent::Blur => {
                this.commit_wake_phrase(cx);
            }
            InputEvent::Change => {
                cx.notify();
            }
            _ => {}
        })
        .detach();
        self.wake_phrase_input = Some(state.clone());
        state
    }

    fn sync_settings_controls(
        &mut self,
        settings: &AssistantSettings,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.last_synced_settings.as_ref() == Some(settings) {
            return;
        }
        if let Some(wake_input) = &self.wake_phrase_input {
            let current = wake_input.read(cx).value().to_string();
            if current != settings.wake_phrase {
                let target = settings.wake_phrase.clone();
                wake_input.update(cx, |inp, cx| inp.set_value(target, window, cx));
            }
        }
        self.speed_slider
            .update(cx, |sl, cx| sl.set_value(settings.speed as f32, window, cx));
        self.threshold_slider.update(cx, |sl, cx| {
            sl.set_value(settings.wake_threshold as f32, window, cx);
        });
        self.followup_slider.update(cx, |sl, cx| {
            sl.set_value(settings.followup_seconds as f32, window, cx);
        });
        self.last_synced_settings = Some(settings.clone());
    }

    fn sync_memory_inputs(
        &mut self,
        memories: &[orqis_protocol::AssistantMemory],
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active_keys: HashSet<&str> = memories.iter().map(|m| m.key.as_str()).collect();
        self.memory_inputs
            .retain(|k, _| active_keys.contains(k.as_str()));

        for mem in memories {
            match self.memory_inputs.get_mut(&mem.key) {
                Some((synced_text, entity)) => {
                    if *synced_text != mem.text {
                        let new_text = mem.text.clone();
                        entity.update(cx, |inp, cx| inp.set_value(new_text.clone(), window, cx));
                        *synced_text = new_text;
                    }
                }
                None => {
                    let initial = mem.text.clone();
                    let entity = cx.new(|cx| {
                        let mut inp = InputState::new(window, cx).placeholder("Preference text");
                        inp.set_value(initial.clone(), window, cx);
                        inp
                    });
                    cx.subscribe_in(&entity, window, |_, _, ev: &InputEvent, _, cx| {
                        if matches!(ev, InputEvent::Change) {
                            cx.notify();
                        }
                    })
                    .detach();
                    self.memory_inputs
                        .insert(mem.key.clone(), (initial, entity));
                }
            }
        }
    }

    fn commit_wake_phrase(&mut self, cx: &mut Context<Self>) {
        let Some(wake_input) = &self.wake_phrase_input else {
            return;
        };
        let next = wake_input.read(cx).value().trim().to_string();
        let current = self
            .stores
            .assistant
            .read(cx)
            .status
            .as_ref()
            .map(|s| s.settings.wake_phrase.clone());
        if !next.is_empty() && current.as_deref() != Some(next.as_str()) {
            let stores = self.stores.clone();
            self.stores.assistant.update(cx, |a, cx| {
                a.update(json!({ "wake_phrase": next }), &stores, cx);
            });
        }
    }

    fn submit_turn(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(input) = self.composer_input.clone() else {
            return;
        };
        let text = input.read(cx).value().trim().to_string();
        if text.is_empty() {
            return;
        }
        let live = self.stores.connection.read(cx).is_live();
        let (busy, model_ready, testing) = {
            let st = self.stores.assistant.read(cx);
            match st.status.as_ref() {
                Some(s) => (
                    matches!(s.state.as_str(), "thinking" | "acting" | "awaiting"),
                    s.model_ready,
                    s.testing,
                ),
                None => (false, false, false),
            }
        };
        if !live || busy || !model_ready || testing {
            return;
        }
        let stores = self.stores.clone();
        self.stores.assistant.update(cx, |a, cx| {
            a.send(text, &stores, cx);
        });
        input.update(cx, |inp, cx| {
            inp.set_value("", window, cx);
        });
    }

    fn render_hero_card(
        &mut self,
        now: f64,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (
            state_str,
            voice,
            muted,
            testing,
            runtime_ready,
            model_ready,
            wake_phrase,
            error_opt,
            mic_opt,
            starting,
            transcript,
            overlay_open,
        ) = {
            let a = self.stores.assistant.read(cx);
            let s = a.status.as_ref();
            (
                s.map(|s| s.state.clone())
                    .unwrap_or_else(|| "off".to_string()),
                s.is_some_and(|s| s.voice),
                s.is_some_and(|s| s.muted),
                s.is_some_and(|s| s.testing),
                s.is_some_and(|s| s.runtime_ready),
                s.is_some_and(|s| s.model_ready),
                s.map(|s| s.settings.wake_phrase.clone())
                    .unwrap_or_else(|| "Hey Orquis".to_string()),
                s.and_then(|s| s.error.clone()),
                a.microphone
                    .clone()
                    .or_else(|| s.map(|s| s.microphone.clone())),
                a.starting,
                a.transcript.clone(),
                a.overlay_open,
            )
        };
        let live = self.stores.connection.read(cx).is_live();
        let (badge_label, badge_tone) = state_badge(&state_str, muted);

        let headline = if voice {
            assistant_state_label(&state_str, muted)
        } else {
            "Your computer, in conversation"
        };

        let subheadline: SharedString = if voice {
            if state_str == "armed" {
                let phonetic = if wake_phrase.eq_ignore_ascii_case("hey orquis") {
                    " (hey or-kiss)"
                } else {
                    ""
                };
                format!("Say “{wake_phrase}”{phonetic}, or choose Talk now.").into()
            } else {
                "Speak naturally, and interrupt whenever you need.".into()
            }
        } else {
            "Talk things through, browse your tabs, or ask Orqis to work in an app.".into()
        };

        let active_project_label: SharedString = {
            let proj = self.stores.projects.read(cx);
            proj.active_project()
                .map(|p| p.name.clone())
                .unwrap_or_else(|| "No project".to_string())
                .into()
        };

        let stores_listen = self.stores.clone();
        let stores_mute = self.stores.clone();
        let stores_interrupt = self.stores.clone();
        let stores_stop = self.stores.clone();
        let stores_start = self.stores.clone();
        let stores_overlay = self.stores.clone();

        let mut card = Card::new()
            .relative()
            .overflow_hidden()
            .p_6()
            .child(
                div()
                    .absolute()
                    .right(px(-40.0))
                    .top(px(-48.0))
                    .size(px(220.0))
                    .rounded_full()
                    .bg(theme.brand_soft.opacity(0.45)),
            )
            .child(
                div()
                    .relative()
                    .flex()
                    .items_center()
                    .gap_5()
                    .child(render_assistant_face(
                        "assistant-hero-face",
                        &state_str,
                        muted,
                        mic_opt.as_ref(),
                        false,
                        now,
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .mb_2()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(Badge::new("Local AI").tone(BadgeTone::Green))
                                    .child(Badge::new("English").tone(BadgeTone::Gray))
                                    .child(Badge::new(badge_label).tone(badge_tone))
                                    .when(testing, |el| {
                                        el.child(
                                            Badge::new("Microphone test · actions off")
                                                .tone(BadgeTone::Amber),
                                        )
                                    }),
                            )
                            .child(
                                div()
                                    .text_size(px(20.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(headline),
                            )
                            .child(
                                div()
                                    .mt_1()
                                    .text_size(px(13.0))
                                    .text_color(theme.muted)
                                    .child(subheadline),
                            ),
                    ),
            );

        let mut controls = div()
            .relative()
            .mt_5()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(8.0));

        if voice {
            controls = controls
                .child(
                    Button::new("assistant-talk-now")
                        .primary()
                        .icon(OrqisIcon::Mic)
                        .label("Talk now")
                        .disabled(muted || state_str == "awaiting")
                        .on_click(move |_, _, cx| {
                            stores_listen.assistant.update(cx, |a, cx| {
                                a.listen_now(&stores_listen, cx);
                            });
                        }),
                )
                .child(
                    Button::new("assistant-mute-btn")
                        .icon(if muted {
                            OrqisIcon::Mic
                        } else {
                            OrqisIcon::MicOff
                        })
                        .label(if muted { "Unmute" } else { "Mute" })
                        .on_click(move |_, _, cx| {
                            stores_mute.assistant.update(cx, |a, cx| {
                                a.mute(&stores_mute, cx);
                            });
                        }),
                )
                .child(
                    Button::new("assistant-interrupt-btn")
                        .icon(OrqisIcon::Square)
                        .label("Stop action")
                        .on_click(move |_, _, cx| {
                            stores_interrupt.assistant.update(cx, |a, cx| {
                                a.interrupt(&stores_interrupt, cx);
                            });
                        }),
                )
                .child(
                    Button::new("assistant-stop-btn")
                        .icon(OrqisIcon::Power)
                        .label("End session")
                        .on_click(move |_, _, cx| {
                            stores_stop.assistant.update(cx, |a, cx| {
                                a.stop(&stores_stop, cx);
                            });
                        }),
                );
        } else {
            controls = controls.child(
                Button::new("assistant-start-voice")
                    .primary()
                    .icon(OrqisIcon::Mic)
                    .label(if starting {
                        "Starting local speech…"
                    } else {
                        "Start listening"
                    })
                    .disabled(!live || !runtime_ready || !model_ready || starting)
                    .on_click(move |_, _, cx| {
                        stores_start.assistant.update(cx, |a, cx| {
                            a.start_voice(false, &stores_start, cx);
                        });
                    }),
            );
        }

        controls = controls
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.0))
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.surface_2.opacity(0.6))
                    .px(px(10.0))
                    .py(px(6.0))
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .child("Show overlay"),
                    )
                    .child(
                        Toggle::new("assistant-show-overlay-toggle", overlay_open).on_change(
                            move |next, _, cx| {
                                stores_overlay.bridge.show_assistant_overlay(next);
                                stores_overlay.assistant.update(cx, |a, cx| {
                                    a.overlay_open = next;
                                    cx.notify();
                                });
                            },
                        ),
                    ),
            )
            .child(
                Button::new("assistant-project-picker")
                    .size(ButtonSize::Sm)
                    .icon(OrqisIcon::Folder)
                    .label(active_project_label)
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_project_menu = !this.show_project_menu;
                        cx.notify();
                    })),
            )
            .child(
                div()
                    .ml_1()
                    .text_size(px(12.0))
                    .text_color(theme.faint)
                    .child("Ctrl + Shift + Space · Ctrl + Alt + Backspace to stop"),
            );

        card = card.child(controls);

        if self.show_project_menu {
            let (projects, active_id) = {
                let p = self.stores.projects.read(cx);
                (p.projects.clone(), p.active_id.clone())
            };
            let mut menu = div()
                .relative()
                .mt_3()
                .flex()
                .flex_wrap()
                .gap(px(6.0))
                .rounded(px(12.0))
                .border_1()
                .border_color(theme.border)
                .bg(theme.surface_2)
                .p(px(10.0))
                .child(
                    Button::new("assistant-proj-none")
                        .size(ButtonSize::Sm)
                        .variant(if active_id.is_none() {
                            orqis_ui_kit::ButtonVariant::Soft
                        } else {
                            orqis_ui_kit::ButtonVariant::Secondary
                        })
                        .label("No project")
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.stores
                                .projects
                                .update(cx, |p, cx| p.set_active(None, cx));
                            this.show_project_menu = false;
                            cx.notify();
                        })),
                );
            for (ix, proj) in projects.into_iter().enumerate() {
                let is_active = active_id.as_deref() == Some(proj.id.as_str());
                let pid = proj.id.clone();
                menu = menu.child(
                    Button::new(ElementId::Name(format!("assistant-proj-{ix}").into()))
                        .size(ButtonSize::Sm)
                        .variant(if is_active {
                            orqis_ui_kit::ButtonVariant::Soft
                        } else {
                            orqis_ui_kit::ButtonVariant::Secondary
                        })
                        .label(proj.name)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let id = pid.clone();
                            this.stores
                                .projects
                                .update(cx, |p, cx| p.set_active(Some(id), cx));
                            this.show_project_menu = false;
                            cx.notify();
                        })),
                );
            }
            card = card.child(menu);
        }

        card = card.child(
            div()
                .relative()
                .child(AssistantMicrophone::new(mic_opt, voice, muted, now)),
        );

        if !transcript.is_empty() && voice {
            card = card.child(
                div()
                    .relative()
                    .mt_4()
                    .rounded(px(12.0))
                    .bg(theme.surface_2)
                    .px(px(12.0))
                    .py(px(8.0))
                    .text_size(px(13.5))
                    .text_color(theme.text)
                    .child(format!("“{transcript}”")),
            );
        }

        if let Some(err) = error_opt {
            card = card.child(
                div()
                    .mt_3()
                    .rounded(px(10.0))
                    .bg(theme.danger_soft)
                    .px(px(12.0))
                    .py(px(8.0))
                    .text_size(px(13.0))
                    .text_color(theme.danger)
                    .child(err),
            );
        }

        card
    }

    fn render_setup_panel(
        &self,
        status: &AssistantStatusView,
        starting: bool,
        mic: Option<&orqis_protocol::MicrophoneStatus>,
        live: bool,
        now: f64,
        theme: &OrqisTheme,
    ) -> impl IntoElement {
        let running = status.setup.state == "running";
        let is_err = status.setup.state == "error";
        let all_ready = status.runtime_ready && status.model_ready && status.visual_ready;

        let setup_badge = if running {
            Badge::new("Setting up").tone(BadgeTone::Blue)
        } else if is_err {
            Badge::new("Error").tone(BadgeTone::Red)
        } else if all_ready {
            Badge::new("All ready").tone(BadgeTone::Green)
        } else {
            Badge::new("Setup needed").tone(BadgeTone::Amber)
        };

        let received = status.setup.received.unwrap_or(0);
        let total = status.setup.total.unwrap_or(0);
        let progress_pct = if total > 0 {
            ((received as f64 / total as f64) * 100.0).clamp(0.0, 100.0) as f32
        } else {
            0.0
        };

        let stores_setup = self.stores.clone();
        let stores_cancel = self.stores.clone();
        let stores_test = self.stores.clone();
        let stores_stop_test = self.stores.clone();

        let readiness_chip = |label: &'static str, ready: bool| {
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .rounded(px(10.0))
                .border_1()
                .border_color(theme.border)
                .bg(theme.surface_2.opacity(0.6))
                .px(px(10.0))
                .py(px(6.0))
                .child(icon(
                    if ready {
                        OrqisIcon::CheckCircle2
                    } else {
                        OrqisIcon::AlertCircle
                    },
                    px(14.0),
                    if ready { theme.brand_ink } else { theme.muted },
                ))
                .child(
                    div()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .child(label),
                )
                .child(
                    Badge::new(if ready { "Ready" } else { "Missing" }).tone(if ready {
                        BadgeTone::Green
                    } else {
                        BadgeTone::Gray
                    }),
                )
        };

        Card::new()
            .p_5()
            .flex()
            .flex_col()
            .gap(px(12.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child("Set up your local assistant"),
                    )
                    .child(setup_badge),
            )
            .child(
                div()
                    .text_size(px(13.0))
                    .text_color(theme.muted)
                    .child("Download the speech runtime, English voices, and vision model once (about 4 GB). No account or API key is needed."),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(8.0))
                    .child(readiness_chip("Speech runtime", status.runtime_ready))
                    .child(readiness_chip("Voice model", status.model_ready))
                    .child(readiness_chip("Vision model", status.visual_ready)),
            )
            .when(!status.setup.stage.is_empty(), |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(if is_err { theme.danger } else { theme.muted })
                                .child(status.setup.stage.clone()),
                        )
                        .when(total > 0, |el| {
                            el.child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(11.5))
                                    .text_color(theme.muted)
                                    .child(format!(
                                        "{} / {} ({:.0}%)",
                                        format_bytes(received),
                                        format_bytes(total),
                                        progress_pct
                                    )),
                            )
                        }),
                )
            })
            .when(total > 0, |el| {
                el.child(
                    Progress::new(progress_pct).tone(if is_err {
                        ProgressTone::Danger
                    } else {
                        ProgressTone::Brand
                    }),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        Button::new("assistant-run-setup-btn")
                            .primary()
                            .icon(OrqisIcon::Download)
                            .label(if running {
                                "Setting up…"
                            } else if is_err {
                                "Retry setup"
                            } else if all_ready {
                                "Verify setup"
                            } else {
                                "Set up assistant"
                            })
                            .disabled(!live || running)
                            .on_click(move |_, _, cx| {
                                stores_setup.assistant.update(cx, |a, cx| {
                                    a.setup(&stores_setup, cx);
                                });
                            }),
                    )
                    .when(running, |el| {
                        el.child(
                            Button::new("assistant-cancel-setup-btn")
                                .icon(OrqisIcon::X)
                                .label("Cancel download")
                                .on_click(move |_, _, cx| {
                                    stores_cancel.assistant.update(cx, |a, cx| {
                                        a.cancel_setup(&stores_cancel, cx);
                                    });
                                }),
                        )
                    })
                    .when(status.testing, |el| {
                        el.child(
                            Button::new("assistant-stop-mic-test-btn")
                                .danger()
                                .icon(OrqisIcon::Square)
                                .label("Stop Test")
                                .on_click(move |_, _, cx| {
                                    stores_stop_test.assistant.update(cx, |a, cx| {
                                        a.stop(&stores_stop_test, cx);
                                    });
                                }),
                        )
                    })
                    .when(!status.testing, |el| {
                        el.child(
                            Button::new("assistant-test-mic-btn")
                                .icon(OrqisIcon::Mic)
                                .label("Test microphone")
                                .disabled(!live || !status.runtime_ready || starting)
                                .on_click(move |_, _, cx| {
                                    stores_test.assistant.update(cx, |a, cx| {
                                        a.start_voice(true, &stores_test, cx);
                                    });
                                }),
                        )
                    }),
            )
            .child(
                div()
                    .border_t_1()
                    .border_color(theme.border)
                    .pt(px(4.0))
                    .child(
                        AssistantMicrophone::new(
                            mic.cloned(),
                            status.voice,
                            status.muted,
                            now,
                        )
                        .always_show(true),
                    ),
            )
    }

    fn render_history_drawer(
        &mut self,
        active_conv_id: Option<&str>,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let conversations: Vec<_> = self
            .stores
            .chat
            .read(cx)
            .conversations
            .iter()
            .filter(|c| c.kind == "assistant")
            .cloned()
            .collect();

        Card::new()
            .p_5()
            .flex()
            .flex_col()
            .gap(px(10.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(icon(OrqisIcon::History, px(16.0), theme.brand_ink))
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child("Assistant conversations"),
                            ),
                    )
                    .child(
                        Button::new("assistant-history-close")
                            .size(ButtonSize::Sm)
                            .ghost()
                            .icon(OrqisIcon::X)
                            .icon_only(true)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.show_history = false;
                                cx.notify();
                            })),
                    ),
            )
            .when(conversations.is_empty(), |el| {
                el.child(
                    div()
                        .py_3()
                        .text_size(px(13.0))
                        .text_color(theme.muted)
                        .child("No saved assistant conversations yet."),
                )
            })
            .when(!conversations.is_empty(), |el| {
                let mut list = div()
                    .max_h(px(220.0))
                    .overflow_y_scrollbar()
                    .flex()
                    .flex_col()
                    .gap(px(6.0));
                for (ix, conv) in conversations.into_iter().enumerate() {
                    let is_active = active_conv_id == Some(conv.id.as_str());
                    let cid = conv.id.clone();
                    let row_id = ElementId::Name(format!("assistant-hist-{ix}").into());
                    list = list.child(
                        div()
                            .id(row_id)
                            .cursor(CursorStyle::PointingHand)
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_3()
                            .rounded(px(10.0))
                            .border_1()
                            .border_color(if is_active {
                                theme.brand.opacity(0.45)
                            } else {
                                theme.border
                            })
                            .bg(if is_active {
                                theme.brand_soft.opacity(0.6)
                            } else {
                                theme.surface_2.opacity(0.5)
                            })
                            .px_3()
                            .py_2()
                            .hover(|s| s.bg(theme.surface_2))
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let stores = this.stores.clone();
                                let id = cid.clone();
                                this.stores.assistant.update(cx, |a, cx| {
                                    a.open(id, &stores, cx);
                                });
                                this.show_history = false;
                                cx.notify();
                            }))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .child(
                                        div()
                                            .truncate()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.text)
                                            .child(if conv.title.trim().is_empty() {
                                                "Untitled conversation".to_string()
                                            } else {
                                                conv.title
                                            }),
                                    )
                                    .when(!conv.preview.trim().is_empty(), |el| {
                                        el.child(
                                            div()
                                                .truncate()
                                                .text_size(px(12.0))
                                                .text_color(theme.muted)
                                                .child(conv.preview),
                                        )
                                    }),
                            )
                            .child(Badge::new(format!("{} msgs", conv.message_count)).tone(
                                if is_active {
                                    BadgeTone::Green
                                } else {
                                    BadgeTone::Gray
                                },
                            )),
                    );
                }
                el.child(list)
            })
    }

    fn render_conversation_card(
        &mut self,
        status: Option<&AssistantStatusView>,
        composer: &Entity<InputState>,
        composer_text: &str,
        live: bool,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let state_str = status.map(|s| s.state.as_str()).unwrap_or("off");
        let busy = matches!(state_str, "thinking" | "acting" | "awaiting");
        let model_ready = status.is_some_and(|s| s.model_ready);
        let testing = status.is_some_and(|s| s.testing);
        let messages = status.map(|s| s.messages.as_slice()).unwrap_or(&[]);

        let tools_store = self.stores.tools.read(cx);
        let approvals = tools_store.approvals.clone();
        let waiting_tools: Vec<String> = approvals.iter().map(|a| a.tool.clone()).collect();

        let can_send = !composer_text.trim().is_empty() && !busy && live && model_ready && !testing;

        let mut thread = div()
            .min_h(px(280.0))
            .max_h(px(560.0))
            .flex_1()
            .overflow_y_scrollbar()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .p_5();

        if messages.is_empty() {
            thread = thread.child(
                div()
                    .py_8()
                    .flex()
                    .flex_col()
                    .items_center()
                    .justify_center()
                    .text_center()
                    .child(
                        div()
                            .mb_3()
                            .child(icon(OrqisIcon::Headphones, px(28.0), theme.brand)),
                    )
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .child("What would you like a hand with?"),
                    )
                    .child(
                        div()
                            .mt_2()
                            .max_w(px(384.0))
                            .text_size(px(13.0))
                            .text_color(theme.muted)
                            .child("Try “Summarize my current browser tab,” “Open Notepad,” or “Remember that I prefer short answers.”"),
                    ),
            );
        } else {
            for (ix, m) in messages.iter().enumerate() {
                let is_user = m.role == "user";
                let mut bubble = div().max_w(px(760.0)).rounded(px(12.0)).px_4().py_3();

                if is_user {
                    bubble = bubble
                        .ml_auto()
                        .bg(theme.brand_soft)
                        .child(
                            div()
                                .mb(px(6.0))
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.muted)
                                .child("YOU"),
                        )
                        .child(
                            div()
                                .text_size(px(13.5))
                                .line_height(px(20.0))
                                .text_color(theme.text)
                                .child(m.content.clone()),
                        );
                } else {
                    let streaming = m.status == "streaming";
                    let content: SharedString = if m.content.is_empty() && streaming {
                        "Thinking…".into()
                    } else {
                        m.content.clone().into()
                    };
                    let app_link = self.stores.clone();
                    let md = MarkdownView::new(format!("assistant-md-{}-{ix}", m.id), content)
                        .streaming(streaming)
                        .on_open_link(move |url, _, cx| {
                            if let Err(e) = app_link.bridge.open_path(&url) {
                                app_link.app.update(cx, |a, cx| a.toast_error(e, cx));
                            }
                        });

                    bubble = bubble
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.surface_2.opacity(0.45))
                        .child(
                            div()
                                .mb(px(6.0))
                                .text_size(px(11.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.muted)
                                .child("ORQIS"),
                        )
                        .child(md);

                    if let Some(calls) = &m.tool_calls {
                        if !calls.is_empty() {
                            let client_preview = self.stores.client.clone();
                            let bridge_open = self.stores.clone();
                            let bridge_show = self.stores.clone();
                            let tc = ToolCallsList::new(
                                format!("assistant-tools-{}-{ix}", m.id),
                                calls.clone(),
                            )
                            .waiting_tool_names(waiting_tools.clone())
                            .image_preview_resolver(move |abs| {
                                if Path::new(abs).exists() {
                                    None
                                } else {
                                    let url: SharedString =
                                        file_preview_url(&client_preview, abs).into();
                                    Some(ImageSource::from(url))
                                }
                            })
                            .on_open_file(move |abs, _, cx| {
                                if let Err(e) = bridge_open.bridge.open_path(&abs) {
                                    bridge_open.app.update(cx, |a, cx| a.toast_error(e, cx));
                                }
                            })
                            .on_show_in_folder(move |abs, _, cx| {
                                if let Err(e) = bridge_show.bridge.show_in_folder(&abs) {
                                    bridge_show.app.update(cx, |a, cx| a.toast_error(e, cx));
                                }
                            });
                            bubble = bubble.child(tc);
                        }
                    }

                    if let Some(err) = &m.error {
                        bubble = bubble.child(
                            div()
                                .mt_2()
                                .text_size(px(12.0))
                                .text_color(theme.danger)
                                .child(err.clone()),
                        );
                    }
                    if m.status == "cancelled" {
                        bubble = bubble.child(
                            div()
                                .mt_2()
                                .text_size(px(12.0))
                                .text_color(theme.muted)
                                .child("Stopped. Completed actions remain in the activity log."),
                        );
                    }
                }
                thread = thread.child(bubble);
            }
        }

        let mut card = Card::new()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border)
                    .px_5()
                    .py(px(14.0))
                    .child(
                        div()
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child("Conversation"),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.muted)
                            .child("Saved on this device"),
                    ),
            )
            .child(thread);

        if let Some(ap) = approvals.first() {
            let ap_id_cancel = ap.id.clone();
            let ap_id_approve = ap.id.clone();
            let stores_cancel = self.stores.clone();
            let stores_approve = self.stores.clone();
            card = card.child(
                div()
                    .mx_4()
                    .mb_3()
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(theme.warn.opacity(0.45))
                    .bg(theme.warn_soft)
                    .p_3()
                    .flex()
                    .flex_col()
                    .gap(px(8.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(ap.title.clone()),
                            )
                            .child(Badge::new("Waiting for your approval").tone(BadgeTone::Amber)),
                    )
                    .when(!ap.detail.trim().is_empty(), |el| {
                        el.child(
                            div()
                                .max_h(px(96.0))
                                .overflow_y_scrollbar()
                                .rounded(px(8.0))
                                .bg(theme.surface.opacity(0.75))
                                .p_2()
                                .font_family(FONT_MONO)
                                .text_size(px(11.5))
                                .text_color(theme.text)
                                .child(ap.detail.clone()),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("assistant-inline-approval-cancel")
                                    .size(ButtonSize::Sm)
                                    .label("Cancel")
                                    .on_click(move |_, _, cx| {
                                        stores_cancel.tools.update(cx, |t, cx| {
                                            t.answer(
                                                ap_id_cancel.clone(),
                                                false,
                                                false,
                                                &stores_cancel,
                                                cx,
                                            );
                                        });
                                    }),
                            )
                            .child(
                                Button::new("assistant-inline-approval-approve")
                                    .primary()
                                    .size(ButtonSize::Sm)
                                    .label("Approve")
                                    .on_click(move |_, _, cx| {
                                        stores_approve.tools.update(cx, |t, cx| {
                                            t.answer(
                                                ap_id_approve.clone(),
                                                true,
                                                false,
                                                &stores_approve,
                                                cx,
                                            );
                                        });
                                    }),
                            ),
                    ),
            );
        }

        card.child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .border_t_1()
                .border_color(theme.border)
                .p_4()
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(Input::new(composer).disabled(!live || !model_ready || testing)),
                )
                .child(
                    Button::new("assistant-send-turn-btn")
                        .primary()
                        .icon(OrqisIcon::ArrowUp)
                        .icon_only(true)
                        .disabled(!can_send)
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.submit_turn(window, cx);
                        })),
                ),
        )
    }

    fn render_voice_settings(
        &mut self,
        status: &AssistantStatusView,
        wake_input: &Entity<InputState>,
        live: bool,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let listening = status.voice;
        let settings = &status.settings;
        let previewing = self.previewing_voice;
        let wake_dirty = wake_input.read(cx).value().trim() != settings.wake_phrase;

        let stores_preview = self.stores.clone();
        let stores_test = self.stores.clone();
        let stores_stop = self.stores.clone();

        let mut card = Card::new()
            .p_5()
            .flex()
            .flex_col()
            .gap(px(16.0))
            .child(
                div()
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text)
                    .child("Voice settings"),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(16.0))
                    .child(
                        div().min_w(px(220.0)).flex_1().child(
                            Field::new("Wake phrase")
                                .hint("End listening before changing the wake phrase.")
                                .child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap_2()
                                        .child(
                                            div()
                                                .min_w_0()
                                                .flex_1()
                                                .child(Input::new(wake_input).disabled(listening)),
                                        )
                                        .child(
                                            Button::new("assistant-wake-apply-btn")
                                                .size(ButtonSize::Sm)
                                                .icon(OrqisIcon::Check)
                                                .icon_only(true)
                                                .disabled(listening || !wake_dirty)
                                                .on_click(cx.listener(|this, _, _, cx| {
                                                    this.commit_wake_phrase(cx);
                                                })),
                                        ),
                                ),
                        ),
                    )
                    .child(
                        div().min_w(px(220.0)).flex_1().child(
                            Field::new("Voice").child(
                                Button::new("assistant-voice-picker")
                                    .label(voice_label(settings.voice))
                                    .icon(OrqisIcon::Volume2)
                                    .disabled(listening)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.show_voice_menu = !this.show_voice_menu;
                                        cx.notify();
                                    })),
                            ),
                        ),
                    ),
            );

        if self.show_voice_menu && !listening {
            let mut voice_grid = div()
                .flex()
                .flex_wrap()
                .gap(px(6.0))
                .rounded(px(12.0))
                .border_1()
                .border_color(theme.border)
                .bg(theme.surface_2)
                .p(px(10.0));
            for &(vid, vlabel) in VOICE_OPTIONS {
                let selected = settings.voice == vid;
                voice_grid = voice_grid.child(
                    Button::new(ElementId::Name(format!("assistant-voice-{vid}").into()))
                        .size(ButtonSize::Sm)
                        .variant(if selected {
                            orqis_ui_kit::ButtonVariant::Soft
                        } else {
                            orqis_ui_kit::ButtonVariant::Secondary
                        })
                        .label(vlabel)
                        .on_click(cx.listener(move |this, _, _, cx| {
                            let stores = this.stores.clone();
                            this.stores.assistant.update(cx, |a, cx| {
                                a.update(json!({ "voice": vid }), &stores, cx);
                            });
                            this.show_voice_menu = false;
                            cx.notify();
                        })),
                );
            }
            card = card.child(voice_grid);
        }

        let speed_val = self.speed_slider.read(cx).value().end();
        let thresh_val = self.threshold_slider.read(cx).value().end();
        let followup_val = self.followup_slider.read(cx).value().end();

        card = card
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(16.0))
                    .child(
                        div().min_w(px(180.0)).flex_1().child(
                            Field::new(format!("Speaking speed ({speed_val:.1}x)"))
                                .child(Slider::new(&self.speed_slider).disabled(listening)),
                        ),
                    )
                    .child(
                        div().min_w(px(180.0)).flex_1().child(
                            Field::new(format!("Wake sensitivity ({thresh_val:.2})"))
                                .hint("A higher threshold reduces false activations.")
                                .child(Slider::new(&self.threshold_slider).disabled(listening)),
                        ),
                    )
                    .child(
                        div().min_w(px(180.0)).flex_1().child(
                            Field::new(format!("Follow-up window ({followup_val:.0}s)"))
                                .hint("How long Orqis keeps listening after replying.")
                                .child(Slider::new(&self.followup_slider).disabled(listening)),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(8.0))
                    .child(
                        Button::new("assistant-preview-voice-btn")
                            .icon(OrqisIcon::Volume2)
                            .label(if previewing {
                                "Preparing voice…"
                            } else {
                                "Preview voice"
                            })
                            .disabled(!live || previewing || listening)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                this.previewing_voice = true;
                                cx.notify();
                                this.stores.assistant.update(cx, |a, cx| {
                                    a.preview_voice(&stores_preview, cx);
                                });
                                cx.spawn(async move |this, cx| {
                                    cx.background_executor().timer(Duration::from_secs(2)).await;
                                    let _ = this.update(cx, |view, cx| {
                                        view.previewing_voice = false;
                                        cx.notify();
                                    });
                                })
                                .detach();
                            })),
                    )
                    .when(!status.testing, |el| {
                        el.child(
                            Button::new("assistant-settings-test-mic")
                                .icon(OrqisIcon::Mic)
                                .label("Test microphone")
                                .disabled(!live || !status.runtime_ready || listening)
                                .on_click(move |_, _, cx| {
                                    stores_test.assistant.update(cx, |a, cx| {
                                        a.start_voice(true, &stores_test, cx);
                                    });
                                }),
                        )
                    })
                    .when(status.testing, |el| {
                        el.child(
                            Button::new("assistant-settings-stop-test")
                                .danger()
                                .icon(OrqisIcon::Square)
                                .label("Stop Test")
                                .on_click(move |_, _, cx| {
                                    stores_stop.assistant.update(cx, |a, cx| {
                                        a.stop(&stores_stop, cx);
                                    });
                                }),
                        )
                    }),
            );

        card
    }

    fn render_memories_card(
        &self,
        status: &AssistantStatusView,
        theme: &OrqisTheme,
        cx: &gpui::App,
    ) -> impl IntoElement {
        let auto_memory = status.settings.auto_memory;
        let stores_auto = self.stores.clone();
        let stores_forget_all = self.stores.clone();

        let mut card = Card::new()
            .p_5()
            .flex()
            .flex_col()
            .gap(px(14.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_4()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child("Personal memory"),
                            )
                            .child(
                                div()
                                    .mt_1()
                                    .text_size(px(12.0))
                                    .text_color(theme.muted)
                                    .child("Learn preferences from what you say. You can correct or forget them here."),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(theme.text)
                                    .child("Automatically learn preferences"),
                            )
                            .child(
                                Toggle::new("assistant-auto-memory-toggle", auto_memory).on_change(
                                    move |value, _, cx| {
                                        stores_auto.assistant.update(cx, |a, cx| {
                                            a.update(
                                                json!({ "auto_memory": value }),
                                                &stores_auto,
                                                cx,
                                            );
                                        });
                                    },
                                ),
                            ),
                    ),
            );

        if status.memories.is_empty() {
            card = card.child(
                div()
                    .py_3()
                    .text_size(px(13.0))
                    .text_color(theme.muted)
                    .child("No saved preferences yet."),
            );
        } else {
            let mut list = div().flex().flex_col().gap(px(10.0));
            for (ix, mem) in status.memories.iter().enumerate() {
                if let Some((_, input_state)) = self.memory_inputs.get(&mem.key) {
                    let edited = input_state.read(cx).value().to_string();
                    let trimmed = edited.trim().to_string();
                    let dirty = edited != mem.text && !trimmed.is_empty();
                    let key_save = mem.key.clone();
                    let key_del = mem.key.clone();
                    let text_save = trimmed.clone();
                    let stores_save = self.stores.clone();
                    let stores_del = self.stores.clone();

                    list = list.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().min_w_0().flex_1().child(Input::new(input_state)))
                            .child(
                                Button::new(ElementId::Name(format!("mem-save-{ix}").into()))
                                    .icon(OrqisIcon::Check)
                                    .icon_only(true)
                                    .disabled(!dirty)
                                    .on_click(move |_, _, cx| {
                                        stores_save.assistant.update(cx, |a, cx| {
                                            a.update_memory(
                                                key_save.clone(),
                                                text_save.clone(),
                                                &stores_save,
                                                cx,
                                            );
                                        });
                                    }),
                            )
                            .child(
                                Button::new(ElementId::Name(format!("mem-forget-{ix}").into()))
                                    .icon(OrqisIcon::Trash2)
                                    .icon_only(true)
                                    .on_click(move |_, _, cx| {
                                        stores_del.assistant.update(cx, |a, cx| {
                                            a.forget_memory(Some(key_del.clone()), &stores_del, cx);
                                        });
                                    }),
                            ),
                    );
                }
            }
            card = card.child(list).child(
                div().child(
                    Button::new("assistant-forget-all-btn")
                        .ghost()
                        .size(ButtonSize::Sm)
                        .icon(OrqisIcon::Trash2)
                        .label("Forget all preferences")
                        .on_click(move |_, _, cx| {
                            stores_forget_all.assistant.update(cx, |a, cx| {
                                a.forget_memory(None, &stores_forget_all, cx);
                            });
                        }),
                ),
            );
        }

        card.child(
            div()
                .text_size(px(11.0))
                .text_color(theme.faint)
                .child("Preferences include their source conversation. Deleting that conversation also deletes its learned preferences. Past messages are never scanned again after you forget a preference."),
        )
    }

    fn render_browser_card(
        &self,
        status: Option<&AssistantStatusView>,
        pair_code: Option<&(String, u64)>,
        live: bool,
        theme: &OrqisTheme,
    ) -> impl IntoElement {
        let browser = status.map(|s| &s.browser);
        let connected = browser.is_some_and(|b| b.connected);
        let paired = browser.is_some_and(|b| b.paired);
        let engine_url = self.stores.client.base_url().to_string();

        let stores_pair = self.stores.clone();
        let stores_unpair = self.stores.clone();

        let badge = if connected {
            Badge::new("Connected").tone(BadgeTone::Green)
        } else if paired {
            Badge::new("Paired").tone(BadgeTone::Blue)
        } else {
            Badge::new("Not connected").tone(BadgeTone::Gray)
        };

        let mut card = Card::new().p_5().flex().flex_col().gap(px(10.0)).child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(icon(OrqisIcon::Globe, px(18.0), theme.brand_ink))
                .child(
                    div()
                        .flex_1()
                        .text_size(px(14.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text)
                        .child("Your browser"),
                )
                .child(badge),
        );

        if connected {
            let name = browser
                .map(|b| b.name.as_str())
                .filter(|s| !s.is_empty())
                .unwrap_or("your browser");
            card = card.child(
                div()
                    .text_size(px(13.0))
                    .text_color(theme.muted)
                    .child(format!(
                    "Connected to {name}. Your existing tabs and signed-in sessions are available."
                )),
            );
        } else {
            card = card
                .child(
                    div()
                        .text_size(px(13.0))
                        .line_height(px(19.0))
                        .text_color(theme.muted)
                        .child("Load the Orqis extension in Chrome or Edge, then pair it with this device."),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(6.0))
                        .pl_2()
                        .text_size(px(12.0))
                        .text_color(theme.muted)
                        .child("1. Open your browser’s Extensions page and enable Developer mode.")
                        .child("2. Choose Load unpacked and select the extension folder.")
                        .child("3. Open the extension and enter a pairing code."),
                )
                .child(
                    div()
                        .font_family(FONT_MONO)
                        .text_size(px(11.0))
                        .text_color(theme.faint)
                        .child(format!("Engine: {engine_url}")),
                );

            if let Some((code, expires_in)) = pair_code {
                let elapsed = self
                    .pair_code_issued_at
                    .map(|t| t.elapsed().as_secs())
                    .unwrap_or(0);
                let remaining = expires_in.saturating_sub(elapsed);
                card = card.child(
                    div()
                        .rounded(px(12.0))
                        .bg(theme.brand_soft)
                        .p_3()
                        .flex()
                        .flex_col()
                        .items_center()
                        .gap(px(4.0))
                        .child(
                            div()
                                .font_family(FONT_MONO)
                                .text_size(px(22.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(theme.brand_ink)
                                .child(if remaining > 0 {
                                    code.clone()
                                } else {
                                    "Expired".to_string()
                                }),
                        )
                        .child(div().text_size(px(12.0)).text_color(theme.muted).child(
                            if remaining > 0 {
                                format!("Expires in {remaining} seconds")
                            } else {
                                "Generate a new code".to_string()
                            },
                        )),
                );
            }

            card = card.child(
                div().child(
                    Button::new("assistant-pair-browser-btn")
                        .size(ButtonSize::Sm)
                        .icon(OrqisIcon::Link2)
                        .label("Pair Browser")
                        .disabled(!live)
                        .on_click(move |_, _, cx| {
                            stores_pair.assistant.update(cx, |a, cx| {
                                a.pair_browser(&stores_pair, cx);
                            });
                        }),
                ),
            );
        }

        if paired || connected {
            card = card.child(
                div().child(
                    Button::new("assistant-unpair-browser-btn")
                        .ghost()
                        .size(ButtonSize::Sm)
                        .label("Unpair")
                        .disabled(!live)
                        .on_click(move |_, _, cx| {
                            stores_unpair.assistant.update(cx, |a, cx| {
                                a.unpair_browser(&stores_unpair, cx);
                            });
                        }),
                ),
            );
        }

        card
    }
}

impl Render for AssistantView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        let composer = self.ensure_composer(window, cx);
        let composer_text = composer.read(cx).value().to_string();

        let live = self.stores.connection.read(cx).is_live();
        let (status_opt, starting, mic_opt, pair_code) = {
            let a = self.stores.assistant.read(cx);
            (
                a.status.clone(),
                a.starting,
                a.microphone.clone(),
                a.last_pair_code.clone(),
            )
        };

        let wake_phrase_default = status_opt
            .as_ref()
            .map(|s| s.settings.wake_phrase.as_str())
            .unwrap_or("Hey Orquis");
        let wake_input = self.ensure_wake_input(wake_phrase_default, window, cx);
        if let Some(status) = &status_opt {
            self.sync_settings_controls(&status.settings, window, cx);
            self.sync_memory_inputs(&status.memories, window, cx);
        }

        let mic = mic_opt.or_else(|| status_opt.as_ref().map(|s| s.microphone.clone()));
        let now = now_epoch_secs();
        let model_ready = status_opt.as_ref().is_some_and(|s| s.model_ready);
        let busy = status_opt
            .as_ref()
            .is_some_and(|s| matches!(s.state.as_str(), "thinking" | "acting" | "awaiting"));

        let stores_new_conv = self.stores.clone();
        let header = PageHeader::new("Personal assistant")
            .subtitle("A conversation away from getting things done. All AI runs on your computer.")
            .action(
                Button::new("assistant-toggle-settings")
                    .icon(OrqisIcon::Settings2)
                    .label("Voice & memory")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_settings = !this.show_settings;
                        cx.notify();
                    })),
            )
            .action(
                Button::new("assistant-toggle-history")
                    .icon(OrqisIcon::History)
                    .label("History")
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.show_history = !this.show_history;
                        if this.show_history {
                            let stores = this.stores.clone();
                            this.stores.chat.update(cx, |c, cx| {
                                c.refresh_list(None, &stores, cx);
                            });
                        }
                        cx.notify();
                    })),
            )
            .action(
                Button::new("assistant-new-conv")
                    .icon(OrqisIcon::Plus)
                    .label("New conversation")
                    .disabled(!model_ready || busy)
                    .on_click(move |_, _, cx| {
                        stores_new_conv.assistant.update(cx, |a, cx| {
                            a.new_conversation(&stores_new_conv, cx);
                        });
                    }),
            );

        let mut left_col = div()
            .min_w(px(460.0))
            .flex_1()
            .flex()
            .flex_col()
            .gap_5()
            .child(self.render_hero_card(now, &theme, cx));

        if let Some(status) = &status_opt {
            left_col = left_col.child(self.render_setup_panel(
                status,
                starting,
                mic.as_ref(),
                live,
                now,
                &theme,
            ));
        }

        if self.show_history {
            let active_conv = status_opt
                .as_ref()
                .and_then(|s| s.conversation_id.as_deref());
            left_col = left_col.child(self.render_history_drawer(active_conv, &theme, cx));
        }

        left_col = left_col.child(self.render_conversation_card(
            status_opt.as_ref(),
            &composer,
            &composer_text,
            live,
            &theme,
            cx,
        ));

        if self.show_settings {
            if let Some(status) = &status_opt {
                left_col = left_col
                    .child(self.render_voice_settings(status, &wake_input, live, &theme, cx))
                    .child(self.render_memories_card(status, &theme, cx));
            }
        }

        let right_col = div()
            .w(px(320.0))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_5()
            .child(self.render_browser_card(
                status_opt.as_ref(),
                pair_code.as_ref(),
                live,
                &theme,
            ))
            .child(
                Card::new()
                    .child(CardHeader::new("Across your desktop").icon(OrqisIcon::Monitor))
                    .child(
                        div()
                            .px_5()
                            .pb_5()
                            .pt_2()
                            .text_size(px(13.0))
                            .line_height(px(19.0))
                            .text_color(theme.muted)
                            .child("Orqis reads desktop controls and can inspect screenshots when an app needs visual interaction. You can stop an action at any time."),
                    ),
            )
            .child(
                Card::new()
                    .child(CardHeader::new("You stay in control").icon(OrqisIcon::ShieldCheck))
                    .child(
                        div()
                            .px_5()
                            .pb_5()
                            .pt_2()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .line_height(px(19.0))
                                    .text_color(theme.muted)
                                    .child("Sending, buying, deleting, and unclear actions wait for your approval. Read the proposed action, then say “approve” or “cancel,” or use the buttons."),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .line_height(px(17.0))
                                    .text_color(theme.faint)
                                    .child("Microphone audio and screenshots are temporary. Conversation history and preferences stay local. Website actions use the internet."),
                            ),
                    ),
            );

        PageContainer::new()
            .child(header)
            .when(!live, |el| {
                el.child(
                    Card::new()
                        .mb_5()
                        .p_5()
                        .text_size(px(13.5))
                        .text_color(theme.muted)
                        .child("Connect the local engine to use your assistant."),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_start()
                    .gap_5()
                    .child(left_col)
                    .child(right_col),
            )
    }
}

fn format_bytes(bytes: u64) -> String {
    const MB: f64 = 1024.0 * 1024.0;
    const GB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else {
        format!("{} KB", bytes / 1024)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{size, TestAppContext};
    use orqis_protocol::{
        ApprovalRequestView, AssistantMemory, AssistantSetupStatus, AssistantStatusView,
        BrowserStatus, Message, MicrophoneStatus, ToolCallEntry,
    };
    use orqis_ui_kit::{AssistantVisualState, BadgeTone, OrqisTheme, ThemeMode};
    use serde_json::json;

    use super::microphone::{is_mic_fresh, visual_state_from_str};
    use super::*;
    use crate::stores::{ConnectionStatus, NoopHostBridge};

    #[test]
    fn state_labels_badges_and_visual_mapping_match_spec() {
        assert_eq!(assistant_state_label("off", false), "Ready when you are");
        assert_eq!(
            assistant_state_label("armed", false),
            "Waiting for your wake phrase"
        );
        assert_eq!(assistant_state_label("listening", false), "Listening");
        assert_eq!(assistant_state_label("thinking", false), "Thinking");
        assert_eq!(
            assistant_state_label("acting", false),
            "Working on your request"
        );
        assert_eq!(
            assistant_state_label("awaiting", false),
            "Waiting for your approval"
        );
        assert_eq!(assistant_state_label("speaking", false), "Speaking");
        assert_eq!(assistant_state_label("error", false), "Needs attention");
        assert_eq!(assistant_state_label("listening", true), "Microphone muted");

        assert_eq!(state_badge("off", false), ("Off", BadgeTone::Gray));
        assert_eq!(state_badge("armed", false), ("Armed", BadgeTone::Green));
        assert_eq!(state_badge("listening", true), ("Muted", BadgeTone::Amber));
        assert_eq!(
            state_badge("awaiting", false),
            ("Awaiting", BadgeTone::Amber)
        );
        assert_eq!(state_badge("error", false), ("Error", BadgeTone::Red));

        assert_eq!(visual_state_from_str("armed"), AssistantVisualState::Idle);
        assert_eq!(
            visual_state_from_str("listening"),
            AssistantVisualState::Listening
        );
        assert_eq!(
            visual_state_from_str("speaking"),
            AssistantVisualState::Speaking
        );

        assert_eq!(format_bytes(512 * 1024), "512 KB");
        assert_eq!(format_bytes(12 * 1024 * 1024), "12.0 MB");
        assert_eq!(format_bytes(4 * 1024 * 1024 * 1024), "4.00 GB");

        let fresh = MicrophoneStatus {
            connected: true,
            level: 0.25,
            last_frame_at: 100.0,
            last_sound_at: 99.0,
            label: "Built-in Mic".to_string(),
        };
        assert!(is_mic_fresh(Some(&fresh), 101.0));
        assert!(!is_mic_fresh(Some(&fresh), 103.5));
    }

    fn test_stores(cx: &mut TestAppContext) -> AppStores {
        cx.background_executor.allow_parking();
        let tmp = std::env::temp_dir().join(format!(
            "orqis-assistant-view-test-{}.json",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::env::set_var("ORQIS_UI_PREFS_PATH", &tmp);
        cx.update(|cx| {
            OrqisTheme::install(ThemeMode::Light, cx);
            AppStores::new(
                Some("http://127.0.0.1:18765".to_string()),
                Some(Arc::new(NoopHostBridge)),
                cx,
            )
        })
    }

    fn sample_status() -> AssistantStatusView {
        AssistantStatusView {
            state: "listening".to_string(),
            error: None,
            session_id: Some("sess-1".to_string()),
            turn_id: "turn-1".to_string(),
            conversation_id: Some("conv-1".to_string()),
            voice: true,
            muted: false,
            microphone: MicrophoneStatus {
                connected: true,
                level: 0.35,
                last_frame_at: now_epoch_secs(),
                last_sound_at: now_epoch_secs(),
                label: "Studio Mic".to_string(),
            },
            testing: false,
            runtime_ready: true,
            model_ready: true,
            visual_ready: false,
            settings: AssistantSettings::default(),
            setup: AssistantSetupStatus {
                state: "running".to_string(),
                stage: "Downloading vision model".to_string(),
                received: Some(500_000_000),
                total: Some(1_000_000_000),
            },
            browser: BrowserStatus {
                connected: false,
                paired: true,
                name: "Chrome".to_string(),
            },
            memories: vec![AssistantMemory {
                key: "tone".to_string(),
                text: "Prefer concise replies".to_string(),
                source_message: "msg-1".to_string(),
                updated_at: 100.0,
            }],
            messages: vec![
                Message {
                    id: "u-1".to_string(),
                    conversation_id: "conv-1".to_string(),
                    role: "user".to_string(),
                    content: "Check my notes".to_string(),
                    reasoning: String::new(),
                    model_id: None,
                    route_reason: None,
                    status: "complete".to_string(),
                    error: None,
                    stats: None,
                    attachments: None,
                    created_at: 1.0,
                    tool_calls: None,
                },
                Message {
                    id: "a-1".to_string(),
                    conversation_id: "conv-1".to_string(),
                    role: "assistant".to_string(),
                    content: "Here is a **markdown** summary.".to_string(),
                    reasoning: String::new(),
                    model_id: Some("qwen-4b".to_string()),
                    route_reason: None,
                    status: "complete".to_string(),
                    error: None,
                    stats: None,
                    attachments: None,
                    created_at: 2.0,
                    tool_calls: Some(vec![ToolCallEntry {
                        id: "tc-1".to_string(),
                        name: "read_file".to_string(),
                        title: "Read notes.txt".to_string(),
                        args: json!({ "path": "notes.txt" }),
                        status: "ok".to_string(),
                        error: None,
                        preview: Some("hello".to_string()),
                        duration_ms: Some(12),
                        files: None,
                        files_abs: None,
                        snapshot: None,
                        approval: None,
                    }]),
                },
            ],
        }
    }

    #[gpui::test]
    fn assistant_view_and_overlay_render_cleanly_in_gpui(cx: &mut TestAppContext) {
        let stores = test_stores(cx);
        cx.update(|cx| {
            stores.connection.update(cx, |c, cx| {
                c.status = ConnectionStatus::Live;
                cx.notify();
            });
            stores.assistant.update(cx, |a, cx| {
                let status = sample_status();
                a.microphone = Some(status.microphone.clone());
                a.status = Some(status);
                a.transcript = "check my notes".to_string();
                a.last_pair_code = Some(("482910".to_string(), 120));
                cx.notify();
            });
            stores.tools.update(cx, |t, cx| {
                t.approvals.push(ApprovalRequestView {
                    id: "ap-1".to_string(),
                    tool: "run_command".to_string(),
                    group: "shell".to_string(),
                    title: "Run ls".to_string(),
                    detail: "ls -la".to_string(),
                    context: json!({}),
                    created_at: 10.0,
                });
                cx.notify();
            });
        });

        let main_win = cx.add_window(|_, cx| {
            let mut view = AssistantView::new(stores.clone(), cx);
            view.show_settings = true;
            view.show_history = true;
            view
        });

        let overlay_win = cx.open_window(size(px(410.0), px(390.0)), |_, cx| {
            AssistantOverlayView::new(stores.clone(), cx)
        });

        cx.run_until_parked();
        main_win
            .update(cx, |view, window, cx| {
                let _ = view.render(window, cx);
            })
            .expect("render AssistantView");
        overlay_win
            .update(cx, |view, window, cx| {
                let _ = view.render(window, cx);
            })
            .expect("render AssistantOverlayView");
    }
}
