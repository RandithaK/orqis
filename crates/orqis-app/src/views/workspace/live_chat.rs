use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use gpui::{
    div, img, prelude::FluentBuilder as _, px, AnyElement, App, CursorStyle, ElementId, FontWeight,
    InteractiveElement as _, IntoElement, ObjectFit, ParentElement, ScrollHandle, SharedString,
    StatefulInteractiveElement as _, Styled, StyledImage as _, TimedTransformation, Transformation,
    Window,
};
use orqis_ui_kit::{
    icon, is_image_path, logo_mark, Badge, BadgeTone, IconButton, MarkdownView, OrqisIcon,
    OrqisTheme, ScrollableElement as _, ToolCallsList,
};

use super::artifacts::{
    open_artifact_path, resolve_image_source, show_artifact_in_folder, ArtifactAction,
};
use crate::stores::{
    size_for, AppStores, LiveMessage, MessageStatus, PageId, SwitchingInfo, WorkspaceMode,
};

pub const CHAT_SUGGESTIONS: &[&str] = &[
    "Explain the difference between RAM and VRAM in two short paragraphs",
    "Write a Python function that removes duplicate rows from a CSV",
    "Compare SQLite and PostgreSQL for a small desktop app",
];

pub const IMAGE_SUGGESTIONS: &[&str] = &[
    "A sunlit architectural studio desk with a mechanical keyboard and warm plants, editorial photo",
    "Minimalist isometric 3D illustration of a local neural router chip in emerald and matte charcoal",
    "Misty pine mountains at dawn, cinematic wide-angle landscape photography",
];

#[derive(Default)]
pub struct LiveChatState {
    pub expanded_thinking: HashSet<String>,
    pub scroll_handle: ScrollHandle,
    last_msg_count: usize,
    last_tail_len: usize,
}

impl LiveChatState {
    pub fn toggle_thinking(&mut self, msg_id: &str) {
        if !self.expanded_thinking.insert(msg_id.to_string()) {
            self.expanded_thinking.remove(msg_id);
        }
    }

    pub fn sync_auto_scroll(&mut self, messages: &[LiveMessage]) {
        let count = messages.len();
        let tail_len = messages
            .last()
            .map(|m| m.content.len() + m.reasoning.len())
            .unwrap_or(0);
        if count != self.last_msg_count || tail_len > self.last_tail_len {
            let near_bottom = {
                let off = self.scroll_handle.offset();
                let max = self.scroll_handle.max_offset();
                (max.y + off.y) < px(240.0) || count > self.last_msg_count
            };
            if near_bottom {
                self.scroll_handle.scroll_to_bottom();
            }
            self.last_msg_count = count;
            self.last_tail_len = tail_len;
        }
    }
}

pub type ToggleThinkingHandler = Rc<dyn Fn(String, &mut Window, &mut App) + 'static>;

fn model_display_name(id: Option<&str>, stores: &AppStores, cx: &App) -> String {
    let Some(id) = id else {
        return String::new();
    };
    stores
        .models
        .read(cx)
        .models
        .iter()
        .find(|m| m.id == id)
        .map(|m| m.name.clone())
        .unwrap_or_else(|| id.to_string())
}

