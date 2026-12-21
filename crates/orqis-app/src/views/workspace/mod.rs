pub mod artifacts;
pub mod composer;
pub mod execution_plan;
pub mod live_chat;
pub mod live_panel;

use std::rc::Rc;

use gpui::{
    div, img, prelude::FluentBuilder as _, px, AnyElement, AppContext as _, ClipboardItem, Context,
    CursorStyle, ElementId, Entity, FontWeight, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement, Render, ScrollHandle, SharedString, StatefulInteractiveElement as _, Styled,
    StyledImage as _, Subscription, Window,
};
use gpui_component::input::{Input, InputEvent, InputState};
use orqis_protocol::{ConversationSummary, RenameConversationBody, RunStatus, StepStatus};
use orqis_ui_kit::{
    icon, logo_mark, pop_shadow, Badge, BadgeTone, Button, ButtonSize, ButtonVariant, IconButton,
    MarkdownView, Modal, OrqisIcon, OrqisTheme, ScrollableElement as _,
};
use serde_json::Value;

use self::artifacts::{
    open_artifact_path, render_artifacts_list, resolve_image_source, show_artifact_in_folder,
    DeliverableItem,
};
use self::composer::{render_composer, ComposerState};
use self::execution_plan::{
    fmt_duration, is_run_busy, render_execution_plan, run_elapsed_secs, ExecutionPlanState,
};
use self::live_chat::{render_live_chat_thread, LiveChatState};
use self::live_panel::{render_live_panel, LivePanelState};
use crate::stores::{live_runs, AppStores, LiveRun, PageId, RunThreadMessage, WorkspaceMode};

const TASK_SUGGESTIONS: &[&str] = &[
    "Analyse sales.csv: find the fastest-growing regions, chart monthly revenue per region as trend.png and write a short report to report.md",
    "Read the files in my workspace and write a one-page overview of what they contain to overview.md",
    "Check data.csv for missing values and duplicates, and save a cleaned copy as data_clean.csv",
];

#[derive(Clone, PartialEq, Eq)]
enum RenameTarget {
    Header,
    Sidebar(String),
}

pub struct WorkspaceView {
    stores: AppStores,
    composer: ComposerState,
    live_chat: LiveChatState,
    execution_plan: ExecutionPlanState,
    live_panel: LivePanelState,

    sidebar_open: bool,
    inspector_open: bool,
    sidebar_project_menu_open: bool,

    search_input: Option<Entity<InputState>>,
    rename_input: Option<Entity<InputState>>,
    renaming: Option<RenameTarget>,

    auto_scroll_handle: ScrollHandle,
    last_auto_msg_count: usize,
    preview_image_path: Option<String>,

    _subscriptions: Vec<Subscription>,
}

impl WorkspaceView {
    pub fn new(stores: AppStores, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe(&stores.chat, |_, _, cx| cx.notify()),
            cx.observe(&stores.run, |_, _, cx| cx.notify()),
            cx.observe(&stores.models, |_, _, cx| cx.notify()),
            cx.observe(&stores.projects, |_, _, cx| cx.notify()),
            cx.observe(&stores.images, |_, _, cx| cx.notify()),
            cx.observe(&stores.tools, |_, _, cx| cx.notify()),
            cx.observe(&stores.agents, |_, _, cx| cx.notify()),
            cx.observe(&stores.resources, |_, _, cx| cx.notify()),
            cx.observe(&stores.connection, |_, _, cx| cx.notify()),
            cx.observe(&stores.app, |_, _, cx| cx.notify()),
        ];

