use std::path::Path;

use gpui::{
    div, prelude::FluentBuilder as _, px, AnyElement, App, AppContext as _, Context, CursorStyle,
    ElementId, Entity, FontWeight, InteractiveElement as _, IntoElement, ParentElement, Render,
    SharedString, StatefulInteractiveElement as _, Styled, Subscription, Window,
};
use gpui_component::input::{Input, InputEvent, InputState, Textarea, TextareaState};
use orqis_protocol::AttachmentInput;
use orqis_ui_kit::{
    icon, pop_shadow, Button, ButtonSize, ButtonVariant, IconButton, OrqisIcon, OrqisTheme,
    ScrollableElement as _, Segmented, SegmentedOption, FONT_MONO,
};

use super::execution_plan::is_run_busy;
use crate::stores::{live_runs, size_for, AppStores, PageId, SizeId, WorkspaceMode};

const MAX_TEXT_BYTES: usize = 200_000;
const TEXT_EXTS: &[&str] = &[
    "txt", "md", "markdown", "csv", "tsv", "json", "jsonl", "yaml", "yml", "toml", "ini", "log",
    "xml", "html", "htm", "css", "js", "jsx", "ts", "tsx", "py", "ipynb", "r", "sql", "sh", "ps1",
    "bat", "c", "h", "cpp", "hpp", "cs", "java", "kt", "go", "rs", "rb", "php", "swift", "tex",
    "bib",
];

#[derive(Clone, Copy, PartialEq, Eq, Default)]
pub enum ComposerMenu {
    #[default]
    None,
    Model,
    Project,
    ImageModel,
    ImageSize,
    Attach,
}

#[derive(Clone, Debug)]
pub struct PendingAttachment {
    pub name: String,
    pub content: String,
}

#[derive(Clone, Debug)]
pub struct ScannedFileEntry {
    pub name: String,
    pub path: String,
    pub bytes: u64,
}

pub struct ComposerState {
    pub prompt_input: Option<Entity<TextareaState>>,
    pub attach_path_input: Option<Entity<InputState>>,
    pub attachments: Vec<PendingAttachment>,
    pub open_menu: ComposerMenu,
    pub scanned_folder: Option<String>,
    pub scanned_files: Vec<ScannedFileEntry>,
    pub last_placeholder_mode: Option<WorkspaceMode>,
    subscriptions: Vec<Subscription>,
}

impl Default for ComposerState {
    fn default() -> Self {
        Self::new()
    }
}

impl ComposerState {
    pub fn new() -> Self {
        Self {
            prompt_input: None,
            attach_path_input: None,
            attachments: Vec::new(),
            open_menu: ComposerMenu::None,
            scanned_folder: None,
            scanned_files: Vec::new(),
            last_placeholder_mode: None,
            subscriptions: Vec::new(),
        }
    }