pub fn render_live_chat_thread(
    chat_state: &mut LiveChatState,
    mode: WorkspaceMode,
    stores: &AppStores,
    on_toggle_thinking: ToggleThinkingHandler,
    on_preview_image: ArtifactAction,
    cx: &App,
    theme: &OrqisTheme,
) -> AnyElement {
    let chat = stores.chat.read(cx);
    let messages = &chat.messages;
    chat_state.sync_auto_scroll(messages);

    if messages.is_empty() {
        return render_empty_chat(mode, stores, cx, theme);
    }

    let switching = chat.switching.clone();
    let mut thread = div()
        .id("live-chat-thread")
        .min_h_0()
        .flex_1()
        .overflow_y_scroll()
        .track_scroll(&chat_state.scroll_handle)
        .flex()
        .flex_col()
        .gap(px(20.0))
        .px_6()
        .py_5();

    for msg in messages {
        if msg.role == "user" {
            thread = thread.child(render_user_bubble(msg, theme));
        } else {
            let sw = switching.as_ref().filter(|s| s.message_id == msg.id);
            let thinking_open = chat_state.expanded_thinking.contains(&msg.id);
            thread = thread.child(render_assistant_reply(
                msg,
                sw,
                thinking_open,
                stores,
                on_toggle_thinking.clone(),
                on_preview_image.clone(),
                cx,
                theme,
            ));
        }
    }

    div()
        .relative()
        .min_h_0()
        .flex_1()
        .flex()
        .flex_col()
        .child(thread)
        .vertical_scrollbar(&chat_state.scroll_handle)
        .into_any_element()
}

fn render_empty_chat(
    mode: WorkspaceMode,
    stores: &AppStores,
    cx: &App,
    theme: &OrqisTheme,
) -> AnyElement {
    let is_image = mode == WorkspaceMode::Image;
    let title = if is_image {
        "Generate images locally"
    } else {
        "Chat with your local models"
    };
    let subtitle = if is_image {
        "Describe what you want to create. Images are generated locally on your GPU and saved to your project."
    } else {
        "Orqis picks the right model for each message and loads it on your GPU. Nothing leaves this computer."
    };

    let suggestions = if is_image {
        IMAGE_SUGGESTIONS
    } else {
        CHAT_SUGGESTIONS
    };

    let mut chips = div()
        .mt_5()
        .flex()
        .w_full()
        .max_w(px(560.0))
        .flex_col()
        .gap_2();

    for (ix, prompt) in suggestions.iter().enumerate() {
        let p = (*prompt).to_string();
        let st = stores.clone();
        chips = chips.child(
            div()
                .id(ElementId::Name(SharedString::from(format!(
                    "chat-starter-{ix}"
                ))))
                .cursor(CursorStyle::PointingHand)
                .rounded(px(12.0))
                .border_1()
                .border_color(theme.border)
                .bg(theme.surface)
                .px_4()
                .py(px(10.0))
                .text_left()
                .text_size(px(13.0))
                .text_color(theme.text)
                .hover(|s| {
                    s.border_color(theme.brand.opacity(0.45))
                        .bg(theme.brand_soft.opacity(0.4))
                })
                .on_click(move |_, _, cx| {
                    if is_image {
                        let (ready, model_id, width, height) = {
                            let img_store = st.images.read(cx);
                            let ready = img_store.status.as_ref().is_some_and(|s| s.ready);
                            let model = img_store.status.as_ref().and_then(|s| {
                                let target_id = img_store
                                    .pick_model
                                    .as_deref()
                                    .or(s.default_model.as_deref());
                                s.models
                                    .iter()
                                    .find(|m| Some(m.id.as_str()) == target_id)
                                    .or_else(|| s.models.iter().find(|m| m.installed))
                            });
                            let (w, h) = size_for(img_store.pick_size, model.map(|m| m.width));
                            (ready, model.map(|m| m.id.clone()), w, h)
                        };
                        if !ready {
                            st.app.update(cx, |app, cx| {
                                app.toast_error(
                                    "Set up image generation first on the Images page.",
                                    cx,
                                );
                                app.set_page(PageId::Images, cx);
                            });
                            return;
                        }
                        st.chat.update(cx, |chat, cx| {
                            chat.send_image(p.clone(), model_id, width, height, &st, cx);
                        });
                    } else {
                        st.chat.update(cx, |chat, cx| {
                            chat.send(p.clone(), Vec::new(), &st, cx);
                        });
                    }
                })
                .child(*prompt),
        );
    }

    let badge_icon = if is_image {
        div()
            .flex()
            .size(px(44.0))
            .items_center()
            .justify_center()
            .rounded(px(14.0))
            .bg(theme.brand_soft)
            .child(icon(OrqisIcon::ImageIcon, px(22.0), theme.brand))
            .into_any_element()
    } else {
        logo_mark(px(44.0), theme.brand).into_any_element()
    };

    div()
        .min_h_0()
        .flex_1()
        .flex()
        .flex_col()
        .items_center()
        .justify_center()
        .px_6()
        .py_8()
        .child(badge_icon)
        .child(
            div()
                .mt_3()
                .text_size(px(19.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text)
                .child(title),
        )
        .child(
            div()
                .mt_1()
                .max_w(px(440.0))
                .text_center()
                .text_size(px(13.0))
                .text_color(theme.muted)
                .child(subtitle),
        )
        .child(chips)
        .when(
            is_image
                && !stores
                    .images
                    .read(cx)
                    .status
                    .as_ref()
                    .is_some_and(|s| s.ready),
            |el| {
                let st = stores.clone();
                el.child(
                    div()
                        .id("empty-img-setup")
                        .mt_4()
                        .cursor(CursorStyle::PointingHand)
                        .rounded(px(10.0))
                        .border_1()
                        .border_color(theme.warn.opacity(0.45))
                        .bg(theme.warn_soft)
                        .px_3()
                        .py(px(6.0))
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.warn)
                        .on_click(move |_, _, cx| {
                            st.app
                                .update(cx, |app, cx| app.set_page(PageId::Images, cx));
                        })
                        .child("Image generation not set up yet — open Images page"),
                )
            },
        )
        .into_any_element()
}

