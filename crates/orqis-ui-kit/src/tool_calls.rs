use std::collections::HashSet;
use std::path::PathBuf;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gpui::{
    div, img, prelude::FluentBuilder as _, px, App, CursorStyle, ElementId, FontWeight,
    ImageSource, InteractiveElement as _, IntoElement, ObjectFit, ParentElement, RenderOnce,
    SharedString, StatefulInteractiveElement as _, Styled, StyledImage as _, TimedTransformation,
    Transformation, Window,
};
use orqis_protocol::ToolCallEntry;

use crate::icons::{icon, OrqisIcon};
use crate::primitives::{Badge, BadgeTone, IconButton, ScrollableElement as _};
use crate::theme::{OrqisTheme, FONT_MONO};

pub type ToolFileAction = Rc<dyn Fn(String, &mut Window, &mut App) + 'static>;
pub type ImagePreviewResolver = Rc<dyn Fn(&str) -> Option<ImageSource> + 'static>;

fn tool_icon(name: &str) -> OrqisIcon {
    match name {
        "list_directory" | "search_files" => OrqisIcon::FolderSearch,
        "read_file" => OrqisIcon::FileText,
        "write_file" | "edit_file" => OrqisIcon::FilePen,
        "delete_file" => OrqisIcon::Trash2,
        "run_python" => OrqisIcon::Code2,
        "run_command" => OrqisIcon::SquareTerminal,
        "inspect_table" => OrqisIcon::Table2,
        "generate_image" => OrqisIcon::ImageIcon,
        _ => OrqisIcon::Wrench,
    }
}

pub fn is_image_path(path: &str) -> bool {
    let lower = path.to_ascii_lowercase();
    [".png", ".jpg", ".jpeg", ".gif", ".webp", ".svg"]
        .iter()
        .any(|ext| lower.ends_with(ext))
}

/// Decoupled list of expandable tool call cards matching `ToolCalls.tsx`.
#[derive(IntoElement)]
pub struct ToolCallsList {
    id: ElementId,
    calls: Vec<ToolCallEntry>,
    waiting_tool_names: HashSet<String>,
    image_preview_resolver: Option<ImagePreviewResolver>,
    on_open_file: Option<ToolFileAction>,
    on_show_in_folder: Option<ToolFileAction>,
}

impl ToolCallsList {
    pub fn new(id: impl Into<ElementId>, calls: Vec<ToolCallEntry>) -> Self {
        Self {
            id: id.into(),
            calls,
            waiting_tool_names: HashSet::new(),
            image_preview_resolver: None,
            on_open_file: None,
            on_show_in_folder: None,
        }
    }

    pub fn waiting_tool_names(mut self, waiting: impl IntoIterator<Item = String>) -> Self {
        self.waiting_tool_names = waiting.into_iter().collect();
        self
    }

    pub fn image_preview_resolver(
        mut self,
        resolver: impl Fn(&str) -> Option<ImageSource> + 'static,
    ) -> Self {
        self.image_preview_resolver = Some(Rc::new(resolver));
        self
    }