    pub fn ensure_inputs<V: Render + 'static>(
        &mut self,
        mode: WorkspaceMode,
        stores: &AppStores,
        window: &mut Window,
        cx: &mut Context<V>,
        on_submit: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
        on_attach_submit: impl Fn(&mut V, &mut Window, &mut Context<V>) + 'static,
    ) {
        if self.prompt_input.is_none() {
            let ph = placeholder_for_mode(mode);
            let state = cx.new(|cx| {
                TextareaState::new(window, cx)
                    .auto_grow(1, 6)
                    .submit_on_enter(true)
                    .placeholder(ph)
            });
            let sub = cx.subscribe_in(
                &state,
                window,
                move |view, _, ev: &InputEvent, window, cx| match ev {
                    InputEvent::PressEnter { shift: false, .. } => {
                        on_submit(view, window, cx);
                    }
                    InputEvent::Change => {
                        cx.notify();
                    }
                    _ => {}
                },
            );
            self.subscriptions.push(sub);
            self.prompt_input = Some(state);
            self.last_placeholder_mode = Some(mode);
        } else if self.last_placeholder_mode != Some(mode) {
            let ph = placeholder_for_mode(mode);
            if let Some(state) = &self.prompt_input {
                state.update(cx, |s, cx| {
                    s.set_placeholder(ph, window, cx);
                });
            }
            self.last_placeholder_mode = Some(mode);
        }

        if self.attach_path_input.is_none() {
            let state = cx.new(|cx| {
                InputState::new(window, cx).placeholder("Paste a text/code file path to attach…")
            });
            let sub = cx.subscribe_in(
                &state,
                window,
                move |view, _, ev: &InputEvent, window, cx| {
                    if let InputEvent::PressEnter { .. } = ev {
                        on_attach_submit(view, window, cx);
                    }
                },
            );
            self.subscriptions.push(sub);
            self.attach_path_input = Some(state);
        }
        let _ = stores;
    }

    pub fn prompt_text(&self, cx: &App) -> String {
        self.prompt_input
            .as_ref()
            .map(|e| e.read(cx).value().to_string())
            .unwrap_or_default()
    }

    pub fn clear_prompt(&self, window: &mut Window, cx: &mut App) {
        if let Some(e) = &self.prompt_input {
            e.update(cx, |s, cx| {
                s.set_value("", window, cx);
            });
        }
    }

    pub fn submit(&mut self, stores: &AppStores, window: &mut Window, cx: &mut App) {
        let raw = self.prompt_text(cx);
        let text = raw.trim().to_string();
        if text.is_empty() {
            return;
        }

        let mode = stores.run.read(cx).mode;
        let streaming_chat = stores.chat.read(cx).active_message_id.is_some();

        let attachments: Vec<AttachmentInput> = self
            .attachments
            .iter()
            .map(|a| AttachmentInput {
                name: a.name.clone(),
                content: a.content.clone(),
            })
            .collect();

        match mode {
            WorkspaceMode::Image => {
                if streaming_chat {
                    return;
                }
                let (ready, model_id, width, height) = {
                    let img_store = stores.images.read(cx);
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
                    stores.app.update(cx, |app, cx| {
                        app.toast_error(
                            "Set up image generation first (one click on the Images page).",
                            cx,
                        );
                        app.set_page(PageId::Images, cx);
                    });
                    return;
                }

                stores.chat.update(cx, |chat, cx| {
                    chat.send_image(text, model_id, width, height, stores, cx);
                });
            }
            WorkspaceMode::Chat => {
                if streaming_chat {
                    return;
                }
                stores.chat.update(cx, |chat, cx| {
                    chat.send(text, attachments, stores, cx);
                });
            }
            WorkspaceMode::Autonomous => {
                live_runs::start_run(text, attachments, None, stores, cx);
            }
        }

        self.clear_prompt(window, cx);
        self.attachments.clear();
        self.open_menu = ComposerMenu::None;
    }

    pub fn attach_file_path(&mut self, path_str: &str, stores: &AppStores, cx: &mut App) {
        let trimmed = path_str.trim();
        if trimmed.is_empty() {
            return;
        }
        let path = Path::new(trimmed);
        let name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or(trimmed)
            .to_string();

        if !is_text_extension(path) {
            stores.app.update(cx, |app, cx| {
                app.toast_error(
                    format!(
                        "{name} isn't a text file. Chat can read text, Markdown, CSV, JSON and code files."
                    ),
                    cx,
                );
            });
            return;
        }

        match std::fs::metadata(path) {
            Ok(meta) if meta.len() > MAX_TEXT_BYTES as u64 => {
                let kb = meta.len() / 1024;
                stores.app.update(cx, |app, cx| {
                    app.toast_error(
                        format!(
                            "{name} is {kb} KB; chat attachments are limited to {} KB.",
                            MAX_TEXT_BYTES / 1000
                        ),
                        cx,
                    );
                });
                return;
            }
            Err(e) => {
                stores.app.update(cx, |app, cx| {
                    app.toast_error(format!("Could not read {name}: {e}"), cx);
                });
                return;
            }
            _ => {}
        }

        match std::fs::read_to_string(path) {
            Ok(content) => {
                if self.attachments.len() >= 10 {
                    stores.app.update(cx, |app, cx| {
                        app.toast_error("You can attach at most 10 files per message.", cx);
                    });
                    return;
                }
                self.attachments.retain(|a| a.name != name);
                self.attachments.push(PendingAttachment { name, content });
            }
            Err(e) => {
                stores.app.update(cx, |app, cx| {
                    app.toast_error(format!("Could not read {name} as UTF-8 text: {e}"), cx);
                });
            }
        }
    }

    pub fn scan_folder(&mut self, folder: String) {
        let mut entries = Vec::new();
        if let Ok(rd) = std::fs::read_dir(&folder) {
            for item in rd.flatten() {
                let p = item.path();
                if !p.is_file() || !is_text_extension(&p) {
                    continue;
                }
                if let Ok(meta) = item.metadata() {
                    if meta.len() <= MAX_TEXT_BYTES as u64 {
                        let name = p
                            .file_name()
                            .and_then(|n| n.to_str())
                            .unwrap_or("file")
                            .to_string();
                        entries.push(ScannedFileEntry {
                            name,
                            path: p.to_string_lossy().to_string(),
                            bytes: meta.len(),
                        });
                    }
                }
                if entries.len() >= 40 {
                    break;
                }
            }
        }
        entries.sort_by_key(|a| a.name.to_lowercase());
        self.scanned_folder = Some(folder);
        self.scanned_files = entries;
    }
}