fn render_user_bubble(msg: &LiveMessage, theme: &OrqisTheme) -> AnyElement {
    let atts = msg.attachments.as_deref().unwrap_or(&[]);
    div()
        .flex()
        .items_start()
        .gap_3()
        .child(
            div()
                .flex()
                .size(px(38.0))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(theme.surface_3)
                .child(icon(OrqisIcon::User, px(18.0), theme.muted)),
        )
        .child(
            div()
                .min_w_0()
                .flex_1()
                .rounded(px(16.0))
                .bg(theme.surface_2)
                .px_4()
                .py_3()
                .child(
                    div()
                        .text_size(px(14.0))
                        .line_height(px(21.0))
                        .text_color(theme.text)
                        .child(msg.content.clone()),
                )
                .when(!atts.is_empty(), |el| {
                    let mut row = div().mt_2().flex().flex_wrap().gap(px(6.0));
                    for att in atts {
                        row = row.child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(6.0))
                                .rounded(px(8.0))
                                .border_1()
                                .border_color(theme.border)
                                .bg(theme.surface)
                                .px_2()
                                .py(px(2.0))
                                .text_size(px(12.0))
                                .text_color(theme.muted)
                                .child(icon(OrqisIcon::Paperclip, px(12.0), theme.muted))
                                .child(att.name.clone()),
                        );
                    }
                    el.child(row)
                }),
        )
        .into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_assistant_reply(
    msg: &LiveMessage,
    switching: Option<&SwitchingInfo>,
    thinking_open: bool,
    stores: &AppStores,
    on_toggle_thinking: ToggleThinkingHandler,
    on_preview_image: ArtifactAction,
    cx: &App,
    theme: &OrqisTheme,
) -> AnyElement {
    let streaming = msg.status == MessageStatus::Streaming;
    let has_tools = msg.tool_calls.as_ref().is_some_and(|t| !t.is_empty());
    let waiting = streaming && msg.content.is_empty() && msg.reasoning.is_empty() && !has_tools;

    let model_name = model_display_name(msg.model_id.as_deref(), stores, cx);

    let mut body = div().min_w_0().flex_1().flex().flex_col().child(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_2()
            .child(
                div()
                    .text_size(px(14.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text)
                    .child("Orqis"),
            )
            .when(!model_name.is_empty(), |el| {
                el.child(
                    Badge::new(model_name)
                        .tone(BadgeTone::Gray)
                        .icon(OrqisIcon::Route),
                )
            })
            .when_some(msg.route_reason.clone(), |el, reason| {
                el.when(!reason.is_empty(), |el| {
                    el.child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(theme.faint)
                            .child(reason),
                    )
                })
            }),
    );

    if waiting {
        let status_text = if let Some(sw) = switching {
            let sw_name = model_display_name(Some(&sw.model_id), stores, cx);
            if sw.evicted.is_empty() {
                format!("Loading {sw_name}…")
            } else {
                let evicted_names: Vec<String> = sw
                    .evicted
                    .iter()
                    .map(|id| model_display_name(Some(id), stores, cx))
                    .collect();
                format!(
                    "Loading {sw_name} (unloaded {} to make room)…",
                    evicted_names.join(", ")
                )
            }
        } else {
            "Working…".to_string()
        };

        body = body.child(
            div()
                .mt_2()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(13.0))
                .text_color(theme.muted)
                .child(
                    icon(OrqisIcon::Loader2, px(15.0), theme.brand).with_timed_transformation(
                        TimedTransformation::rotation(
                            Duration::from_millis(900),
                            Transformation::default(),
                        ),
                    ),
                )
                .child(status_text),
        );
    }

    if !msg.reasoning.is_empty() {
        let show_body = thinking_open || (streaming && msg.content.is_empty());
        let chevron = if show_body {
            OrqisIcon::ChevronDown
        } else {
            OrqisIcon::ChevronRight
        };
        let label = if streaming && msg.content.is_empty() {
            "Thinking…".to_string()
        } else {
            let approx_tokens = ((msg.reasoning.len() as f64) / 3.5).round().max(1.0) as u64;
            format!("Thought for ~{approx_tokens} tokens")
        };

        let msg_id_t = msg.id.clone();
        let cb_t = on_toggle_thinking;
        body = body.child(
            div()
                .mt_2()
                .flex()
                .flex_col()
                .child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!(
                            "think-toggle-{}",
                            msg.id
                        ))))
                        .flex()
                        .items_center()
                        .gap(px(6.0))
                        .cursor(CursorStyle::PointingHand)
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted)
                        .hover(|s| s.text_color(theme.text))
                        .on_click(move |_, window, cx| {
                            cb_t(msg_id_t.clone(), window, cx);
                        })
                        .child(icon(chevron, px(14.0), theme.faint))
                        .child(icon(OrqisIcon::Brain, px(14.0), theme.muted))
                        .child(label),
                )
                .when(show_body, |el| {
                    el.child(
                        div()
                            .mt_1()
                            .max_h(px(240.0))
                            .overflow_y_scrollbar()
                            .rounded_r(px(10.0))
                            .border_l_2()
                            .border_color(theme.border)
                            .bg(theme.surface_2.opacity(0.65))
                            .px_3()
                            .py_2()
                            .text_size(px(12.5))
                            .line_height(px(19.0))
                            .text_color(theme.muted)
                            .child(msg.reasoning.clone()),
                    )
                }),
        );
    }

    if let Some(calls) = &msg.tool_calls {
        if !calls.is_empty() {
            let waiting_tools: Vec<String> = stores
                .tools
                .read(cx)
                .approvals
                .iter()
                .filter(|a| {
                    a.context.get("message_id").and_then(|v| v.as_str()) == Some(msg.id.as_str())
                })
                .map(|a| a.tool.clone())
                .collect();

            let stores_img = stores.clone();
            let stores_open = stores.clone();
            let stores_show = stores.clone();

            body = body.child(
                ToolCallsList::new(
                    SharedString::from(format!("chat-tools-{}", msg.id)),
                    calls.clone(),
                )
                .waiting_tool_names(waiting_tools)
                .image_preview_resolver(move |path| Some(resolve_image_source(&stores_img, path)))
                .on_open_file(move |path, _, cx| {
                    open_artifact_path(path, &stores_open, cx);
                })
                .on_show_in_folder(move |path, _, cx| {
                    show_artifact_in_folder(path, &stores_show, cx);
                }),
            );
        }
    }

    // Active image generation progress indicator
    let is_image_reply = msg
        .route_reason
        .as_deref()
        .is_some_and(|r| r.starts_with("Image"));
    if streaming && is_image_reply {
        if let Some(job) = stores.images.read(cx).active_job() {
            let phase_txt = match job.phase.as_deref() {
                Some("optimizing") => {
                    "Optimizing the image model for your GPU (once, about 30s)…".to_string()
                }
                Some("loading") => {
                    "Loading the image model (the first image takes a few seconds)…".to_string()
                }
                _ => format!("Step {} of {}", job.step, job.steps.max(1)),
            };
            body = body.child(
                div()
                    .mt_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .text_size(px(12.5))
                    .text_color(theme.muted)
                    .child(
                        icon(OrqisIcon::Loader2, px(14.0), theme.brand).with_timed_transformation(
                            TimedTransformation::rotation(
                                Duration::from_millis(900),
                                Transformation::default(),
                            ),
                        ),
                    )
                    .child(phase_txt),
            );
        }
    }

    // Inline markdown content (with streaming caret)
    if !msg.content.is_empty() {
        let stores_link = stores.clone();
        body = body.child(
            div().mt(px(6.0)).child(
                MarkdownView::new(
                    SharedString::from(format!("chat-md-{}", msg.id)),
                    msg.content.clone(),
                )
                .streaming(streaming)
                .on_open_link(move |url, _, cx| {
                    open_artifact_path(url, &stores_link, cx);
                }),
            ),
        );
    }

    // Render any inline generated image paths referenced directly in markdown `![...](path)`
    // (when not already shown by tool_calls files_abs)
    let inline_images = extract_inline_image_paths(&msg.content, msg.tool_calls.as_deref());
    if !inline_images.is_empty() {
        let mut img_row = div().mt_2().flex().flex_wrap().gap_3();
        for (ix, path) in inline_images.into_iter().enumerate() {
            let src = resolve_image_source(stores, &path);
            let p_open = path.clone();
            let p_show = path.clone();
            let p_prev = path.clone();
            let st_open = stores.clone();
            let st_show = stores.clone();
            let cb_prev = on_preview_image.clone();

            let file_name = path
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(path.as_str())
                .to_string();

            img_row = img_row.child(
                div()
                    .overflow_hidden()
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.surface)
                    .child(
                        div()
                            .id(ElementId::Name(SharedString::from(format!(
                                "inline-img-{}-{ix}",
                                msg.id
                            ))))
                            .cursor(CursorStyle::PointingHand)
                            .bg(gpui::white())
                            .on_click(move |_, window, cx| {
                                cb_prev(p_prev.clone(), window, cx);
                            })
                            .child(
                                img(src)
                                    .max_h(px(280.0))
                                    .max_w(px(440.0))
                                    .object_fit(ObjectFit::Contain),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1()
                            .border_t_1()
                            .border_color(theme.border)
                            .px_2()
                            .py_1()
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(theme.muted)
                                    .child(file_name),
                            )
                            .child(
                                IconButton::new(
                                    SharedString::from(format!("img-open-{}-{ix}", msg.id)),
                                    OrqisIcon::ExternalLink,
                                )
                                .on_click(move |_, _, cx| {
                                    open_artifact_path(p_open.clone(), &st_open, cx);
                                }),
                            )
                            .child(
                                IconButton::new(
                                    SharedString::from(format!("img-show-{}-{ix}", msg.id)),
                                    OrqisIcon::FolderOpen,
                                )
                                .on_click(move |_, _, cx| {
                                    show_artifact_in_folder(p_show.clone(), &st_show, cx);
                                }),
                            ),
                    ),
            );
        }
        body = body.child(img_row);
    }

    if msg.status == MessageStatus::Cancelled {
        let note = if msg.content.is_empty() {
            "Stopped before any text was generated."
        } else {
            "Stopped."
        };
        body = body.child(
            div()
                .mt_2()
                .text_size(px(12.0))
                .text_color(theme.muted)
                .child(note),
        );
    }

    if msg.status == MessageStatus::Error {
        if let Some(err) = &msg.error {
            body = body.child(
                div()
                    .mt_2()
                    .flex()
                    .items_start()
                    .gap_2()
                    .rounded(px(10.0))
                    .bg(theme.danger_soft)
                    .px_3()
                    .py_2()
                    .text_size(px(12.5))
                    .text_color(theme.danger)
                    .child(icon(OrqisIcon::AlertTriangle, px(15.0), theme.danger))
                    .child(err.clone()),
            );
        }
    }

    if !streaming {
        if let Some(stats) = &msg.stats {
            let mut badges = div().mt_2().flex().flex_wrap().items_center().gap(px(6.0));
            let mut any_stat = false;

            if let Some(ttft) = stats.ttft_ms {
                any_stat = true;
                badges = badges.child(
                    Badge::new(format!("{} ms TTFT", ttft.round() as i64)).tone(BadgeTone::Outline),
                );
            }
            if let Some(tok_s) = stats.tok_s {
                any_stat = true;
                badges =
                    badges.child(Badge::new(format!("{tok_s:.1} tok/s")).tone(BadgeTone::Outline));
            }
            if let Some(tokens) = stats.completion_tokens {
                any_stat = true;
                badges =
                    badges.child(Badge::new(format!("{tokens} tokens")).tone(BadgeTone::Outline));
            }
            if let Some(sw) = stats.switch_s {
                if sw > 0.05 {
                    any_stat = true;
                    badges = badges
                        .child(Badge::new(format!("switch {sw:.1}s")).tone(BadgeTone::Outline));
                }
            }
            if let Some(calls) = &msg.tool_calls {
                if !calls.is_empty() {
                    any_stat = true;
                    let n = calls.len();
                    badges = badges.child(
                        Badge::new(format!("{n} tool call{}", if n == 1 { "" } else { "s" }))
                            .tone(BadgeTone::Outline),
                    );
                }
            }
            if any_stat {
                body = body.child(badges);
            }
        }
    }

    div()
        .flex()
        .items_start()
        .gap_3()
        .child(
            div()
                .flex()
                .size(px(38.0))
                .flex_shrink_0()
                .items_center()
                .justify_center()
                .rounded_full()
                .bg(theme.brand_soft)
                .child(logo_mark(px(21.0), theme.brand)),
        )
        .child(body)
        .into_any_element()
}

