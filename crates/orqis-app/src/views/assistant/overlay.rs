use std::time::Duration;

use gpui::{
    div, prelude::FluentBuilder as _, px, AppContext as _, Context, Entity, FontWeight,
    IntoElement, ParentElement, Render, SharedString, Styled, Task, Window,
};
use orqis_ui_kit::{
    Badge, BadgeTone, Button, ButtonSize, IconButton, Input, InputEvent, InputState, MarkdownView,
    OrqisIcon, OrqisTheme, ScrollableElement as _, FONT_MONO,
};

use super::microphone::{
    assistant_state_label, now_epoch_secs, render_assistant_face, state_badge, AssistantMicrophone,
};
use crate::stores::AppStores;

pub struct AssistantOverlayView {
    stores: AppStores,
    composer_input: Option<Entity<InputState>>,
    ticker: Option<Task<()>>,
}

impl AssistantOverlayView {
    pub fn new(stores: AppStores, cx: &mut Context<Self>) -> Self {
        cx.observe(&stores.assistant, |this, assistant, cx| {
            let voice = assistant.read(cx).status.as_ref().is_some_and(|s| s.voice);
            this.sync_ticker(voice, cx);
            cx.notify();
        })
        .detach();
        cx.observe(&stores.tools, |_, _, cx| cx.notify()).detach();
        cx.observe(&stores.connection, |_, _, cx| cx.notify())
            .detach();

        let voice = stores
            .assistant
            .read(cx)
            .status
            .as_ref()
            .is_some_and(|s| s.voice);
        let mut view = Self {
            stores,
            composer_input: None,
            ticker: None,
        };
        view.sync_ticker(voice, cx);
        view
    }

    fn sync_ticker(&mut self, active: bool, cx: &mut Context<Self>) {
        if active {
            if self.ticker.is_none() {
                let task = cx.spawn(async move |this, cx| loop {
                    cx.background_executor().timer(Duration::from_secs(1)).await;
                    let keep_going = this
                        .update(cx, |view, cx| {
                            let voice = view
                                .stores
                                .assistant
                                .read(cx)
                                .status
                                .as_ref()
                                .is_some_and(|s| s.voice);
                            if voice {
                                cx.notify();
                            } else {
                                view.ticker = None;
                            }
                            voice
                        })
                        .unwrap_or(false);
                    if !keep_going {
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
        let state = cx.new(|cx| InputState::new(window, cx).placeholder("Ask Orqis…"));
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
}

impl Render for AssistantOverlayView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        let composer = self.ensure_composer(window, cx);
        let composer_text = composer.read(cx).value().trim().to_string();

        let live = self.stores.connection.read(cx).is_live();
        let (status_opt, transcript, mic_opt) = {
            let a = self.stores.assistant.read(cx);
            (a.status.clone(), a.transcript.clone(), a.microphone.clone())
        };
        let approval = self.stores.tools.read(cx).approvals.first().cloned();

        let state_str = status_opt
            .as_ref()
            .map(|s| s.state.as_str())
            .unwrap_or("off");
        let voice = status_opt.as_ref().is_some_and(|s| s.voice);
        let muted = status_opt.as_ref().is_some_and(|s| s.muted);
        let testing = status_opt.as_ref().is_some_and(|s| s.testing);
        let model_ready = status_opt.as_ref().is_some_and(|s| s.model_ready);
        let busy = matches!(state_str, "thinking" | "acting" | "awaiting");
        let wake_phrase = status_opt
            .as_ref()
            .map(|s| s.settings.wake_phrase.as_str())
            .unwrap_or("Hey Orquis");
        let mic = mic_opt.or_else(|| status_opt.as_ref().map(|s| s.microphone.clone()));
        let now = now_epoch_secs();
        let (badge_label, badge_tone) = state_badge(state_str, muted);

        let can_send = !composer_text.is_empty() && !busy && live && model_ready && !testing;

        let stores_hide = self.stores.clone();
        let stores_listen = self.stores.clone();
        let stores_mute = self.stores.clone();
        let stores_interrupt = self.stores.clone();
        let stores_stop = self.stores.clone();

        let header = div()
            .flex()
            .items_center()
            .gap_3()
            .border_b_1()
            .border_color(theme.border)
            .px_4()
            .py_3()
            .child(render_assistant_face(
                "overlay-assistant-face",
                state_str,
                muted,
                mic.as_ref(),
                true,
                now,
            ))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(14.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child("Orqis"),
                            )
                            .child(Badge::new(badge_label).tone(badge_tone)),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.muted)
                            .child("Local assistant"),
                    ),
            )
            .child(
                IconButton::new("overlay-close-btn", OrqisIcon::X).on_click(move |_, _, cx| {
                    stores_hide.bridge.show_assistant_overlay(false);
                    stores_hide.assistant.update(cx, |a, cx| {
                        a.overlay_open = false;
                        cx.notify();
                    });
                }),
            );

        let mut body = div()
            .min_h_0()
            .flex_1()
            .overflow_y_scrollbar()
            .flex()
            .flex_col()
            .gap(px(8.0))
            .p_3()
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.text)
                    .child(assistant_state_label(state_str, muted)),
            )
            .child(AssistantMicrophone::new(mic, voice, muted, now).compact(true));