fn is_text_extension(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    TEXT_EXTS.contains(&ext.to_ascii_lowercase().as_str())
}

fn placeholder_for_mode(mode: WorkspaceMode) -> &'static str {
    match mode {
        WorkspaceMode::Chat => "Ask anything…",
        WorkspaceMode::Image => "Describe the image you want…",
        WorkspaceMode::Autonomous => "Assign a task for the agents…",
    }
}

#[allow(clippy::too_many_arguments)]
pub fn render_composer<V: Render + 'static>(
    state: &mut ComposerState,
    stores: &AppStores,
    cx: &mut Context<V>,
    get_state: impl Fn(&mut V) -> &mut ComposerState + Copy + 'static,
    on_submit: impl Fn(&mut V, &mut Window, &mut Context<V>) + Copy + 'static,
    on_pick_folder: impl Fn(&mut V, &mut Window, &mut Context<V>) + Copy + 'static,
    theme: &OrqisTheme,
) -> AnyElement {
    let mode = stores.run.read(cx).mode;
    let chat = stores.chat.read(cx);
    let streaming_chat = chat.active_message_id.is_some();
    let streaming_image = chat
        .active_message_id
        .as_deref()
        .and_then(|id| chat.messages.iter().find(|m| m.id == id))
        .and_then(|m| m.route_reason.as_deref())
        .is_some_and(|r| r.starts_with("Image"));
    let chat_model = chat.model.clone();
    let thinking = chat.thinking;
    let tools_on = chat.tools;
    let open_conv_id = chat.conversation_id.clone();

    let active_run_busy_id = stores
        .run
        .read(cx)
        .active_run()
        .filter(|r| is_run_busy(r.status))
        .map(|r| r.id.clone());

    let can_send = !state.prompt_text(cx).trim().is_empty();
    let is_streaming_stop = match mode {
        WorkspaceMode::Chat | WorkspaceMode::Image => streaming_chat,
        WorkspaceMode::Autonomous => active_run_busy_id.is_some(),
    };

    let installed_models: Vec<(String, String)> = stores
        .models
        .read(cx)
        .models
        .iter()
        .filter(|m| m.installed)
        .map(|m| (m.id.clone(), m.name.clone()))
        .collect();

    let projects = stores.projects.read(cx).projects.clone();
    let active_project_id = stores.projects.read(cx).active_id.clone();
    let project_locked = mode != WorkspaceMode::Autonomous && open_conv_id.is_some();

    let img_status = stores.images.read(cx).status.clone();
    let img_pick_model = stores.images.read(cx).pick_model.clone();
    let img_pick_size = stores.images.read(cx).pick_size;

    let open_menu = state.open_menu;
    let attachments = state.attachments.clone();

    let mut wrapper = div().relative().px_5().pb_4().pt_2();

    // Popover menu rendered above composer when open
    if open_menu != ComposerMenu::None {
        wrapper = wrapper.child(render_composer_menu(
            open_menu,
            state,
            stores,
            mode,
            &chat_model,
            &installed_models,
            &projects,
            active_project_id.as_deref(),
            img_status.as_ref(),
            img_pick_model.as_deref(),
            img_pick_size,
            cx,
            get_state,
            on_pick_folder,
            theme,
        ));
    }

    // Main input card
    let mut input_card = div()
        .flex()
        .flex_col()
        .rounded(px(16.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface);

    if !attachments.is_empty() {
        let mut chips_row = div().flex().flex_wrap().gap(px(6.0)).px_3().pt_3();
        for (ix, att) in attachments.iter().enumerate() {
            let name_remove = att.name.clone();
            let char_k = format!("{:.1}k chars", att.content.len() as f64 / 1000.0);
            chips_row = chips_row.child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .rounded(px(8.0))
                    .bg(theme.surface_2)
                    .pl(px(10.0))
                    .pr(px(4.0))
                    .py(px(4.0))
                    .text_size(px(12.0))
                    .child(icon(OrqisIcon::Paperclip, px(12.0), theme.muted))
                    .child(
                        div()
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .child(att.name.clone()),
                    )
                    .child(div().text_color(theme.faint).child(char_k))
                    .child(
                        IconButton::new(SharedString::from(format!("att-rm-{ix}")), OrqisIcon::X)
                            .on_click(cx.listener(move |view, _, _, cx| {
                                let st = get_state(view);
                                st.attachments.retain(|a| a.name != name_remove);
                                cx.notify();
                            })),
                    ),
            );
        }
        input_card = input_card.child(chips_row);
    }

    let lead_control: AnyElement = if mode == WorkspaceMode::Image {
        div()
            .flex()
            .size(px(38.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .child(icon(OrqisIcon::ImageIcon, px(19.0), theme.brand))
            .into_any_element()
    } else {
        Button::new("composer-attach-btn")
            .variant(ButtonVariant::Ghost)
            .size(ButtonSize::Md)
            .icon(OrqisIcon::Paperclip)
            .icon_only(true)
            .on_click(cx.listener(move |view, _, _, cx| {
                let st = get_state(view);
                st.open_menu = if st.open_menu == ComposerMenu::Attach {
                    ComposerMenu::None
                } else {
                    ComposerMenu::Attach
                };
                cx.notify();
            }))
            .into_any_element()
    };

    let editor_el: AnyElement = if let Some(ta) = &state.prompt_input {
        div()
            .min_w_0()
            .flex_1()
            .py_1()
            .child(Textarea::new(ta).appearance(false).bordered(false))
            .into_any_element()
    } else {
        div().min_w_0().flex_1().h(px(38.0)).into_any_element()
    };

    let action_btn: AnyElement = if is_streaming_stop {
        let st_cancel = stores.clone();
        let run_id_stop = active_run_busy_id;
        Button::new("composer-stop-btn")
            .variant(ButtonVariant::Secondary)
            .size(ButtonSize::Md)
            .icon(OrqisIcon::Square)
            .icon_only(true)
            .on_click(move |_, _, cx| {
                if mode == WorkspaceMode::Autonomous {
                    if let Some(rid) = &run_id_stop {
                        live_runs::stop_run(rid.clone(), &st_cancel, cx);
                    }
                } else if streaming_image {
                    st_cancel.images.update(cx, |img, cx| {
                        img.cancel_job(&st_cancel, cx);
                    });
                } else {
                    st_cancel.chat.update(cx, |chat, cx| {
                        chat.cancel(&st_cancel, cx);
                    });
                }
            })
            .into_any_element()
    } else {
        Button::new("composer-send-btn")
            .variant(ButtonVariant::Primary)
            .size(ButtonSize::Md)
            .icon(OrqisIcon::SendHorizontal)
            .icon_only(true)
            .disabled(!can_send)
            .on_click(cx.listener(move |view, _, window, cx| {
                on_submit(view, window, cx);
            }))
            .into_any_element()
    };

    input_card = input_card.child(
        div()
            .flex()
            .items_end()
            .gap_2()
            .p_2()
            .child(lead_control)
            .child(editor_el)
            .child(action_btn),
    );

    // Bottom toolbar row: Segmented mode switcher + Project + Model + Think/Tools or Image options
    let st_mode = stores.clone();
    let mode_segmented = Segmented::new(
        "composer-mode-seg",
        vec![
            SegmentedOption::new(WorkspaceMode::Chat, "Chat").icon(OrqisIcon::MessageSquare),
            SegmentedOption::new(WorkspaceMode::Autonomous, "Autonomous").icon(OrqisIcon::Bot),
            SegmentedOption::new(WorkspaceMode::Image, "Image").icon(OrqisIcon::ImageIcon),
        ],
        mode,
    )
    .size(ButtonSize::Sm)
    .on_change(move |next_mode, _, cx| {
        st_mode.run.update(cx, |r, cx| {
            r.set_mode(next_mode, cx);
        });
    });

    let mut controls = div()
        .mt_2()
        .flex()
        .flex_wrap()
        .items_center()
        .gap_x(px(10.0))
        .gap_y(px(6.0))
        .px_1()
        .child(mode_segmented);

    if !projects.is_empty() {
        let proj_label = active_project_id
            .as_deref()
            .and_then(|id| projects.iter().find(|p| p.id == id))
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "No project".to_string());
        controls = controls.child(
            Button::new("composer-project-btn")
                .variant(if active_project_id.is_some() {
                    ButtonVariant::Soft
                } else {
                    ButtonVariant::Secondary
                })
                .size(ButtonSize::Sm)
                .icon(OrqisIcon::FolderOpen)
                .label(proj_label)
                .disabled(project_locked)
                .on_click(cx.listener(move |view, _, _, cx| {
                    let st = get_state(view);
                    st.open_menu = if st.open_menu == ComposerMenu::Project {
                        ComposerMenu::None
                    } else {
                        ComposerMenu::Project
                    };
                    cx.notify();
                })),
        );
    }

    if mode == WorkspaceMode::Chat {
        let model_label = if chat_model == "auto" {
            "Auto (routed)".to_string()
        } else {
            installed_models
                .iter()
                .find(|(id, _)| id == &chat_model)
                .map(|(_, name)| name.clone())
                .unwrap_or_else(|| chat_model.clone())
        };

        controls = controls.child(
            Button::new("composer-model-btn")
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Sm)
                .icon(OrqisIcon::Route)
                .label(model_label)
                .on_click(cx.listener(move |view, _, _, cx| {
                    let st = get_state(view);
                    st.open_menu = if st.open_menu == ComposerMenu::Model {
                        ComposerMenu::None
                    } else {
                        ComposerMenu::Model
                    };
                    cx.notify();
                })),
        );

        let st_think = stores.clone();
        controls = controls.child(
            Button::new("composer-think-btn")
                .variant(if thinking {
                    ButtonVariant::Soft
                } else {
                    ButtonVariant::Secondary
                })
                .size(ButtonSize::Sm)
                .icon(OrqisIcon::Brain)
                .label("Think")
                .on_click(move |_, _, cx| {
                    st_think.chat.update(cx, |c, cx| {
                        c.set_thinking(!c.thinking, cx);
                    });
                }),
        );

        let st_tools = stores.clone();
        controls = controls.child(
            Button::new("composer-tools-btn")
                .variant(if tools_on {
                    ButtonVariant::Soft
                } else {
                    ButtonVariant::Secondary
                })
                .size(ButtonSize::Sm)
                .icon(OrqisIcon::Wrench)
                .label("Tools")
                .on_click(move |_, _, cx| {
                    st_tools.chat.update(cx, |c, cx| {
                        c.set_tools(!c.tools, cx);
                    });
                }),
        );
    } else if mode == WorkspaceMode::Image {
        if let Some(status) = img_status.as_ref().filter(|s| s.ready) {
            let installed: Vec<_> = status.models.iter().filter(|m| m.installed).collect();
            let chosen = installed
                .iter()
                .find(|m| {
                    Some(m.id.as_str())
                        == img_pick_model
                            .as_deref()
                            .or(status.default_model.as_deref())
                })
                .or_else(|| installed.first());
            let img_model_name = chosen
                .map(|m| m.name.clone())
                .unwrap_or_else(|| "Select model".to_string());
            let (w, h) = size_for(img_pick_size, chosen.map(|m| m.width));
            let size_label = format!("{} · {w}×{h}", img_pick_size.label());

            controls = controls
                .child(
                    Button::new("composer-img-model-btn")
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Sm)
                        .icon(OrqisIcon::ImageIcon)
                        .label(img_model_name)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            let st = get_state(view);
                            st.open_menu = if st.open_menu == ComposerMenu::ImageModel {
                                ComposerMenu::None
                            } else {
                                ComposerMenu::ImageModel
                            };
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("composer-img-size-btn")
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Sm)
                        .icon(OrqisIcon::BoxSelect)
                        .label(size_label)
                        .on_click(cx.listener(move |view, _, _, cx| {
                            let st = get_state(view);
                            st.open_menu = if st.open_menu == ComposerMenu::ImageSize {
                                ComposerMenu::None
                            } else {
                                ComposerMenu::ImageSize
                            };
                            cx.notify();
                        })),
                );
        } else {
            let st_img_page = stores.clone();
            controls = controls.child(
                Button::new("composer-img-setup-btn")
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Sm)
                    .icon(OrqisIcon::ImageIcon)
                    .label("Set up image generation")
                    .on_click(move |_, _, cx| {
                        st_img_page.app.update(cx, |app, cx| {
                            app.set_page(PageId::Images, cx);
                        });
                    }),
            );
        }
    } else {
        controls = controls.child(
            div()
                .text_size(px(11.5))
                .text_color(theme.faint)
                .child("Agents plan the work and use your Tools settings"),
        );
    }

    controls = controls.child(
        div()
            .ml_auto()
            .text_size(px(11.5))
            .text_color(theme.faint)
            .child("Enter to send · Shift+Enter for new line"),
    );

    wrapper.child(input_card).child(controls).into_any_element()
}

