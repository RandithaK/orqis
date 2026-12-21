use std::time::Duration;

use chrono::{DateTime, Local, TimeZone};
use gpui::{
    div, prelude::FluentBuilder as _, px, App, AppContext as _, Context, CursorStyle, Entity,
    FontWeight, InteractiveElement as _, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, Window,
};
use orqis_protocol::{
    Conversation, ConversationDetailResponse, ConversationKind, ConversationSummary,
    ConversationsListResponse, RenameConversationBody,
};
use orqis_ui_kit::{
    icon, Badge, BadgeTone, Button, ButtonSize, Card, CardHeader, Empty, IconButton, Input,
    InputEvent, InputState, MarkdownView, Modal, OrqisIcon, OrqisTheme, PageContainer, PageHeader,
    ScrollableElement as _, Segmented, SegmentedOption, FONT_MONO,
};

use crate::stores::{live_runs, AppStores, ConnectionStatus, PageId, WorkspaceMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum KindFilter {
    #[default]
    All,
    Chat,
    Task,
    Assistant,
}

impl KindFilter {
    fn as_kind(self) -> Option<ConversationKind> {
        match self {
            Self::All => None,
            Self::Chat => Some(ConversationKind::Chat),
            Self::Task => Some(ConversationKind::Task),
            Self::Assistant => Some(ConversationKind::Assistant),
        }
    }
}

pub struct HistoryView {
    stores: AppStores,
    kind_filter: KindFilter,
    project_filter: Option<String>,
    query: String,
    items: Vec<ConversationSummary>,
    loading: bool,
    fetch_gen: u64,
    debounce_gen: u64,
    search_input: Option<Entity<InputState>>,
    selected_id: Option<String>,
    detail: Option<ConversationDetailResponse>,
    detail_loading: bool,
    rename_target: Option<ConversationSummary>,
    rename_input: Option<Entity<InputState>>,
    pending_rename_text: Option<String>,
    confirm_delete: Option<ConversationSummary>,
    _subscriptions: Vec<Subscription>,
}

impl HistoryView {
    pub fn new(stores: AppStores, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.observe(&stores.chat, |this, _, cx| {
            if this.kind_filter == KindFilter::All
                && this.project_filter.is_none()
                && this.query.trim().is_empty()
            {
                this.items = this.stores.chat.read(cx).conversations.clone();
            } else {
                this.fetch_conversations(cx);
            }
            cx.notify();
        }));
        subscriptions.push(cx.observe(&stores.projects, |_, _, cx| cx.notify()));
        subscriptions.push(cx.observe(&stores.models, |_, _, cx| cx.notify()));
        subscriptions.push(cx.observe(&stores.connection, |this, _, cx| {
            if this.stores.connection.read(cx).status == ConnectionStatus::Live {
                this.fetch_conversations(cx);
            }
            cx.notify();
        }));

        let initial_items = stores.chat.read(cx).conversations.clone();
        Self {
            stores,
            kind_filter: KindFilter::All,
            project_filter: None,
            query: String::new(),
            items: initial_items,
            loading: false,
            fetch_gen: 0,
            debounce_gen: 0,
            search_input: None,
            selected_id: None,
            detail: None,
            detail_loading: false,
            rename_target: None,
            rename_input: None,
            pending_rename_text: None,
            confirm_delete: None,
            _subscriptions: subscriptions,
        }
    }

    fn ensure_search_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(existing) = &self.search_input {
            return existing.clone();
        }
        let input =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search titles and messages…"));
        let sub = cx.subscribe_in(&input, window, |this, state, event: &InputEvent, _, cx| {
            if let InputEvent::Change = event {
                let next_q = state.read(cx).value().to_string();
                if next_q != this.query {
                    this.query = next_q;
                    this.schedule_fetch(cx);
                }
            }
        });
        self._subscriptions.push(sub);
        self.search_input = Some(input.clone());
        input
    }

    fn ensure_rename_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        let input = if let Some(existing) = &self.rename_input {
            existing.clone()
        } else {
            let state = cx.new(|cx| InputState::new(window, cx).placeholder("Conversation title…"));
            let sub = cx.subscribe_in(&state, window, |this, _, event: &InputEvent, _, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    this.submit_rename(cx);
                }
            });
            self._subscriptions.push(sub);
            self.rename_input = Some(state.clone());
            state
        };

        if let Some(pending) = self.pending_rename_text.take() {
            input.update(cx, |s, cx| {
                s.set_value(pending, window, cx);
            });
        }
        input
    }

    fn schedule_fetch(&mut self, cx: &mut Context<Self>) {
        self.debounce_gen = self.debounce_gen.wrapping_add(1);
        let gen = self.debounce_gen;
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(200))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.debounce_gen == gen {
                    view.fetch_conversations(cx);
                }
            });
        })
        .detach();
    }

    fn fetch_conversations(&mut self, cx: &mut Context<Self>) {
        self.fetch_gen = self.fetch_gen.wrapping_add(1);
        let gen = self.fetch_gen;
        self.loading = true;
        cx.notify();

        let kind = self.kind_filter.as_kind();
        let q = self.query.trim().to_string();
        let project = self.project_filter.clone();
        let client = self.stores.client.clone();

        let mut serializer = url::form_urlencoded::Serializer::new(String::new());
        if let Some(k) = kind {
            serializer.append_pair("kind", k.as_str());
        }
        if !q.is_empty() {
            serializer.append_pair("q", &q);
        }
        if let Some(p) = &project {
            serializer.append_pair("project", p);
        }
        let qs = serializer.finish();
        let path = if qs.is_empty() {
            "/api/conversations".to_string()
        } else {
            format!("/api/conversations?{qs}")
        };

        cx.spawn(async move |this, cx| {
            let res = client.get::<ConversationsListResponse>(&path).await;
            let _ = this.update(cx, |view, cx| {
                if view.fetch_gen != gen {
                    return;
                }
                view.loading = false;
                match res {
                    Ok(resp) => {
                        view.items = resp.conversations;
                    }
                    Err(e) => {
                        tracing::warn!("Could not load conversations: {e}");
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn select_preview(&mut self, id: String, cx: &mut Context<Self>) {
        self.selected_id = Some(id.clone());
        self.detail_loading = true;
        cx.notify();

        let client = self.stores.client.clone();
        cx.spawn(async move |this, cx| {
            let res = client
                .get::<ConversationDetailResponse>(&format!("/api/conversations/{id}"))
                .await;
            let _ = this.update(cx, |view, cx| {
                if view.selected_id.as_deref() != Some(id.as_str()) {
                    return;
                }
                view.detail_loading = false;
                match res {
                    Ok(d) => view.detail = Some(d),
                    Err(e) => tracing::warn!("Could not load conversation detail: {e}"),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_conversation(&self, id: String, kind: &str, cx: &mut App) {
        let stores = self.stores.clone();
        match kind {
            "assistant" => {
                stores.assistant.update(cx, |a, cx| {
                    a.open(id, &stores, cx);
                });
                stores.app.update(cx, |app, cx| {
                    app.set_page(PageId::Assistant, cx);
                });
            }
            "task" => {
                live_runs::open_task(id, &stores, cx);
                stores.app.update(cx, |app, cx| {
                    app.set_page(PageId::Workspace, cx);
                });
            }
            _ => {
                stores.run.update(cx, |r, cx| {
                    r.set_mode(WorkspaceMode::Chat, cx);
                });
                stores.chat.update(cx, |c, cx| {
                    c.open(id, &stores, cx);
                });
                stores.app.update(cx, |app, cx| {
                    app.set_page(PageId::Workspace, cx);
                });
            }
        }
    }

    fn start_rename(&mut self, c: ConversationSummary, cx: &mut Context<Self>) {
        self.pending_rename_text = Some(c.title.clone());
        self.rename_target = Some(c);
        cx.notify();
    }

    fn submit_rename(&mut self, cx: &mut Context<Self>) {
        let Some(target) = self.rename_target.clone() else {
            return;
        };
        let Some(input) = &self.rename_input else {
            return;
        };
        let new_title = input.read(cx).value().trim().to_string();
        if new_title.is_empty() {
            return;
        }
        self.rename_target = None;

        if self.stores.chat.read(cx).conversation_id.as_deref() == Some(target.id.as_str()) {
            let stores = self.stores.clone();
            let title_clone = new_title.clone();
            self.stores.chat.update(cx, |c, cx| {
                c.rename(title_clone, &stores, cx);
            });
        }

        if let Some(item) = self.items.iter_mut().find(|i| i.id == target.id) {
            item.title = new_title.clone();
        }
        if let Some(detail) = self.detail.as_mut().filter(|d| d.id == target.id) {
            detail.title = new_title.clone();
        }
        cx.notify();

        let stores = self.stores.clone();
        let id = target.id.clone();
        cx.spawn(async move |this, cx| {
            match stores
                .client
                .patch::<Conversation, _>(
                    &format!("/api/conversations/{id}"),
                    &RenameConversationBody { title: new_title },
                )
                .await
            {
                Ok(_) => {
                    let s = stores.clone();
                    stores.chat.update(cx, |c, cx| {
                        c.refresh_list(None, &s, cx);
                    });
                    let _ = this.update(cx, |view, cx| {
                        view.fetch_conversations(cx);
                    });
                }
                Err(e) => {
                    let msg = e.to_string();
                    stores.app.update(cx, |a, cx| a.toast_error(msg, cx));
                    let _ = this.update(cx, |view, cx| {
                        view.fetch_conversations(cx);
                    });
                }
            }
        })
        .detach();
    }

    fn delete_conversation(&mut self, id: String, cx: &mut Context<Self>) {
        if self.selected_id.as_deref() == Some(id.as_str()) {
            self.selected_id = None;
            self.detail = None;
        }
        self.items.retain(|c| c.id != id);
        let stores = self.stores.clone();
        self.stores.chat.update(cx, |c, cx| {
            c.remove(id, &stores, cx);
        });
        cx.notify();
    }

    fn render_filters(
        &mut self,
        theme: &OrqisTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let search_state = self.ensure_search_input(window, cx);
        let entity_kind = cx.entity().clone();
        let entity_refresh = cx.entity().clone();
        let projects = self.stores.projects.read(cx).projects.clone();

        let mut proj_bar = div().flex().flex_wrap().items_center().gap_2();
        let all_proj_active = self.project_filter.is_none();
        let entity_all_proj = cx.entity().clone();
        proj_bar = proj_bar.child(
            Button::new("hist-proj-all")
                .variant(if all_proj_active {
                    orqis_ui_kit::ButtonVariant::Soft
                } else {
                    orqis_ui_kit::ButtonVariant::Secondary
                })
                .size(ButtonSize::Sm)
                .label("All projects")
                .on_click(move |_, _, cx| {
                    entity_all_proj.update(cx, |view, cx| {
                        if view.project_filter.is_some() {
                            view.project_filter = None;
                            view.fetch_conversations(cx);
                        }
                    });
                }),
        );

        for (ix, proj) in projects.iter().enumerate() {
            let pid = proj.id.clone();
            let active = self.project_filter.as_deref() == Some(pid.as_str());
            let entity_proj = cx.entity().clone();
            proj_bar = proj_bar.child(
                Button::new(SharedString::from(format!("hist-proj-{ix}")))
                    .variant(if active {
                        orqis_ui_kit::ButtonVariant::Soft
                    } else {
                        orqis_ui_kit::ButtonVariant::Secondary
                    })
                    .size(ButtonSize::Sm)
                    .icon(OrqisIcon::Folder)
                    .label(proj.name.clone())
                    .on_click(move |_, _, cx| {
                        let next_id = pid.clone();
                        entity_proj.update(cx, |view, cx| {
                            view.project_filter =
                                if view.project_filter.as_deref() == Some(next_id.as_str()) {
                                    None
                                } else {
                                    Some(next_id.clone())
                                };
                            view.fetch_conversations(cx);
                        });
                    }),
            );
        }

        div()
            .mb_5()
            .flex()
            .flex_col()
            .gap_3()
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .child(
                        div().w(px(360.0)).max_w_full().child(
                            Input::new(&search_state)
                                .prefix(icon(OrqisIcon::Search, px(15.0), theme.faint))
                                .cleanable(true),
                        ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                Segmented::new(
                                    "history-kind-filter",
                                    vec![
                                        SegmentedOption::new(KindFilter::All, "All"),
                                        SegmentedOption::new(KindFilter::Chat, "Chat"),
                                        SegmentedOption::new(KindFilter::Task, "Task"),
                                        SegmentedOption::new(KindFilter::Assistant, "Assistant"),
                                    ],
                                    self.kind_filter,
                                )
                                .size(ButtonSize::Sm)
                                .on_change(move |kind, _, cx| {
                                    entity_kind.update(cx, |view, cx| {
                                        view.kind_filter = kind;
                                        view.fetch_conversations(cx);
                                    });
                                }),
                            )
                            .child(
                                Button::new("history-refresh")
                                    .ghost()
                                    .size(ButtonSize::Sm)
                                    .icon(OrqisIcon::RefreshCw)
                                    .label("Refresh")
                                    .disabled(self.loading)
                                    .on_click(move |_, _, cx| {
                                        entity_refresh.update(cx, |view, cx| {
                                            view.fetch_conversations(cx);
                                        });
                                    }),
                            ),
                    ),
            )
            .when(!projects.is_empty(), |el| el.child(proj_bar))
    }

    fn render_list_card(&self, theme: &OrqisTheme, cx: &mut Context<Self>) -> Card {
        if self.items.is_empty() {
            let has_filter = self.kind_filter != KindFilter::All
                || self.project_filter.is_some()
                || !self.query.trim().is_empty();
            return Card::new().child(
                Empty::new(
                    OrqisIcon::History,
                    if has_filter {
                        "Nothing found"
                    } else {
                        "No conversations yet"
                    },
                )
                .hint(if has_filter {
                    "Try different words or clear the active filters."
                } else {
                    "Chats and agent tasks you run in the Workspace are saved here."
                }),
            );
        }

        let models = self.stores.models.read(cx);
        let projects = self.stores.projects.read(cx);
        let mut list = div().flex().flex_col();

        for (ix, item) in self.items.iter().enumerate() {
            let is_selected = self.selected_id.as_deref() == Some(item.id.as_str());
            let kind_badge = match item.kind.as_str() {
                "task" => Badge::new("Agent task").tone(BadgeTone::Blue),
                "assistant" => Badge::new("Assistant").tone(BadgeTone::Amber),
                _ => Badge::new("Chat").tone(BadgeTone::Gray),
            };
            let lead_icon = match item.kind.as_str() {
                "task" => OrqisIcon::Workflow,
                "assistant" => OrqisIcon::Mic,
                _ => OrqisIcon::MessageSquare,
            };
            let model_label = item.last_model.as_ref().map(|mid| {
                models
                    .by_id(mid)
                    .map(|m| m.name.clone())
                    .unwrap_or_else(|| mid.clone())
            });
            let project_label = item.project.as_ref().and_then(|pid| {
                projects
                    .projects
                    .iter()
                    .find(|p| &p.id == pid)
                    .map(|p| p.name.clone())
            });

            let id_select = item.id.clone();
            let entity_select = cx.entity().clone();

            let id_open = item.id.clone();
            let kind_dbl = item.kind.clone();
            let kind_open = item.kind.clone();
            let entity_open = cx.entity().clone();

            let rename_item = item.clone();
            let entity_rename = cx.entity().clone();

            let delete_item = item.clone();
            let entity_delete = cx.entity().clone();

            let preview = plain_preview(&item.preview);
            let preview_text = if preview.is_empty() {
                "No messages".to_string()
            } else {
                preview
            };

            let row = div()
                .id(SharedString::from(format!("hist-row-{ix}")))
                .flex()
                .items_center()
                .gap_3()
                .px_5()
                .py(px(13.0))
                .cursor(CursorStyle::PointingHand)
                .when(ix > 0, |el| el.border_t_1().border_color(theme.border))
                .when(is_selected, |el| el.bg(theme.brand_soft.opacity(0.45)))
                .when(!is_selected, |el| {
                    el.hover(move |s| s.bg(theme.surface_2.opacity(0.6)))
                })
                .on_click(move |ev, _, cx| {
                    if ev.click_count() >= 2 {
                        let id = id_select.clone();
                        let kind = kind_dbl.clone();
                        entity_select.update(cx, |view, cx| {
                            view.open_conversation(id, &kind, cx);
                        });
                    } else {
                        let id = id_select.clone();
                        entity_select.update(cx, |view, cx| {
                            view.select_preview(id, cx);
                        });
                    }
                })
                .child(icon(lead_icon, px(18.0), theme.muted))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .child(
                            div()
                                .truncate()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text)
                                .child(item.title.clone()),
                        )
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.0))
                                .text_color(theme.muted)
                                .child(preview_text),
                        ),
                )
                .child(kind_badge)
                .when_some(project_label, |el, pname| {
                    el.child(Badge::new(pname).tone(BadgeTone::Outline))
                })
                .when_some(model_label, |el, mname| {
                    el.child(Badge::new(mname).tone(BadgeTone::Gray))
                })
                .child(
                    div()
                        .w(px(64.0))
                        .text_right()
                        .font_family(FONT_MONO)
                        .text_size(px(12.0))
                        .text_color(theme.muted)
                        .child(format!("{} msgs", item.message_count)),
                )
                .child(
                    div()
                        .w(px(128.0))
                        .text_right()
                        .text_size(px(12.0))
                        .text_color(theme.muted)
                        .child(format_when(item.updated_at)),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("hist-acts-{ix}")))
                        .flex()
                        .items_center()
                        .gap_1()
                        .on_click(|_, _, cx| cx.stop_propagation())
                        .child(
                            Button::new(SharedString::from(format!("hist-open-{ix}")))
                                .ghost()
                                .size(ButtonSize::Sm)
                                .icon(OrqisIcon::ArrowUpRight)
                                .label("Open")
                                .on_click(move |_, _, cx| {
                                    let id = id_open.clone();
                                    let kind = item_kind_from(&kind_open);
                                    entity_open.update(cx, |view, cx| {
                                        view.open_conversation(id, kind, cx);
                                    });
                                }),
                        )
                        .child(
                            IconButton::new(
                                SharedString::from(format!("hist-rename-{ix}")),
                                OrqisIcon::Pencil,
                            )
                            .on_click(move |_, _, cx| {
                                let target = rename_item.clone();
                                entity_rename.update(cx, |view, cx| {
                                    view.start_rename(target, cx);
                                });
                            }),
                        )
                        .child(
                            IconButton::new(
                                SharedString::from(format!("hist-del-{ix}")),
                                OrqisIcon::Trash2,
                            )
                            .on_click(move |_, _, cx| {
                                let target = delete_item.clone();
                                entity_delete.update(cx, |view, cx| {
                                    view.confirm_delete = Some(target);
                                    cx.notify();
                                });
                            }),
                        ),
                );

            list = list.child(row);
        }

        Card::new().overflow_hidden().child(list)
    }

    fn render_detail_preview(
        &self,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let Some(selected_id) = &self.selected_id else {
            return div().into_any_element();
        };

        if self.detail_loading && self.detail.as_ref().is_none_or(|d| &d.id != selected_id) {
            return Card::new()
                .min_w(px(360.0))
                .flex_1()
                .child(Empty::new(OrqisIcon::MessageSquareText, "Loading preview…"))
                .into_any_element();
        }

        let Some(detail) = &self.detail else {
            return div().into_any_element();
        };

        let id_open = detail.id.clone();
        let kind_open = detail.kind.clone();
        let entity_open = cx.entity().clone();
        let open_label = if detail.kind == "assistant" {
            "Open in Assistant"
        } else {
            "Open in Workspace"
        };

        let kind_label = match detail.kind.as_str() {
            "task" => "Agent task",
            "assistant" => "Assistant",
            _ => "Chat",
        };
        let mut messages_col = div()
            .flex()
            .flex_col()
            .gap_3()
            .max_h(px(460.0))
            .overflow_y_scrollbar()
            .px_5()
            .pb_5()
            .pt_3();

        if detail.messages.is_empty() {
            messages_col = messages_col.child(
                div()
                    .text_size(px(12.5))
                    .text_color(theme.muted)
                    .child("No messages in this conversation."),
            );
        } else {
            for (mix, m) in detail.messages.iter().enumerate() {
                let is_user = m.role == "user";
                let role_label = if is_user { "You" } else { "Orqis" };
                let bubble = div()
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(if is_user {
                        theme.brand.opacity(0.25)
                    } else {
                        theme.border
                    })
                    .bg(if is_user {
                        theme.brand_soft.opacity(0.35)
                    } else {
                        theme.surface_2
                    })
                    .p_3()
                    .child(
                        div()
                            .mb_1()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(if is_user { theme.brand_ink } else { theme.text })
                                    .child(role_label),
                            )
                            .when_some(m.model_id.clone(), |el, mid| {
                                el.child(Badge::new(mid).tone(BadgeTone::Gray))
                            }),
                    )
                    .child(if m.content.trim().is_empty() {
                        div()
                            .text_size(px(12.5))
                            .text_color(theme.faint)
                            .child("(empty message)")
                            .into_any_element()
                    } else {
                        MarkdownView::new(
                            SharedString::from(format!("hist-prev-{mix}-{}", m.id)),
                            m.content.clone(),
                        )
                        .into_any_element()
                    });
                messages_col = messages_col.child(bubble);
            }
        }

        Card::new()
            .min_w(px(360.0))
            .flex_1()
            .child(
                CardHeader::new(detail.title.clone())
                    .icon(if detail.kind == "task" {
                        OrqisIcon::Workflow
                    } else {
                        OrqisIcon::MessageSquare
                    })
                    .subtitle(format!(
                        "{kind_label} · {} messages · updated {}",
                        detail.messages.len(),
                        format_when(detail.updated_at)
                    ))
                    .action(
                        Button::new("hist-detail-open")
                            .primary()
                            .size(ButtonSize::Sm)
                            .icon(OrqisIcon::ArrowUpRight)
                            .label(open_label)
                            .on_click(move |_, _, cx| {
                                let id = id_open.clone();
                                let kind = kind_open.clone();
                                entity_open.update(cx, |view, cx| {
                                    view.open_conversation(id, &kind, cx);
                                });
                            }),
                    ),
            )
            .child(messages_col)
            .into_any_element()
    }
}

impl Render for HistoryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        let filters = self.render_filters(&theme, window, cx);
        let list_card = self.render_list_card(&theme, cx);
        let preview = self.render_detail_preview(&theme, cx);
        let has_preview = self.selected_id.is_some();

        let rename_open = self.rename_target.is_some();
        let rename_input = if rename_open {
            Some(self.ensure_rename_input(window, cx))
        } else {
            None
        };
        let entity_rename_close = cx.entity().clone();
        let entity_rename_cancel = cx.entity().clone();
        let entity_rename_save = cx.entity().clone();

        let confirm_del = self.confirm_delete.clone();
        let entity_del_close = cx.entity().clone();
        let entity_del_cancel = cx.entity().clone();
        let entity_del_confirm = cx.entity().clone();

        let content = div()
            .flex()
            .flex_wrap()
            .items_start()
            .gap_5()
            .child(
                div()
                    .min_w(px(480.0))
                    .when(has_preview, |el| el.flex_1())
                    .when(!has_preview, |el| el.w_full())
                    .child(list_card),
            )
            .when(has_preview, |el| el.child(preview));

        div()
            .relative()
            .size_full()
            .child(
                PageContainer::new()
                    .child(
                        PageHeader::new("History")
                            .subtitle("Chats, assistant sessions, and agent tasks, stored locally in .orqis/orqis.db."),
                    )
                    .child(filters)
                    .child(content),
            )
            .child(
                Modal::new("history-rename-modal", rename_open, "Rename conversation")
                    .width(px(440.0))
                    .on_close(move |_, cx| {
                        entity_rename_close.update(cx, |view, cx| {
                            view.rename_target = None;
                            cx.notify();
                        });
                    })
                    .when_some(rename_input, |modal, input_state| {
                        modal.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_4()
                                .p_5()
                                .child(Input::new(&input_state).cleanable(true))
                                .child(
                                    div()
                                        .flex()
                                        .justify_end()
                                        .gap_2()
                                        .child(
                                            Button::new("hist-rename-cancel")
                                                .secondary()
                                                .label("Cancel")
                                                .on_click(move |_, _, cx| {
                                                    entity_rename_cancel.update(cx, |view, cx| {
                                                        view.rename_target = None;
                                                        cx.notify();
                                                    });
                                                }),
                                        )
                                        .child(
                                            Button::new("hist-rename-save")
                                                .primary()
                                                .label("Save")
                                                .on_click(move |_, _, cx| {
                                                    entity_rename_save.update(cx, |view, cx| {
                                                        view.submit_rename(cx);
                                                    });
                                                }),
                                        ),
                                ),
                        )
                    }),
            )
            .child(
                Modal::new(
                    "history-delete-modal",
                    confirm_del.is_some(),
                    "Delete conversation?",
                )
                .width(px(440.0))
                .on_close(move |_, cx| {
                    entity_del_close.update(cx, |view, cx| {
                        view.confirm_delete = None;
                        cx.notify();
                    });
                })
                .when_some(confirm_del, |modal, target| {
                    let target_id = target.id.clone();
                    modal.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_4()
                            .p_5()
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .text_color(theme.text)
                                    .child(format!(
                                        "\"{}\" and its {} messages will be removed from this computer. This can't be undone.",
                                        target.title, target.message_count
                                    )),
                            )
                            .child(
                                div()
                                    .flex()
                                    .justify_end()
                                    .gap_2()
                                    .child(
                                        Button::new("hist-del-cancel")
                                            .secondary()
                                            .label("Cancel")
                                            .on_click(move |_, _, cx| {
                                                entity_del_cancel.update(cx, |view, cx| {
                                                    view.confirm_delete = None;
                                                    cx.notify();
                                                });
                                            }),
                                    )
                                    .child(
                                        Button::new("hist-del-confirm")
                                            .danger()
                                            .icon(OrqisIcon::Trash2)
                                            .label("Delete")
                                            .on_click(move |_, _, cx| {
                                                let id = target_id.clone();
                                                entity_del_confirm.update(cx, |view, cx| {
                                                    view.confirm_delete = None;
                                                    view.delete_conversation(id, cx);
                                                });
                                            }),
                                    ),
                            ),
                    )
                }),
            )
    }
}