        Self {
            stores,
            composer: ComposerState::new(),
            live_chat: LiveChatState::default(),
            execution_plan: ExecutionPlanState::default(),
            live_panel: LivePanelState::new(),
            sidebar_open: true,
            inspector_open: true,
            sidebar_project_menu_open: false,
            search_input: None,
            rename_input: None,
            renaming: None,
            auto_scroll_handle: ScrollHandle::new(),
            last_auto_msg_count: 0,
            preview_image_path: None,
            _subscriptions: subscriptions,
        }
    }

    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mode = self.stores.run.read(cx).mode;
        let stores = self.stores.clone();

        self.composer.ensure_inputs(
            mode,
            &stores,
            window,
            cx,
            |view, window, cx| {
                let st = view.stores.clone();
                view.composer.submit(&st, window, cx);
                cx.notify();
            },
            |view, window, cx| {
                let st = view.stores.clone();
                let path_val = view
                    .composer
                    .attach_path_input
                    .as_ref()
                    .map(|i| i.read(cx).value().to_string())
                    .unwrap_or_default();
                view.composer.attach_file_path(&path_val, &st, cx);
                if let Some(inp) = &view.composer.attach_path_input {
                    inp.update(cx, |i, cx| i.set_value("", window, cx));
                }
                cx.notify();
            },
        );

        if self.search_input.is_none() {
            let state = cx.new(|cx| InputState::new(window, cx).placeholder("Search chats…"));
            let sub = cx.subscribe_in(&state, window, |view, inp, ev: &InputEvent, _, cx| {
                if let InputEvent::Change = ev {
                    let q = inp.read(cx).value().to_string();
                    let st = view.stores.clone();
                    st.chat.update(cx, |chat, cx| {
                        let query = if q.trim().is_empty() {
                            None
                        } else {
                            Some(q.trim().to_string())
                        };
                        chat.refresh_list(query, &st, cx);
                    });
                    cx.notify();
                }
            });
            self._subscriptions.push(sub);
            self.search_input = Some(state);
        }

        if self.rename_input.is_none() {
            let state = cx.new(|cx| InputState::new(window, cx).placeholder("Conversation title…"));
            let sub = cx.subscribe_in(&state, window, |view, _, ev: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = ev {
                    view.commit_rename(cx);
                }
            });
            self._subscriptions.push(sub);
            self.rename_input = Some(state);
        }
    }

    fn begin_rename(
        &mut self,
        target: RenameTarget,
        initial: String,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.renaming = Some(target);
        if let Some(inp) = &self.rename_input {
            inp.update(cx, |s, cx| {
                s.set_value(initial, window, cx);
                s.focus(window, cx);
            });
        }
        cx.notify();
    }

    fn commit_rename(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.renaming.take() else {
            return;
        };
        let draft = self
            .rename_input
            .as_ref()
            .map(|i| i.read(cx).value().trim().to_string())
            .unwrap_or_default();
        if draft.is_empty() {
            cx.notify();
            return;
        }

        let stores = self.stores.clone();
        match target {
            RenameTarget::Header => {
                let mode = stores.run.read(cx).mode;
                if mode == WorkspaceMode::Autonomous {
                    if let Some(run_id) = stores.run.read(cx).active_run_id.clone() {
                        stores.run.update(cx, |r, cx| {
                            if let Some(run) = r.runs.get_mut(&run_id) {
                                run.title = draft.clone();
                            }
                            cx.notify();
                        });
                    }
                } else {
                    stores.chat.update(cx, |chat, cx| {
                        chat.rename(draft, &stores, cx);
                    });
                }
            }
            RenameTarget::Sidebar(conv_id) => {
                let open_id = stores.chat.read(cx).conversation_id.clone();
                if open_id.as_deref() == Some(conv_id.as_str()) {
                    stores.chat.update(cx, |chat, cx| {
                        chat.rename(draft, &stores, cx);
                    });
                } else {
                    let st = stores.clone();
                    let title = draft.clone();
                    cx.spawn(async move |_, cx| {
                        match st
                            .client
                            .patch::<Value, _>(
                                &format!("/api/conversations/{conv_id}"),
                                &RenameConversationBody { title },
                            )
                            .await
                        {
                            Ok(_) => {
                                st.chat.update(cx, |chat, cx| {
                                    chat.refresh_list(None, &st, cx);
                                });
                            }
                            Err(e) => {
                                let msg = e.to_string();
                                st.app.update(cx, |app, cx| {
                                    app.toast_error(msg, cx);
                                });
                            }
                        }
                    })
                    .detach();
                }
            }
        }
        cx.notify();
    }

    fn export_markdown(&self, cx: &mut Context<Self>) {
        let mode = self.stores.run.read(cx).mode;
        let (title, md) = if mode == WorkspaceMode::Autonomous {
            let run_store = self.stores.run.read(cx);
            let title = run_store
                .active_run()
                .map(|r| r.title.clone())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "Autonomous Run".to_string());
            let body = run_store
                .messages
                .iter()
                .map(|m| {
                    let who = if m.role == "user" { "You" } else { "Orqis" };
                    format!("**{who}** ({})\n\n{}", m.time, m.content)
                })
                .collect::<Vec<_>>()
                .join("\n\n---\n\n");
            (title, body)
        } else {
            let chat = self.stores.chat.read(cx);
            let models = &self.stores.models.read(cx).models;
            let title = chat.title.clone();
            let body = chat
                .messages
                .iter()
                .map(|m| {
                    let who = if m.role == "user" {
                        "You".to_string()
                    } else {
                        let m_name = m
                            .model_id
                            .as_deref()
                            .and_then(|id| models.iter().find(|x| x.id == id))
                            .map(|x| x.name.clone())
                            .or_else(|| m.model_id.clone())
                            .unwrap_or_else(|| "auto".to_string());
                        format!("Orqis ({m_name})")
                    };
                    let suffix = if m.status == crate::stores::MessageStatus::Cancelled {
                        "\n\n_(stopped)_"
                    } else {
                        ""
                    };
                    format!("**{who}**\n\n{}{suffix}", m.content)
                })
                .collect::<Vec<_>>()
                .join("\n\n---\n\n");
            (title, body)
        };

        let full = format!("# {title}\n\n{md}\n");
        cx.write_to_clipboard(ClipboardItem::new_string(full));
        self.stores.app.update(cx, |app, cx| {
            app.toast_ok("Conversation exported to clipboard as Markdown", cx);
        });
    }

    fn pick_attachment_folder(&mut self, cx: &mut Context<Self>) {
        let bridge = self.stores.bridge.clone();
        cx.spawn(async move |this, cx| {
            if let Some(folder) = bridge.pick_folder().await {
                let _ = this.update(cx, |view, cx| {
                    view.composer.scan_folder(folder);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    fn open_conversation(&mut self, conv: &ConversationSummary, cx: &mut Context<Self>) {
        let stores = self.stores.clone();
        if conv.kind == "task" {
            let cid = conv.id.clone();
            cx.spawn(async move |_, cx| {
                cx.update(|cx| {
                    live_runs::open_task(cid, &stores, cx);
                });
            })
            .detach();
        } else {
            let cid = conv.id.clone();
            stores.run.update(cx, |r, cx| {
                if r.mode == WorkspaceMode::Autonomous {
                    r.set_mode(WorkspaceMode::Chat, cx);
                }
            });
            stores.chat.update(cx, |chat, cx| {
                chat.open(cid, &stores, cx);
            });
        }
    }

    fn render_sidebar(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
        theme: &OrqisTheme,
    ) -> AnyElement {
        if !self.sidebar_open {
            return div().into_any_element();
        }

        let chat = self.stores.chat.read(cx);
        let active_conv_id = chat.conversation_id.clone();
        let streaming = chat.active_message_id.is_some();
        let search_q = self
            .search_input
            .as_ref()
            .map(|i| i.read(cx).value().trim().to_lowercase())
            .unwrap_or_default();

        let conversations: Vec<ConversationSummary> = chat
            .conversations
            .iter()
            .filter(|c| {
                search_q.is_empty()
                    || c.title.to_lowercase().contains(&search_q)
                    || c.preview.to_lowercase().contains(&search_q)
            })
            .cloned()
            .collect();

        let projects = self.stores.projects.read(cx).projects.clone();
        let active_project_id = self.stores.projects.read(cx).active_id.clone();
        let mode = self.stores.run.read(cx).mode;
        let project_locked = mode != WorkspaceMode::Autonomous && active_conv_id.is_some();

        let mut header = div()
            .flex()
            .items_center()
            .justify_between()
            .gap_2()
            .border_b_1()
            .border_color(theme.border)
            .px_3()
            .py(px(10.0))
            .child(
                div()
                    .text_size(px(13.5))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text)
                    .child("Conversations"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_1()
                    .child(
                        Button::new("sidebar-new-chat")
                            .variant(ButtonVariant::Soft)
                            .size(ButtonSize::Sm)
                            .icon(OrqisIcon::Plus)
                            .label("New")
                            .disabled(streaming)
                            .on_click(cx.listener(|view, _, _, cx| {
                                let st = view.stores.clone();
                                if st.run.read(cx).mode == WorkspaceMode::Autonomous {
                                    st.run.update(cx, |r, cx| {
                                        r.active_run_id = None;
                                        r.messages.clear();
                                        cx.notify();
                                    });
                                } else {
                                    st.chat.update(cx, |c, cx| c.new_chat(&st, cx));
                                }
                            })),
                    )
                    .child(
                        IconButton::new("sidebar-collapse-btn", OrqisIcon::ChevronRight).on_click(
                            cx.listener(|view, _, _, cx| {
                                view.sidebar_open = false;
                                cx.notify();
                            }),
                        ),
                    ),
            );
        let _ = &mut header;

        let search_box =
            div()
                .px_3()
                .pt_3()
                .pb_2()
                .when_some(self.search_input.as_ref(), |el, inp| {
                    el.child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .rounded(px(10.0))
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.surface_2)
                            .px(px(8.0))
                            .py(px(2.0))
                            .child(icon(OrqisIcon::Search, px(14.0), theme.faint))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .child(Input::new(inp).appearance(false).bordered(false)),
                            ),
                    )
                });

        let mut list = div()
            .flex()
            .min_h_0()
            .flex_1()
            .flex_col()
            .gap(px(4.0))
            .overflow_y_scrollbar()
            .px_2()
            .pb_2();

        if conversations.is_empty() {
            list = list.child(
                div()
                    .px_3()
                    .py_6()
                    .text_center()
                    .text_size(px(12.0))
                    .text_color(theme.muted)
                    .child(if search_q.is_empty() {
                        "No conversations yet"
                    } else {
                        "No matching conversations"
                    }),
            );
        } else {
            for (ix, conv) in conversations.iter().enumerate() {
                let is_active = active_conv_id.as_deref() == Some(conv.id.as_str());
                let is_renaming = self.renaming == Some(RenameTarget::Sidebar(conv.id.clone()));
                let kind_icon = if conv.kind == "task" {
                    OrqisIcon::Bot
                } else {
                    OrqisIcon::MessageSquare
                };

                let conv_open = conv.clone();
                let conv_ren = conv.clone();
                let conv_del_id = conv.id.clone();

                let mut row = div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "conv-row-{ix}"
                    ))))
                    .group("conv-row")
                    .flex()
                    .items_center()
                    .gap_2()
                    .rounded(px(10.0))
                    .px(px(8.0))
                    .py(px(7.0))
                    .bg(if is_active {
                        theme.brand_soft
                    } else {
                        gpui::transparent_black()
                    })
                    .hover(|s| {
                        s.bg(if is_active {
                            theme.brand_soft
                        } else {
                            theme.surface_2
                        })
                    });

                if is_renaming {
                    row = row.child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap_1()
                            .when_some(self.rename_input.as_ref(), |el, inp| {
                                el.child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .rounded(px(6.0))
                                        .border_1()
                                        .border_color(theme.brand)
                                        .bg(theme.surface)
                                        .px_1()
                                        .child(Input::new(inp).appearance(false).bordered(false)),
                                )
                            })
                            .child(
                                IconButton::new(
                                    SharedString::from(format!("conv-ren-save-{ix}")),
                                    OrqisIcon::Check,
                                )
                                .color(theme.brand_ink)
                                .on_click(cx.listener(
                                    |view, _, _, cx| {
                                        view.commit_rename(cx);
                                    },
                                )),
                            ),
                    );
                } else {
                    row = row
                        .child(
                            div()
                                .id(ElementId::Name(SharedString::from(format!(
                                    "conv-open-{ix}"
                                ))))
                                .min_w_0()
                                .flex_1()
                                .flex()
                                .cursor(CursorStyle::PointingHand)
                                .items_start()
                                .gap_2()
                                .on_click(cx.listener(move |view, _, _, cx| {
                                    view.open_conversation(&conv_open, cx);
                                }))
                                .child(div().mt(px(2.0)).child(icon(
                                    kind_icon,
                                    px(14.0),
                                    if is_active {
                                        theme.brand_ink
                                    } else {
                                        theme.muted
                                    },
                                )))
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .child(
                                            div()
                                                .truncate()
                                                .text_size(px(12.5))
                                                .font_weight(if is_active {
                                                    FontWeight::SEMIBOLD
                                                } else {
                                                    FontWeight::MEDIUM
                                                })
                                                .text_color(if is_active {
                                                    theme.brand_ink
                                                } else {
                                                    theme.text
                                                })
                                                .child(conv.title.clone()),
                                        )
                                        .when(!conv.preview.is_empty(), |el| {
                                            el.child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(11.0))
                                                    .text_color(theme.faint)
                                                    .child(conv.preview.clone()),
                                            )
                                        }),
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .flex_shrink_0()
                                .items_center()
                                .child(
                                    IconButton::new(
                                        SharedString::from(format!("conv-ren-{ix}")),
                                        OrqisIcon::Pencil,
                                    )
                                    .on_click(cx.listener(
                                        move |view, _, window, cx| {
                                            view.begin_rename(
                                                RenameTarget::Sidebar(conv_ren.id.clone()),
                                                conv_ren.title.clone(),
                                                window,
                                                cx,
                                            );
                                        },
                                    )),
                                )
                                .child(
                                    IconButton::new(
                                        SharedString::from(format!("conv-del-{ix}")),
                                        OrqisIcon::Trash2,
                                    )
                                    .on_click(cx.listener(
                                        move |view, _, _, cx| {
                                            let st = view.stores.clone();
                                            let cid = conv_del_id.clone();
                                            st.chat.update(cx, |c, cx| c.remove(cid, &st, cx));
                                        },
                                    )),
                                ),
                        );
                }

                list = list.child(row);
            }
        }

        // Active project selector footer in sidebar
        let active_proj_name = active_project_id
            .as_deref()
            .and_then(|id| projects.iter().find(|p| p.id == id))
            .map(|p| p.name.clone())
            .unwrap_or_else(|| "No project".to_string());

        let mut project_footer = div()
            .relative()
            .border_t_1()
            .border_color(theme.border)
            .p_2();

        if self.sidebar_project_menu_open && !projects.is_empty() {
            let mut menu = div()
                .mb_2()
                .flex()
                .max_h(px(180.0))
                .flex_col()
                .gap(px(2.0))
                .overflow_y_scrollbar()
                .rounded(px(10.0))
                .border_1()
                .border_color(theme.border)
                .bg(theme.surface)
                .p_1()
                .shadow(pop_shadow());

            let none_sel = active_project_id.is_none();
            menu = menu.child(
                div()
                    .id("sb-proj-none")
                    .flex()
                    .cursor(CursorStyle::PointingHand)
                    .items_center()
                    .justify_between()
                    .rounded(px(6.0))
                    .px_2()
                    .py_1()
                    .text_size(px(12.0))
                    .bg(if none_sel {
                        theme.brand_soft
                    } else {
                        gpui::transparent_black()
                    })
                    .text_color(if none_sel {
                        theme.brand_ink
                    } else {
                        theme.text
                    })
                    .on_click(cx.listener(|view, _, _, cx| {
                        view.stores
                            .projects
                            .update(cx, |p, cx| p.set_active(None, cx));
                        view.sidebar_project_menu_open = false;
                        cx.notify();
                    }))
                    .child("No project"),
            );

            for (ix, p) in projects.iter().enumerate() {
                let sel = active_project_id.as_deref() == Some(p.id.as_str());
                let pid = p.id.clone();
                menu = menu.child(
                    div()
                        .id(ElementId::Name(SharedString::from(format!("sb-proj-{ix}"))))
                        .flex()
                        .cursor(CursorStyle::PointingHand)
                        .items_center()
                        .justify_between()
                        .rounded(px(6.0))
                        .px_2()
                        .py_1()
                        .text_size(px(12.0))
                        .bg(if sel {
                            theme.brand_soft
                        } else {
                            gpui::transparent_black()
                        })
                        .text_color(if sel { theme.brand_ink } else { theme.text })
                        .on_click(cx.listener(move |view, _, _, cx| {
                            view.stores
                                .projects
                                .update(cx, |ps, cx| ps.set_active(Some(pid.clone()), cx));
                            view.sidebar_project_menu_open = false;
                            cx.notify();
                        }))
                        .child(div().truncate().child(p.name.clone())),
                );
            }
            project_footer = project_footer.child(menu);
        }

        project_footer = project_footer.child(
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .child(
                    Button::new("sidebar-project-btn")
                        .variant(if active_project_id.is_some() {
                            ButtonVariant::Soft
                        } else {
                            ButtonVariant::Secondary
                        })
                        .size(ButtonSize::Sm)
                        .icon(OrqisIcon::FolderOpen)
                        .label(active_proj_name)
                        .disabled(project_locked || projects.is_empty())
                        .on_click(cx.listener(|view, _, _, cx| {
                            view.sidebar_project_menu_open = !view.sidebar_project_menu_open;
                            cx.notify();
                        })),
                )
                .child(
                    IconButton::new("sidebar-manage-projects", OrqisIcon::ExternalLink).on_click(
                        cx.listener(|view, _, _, cx| {
                            view.stores.app.update(cx, |app, cx| {
                                app.set_page(PageId::Projects, cx);
                            });
                        }),
                    ),
                ),
        );

        let _ = window;
        div()
            .flex()
            .h_full()
            .w(px(268.0))
            .flex_shrink_0()
            .flex_col()
            .overflow_hidden()
            .rounded(px(16.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .child(header)
            .child(search_box)
            .child(list)
            .child(project_footer)
            .into_any_element()
    }

    fn render_center_header(&self, cx: &mut Context<Self>, theme: &OrqisTheme) -> AnyElement {
        let mode = self.stores.run.read(cx).mode;
        let chat = self.stores.chat.read(cx);
        let run_store = self.stores.run.read(cx);
        let models = &self.stores.models.read(cx).models;

        let active_run = run_store.active_run();
        let streaming_chat = chat.active_message_id.is_some();

        let title = if mode == WorkspaceMode::Autonomous {
            active_run
                .map(|r| r.title.clone())
                .filter(|t| !t.is_empty())
                .unwrap_or_else(|| "Autonomous Workspace".to_string())
        } else {
            chat.title.clone()
        };

        let has_messages = if mode == WorkspaceMode::Autonomous {
            !run_store.messages.is_empty()
        } else {
            !chat.messages.is_empty()
        };

        let last_model_name = if mode != WorkspaceMode::Autonomous {
            chat.messages
                .iter()
                .rev()
                .find(|m| m.role == "assistant")
                .and_then(|m| m.model_id.as_deref())
                .map(|id| {
                    models
                        .iter()
                        .find(|m| m.id == id)
                        .map(|m| m.name.clone())
                        .unwrap_or_else(|| id.to_string())
                })
        } else {
            None
        };

        let is_renaming = self.renaming == Some(RenameTarget::Header);
        let title_for_rename = title.clone();

        let title_el: AnyElement = if is_renaming {
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .items_center()
                .gap_2()
                .when_some(self.rename_input.as_ref(), |el, inp| {
                    el.child(
                        div()
                            .min_w_0()
                            .max_w(px(420.0))
                            .flex_1()
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(theme.brand)
                            .bg(theme.surface)
                            .px_2()
                            .child(Input::new(inp).appearance(false).bordered(false)),
                    )
                })
                .child(
                    Button::new("hdr-rename-save")
                        .variant(ButtonVariant::Primary)
                        .size(ButtonSize::Sm)
                        .icon(OrqisIcon::Check)
                        .label("Save")
                        .on_click(cx.listener(|view, _, _, cx| view.commit_rename(cx))),
                )
                .into_any_element()
        } else {
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(20.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text)
                        .child(title),
                )
                .when(has_messages, |el| {
                    el.child(
                        IconButton::new("hdr-rename-btn", OrqisIcon::Pencil).on_click(cx.listener(
                            move |view, _, window, cx| {
                                view.begin_rename(
                                    RenameTarget::Header,
                                    title_for_rename.clone(),
                                    window,
                                    cx,
                                );
                            },
                        )),
                    )
                })
                .into_any_element()
        };

        let mut right_actions = div().flex().flex_shrink_0().items_center().gap_2();

        right_actions = right_actions.child(
            Button::new("hdr-export-btn")
                .variant(ButtonVariant::Secondary)
                .size(ButtonSize::Md)
                .icon(OrqisIcon::Share)
                .icon_only(true)
                .disabled(!has_messages)
                .on_click(cx.listener(|view, _, _, cx| {
                    view.export_markdown(cx);
                })),
        );

        if mode == WorkspaceMode::Autonomous {
            let run_busy = active_run.is_some_and(|r| is_run_busy(r.status));
            let run_status = active_run.map(|r| r.status);
            let run_id_opt = active_run.map(|r| r.id.clone());

            if matches!(run_status, Some(RunStatus::Stopped | RunStatus::Failed)) {
                if let Some(rid) = run_id_opt.clone() {
                    right_actions = right_actions.child(
                        Button::new("hdr-retry-run")
                            .variant(ButtonVariant::Primary)
                            .size(ButtonSize::Md)
                            .icon(OrqisIcon::RotateCcw)
                            .label("Retry")
                            .on_click(cx.listener(move |view, _, _, cx| {
                                live_runs::retry_run(rid.clone(), &view.stores, cx);
                            })),
                    );
                }
            }

            right_actions = right_actions.child(
                Button::new("hdr-stop-run")
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Md)
                    .icon(OrqisIcon::Square)
                    .label("Stop")
                    .disabled(!run_busy)
                    .on_click(cx.listener(move |view, _, _, cx| {
                        if let Some(rid) = &run_id_opt {
                            live_runs::stop_run(rid.clone(), &view.stores, cx);
                        }
                    })),
            );
        } else {
            right_actions = right_actions
                .child(
                    Button::new("hdr-new-chat")
                        .variant(ButtonVariant::Primary)
                        .size(ButtonSize::Md)
                        .icon(OrqisIcon::Plus)
                        .label("New chat")
                        .disabled(streaming_chat)
                        .on_click(cx.listener(|view, _, _, cx| {
                            let st = view.stores.clone();
                            st.chat.update(cx, |c, cx| c.new_chat(&st, cx));
                        })),
                )
                .child(
                    Button::new("hdr-stop-chat")
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Md)
                        .icon(OrqisIcon::Square)
                        .label("Stop")
                        .disabled(!streaming_chat)
                        .on_click(cx.listener(|view, _, _, cx| {
                            let st = view.stores.clone();
                            let is_img = st
                                .chat
                                .read(cx)
                                .active_message_id
                                .as_deref()
                                .and_then(|id| {
                                    st.chat.read(cx).messages.iter().find(|m| m.id == id)
                                })
                                .and_then(|m| m.route_reason.as_deref())
                                .is_some_and(|r| r.starts_with("Image"));
                            if is_img {
                                st.images.update(cx, |img, cx| img.cancel_job(&st, cx));
                            } else {
                                st.chat.update(cx, |c, cx| c.cancel(&st, cx));
                            }
                        })),
                );
        }

        right_actions = right_actions.child(
            Button::new("hdr-toggle-inspector")
                .variant(if self.inspector_open {
                    ButtonVariant::Soft
                } else {
                    ButtonVariant::Secondary
                })
                .size(ButtonSize::Md)
                .icon(OrqisIcon::Activity)
                .icon_only(true)
                .on_click(cx.listener(|view, _, _, cx| {
                    view.inspector_open = !view.inspector_open;
                    cx.notify();
                })),
        );

        let mode_badge = match mode {
            WorkspaceMode::Chat => Badge::new("Chat")
                .tone(BadgeTone::Blue)
                .icon(OrqisIcon::MessageSquare),
            WorkspaceMode::Autonomous => Badge::new("Multi-Agent")
                .tone(BadgeTone::Blue)
                .icon(OrqisIcon::Layers),
            WorkspaceMode::Image => Badge::new("Image")
                .tone(BadgeTone::Blue)
                .icon(OrqisIcon::ImageIcon),
        };

        div()
            .border_b_1()
            .border_color(theme.border)
            .px_6()
            .pt_4()
            .pb_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .when(!self.sidebar_open, |el| {
                        el.child(
                            Button::new("hdr-open-sidebar")
                                .variant(ButtonVariant::Secondary)
                                .size(ButtonSize::Md)
                                .icon(OrqisIcon::MessageSquareText)
                                .icon_only(true)
                                .on_click(cx.listener(|view, _, _, cx| {
                                    view.sidebar_open = true;
                                    cx.notify();
                                })),
                        )
                    })
                    .child(title_el)
                    .child(right_actions),
            )
            .child(
                div()
                    .mt_3()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(mode_badge)
                    .child(
                        Badge::new("Local (Offline)")
                            .tone(BadgeTone::Green)
                            .icon(OrqisIcon::MonitorCheck),
                    )
                    .when_some(last_model_name, |el, name| {
                        el.child(
                            Badge::new(name)
                                .tone(BadgeTone::Outline)
                                .icon(OrqisIcon::Route),
                        )
                    })
                    .when(mode == WorkspaceMode::Autonomous, |el| {
                        let elapsed = active_run.map(run_elapsed_secs).unwrap_or(0.0);
                        el.child(
                            Badge::new(format!("Run Time: {}", fmt_duration(elapsed)))
                                .tone(BadgeTone::Outline)
                                .icon(OrqisIcon::Clock),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_autonomous_thread(
        &mut self,
        cx: &mut Context<Self>,
        theme: &OrqisTheme,
    ) -> AnyElement {
        let run_store = self.stores.run.read(cx);
        let messages = run_store.messages.clone();
        let runs = run_store.runs.clone();

        if messages.len() != self.last_auto_msg_count {
            self.auto_scroll_handle.scroll_to_bottom();
            self.last_auto_msg_count = messages.len();
        }

        if messages.is_empty() {
            return self.render_empty_tasks(cx, theme);
        }

        let mut thread = div()
            .id("autonomous-thread")
            .min_h_0()
            .flex_1()
            .overflow_y_scroll()
            .track_scroll(&self.auto_scroll_handle)
            .flex()
            .flex_col()
            .gap(px(20.0))
            .px_6()
            .py_5();

        for msg in &messages {
            if msg.role == "user" {
                thread = thread.child(render_auto_user_msg(msg, theme));
            } else {
                let run = msg.run_id.as_deref().and_then(|id| runs.get(id));
                thread = thread.child(self.render_auto_assistant_msg(msg, run, cx, theme));
            }
        }

        div()
            .relative()
            .min_h_0()
            .flex_1()
            .flex()
            .flex_col()
            .child(thread)
            .vertical_scrollbar(&self.auto_scroll_handle)
            .into_any_element()
    }

    fn render_auto_assistant_msg(
        &self,
        msg: &RunThreadMessage,
        run: Option<&LiveRun>,
        cx: &mut Context<Self>,
        theme: &OrqisTheme,
    ) -> AnyElement {
        let stores_link = self.stores.clone();
        let mut body = div()
            .min_w_0()
            .flex_1()
            .flex()
            .flex_col()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(14.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child("Orqis"),
                    )
                    .child(
                        div()
                            .ml_auto()
                            .text_size(px(12.0))
                            .text_color(theme.muted)
                            .child(msg.time.clone()),
                    ),
            )
            .child(
                div().mt_1().child(
                    MarkdownView::new(
                        SharedString::from(format!("auto-md-{}", msg.id)),
                        msg.content.clone(),
                    )
                    .on_open_link(move |url, _, cx| {
                        open_artifact_path(url, &stores_link, cx);
                    }),
                ),
            );

        if let Some(run) = run {
            let toggle_cb: self::execution_plan::ToggleStepHandler = Rc::new({
                let view = cx.entity().downgrade();
                move |step_id, _, cx| {
                    let _ = view.update(cx, |this, cx| {
                        this.execution_plan.toggle_step(&step_id);
                        cx.notify();
                    });
                }
            });

            body = body.child(render_execution_plan(
                run,
                &self.execution_plan,
                &self.stores,
                toggle_cb,
                cx,
                theme,
            ));

            let pending_artifacts = run
                .steps
                .iter()
                .filter(|s| !s.files_abs.is_empty() && s.status != StepStatus::Done)
                .count();
            if !run.artifacts.is_empty() || pending_artifacts > 0 {
                let deliverables: Vec<DeliverableItem> = run
                    .artifacts
                    .iter()
                    .map(DeliverableItem::from_run_artifact)
                    .collect();
                let preview_cb: self::artifacts::ArtifactAction = Rc::new({
                    let view = cx.entity().downgrade();
                    move |path, _, cx| {
                        let _ = view.update(cx, |this, cx| {
                            this.preview_image_path = Some(path);
                            cx.notify();
                        });
                    }
                });
                body = body.child(render_artifacts_list(
                    &format!("run-art-{}", run.id),
                    &deliverables,
                    pending_artifacts,
                    false,
                    &self.stores,
                    Some(preview_cb),
                    theme,
                ));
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

    fn render_empty_tasks(&self, cx: &mut Context<Self>, theme: &OrqisTheme) -> AnyElement {
        let roots = self
            .stores
            .tools
            .read(cx)
            .info
            .as_ref()
            .map(|i| i.roots.clone())
            .unwrap_or_default();
        let connected: Vec<_> = roots.into_iter().filter(|r| !r.builtin).collect();

        let folder_line: AnyElement = if let Some(first) = connected.first() {
            div()
                .mt_2()
                .text_size(px(12.5))
                .text_color(theme.muted)
                .child(format!("Working folder: {}", first.label))
                .into_any_element()
        } else {
            let st_tools = self.stores.clone();
            div()
                .mt_2()
                .flex()
                .items_center()
                .justify_center()
                .gap_1()
                .text_size(px(12.5))
                .text_color(theme.muted)
                .child("No folder connected yet: agents will use Orqis scratch.")
                .child(
                    div()
                        .id("empty-connect-folder")
                        .cursor(CursorStyle::PointingHand)
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.brand_ink)
                        .on_click(move |_, _, cx| {
                            st_tools.app.update(cx, |app, cx| {
                                app.set_page(PageId::Tools, cx);
                            });
                        })
                        .child("Connect a folder"),
                )
                .into_any_element()
        };

        let mut chips = div()
            .mt_5()
            .flex()
            .w_full()
            .max_w(px(600.0))
            .flex_col()
            .gap_2();

        for (ix, task) in TASK_SUGGESTIONS.iter().enumerate() {
            let prompt = (*task).to_string();
            let st = self.stores.clone();
            chips = chips.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "task-starter-{ix}"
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
                        live_runs::start_run(prompt.clone(), Vec::new(), None, &st, cx);
                    })
                    .child(*task),
            );
        }

        div()
            .min_h_0()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .px_6()
            .py_8()
            .child(logo_mark(px(44.0), theme.brand))
            .child(
                div()
                    .mt_3()
                    .text_size(px(19.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text)
                    .child("Give the agents a task"),
            )
            .child(
                div()
                    .mt_1()
                    .max_w(px(460.0))
                    .text_center()
                    .text_size(px(13.0))
                    .text_color(theme.muted)
                    .child("A planner splits it into steps, specialised agents do each one with tools, and you approve anything that writes files."),
            )
            .child(folder_line)
            .child(chips)
            .into_any_element()
    }
}

fn render_auto_user_msg(msg: &RunThreadMessage, theme: &OrqisTheme) -> AnyElement {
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
                        .flex()
                        .gap_4()
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .text_size(px(14.0))
                                .line_height(px(21.0))
                                .text_color(theme.text)
                                .child(msg.content.clone()),
                        )
                        .child(
                            div()
                                .flex_shrink_0()
                                .text_size(px(12.0))
                                .text_color(theme.muted)
                                .child(msg.time.clone()),
                        ),
                )
                .when(!msg.attachments.is_empty(), |el| {
                    let mut row = div().mt_2().flex().flex_wrap().gap(px(6.0));
                    for att in &msg.attachments {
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
                                .child(att.clone()),
                        );
                    }
                    el.child(row)
                }),
        )
        .into_any_element()
}