    pub fn on_open_file(
        mut self,
        handler: impl Fn(String, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_open_file = Some(Rc::new(handler));
        self
    }

    pub fn on_show_in_folder(
        mut self,
        handler: impl Fn(String, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_show_in_folder = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for ToolCallsList {
    fn render(self, window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        let mut list = div()
            .id(self.id.clone())
            .mt_2()
            .flex()
            .flex_col()
            .gap(px(6.0));

        for (ix, call) in self.calls.into_iter().enumerate() {
            let card_id = ElementId::NamedChild(
                Arc::new(self.id.clone()),
                format!("call-{}-{ix}", call.id).into(),
            );
            let open_state = window.use_keyed_state(
                ElementId::NamedChild(Arc::new(card_id.clone()), "expanded".into()),
                cx,
                |_, _| false,
            );
            let is_open = *open_state.read(cx);
            let waiting = call.status == "running" && self.waiting_tool_names.contains(&call.name);
            let running = call.status == "running" && !waiting;

            let (status_label, status_tone, status_icon) = if waiting {
                (
                    "Waiting for your approval",
                    BadgeTone::Amber,
                    Some(OrqisIcon::Hand),
                )
            } else {
                match call.status.as_str() {
                    "running" => ("Running", BadgeTone::Blue, None),
                    "ok" => ("Done", BadgeTone::Green, None),
                    "denied" => ("Not allowed", BadgeTone::Gray, None),
                    _ => ("Failed", BadgeTone::Red, None),
                }
            };

            let border_color = if waiting {
                theme.warn.opacity(0.5)
            } else {
                theme.border
            };

            let code = call
                .args
                .get("code")
                .and_then(|v| v.as_str())
                .or_else(|| call.args.get("command").and_then(|v| v.as_str()))
                .map(str::to_string);
            let content = call
                .args
                .get("content")
                .and_then(|v| v.as_str())
                .map(str::to_string);

            let open_toggle = open_state.clone();
            let chevron = if is_open {
                OrqisIcon::ChevronDown
            } else {
                OrqisIcon::ChevronRight
            };

            let lead_icon = if running {
                icon(OrqisIcon::Loader2, px(16.0), theme.info).with_timed_transformation(
                    TimedTransformation::rotation(
                        Duration::from_millis(900),
                        Transformation::default(),
                    ),
                )
            } else {
                icon(tool_icon(&call.name), px(16.0), theme.muted)
            };

            let mut badge = Badge::new(status_label).tone(status_tone);
            if let Some(ic) = status_icon {
                badge = badge.icon(ic);
            }

            let header = div()
                .id(ElementId::NamedChild(
                    Arc::new(card_id.clone()),
                    "header".into(),
                ))
                .flex()
                .w_full()
                .cursor(CursorStyle::PointingHand)
                .items_center()
                .gap(px(10.0))
                .px_3()
                .py_2()
                .on_click(move |_, _, cx| {
                    open_toggle.update(cx, |open, cx| {
                        *open = !*open;
                        cx.notify();
                    });
                })
                .child(icon(chevron, px(14.0), theme.faint))
                .child(lead_icon)
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .child(call.title.clone()),
                )
                .when(call.status != "running", |el| {
                    el.when_some(call.duration_ms, |el, ms| {
                        el.child(
                            div()
                                .text_size(px(11.0))
                                .text_color(theme.faint)
                                .child(format!("{:.1}s", ms as f64 / 1000.0)),
                        )
                    })
                })
                .child(badge);

            let mut card = div()
                .rounded(px(12.0))
                .border_1()
                .border_color(border_color)
                .bg(theme.surface_2.opacity(0.5))
                .child(header);

            if call.status != "running" {
                if let Some(err) = &call.error {
                    card = card.child(
                        div()
                            .px_3()
                            .pb_2()
                            .pl(px(38.0))
                            .text_size(px(12.0))
                            .text_color(theme.danger)
                            .child(err.clone()),
                    );
                }
            }

            if is_open {
                let mut body = div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .px_3()
                    .py(px(10.0));

                if let Some(code_str) = &code {
                    body = body.child(
                        div()
                            .max_h(px(256.0))
                            .overflow_y_scrollbar()
                            .rounded(px(8.0))
                            .bg(theme.code_bg)
                            .p(px(10.0))
                            .font_family(FONT_MONO)
                            .text_size(px(11.5))
                            .line_height(px(18.0))
                            .text_color(theme.code_text)
                            .child(code_str.clone()),
                    );
                }
                if let Some(content_str) = &content {
                    body = body.child(
                        div()
                            .max_h(px(192.0))
                            .overflow_y_scrollbar()
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.surface)
                            .p(px(10.0))
                            .font_family(FONT_MONO)
                            .text_size(px(11.5))
                            .text_color(theme.text)
                            .child(content_str.clone()),
                    );
                }
                if code.is_none() && content.is_none() {
                    let pretty = serde_json::to_string_pretty(&call.args)
                        .unwrap_or_else(|_| call.args.to_string());
                    body = body.child(
                        div()
                            .overflow_x_scrollbar()
                            .font_family(FONT_MONO)
                            .text_size(px(11.5))
                            .text_color(theme.muted)
                            .child(pretty),
                    );
                }
                if let Some(preview) = &call.preview {
                    body = body.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(11.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.faint)
                                    .child("OUTPUT"),
                            )
                            .child(
                                div()
                                    .max_h(px(192.0))
                                    .overflow_y_scrollbar()
                                    .rounded(px(8.0))
                                    .border_1()
                                    .border_color(theme.border)
                                    .bg(theme.surface)
                                    .p(px(10.0))
                                    .font_family(FONT_MONO)
                                    .text_size(px(11.5))
                                    .text_color(theme.text)
                                    .child(preview.clone()),
                            ),
                    );
                }
                if call.snapshot.is_some() {
                    body = body.child(div().text_size(px(11.5)).text_color(theme.muted).child(
                        "The previous version was saved; restore it from Tools → Activity.",
                    ));
                }
                card = card.child(body);
            }

            if let Some(files_abs) = &call.files_abs {
                if !files_abs.is_empty() {
                    let mut files_row = div()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .px_3()
                        .pb(px(10.0))
                        .pl(px(38.0));
                    for (fix, abs_path) in files_abs.iter().enumerate() {
                        let label: SharedString = call
                            .files
                            .as_ref()
                            .and_then(|f| f.get(fix))
                            .cloned()
                            .unwrap_or_else(|| abs_path.clone())
                            .into();

                        let mut chip = div()
                            .overflow_hidden()
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.surface);

                        if is_image_path(abs_path) {
                            let src = self
                                .image_preview_resolver
                                .as_ref()
                                .and_then(|r| r(abs_path))
                                .unwrap_or_else(|| ImageSource::from(PathBuf::from(abs_path)));
                            chip = chip.child(
                                div().bg(gpui::white()).child(
                                    img(src)
                                        .max_h(px(224.0))
                                        .max_w(px(420.0))
                                        .object_fit(ObjectFit::Contain),
                                ),
                            );
                        }

                        let open_cb = self.on_open_file.clone();
                        let show_cb = self.on_show_in_folder.clone();
                        let p_open = abs_path.clone();
                        let p_show = abs_path.clone();

                        let mut open_btn = IconButton::new(
                            ElementId::NamedChild(
                                Arc::new(card_id.clone()),
                                format!("open-{fix}").into(),
                            ),
                            OrqisIcon::ExternalLink,
                        );
                        if let Some(cb) = open_cb {
                            open_btn = open_btn
                                .on_click(move |_, window, cx| cb(p_open.clone(), window, cx));
                        }

                        let mut show_btn = IconButton::new(
                            ElementId::NamedChild(
                                Arc::new(card_id.clone()),
                                format!("show-{fix}").into(),
                            ),
                            OrqisIcon::FolderOpen,
                        );
                        if let Some(cb) = show_cb {
                            show_btn = show_btn
                                .on_click(move |_, window, cx| cb(p_show.clone(), window, cx));
                        }

                        chip = chip.child(
                            div()
                                .flex()
                                .items_center()
                                .gap_1()
                                .px_2()
                                .py_1()
                                .text_size(px(12.0))
                                .child(
                                    div()
                                        .max_w(px(240.0))
                                        .truncate()
                                        .font_family(FONT_MONO)
                                        .text_size(px(11.5))
                                        .text_color(theme.text)
                                        .child(label),
                                )
                                .child(open_btn)
                                .child(show_btn),
                        );

                        files_row = files_row.child(chip);
                    }
                    card = card.child(files_row);
                }
            }

            list = list.child(card);
        }

        list
    }
}