fn item_kind_from(s: &str) -> &'static str {
    match s {
        "task" => "task",
        "assistant" => "assistant",
        _ => "chat",
    }
}

fn format_when(ts_secs: f64) -> String {
    let secs = ts_secs.floor() as i64;
    let nanos = ((ts_secs - (secs as f64)).clamp(0.0, 0.999999) * 1_000_000_000.0) as u32;
    let dt: DateTime<Local> = match Local.timestamp_opt(secs, nanos).single() {
        Some(dt) => dt,
        None => Local::now(),
    };
    let today = Local::now().date_naive();
    if dt.date_naive() == today {
        format!("Today, {}", dt.format("%H:%M"))
    } else {
        dt.format("%d %b, %H:%M").to_string()
    }
}

fn plain_preview(md: &str) -> String {
    let mut out = String::with_capacity(md.len());
    let mut in_fence = false;
    for line in md.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") {
            in_fence = !in_fence;
            continue;
        }
        if in_fence {
            continue;
        }
        let cleaned = trimmed
            .trim_start_matches(['#', '>', '-', '*', '+', ' '])
            .replace(['*', '_', '`', '~'], "");
        if !cleaned.is_empty() {
            if !out.is_empty() {
                out.push(' ');
            }
            out.push_str(&cleaned);
        }
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::TestAppContext;
    use orqis_protocol::{ConversationDetailResponse, ConversationSummary, Message};
    use orqis_ui_kit::register_orqis_fonts;

    use super::*;
    use crate::stores::NoopHostBridge;

    #[test]
    fn plain_preview_strips_markdown_syntax() {
        let md =
            "# Report\n\n> Summary with **bold** and `code`\n\n```rust\nlet x = 1;\n```\n- done";
        assert_eq!(plain_preview(md), "Report Summary with bold and code done");
    }

    #[gpui::test]
    fn history_view_renders_list_filters_and_detail_preview(cx: &mut TestAppContext) {
        cx.background_executor.allow_parking();
        let tmp = std::env::temp_dir().join("orqis-history-view-test-prefs.json");
        std::env::set_var("ORQIS_UI_PREFS_PATH", &tmp);

        let stores = cx.update(|cx| {
            register_orqis_fonts(cx);
            let stores = AppStores::new(
                Some("http://127.0.0.1:18765".to_string()),
                Some(Arc::new(NoopHostBridge)),
                cx,
            );
            stores.chat.update(cx, |chat, cx| {
                chat.conversations = vec![ConversationSummary {
                    id: "conv-1".to_string(),
                    title: "Quarterly Analysis".to_string(),
                    kind: "task".to_string(),
                    project: None,
                    created_at: 1_700_000_000.0,
                    updated_at: 1_700_000_100.0,
                    message_count: 2,
                    last_model: Some("qwen-4b".to_string()),
                    preview: "## Summary\nAll metrics **green**".to_string(),
                }];
                cx.notify();
            });
            stores
        });

        let (view, visual_cx) = cx.add_window_view(|_, cx| HistoryView::new(stores, cx));
        visual_cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });

        visual_cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.selected_id = Some("conv-1".to_string());
                v.detail = Some(ConversationDetailResponse {
                    id: "conv-1".to_string(),
                    title: "Quarterly Analysis".to_string(),
                    kind: "task".to_string(),
                    project: None,
                    created_at: 1_700_000_000.0,
                    updated_at: 1_700_000_100.0,
                    messages: vec![Message {
                        id: "m-1".to_string(),
                        conversation_id: "conv-1".to_string(),
                        role: "assistant".to_string(),
                        content: "All metrics **green**.".to_string(),
                        reasoning: String::new(),
                        model_id: Some("qwen-4b".to_string()),
                        route_reason: None,
                        status: "complete".to_string(),
                        error: None,
                        stats: None,
                        attachments: None,
                        created_at: 1_700_000_100.0,
                        tool_calls: None,
                    }],
                    runs: Vec::new(),
                });
                cx.notify();
            });
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }
}