impl Render for WorkspaceView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        self.ensure_inputs(window, cx);

        let stores_sync = self.stores.clone();
        self.live_panel
            .sync_project_artifacts(&stores_sync, cx, |view| &mut view.live_panel);

        let mode = self.stores.run.read(cx).mode;
        let stores = self.stores.clone();

        let sidebar_el = self.render_sidebar(window, cx, &theme);
        let header_el = self.render_center_header(cx, &theme);

        let preview_cb_chat: self::artifacts::ArtifactAction = Rc::new({
            let view = cx.entity().downgrade();
            move |path, _, cx| {
                let _ = view.update(cx, |this, cx| {
                    this.preview_image_path = Some(path);
                    cx.notify();
                });
            }
        });

        let thread_el = if mode == WorkspaceMode::Autonomous {
            self.render_autonomous_thread(cx, &theme)
        } else {
            let toggle_thinking_cb: self::live_chat::ToggleThinkingHandler = Rc::new({
                let view = cx.entity().downgrade();
                move |msg_id, _, cx| {
                    let _ = view.update(cx, |this, cx| {
                        this.live_chat.toggle_thinking(&msg_id);
                        cx.notify();
                    });
                }
            });
            render_live_chat_thread(
                &mut self.live_chat,
                mode,
                &stores,
                toggle_thinking_cb,
                preview_cb_chat.clone(),
                cx,
                &theme,
            )
        };

        let composer_el = render_composer(
            &mut self.composer,
            &stores,
            cx,
            |view| &mut view.composer,
            |view, window, cx| {
                let st = view.stores.clone();
                view.composer.submit(&st, window, cx);
                cx.notify();
            },
            |view, _, cx| {
                view.pick_attachment_folder(cx);
            },
            &theme,
        );

        let center_section = div()
            .flex()
            .min_w_0()
            .h_full()
            .flex_1()
            .flex_col()
            .overflow_hidden()
            .rounded(px(16.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .child(header_el)
            .child(thread_el)
            .child(composer_el);

        let inspector_el = if self.inspector_open {
            Some(render_live_panel(
                &self.live_panel,
                &stores,
                cx,
                |view| &mut view.live_panel,
                preview_cb_chat,
                &theme,
            ))
        } else {
            None
        };

        let mut root = div()
            .relative()
            .flex()
            .size_full()
            .gap_4()
            .pb_4()
            .pr_4()
            .child(sidebar_el)
            .child(center_section)
            .when_some(inspector_el, |el, panel| el.child(panel));

        if let Some(preview_path) = self.preview_image_path.clone() {
            let file_name = preview_path
                .rsplit(['/', '\\'])
                .next()
                .unwrap_or(preview_path.as_str())
                .to_string();
            let src = resolve_image_source(&stores, &preview_path);
            let p_open = preview_path.clone();
            let p_show = preview_path.clone();
            let st_open = stores.clone();
            let st_show = stores.clone();

            root = root.child(
                Modal::new("workspace-image-preview-modal", true, file_name)
                    .width(px(760.0))
                    .on_close({
                        let view = cx.entity().downgrade();
                        move |_, cx| {
                            let _ = view.update(cx, |this, cx| {
                                this.preview_image_path = None;
                                cx.notify();
                            });
                        }
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .p_4()
                            .child(
                                div()
                                    .flex()
                                    .justify_center()
                                    .rounded(px(10.0))
                                    .bg(gpui::white())
                                    .p_3()
                                    .child(
                                        img(src)
                                            .max_h(px(520.0))
                                            .max_w(px(680.0))
                                            .object_fit(ObjectFit::Contain),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_end()
                                    .gap_2()
                                    .child(
                                        Button::new("modal-show-folder")
                                            .variant(ButtonVariant::Secondary)
                                            .size(ButtonSize::Sm)
                                            .icon(OrqisIcon::FolderOpen)
                                            .label("Show in folder")
                                            .on_click(move |_, _, cx| {
                                                show_artifact_in_folder(
                                                    p_show.clone(),
                                                    &st_show,
                                                    cx,
                                                );
                                            }),
                                    )
                                    .child(
                                        Button::new("modal-open-default")
                                            .variant(ButtonVariant::Primary)
                                            .size(ButtonSize::Sm)
                                            .icon(OrqisIcon::ExternalLink)
                                            .label("Open")
                                            .on_click(move |_, _, cx| {
                                                open_artifact_path(p_open.clone(), &st_open, cx);
                                            }),
                                    ),
                            ),
                    ),
            );
        }

        root
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::TestAppContext;
    use orqis_protocol::{
        ConversationSummary, RouteCandidate, RouteDecidedPayload, RunStatus, StepStatus,
        ToolCallEntry, Workflow, WorkflowStep,
    };
    use serde_json::json;

    use super::*;
    use crate::stores::{live_runs, NoopHostBridge};

    fn isolated_stores(cx: &mut TestAppContext) -> AppStores {
        cx.background_executor.allow_parking();
        let tmp = std::env::temp_dir().join(format!(
            "orqis-workspace-test-{}.json",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::env::set_var("ORQIS_UI_PREFS_PATH", &tmp);
        cx.update(|cx| {
            gpui_component::init(cx);
            AppStores::new(
                Some("http://127.0.0.1:18765".to_string()),
                Some(Arc::new(NoopHostBridge)),
                cx,
            )
        })
    }

    #[gpui::test]
    fn workspace_view_renders_chat_autonomous_and_image_modes(cx: &mut TestAppContext) {
        let stores = isolated_stores(cx);

        let (view_entity, vcx) = cx.add_window_view(|_, cx| WorkspaceView::new(stores.clone(), cx));

        // Populate conversations, chat messages, models, and autonomous run
        vcx.update(|_window, cx| {
            view_entity.update(cx, |view, cx| {
                stores.chat.update(cx, |chat, cx| {
                    chat.conversations = vec![ConversationSummary {
                        id: "c1".to_string(),
                        title: "Sample Chat".to_string(),
                        kind: "chat".to_string(),
                        project: None,
                        created_at: 1.0,
                        updated_at: 2.0,
                        message_count: 2,
                        last_model: Some("qwen-4b".to_string()),
                        preview: "Hello".to_string(),
                    }];
                    chat.on_event(
                        "chat.started",
                        &json!({
                            "conversation_id": "c1",
                            "conversation_title": "Sample Chat",
                            "user_message_id": "u1",
                            "user_text": "Hello",
                            "attachments": [],
                            "message_id": "a1",
                            "model_id": "qwen-4b",
                            "reason": "fastest",
                            "preferred": null,
                            "avoided_switch": false,
                            "thinking": true,
                            "tools": true,
                            "project_id": null
                        }),
                        &stores,
                        cx,
                    );
                    chat.on_event(
                        "chat.delta",
                        &json!({
                            "message_id": "a1",
                            "content": "Hi there!\n\n- item 1",
                            "reasoning": "checking"
                        }),
                        &stores,
                        cx,
                    );
                    chat.on_event(
                        "chat.tool",
                        &json!({
                            "message_id": "a1",
                            "call": ToolCallEntry {
                                id: "tc1".to_string(),
                                name: "read_file".to_string(),
                                title: "Read notes.txt".to_string(),
                                args: json!({"path": "notes.txt"}),
                                status: "ok".to_string(),
                                error: None,
                                preview: Some("hello".to_string()),
                                duration_ms: Some(12),
                                files: None,
                                files_abs: None,
                                snapshot: None,
                                approval: None,
                            }
                        }),
                        &stores,
                        cx,
                    );
                });

                // Verify Chat mode renders cleanly
                assert_eq!(stores.run.read(cx).mode, WorkspaceMode::Chat);
                assert_eq!(view.live_panel.tab, live_panel::LivePanelTab::Activity);
            });
        });

        vcx.run_until_parked();

        // Switch to Autonomous mode with awaiting checkpoint, logs, routing decisions, and artifacts
        vcx.update(|_window, cx| {
            let wf = Workflow {
                id: "run-w1".to_string(),
                conversation_id: "c-run".to_string(),
                message_id: "m-run".to_string(),
                prompt: "Analyze CSV".to_string(),
                title: "CSV Analysis".to_string(),
                steps: vec![WorkflowStep {
                    id: "s1".to_string(),
                    title: "Write report".to_string(),
                    short: "Write".to_string(),
                    agent: "writing".to_string(),
                    instructions: "Write report.md".to_string(),
                    depends_on: Vec::new(),
                    checkpoint: true,
                    status: StepStatus::Awaiting,
                    model_id: Some("qwen-4b".to_string()),
                    output: "Draft output".to_string(),
                    reasoning: String::new(),
                    tool_calls: Vec::new(),
                    files: vec!["report.md".to_string()],
                    files_abs: vec!["/tmp/report.md".to_string()],
                    error: None,
                    warning: None,
                    tokens: 120,
                    started_at: Some(100.0),
                    finished_at: None,
                }],
                status: RunStatus::Awaiting,
                approvals: true,
                error: None,
                final_output: String::new(),
                plan_s: Some(0.4),
                attachments: Vec::new(),
                created_at: 100.0,
                updated_at: 101.0,
                finished_at: None,
                estimate: Value::Null,
                routes: Vec::new(),
                project_id: None,
            };
            live_runs::on_run_event(
                "run.created",
                &json!({ "run": wf, "user_message_id": "u-run" }),
                &stores,
                cx,
            );
            live_runs::on_run_event(
                "route.decided",
                &serde_json::to_value(RouteDecidedPayload {
                    run_id: "run-w1".to_string(),
                    id: "d1".to_string(),
                    time: "10:00:01".to_string(),
                    step_id: "s1".to_string(),
                    step: "Write".to_string(),
                    agent: "writing".to_string(),
                    model_id: "qwen-4b".to_string(),
                    reason: "best writing".to_string(),
                    preferred: Some("qwen-4b".to_string()),
                    switch_s: Some(0.8),
                    preloaded: false,
                    evicted: Vec::new(),
                    candidates: vec![RouteCandidate {
                        model_id: "qwen-4b".to_string(),
                        score: 0.95,
                        est_s: Some(1.5),
                        switches: Some(0),
                        own: true,
                    }],
                    plan: None,
                    router: "adaptive".to_string(),
                    policy: "lru".to_string(),
                })
                .unwrap(),
                &stores,
                cx,
            );
            live_runs::on_run_event(
                "run.log",
                &json!({ "time": "10:00:01", "level": "route", "source": "Router", "msg": "Selected qwen-4b" }),
                &stores,
                cx,
            );
            stores.run.update(cx, |r, cx| {
                r.set_mode(WorkspaceMode::Autonomous, cx);
            });
        });

        vcx.run_until_parked();

        // Cycle LivePanel tabs and Image mode
        vcx.update(|_window, cx| {
            view_entity.update(cx, |view, cx| {
                view.live_panel.tab = live_panel::LivePanelTab::Routing;
                cx.notify();
            });
        });
        vcx.run_until_parked();

        vcx.update(|_window, cx| {
            view_entity.update(cx, |view, cx| {
                view.live_panel.tab = live_panel::LivePanelTab::Plan;
                cx.notify();
            });
        });
        vcx.run_until_parked();

        vcx.update(|_window, cx| {
            view_entity.update(cx, |view, cx| {
                view.live_panel.tab = live_panel::LivePanelTab::Artifacts;
                stores
                    .run
                    .update(cx, |r, cx| r.set_mode(WorkspaceMode::Image, cx));
                cx.notify();
            });
        });
        vcx.run_until_parked();
        let _ = view_entity;
    }

    #[gpui::test]
    fn composer_validates_and_attaches_text_files(cx: &mut TestAppContext) {
        let stores = isolated_stores(cx);
        let dir = std::env::temp_dir().join(format!(
            "orqis-attach-test-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let good_file = dir.join("sample.py");
        std::fs::write(&good_file, "print('hello')\n").unwrap();
        let bad_file = dir.join("binary.png");
        std::fs::write(&bad_file, [0u8, 1, 2, 3]).unwrap();

        cx.update(|cx| {
            let mut comp = ComposerState::new();
            comp.scan_folder(dir.to_string_lossy().to_string());
            assert_eq!(comp.scanned_files.len(), 1);
            assert_eq!(comp.scanned_files[0].name, "sample.py");

            comp.attach_file_path(&good_file.to_string_lossy(), &stores, cx);
            assert_eq!(comp.attachments.len(), 1);
            assert_eq!(comp.attachments[0].name, "sample.py");

            // Binary file should be rejected with toast
            comp.attach_file_path(&bad_file.to_string_lossy(), &stores, cx);
            assert_eq!(comp.attachments.len(), 1);
            assert!(!stores.app.read(cx).toasts.is_empty());
        });

        let _ = std::fs::remove_dir_all(&dir);
    }
}