#[allow(clippy::too_many_arguments)]
fn render_composer_menu<V: Render + 'static>(
    menu: ComposerMenu,
    state: &ComposerState,
    stores: &AppStores,
    _mode: WorkspaceMode,
    chat_model: &str,
    installed_models: &[(String, String)],
    projects: &[orqis_protocol::ProjectView],
    active_project_id: Option<&str>,
    img_status: Option<&orqis_protocol::ImagesStatusView>,
    img_pick_model: Option<&str>,
    img_pick_size: SizeId,
    cx: &mut Context<V>,
    get_state: impl Fn(&mut V) -> &mut ComposerState + Copy + 'static,
    on_pick_folder: impl Fn(&mut V, &mut Window, &mut Context<V>) + Copy + 'static,
    theme: &OrqisTheme,
) -> AnyElement {
    let mut panel = div()
        .mb_2()
        .flex()
        .flex_col()
        .gap_1()
        .rounded(px(14.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface)
        .p_2()
        .shadow(pop_shadow());

    let header_title = match menu {
        ComposerMenu::None => "",
        ComposerMenu::Model => "Select model",
        ComposerMenu::Project => "Active project",
        ComposerMenu::ImageModel => "Image model",
        ComposerMenu::ImageSize => "Image size",
        ComposerMenu::Attach => "Attach text or code file",
    };

    panel = panel.child(
        div()
            .flex()
            .items_center()
            .justify_between()
            .px_2()
            .py_1()
            .child(
                div()
                    .text_size(px(11.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.muted)
                    .child(header_title),
            )
            .child(
                IconButton::new("composer-menu-close", OrqisIcon::X).on_click(cx.listener(
                    move |view, _, _, cx| {
                        get_state(view).open_menu = ComposerMenu::None;
                        cx.notify();
                    },
                )),
            ),
    );

    match menu {
        ComposerMenu::None => {}
        ComposerMenu::Model => {
            let mut list = div()
                .flex()
                .max_h(px(220.0))
                .flex_col()
                .gap(px(2.0))
                .overflow_y_scrollbar();

            let st_auto = stores.clone();
            let auto_selected = chat_model == "auto";
            list = list.child(menu_option_row(
                "menu-model-auto",
                "Auto (routed)",
                auto_selected,
                cx.listener(move |view, _, _, cx| {
                    st_auto.chat.update(cx, |c, cx| c.set_model("auto", cx));
                    get_state(view).open_menu = ComposerMenu::None;
                    cx.notify();
                }),
                theme,
            ));

            for (ix, (id, name)) in installed_models.iter().enumerate() {
                let st_m = stores.clone();
                let id_c = id.clone();
                let selected = chat_model == id;
                list = list.child(menu_option_row(
                    SharedString::from(format!("menu-model-{ix}")),
                    name.clone(),
                    selected,
                    cx.listener(move |view, _, _, cx| {
                        st_m.chat.update(cx, |c, cx| c.set_model(id_c.clone(), cx));
                        get_state(view).open_menu = ComposerMenu::None;
                        cx.notify();
                    }),
                    theme,
                ));
            }
            panel = panel.child(list);
        }
        ComposerMenu::Project => {
            let mut list = div()
                .flex()
                .max_h(px(220.0))
                .flex_col()
                .gap(px(2.0))
                .overflow_y_scrollbar();

            let st_none = stores.clone();
            list = list.child(menu_option_row(
                "menu-proj-none",
                "No project",
                active_project_id.is_none(),
                cx.listener(move |view, _, _, cx| {
                    st_none.projects.update(cx, |p, cx| p.set_active(None, cx));
                    get_state(view).open_menu = ComposerMenu::None;
                    cx.notify();
                }),
                theme,
            ));

            for (ix, proj) in projects.iter().enumerate() {
                let st_p = stores.clone();
                let pid = proj.id.clone();
                let selected = active_project_id == Some(proj.id.as_str());
                list = list.child(menu_option_row(
                    SharedString::from(format!("menu-proj-{ix}")),
                    proj.name.clone(),
                    selected,
                    cx.listener(move |view, _, _, cx| {
                        st_p.projects
                            .update(cx, |p, cx| p.set_active(Some(pid.clone()), cx));
                        get_state(view).open_menu = ComposerMenu::None;
                        cx.notify();
                    }),
                    theme,
                ));
            }
            panel = panel.child(list);
        }
        ComposerMenu::ImageModel => {
            if let Some(status) = img_status {
                let mut list = div()
                    .flex()
                    .max_h(px(220.0))
                    .flex_col()
                    .gap(px(2.0))
                    .overflow_y_scrollbar();
                let current_id = img_pick_model.or(status.default_model.as_deref());
                for (ix, m) in status.models.iter().filter(|m| m.installed).enumerate() {
                    let st_im = stores.clone();
                    let mid = m.id.clone();
                    let selected = current_id == Some(m.id.as_str());
                    list = list.child(menu_option_row(
                        SharedString::from(format!("menu-im-{ix}")),
                        m.name.clone(),
                        selected,
                        cx.listener(move |view, _, _, cx| {
                            st_im
                                .images
                                .update(cx, |i, cx| i.set_pick_model(Some(mid.clone()), cx));
                            get_state(view).open_menu = ComposerMenu::None;
                            cx.notify();
                        }),
                        theme,
                    ));
                }
                panel = panel.child(list);
            }
        }
        ComposerMenu::ImageSize => {
            let model_width = img_status.and_then(|status| {
                let target_id = img_pick_model.or(status.default_model.as_deref());
                status
                    .models
                    .iter()
                    .find(|m| Some(m.id.as_str()) == target_id)
                    .or_else(|| status.models.iter().find(|m| m.installed))
                    .map(|m| m.width)
            });

            let mut list = div().flex().flex_col().gap(px(2.0));
            for (ix, sz) in SizeId::ALL.iter().enumerate() {
                let (w, h) = size_for(*sz, model_width);
                let label = format!("{} · {w}×{h}", sz.label());
                let st_sz = stores.clone();
                let sz_val = *sz;
                list = list.child(menu_option_row(
                    SharedString::from(format!("menu-sz-{ix}")),
                    label,
                    img_pick_size == sz_val,
                    cx.listener(move |view, _, _, cx| {
                        st_sz.images.update(cx, |i, cx| i.set_pick_size(sz_val, cx));
                        get_state(view).open_menu = ComposerMenu::None;
                        cx.notify();
                    }),
                    theme,
                ));
            }
            panel = panel.child(list);
        }
        ComposerMenu::Attach => {
            let st_attach = stores.clone();
            let path_input_row = div()
                .flex()
                .items_center()
                .gap_2()
                .px_2()
                .when_some(state.attach_path_input.as_ref(), |el, inp| {
                    el.child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.surface_2)
                            .px_2()
                            .py(px(2.0))
                            .child(Input::new(inp).appearance(false).bordered(false)),
                    )
                })
                .child(
                    Button::new("attach-path-submit")
                        .variant(ButtonVariant::Primary)
                        .size(ButtonSize::Sm)
                        .label("Attach")
                        .on_click(cx.listener(move |view, _, window, cx| {
                            let st = get_state(view);
                            let path_val = st
                                .attach_path_input
                                .as_ref()
                                .map(|i| i.read(cx).value().to_string())
                                .unwrap_or_default();
                            st.attach_file_path(&path_val, &st_attach, cx);
                            if let Some(inp) = &st.attach_path_input {
                                inp.update(cx, |i, cx| i.set_value("", window, cx));
                            }
                            cx.notify();
                        })),
                )
                .child(
                    Button::new("attach-pick-folder")
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Sm)
                        .icon(OrqisIcon::FolderOpen)
                        .label("Pick folder…")
                        .on_click(cx.listener(move |view, _, window, cx| {
                            on_pick_folder(view, window, cx);
                        })),
                );

            panel = panel.child(path_input_row);

            if let Some(folder) = &state.scanned_folder {
                panel = panel.child(
                    div()
                        .px_2()
                        .pt_1()
                        .truncate()
                        .font_family(FONT_MONO)
                        .text_size(px(11.0))
                        .text_color(theme.faint)
                        .child(format!("Text/code files in {folder}:")),
                );
                if state.scanned_files.is_empty() {
                    panel = panel.child(
                        div()
                            .px_2()
                            .py_2()
                            .text_size(px(12.0))
                            .text_color(theme.muted)
                            .child("No readable text/code files under 200 KB in this folder."),
                    );
                } else {
                    let mut list = div()
                        .flex()
                        .max_h(px(180.0))
                        .flex_col()
                        .gap(px(2.0))
                        .overflow_y_scrollbar();
                    for (ix, f) in state.scanned_files.iter().enumerate() {
                        let f_path = f.path.clone();
                        let st_f = stores.clone();
                        let label = format!("{} ({:.1} KB)", f.name, f.bytes as f64 / 1024.0);
                        list = list.child(menu_option_row(
                            SharedString::from(format!("attach-file-{ix}")),
                            label,
                            false,
                            cx.listener(move |view, _, _, cx| {
                                let st = get_state(view);
                                st.attach_file_path(&f_path, &st_f, cx);
                                st.open_menu = ComposerMenu::None;
                                cx.notify();
                            }),
                            theme,
                        ));
                    }
                    panel = panel.child(list);
                }
            }
        }
    }

    panel.into_any_element()
}

fn menu_option_row(
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    selected: bool,
    on_click: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    theme: &OrqisTheme,
) -> AnyElement {
    div()
        .id(id)
        .flex()
        .items_center()
        .justify_between()
        .gap_2()
        .cursor(CursorStyle::PointingHand)
        .rounded(px(8.0))
        .px(px(10.0))
        .py(px(6.0))
        .text_size(px(12.5))
        .font_weight(if selected {
            FontWeight::MEDIUM
        } else {
            FontWeight::NORMAL
        })
        .bg(if selected {
            theme.brand_soft
        } else {
            gpui::transparent_black()
        })
        .text_color(if selected {
            theme.brand_ink
        } else {
            theme.text
        })
        .hover(|s| {
            s.bg(if selected {
                theme.brand_soft
            } else {
                theme.surface_2
            })
        })
        .on_click(on_click)
        .child(div().min_w_0().flex_1().truncate().child(label.into()))
        .when(selected, |el| {
            el.child(icon(OrqisIcon::Check, px(14.0), theme.brand_ink))
        })
        .into_any_element()
}