/// Extract image file paths from Markdown `![...](path)` links that aren't already rendered by `ToolCallsList`.
fn extract_inline_image_paths(
    content: &str,
    tool_calls: Option<&[orqis_protocol::ToolCallEntry]>,
) -> Vec<String> {
    let mut existing: HashSet<&str> = HashSet::new();
    if let Some(calls) = tool_calls {
        for c in calls {
            if let Some(files) = &c.files_abs {
                for p in files {
                    existing.insert(p.as_str());
                }
            }
        }
    }

    let mut out = Vec::new();
    let mut rest = content;
    while let Some(idx) = rest.find("](") {
        let before = &rest[..idx];
        let after = &rest[idx + 2..];
        let is_img_md = before.rfind('!').is_some_and(|bang| {
            let slice = &before[bang..];
            slice.starts_with("![") && !slice.contains('\n')
        });
        if let Some(end) = after.find(')') {
            let target = after[..end].trim();
            if is_img_md && !target.is_empty() && is_image_path(target) {
                // Support local file path or /api/tools/file?path=... URL
                let resolved = if let Some(q) = target.split("path=").nth(1) {
                    url::form_urlencoded::parse(q.as_bytes())
                        .next()
                        .map(|(_, v)| v.to_string())
                        .unwrap_or_else(|| target.to_string())
                } else {
                    target.to_string()
                };
                if !existing.contains(resolved.as_str()) && !out.contains(&resolved) {
                    out.push(resolved);
                }
            }
            rest = &after[end + 1..];
        } else {
            break;
        }
    }
    out
}