        if !transcript.is_empty() {
            body = body.child(
                div()
                    .rounded(px(10.0))
                    .bg(theme.surface_2)
                    .px(px(10.0))
                    .py(px(6.0))
                    .text_size(px(12.0))
                    .text_color(theme.muted)
                    .child(format!("You: {transcript}")),
            );
        }

        if let Some(ap) = approval {
            let ap_id_cancel = ap.id.clone();
            let ap_id_approve = ap.id.clone();
            let stores_cancel = self.stores.clone();
            let stores_approve = self.stores.clone();
            body = body.child(
                div()
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(theme.warn.opacity(0.45))
                    .bg(theme.warn_soft)
                    .p(px(10.0))
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_size(px(12.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(ap.title),
                            )
                            .child(Badge::new("Approval").tone(BadgeTone::Amber)),
                    )
                    .when(!ap.detail.trim().is_empty(), |el| {
                        el.child(
                            div()
                                .max_h(px(72.0))
                                .overflow_y_scrollbar()
                                .rounded(px(6.0))
                                .bg(theme.surface.opacity(0.7))
                                .p(px(6.0))
                                .font_family(FONT_MONO)
                                .text_size(px(11.0))
                                .text_color(theme.text)
                                .child(ap.detail),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .pt(px(2.0))
                            .child(
                                Button::new("overlay-approval-cancel")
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
                                Button::new("overlay-approval-approve")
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

        let messages = status_opt
            .as_ref()
            .map(|s| s.messages.as_slice())
            .unwrap_or(&[]);

        if messages.is_empty() {
            let phonetic = if wake_phrase.eq_ignore_ascii_case("hey orquis") {
                " (hey or-kiss)"
            } else {
                ""
            };
            body = body.child(
                div()
                    .mt_1()
                    .text_size(px(12.5))
                    .text_color(theme.muted)
                    .child(format!(
                        "Say “{wake_phrase}”{phonetic}, or choose Talk now."
                    )),
            );
        } else {
            let recent_start = messages.len().saturating_sub(6);
            let mut msg_col = div().flex().flex_col().gap(px(6.0)).mt_1();
            for (ix, m) in messages[recent_start..].iter().enumerate() {
                let is_user = m.role == "user";
                let msg_id = format!("overlay-msg-{}-{ix}", m.id);
                let mut bubble = div()
                    .max_w(px(330.0))
                    .rounded(px(10.0))
                    .px(px(10.0))
                    .py(px(7.0));
                if is_user {
                    bubble = bubble
                        .ml_auto()
                        .bg(theme.brand_soft)
                        .text_size(px(12.5))
                        .text_color(theme.text)
                        .child(m.content.clone());
                } else {
                    let streaming = m.status == "streaming";
                    let content: SharedString = if m.content.is_empty() && streaming {
                        "Thinking…".into()
                    } else {
                        m.content.clone().into()
                    };
                    bubble = bubble
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.surface_2.opacity(0.55))
                        .child(MarkdownView::new(msg_id, content).streaming(streaming));
                    if let Some(calls) = &m.tool_calls {
                        if !calls.is_empty() {
                            let mut pills = div().mt(px(4.0)).flex().flex_wrap().gap(px(4.0));
                            for call in calls {
                                let tone = match call.status.as_str() {
                                    "running" => BadgeTone::Blue,
                                    "ok" => BadgeTone::Green,
                                    "denied" => BadgeTone::Gray,
                                    _ => BadgeTone::Red,
                                };
                                pills = pills.child(Badge::new(call.title.clone()).tone(tone));
                            }
                            bubble = bubble.child(pills);
                        }
                    }
                    if let Some(err) = &m.error {
                        bubble = bubble.child(
                            div()
                                .mt_1()
                                .text_size(px(11.5))
                                .text_color(theme.danger)
                                .child(err.clone()),
                        );
                    }
                }
                msg_col = msg_col.child(bubble);
            }
            body = body.child(msg_col);
        }

        if let Some(err) = status_opt.as_ref().and_then(|s| s.error.as_ref()) {
            body = body.child(
                div()
                    .rounded(px(8.0))
                    .bg(theme.danger_soft)
                    .px(px(10.0))
                    .py(px(6.0))
                    .text_size(px(12.0))
                    .text_color(theme.danger)
                    .child(err.clone()),
            );
        }

        let quick_input = div()
            .flex()
            .items_center()
            .gap(px(6.0))
            .border_t_1()
            .border_color(theme.border)
            .px_3()
            .py(px(8.0))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(Input::new(&composer).disabled(!live || !model_ready || testing)),
            )
            .child(
                Button::new("overlay-send-btn")
                    .primary()
                    .size(ButtonSize::Sm)
                    .icon(OrqisIcon::ArrowUp)
                    .icon_only(true)
                    .disabled(!can_send)
                    .on_click(cx.listener(|this, _, window, cx| {
                        this.submit_turn(window, cx);
                    })),
            );

        let footer = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap(px(6.0))
            .border_t_1()
            .border_color(theme.border)
            .px_3()
            .py(px(8.0))
            .child(
                Button::new("overlay-talk-btn")
                    .primary()
                    .size(ButtonSize::Sm)
                    .icon(OrqisIcon::Mic)
                    .label("Talk now")
                    .disabled(!voice || muted || state_str == "awaiting")
                    .on_click(move |_, _, cx| {
                        stores_listen.assistant.update(cx, |a, cx| {
                            a.listen_now(&stores_listen, cx);
                        });
                    }),
            )
            .child(
                Button::new("overlay-mute-btn")
                    .size(ButtonSize::Sm)
                    .icon(if muted {
                        OrqisIcon::Mic
                    } else {
                        OrqisIcon::MicOff
                    })
                    .label(if muted { "Unmute" } else { "Mute" })
                    .disabled(!voice)
                    .on_click(move |_, _, cx| {
                        stores_mute.assistant.update(cx, |a, cx| {
                            a.mute(&stores_mute, cx);
                        });
                    }),
            )
            .child(
                Button::new("overlay-interrupt-btn")
                    .size(ButtonSize::Sm)
                    .icon(OrqisIcon::Square)
                    .label("Stop")
                    .disabled(!voice && !busy)
                    .on_click(move |_, _, cx| {
                        stores_interrupt.assistant.update(cx, |a, cx| {
                            a.interrupt(&stores_interrupt, cx);
                        });
                    }),
            )
            .child(
                Button::new("overlay-end-btn")
                    .size(ButtonSize::Sm)
                    .icon(OrqisIcon::Power)
                    .label("End")
                    .ml_auto()
                    .disabled(
                        !voice
                            && status_opt
                                .as_ref()
                                .and_then(|s| s.session_id.as_ref())
                                .is_none(),
                    )
                    .on_click(move |_, _, cx| {
                        stores_stop.assistant.update(cx, |a, cx| {
                            a.stop(&stores_stop, cx);
                        });
                    }),
            );

        div()
            .size_full()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(16.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .text_color(theme.text)
            .child(header)
            .child(body)
            .child(quick_input)
            .child(footer)
    }
}
