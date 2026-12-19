use chrono::{DateTime, Local, TimeZone, Timelike};
use gpui::{
    div, prelude::FluentBuilder as _, px, AppContext as _, Context, CursorStyle, ElementId, Entity,
    FontWeight, InteractiveElement as _, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, Window,
};
use orqis_protocol::{RunStatus, SystemResponse};
use orqis_ui_kit::{
    card_shadow, icon, logo_mark, Badge, BadgeTone, Button, ButtonSize, Card, CardHeader, Empty,
    Input, InputEvent, InputState, OrqisIcon, OrqisTheme, PageContainer, PageHeader, Progress,
    ProgressTone, Segmented, SegmentedOption,
};

use crate::stores::{
    fmt_metric, live_model_label, live_runs, size_for, AppStores, ConnectionStatus, PageId,
    WorkspaceMode,
};

struct QuickPromptItem {
    id: &'static str,
    icon: OrqisIcon,
    title: &'static str,
    description: &'static str,
    prompt: Option<&'static str>,
    target_page: Option<PageId>,
}

const QUICK_ITEMS: [QuickPromptItem; 4] = [
    QuickPromptItem {
        id: "quick-spreadsheet",
        icon: OrqisIcon::ChartColumn,
        title: "Analyse a spreadsheet",
        description: "Find trends in a CSV or Excel file and chart them.",
        prompt: Some("Analyse the attached spreadsheet, find the main trends and create charts"),
        target_page: None,
    },
    QuickPromptItem {
        id: "quick-docs",
        icon: OrqisIcon::FileSearch,
        title: "Summarise documents",
        description: "Read PDFs or Word files and write a summary.",
        prompt: Some("Summarise the documents in my project folder into a one-page brief"),
        target_page: None,
    },
    QuickPromptItem {
        id: "quick-code",
        icon: OrqisIcon::Sparkles,
        title: "Write and run code",
        description: "Generate a Python script and run it in the sandbox.",
        prompt: Some("Write a Python script that cleans duplicate rows and plot the result"),
        target_page: None,
    },
    QuickPromptItem {
        id: "quick-assistant",
        icon: OrqisIcon::Mic,
        title: "Talk to your assistant",
        description: "Start a local voice conversation and work hands-free.",
        prompt: None,
        target_page: Some(PageId::Assistant),
    },
];

pub struct HomeView {
    stores: AppStores,
    prompt_input: Option<Entity<InputState>>,
    prompt_mode: WorkspaceMode,
    _subscriptions: Vec<Subscription>,
}

impl HomeView {
    pub fn new(stores: AppStores, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe(&stores.resources, |_, _, cx| cx.notify()),
            cx.observe(&stores.models, |_, _, cx| cx.notify()),
            cx.observe(&stores.projects, |_, _, cx| cx.notify()),
            cx.observe(&stores.chat, |_, _, cx| cx.notify()),
            cx.observe(&stores.run, |_, _, cx| cx.notify()),
            cx.observe(&stores.connection, |_, _, cx| cx.notify()),
            cx.observe(&stores.assistant, |_, _, cx| cx.notify()),
            cx.observe(&stores.images, |_, _, cx| cx.notify()),
            cx.observe(&stores.app, |_, _, cx| cx.notify()),
        ];

        Self {
            stores,
            prompt_input: None,
            prompt_mode: WorkspaceMode::Chat,
            _subscriptions: subscriptions,
        }
    }

    fn ensure_input(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(existing) = &self.prompt_input {
            return existing.clone();
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Describe a task, e.g. \"Compare Q3 and Q4 sales by region\"")
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, state, ev: &InputEvent, window, cx| match ev {
                InputEvent::PressEnter { shift: false, .. } => {
                    let text = state.read(cx).value().to_string();
                    this.submit_prompt(text, Some(window), cx);
                }
                InputEvent::Change => {
                    cx.notify();
                }
                _ => {}
            },
        );
        self._subscriptions.push(sub);
        self.prompt_input = Some(input.clone());
        input
    }

    fn submit_prompt(
        &mut self,
        raw_prompt: String,
        window: Option<&mut Window>,
        cx: &mut Context<Self>,
    ) {
        let prompt = raw_prompt.trim().to_string();
        if prompt.is_empty() {
            return;
        }
        if let (Some(win), Some(input)) = (window, &self.prompt_input) {
            input.update(cx, |state, cx| {
                state.set_value("", win, cx);
            });
        }
        self.launch_prompt(prompt, self.prompt_mode, cx);
    }

    fn launch_prompt(&self, prompt: String, mode: WorkspaceMode, cx: &mut Context<Self>) {
        let stores = self.stores.clone();
        match mode {
            WorkspaceMode::Chat => {
                stores
                    .run
                    .update(cx, |r, cx| r.set_mode(WorkspaceMode::Chat, cx));
                stores.chat.update(cx, |chat, cx| {
                    chat.new_chat(&stores, cx);
                    chat.send(prompt, Vec::new(), &stores, cx);
                });
            }
            WorkspaceMode::Autonomous => {
                stores
                    .run
                    .update(cx, |r, cx| r.set_mode(WorkspaceMode::Autonomous, cx));
                live_runs::start_run(prompt, Vec::new(), None, &stores, cx);
            }
            WorkspaceMode::Image => {
                stores
                    .run
                    .update(cx, |r, cx| r.set_mode(WorkspaceMode::Image, cx));
                let (pick_model, pick_size, native_w) = {
                    let imgs = stores.images.read(cx);
                    let nw = imgs.pick_model.as_ref().and_then(|mid| {
                        imgs.status
                            .as_ref()
                            .and_then(|st| st.models.iter().find(|m| &m.id == mid))
                            .map(|m| m.width)
                    });
                    (imgs.pick_model.clone(), imgs.pick_size, nw)
                };
                let (w, h) = size_for(pick_size, native_w);
                stores.chat.update(cx, |chat, cx| {
                    chat.new_chat(&stores, cx);
                    chat.send_image(prompt, pick_model, w, h, &stores, cx);
                });
            }
        }
        stores
            .app
            .update(cx, |app, cx| app.set_page(PageId::Workspace, cx));
    }

    fn render_hero(
        &mut self,
        theme: &OrqisTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let input = self.ensure_input(window, cx);
        let input_empty = input.read(cx).value().trim().is_empty();

        let conn = self.stores.connection.read(cx);
        let conn_status = conn.status;
        let conn_version = conn.version.clone();
        let system_summary = conn.system.as_ref().map(format_system_chip);

        let (conn_label, conn_tone) = match conn_status {
            ConnectionStatus::Live => (
                match conn_version {
                    Some(v) if !v.is_empty() => format!("Engine live · v{v}"),
                    _ => "Engine live".to_string(),
                },
                BadgeTone::Green,
            ),
            ConnectionStatus::Connecting => ("Connecting to engine…".to_string(), BadgeTone::Amber),
            ConnectionStatus::Disconnected => ("Engine disconnected".to_string(), BadgeTone::Red),
        };

        let greeting = time_greeting();
        let view_entity = cx.entity().clone();
        let stores = self.stores.clone();

        let mode_options = vec![
            SegmentedOption::new(WorkspaceMode::Chat, "Chat").icon(OrqisIcon::MessageSquareText),
            SegmentedOption::new(WorkspaceMode::Autonomous, "Autonomous").icon(OrqisIcon::Workflow),
            SegmentedOption::new(WorkspaceMode::Image, "Image").icon(OrqisIcon::ImageIcon),
        ];

        let mut hero = div()
            .flex()
            .flex_col()
            .items_center()
            .pt_6()
            .pb_6()
            .text_center()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .mb_3()
                    .child(Badge::new(conn_label).tone(conn_tone))
                    .when_some(system_summary, |el, chip| {
                        el.child(Badge::new(chip).tone(BadgeTone::Outline))
                    }),
            )
            .child(logo_mark(px(44.0), theme.brand))
            .child(
                div()
                    .mt_4()
                    .text_size(px(30.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text)
                    .child(format!("{greeting}. What should we work on?")),
            )
            .child(
                div()
                    .mt(px(6.0))
                    .max_w(px(600.0))
                    .text_size(px(14.0))
                    .text_color(theme.muted)
                    .child("Orqis plans the work, picks the right agents and models, and runs everything on your machine."),
            )
            .child(
                div().mt_5().child(
                    Segmented::new("home-prompt-mode", mode_options, self.prompt_mode)
                        .size(ButtonSize::Sm)
                        .on_change(move |mode, _window, cx| {
                            view_entity.update(cx, |this, cx| {
                                this.prompt_mode = mode;
                                cx.notify();
                            });
                        }),
                ),
            )
            .child(
                div()
                    .mt_3()
                    .flex()
                    .w_full()
                    .max_w(px(720.0))
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .flex_1()
                            .min_w_0()
                            .rounded(px(16.0))
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.surface)
                            .px_2()
                            .py(px(4.0))
                            .shadow(card_shadow())
                            .child(Input::new(&input).appearance(false).cleanable(true)),
                    )
                    .child(
                        Button::new("home-start-prompt")
                            .primary()
                            .size(ButtonSize::Lg)
                            .icon(OrqisIcon::ArrowRight)
                            .label("Start")
                            .disabled(input_empty)
                            .h(px(46.0))
                            .rounded(px(14.0))
                            .on_click(cx.listener(|this, _ev, window, cx| {
                                let text = this
                                    .prompt_input
                                    .as_ref()
                                    .map(|s| s.read(cx).value().to_string())
                                    .unwrap_or_default();
                                this.submit_prompt(text, Some(window), cx);
                            })),
                    ),
            );

        // Quick-launch destination bar (Workspace modes, Assistant, Images, Projects, Models)
        let launch_bar = div()
            .mt_4()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_center()
            .gap_2()
            .child(quick_launch_pill(
                "launch-ws-chat",
                OrqisIcon::MessageSquareText,
                "Workspace · Chat",
                {
                    let s = stores.clone();
                    move |cx| {
                        s.run
                            .update(cx, |r, cx| r.set_mode(WorkspaceMode::Chat, cx));
                        s.app.update(cx, |a, cx| a.set_page(PageId::Workspace, cx));
                    }
                },
            ))
            .child(quick_launch_pill(
                "launch-ws-auto",
                OrqisIcon::Workflow,
                "Workspace · Autonomous",
                {
                    let s = stores.clone();
                    move |cx| {
                        s.run
                            .update(cx, |r, cx| r.set_mode(WorkspaceMode::Autonomous, cx));
                        s.app.update(cx, |a, cx| a.set_page(PageId::Workspace, cx));
                    }
                },
            ))
            .child(quick_launch_pill(
                "launch-ws-image",
                OrqisIcon::Wand2,
                "Workspace · Image",
                {
                    let s = stores.clone();
                    move |cx| {
                        s.run
                            .update(cx, |r, cx| r.set_mode(WorkspaceMode::Image, cx));
                        s.app.update(cx, |a, cx| a.set_page(PageId::Workspace, cx));
                    }
                },
            ))
            .child(quick_launch_pill(
                "launch-assistant",
                OrqisIcon::Mic,
                "Assistant",
                {
                    let s = stores.clone();
                    move |cx| {
                        s.app.update(cx, |a, cx| a.set_page(PageId::Assistant, cx));
                    }
                },
            ))
            .child(quick_launch_pill(
                "launch-images",
                OrqisIcon::ImageIcon,
                "Images",
                {
                    let s = stores.clone();
                    move |cx| {
                        s.app.update(cx, |a, cx| a.set_page(PageId::Images, cx));
                    }
                },
            ))
            .child(quick_launch_pill(
                "launch-projects",
                OrqisIcon::FolderOpen,
                "Projects",
                {
                    let s = stores.clone();
                    move |cx| {
                        s.app.update(cx, |a, cx| a.set_page(PageId::Projects, cx));
                    }
                },
            ))
            .child(quick_launch_pill(
                "launch-models",
                OrqisIcon::Box,
                "Models",
                {
                    let s = stores;
                    move |cx| {
                        s.app.update(cx, |a, cx| a.set_page(PageId::Models, cx));
                    }
                },
            ));

        hero = hero.child(launch_bar);
        hero
    }

    fn render_quick_cards(&self, theme: &OrqisTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let mut grid = div().grid().grid_cols(4).gap_3();

        for item in QUICK_ITEMS {
            let border = theme.border;
            let surface = theme.surface;
            let brand_soft = theme.brand_soft;
            let brand_ink = theme.brand_ink;
            let brand_border = theme.brand.opacity(0.45);
            let hover_bg = theme.brand_soft.opacity(0.45);
            let text_color = theme.text;
            let muted_color = theme.muted;
            let faint_color = theme.faint;

            let card = div()
                .id(item.id)
                .flex()
                .flex_col()
                .rounded(px(16.0))
                .border_1()
                .border_color(border)
                .bg(surface)
                .p_4()
                .shadow(card_shadow())
                .cursor(CursorStyle::PointingHand)
                .hover(move |s| s.border_color(brand_border).bg(hover_bg))
                .on_click(cx.listener(move |this, _ev, _window, cx| {
                    if let Some(page) = item.target_page {
                        this.stores.app.update(cx, |app, cx| app.set_page(page, cx));
                    } else if let Some(prompt) = item.prompt {
                        this.launch_prompt(prompt.to_string(), WorkspaceMode::Chat, cx);
                    }
                }))
                .child(
                    div()
                        .flex()
                        .size(px(36.0))
                        .items_center()
                        .justify_center()
                        .rounded(px(12.0))
                        .bg(brand_soft)
                        .child(icon(item.icon, px(18.0), brand_ink)),
                )
                .child(
                    div()
                        .mt_3()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_1()
                        .child(
                            div()
                                .text_size(px(14.0))
                                .font_weight(FontWeight::SEMIBOLD)
                                .text_color(text_color)
                                .child(item.title),
                        )
                        .child(icon(OrqisIcon::ArrowUpRight, px(14.0), faint_color)),
                )
                .child(
                    div()
                        .mt(px(3.0))
                        .text_size(px(12.5))
                        .text_color(muted_color)
                        .child(item.description),
                );

            grid = grid.child(card);
        }

        grid
    }

    fn render_recent_conversations(&self, theme: &OrqisTheme, cx: &gpui::App) -> impl IntoElement {
        let chat = self.stores.chat.read(cx);
        let models = self.stores.models.read(cx);
        let conversations = &chat.conversations;
        let stores = self.stores.clone();

        let header = CardHeader::new("Recent conversations")
            .icon(OrqisIcon::MessageSquareText)
            .action(
                Button::new("home-conversations-all")
                    .ghost()
                    .size(ButtonSize::Sm)
                    .label("View all")
                    .on_click({
                        let s = stores.clone();
                        move |_, _, cx| {
                            s.app
                                .update(cx, |app, cx| app.set_page(PageId::History, cx));
                        }
                    }),
            );

        let body = if conversations.is_empty() {
            div()
                .px_5()
                .pb_5()
                .pt_3()
                .text_size(px(13.0))
                .text_color(theme.muted)
                .child("No conversations yet. Ask something above to start one.")
                .into_any_element()
        } else {
            let mut list = div().flex().flex_col().px_2().pb_2().pt_2();
            for (ix, conv) in conversations.iter().take(5).enumerate() {
                let conv_id = conv.id.clone();
                let is_task = conv.kind == "task";
                let row_icon = match conv.kind.as_str() {
                    "task" => OrqisIcon::Workflow,
                    "assistant" => OrqisIcon::Mic,
                    _ => OrqisIcon::MessageSquareText,
                };
                let model_label = conv.last_model.as_deref().map(|mid| {
                    models
                        .by_id(mid)
                        .map(|m| m.name.clone())
                        .unwrap_or_else(|| mid.to_string())
                });
                let preview = if conv.preview.trim().is_empty() {
                    format_short_date(conv.updated_at)
                } else {
                    conv.preview.clone()
                };
                let s = stores.clone();
                let hover_bg = theme.surface_2;

                let row = div()
                    .id(ElementId::Name(
                        format!("home-conv-{ix}-{}", conv.id).into(),
                    ))
                    .flex()
                    .w_full()
                    .items_center()
                    .gap_3()
                    .rounded(px(12.0))
                    .px_3()
                    .py(px(10.0))
                    .cursor(CursorStyle::PointingHand)
                    .hover(move |st| st.bg(hover_bg))
                    .on_click(move |_, _, cx| {
                        if is_task {
                            live_runs::open_task(conv_id.clone(), &s, cx);
                        } else {
                            s.run
                                .update(cx, |r, cx| r.set_mode(WorkspaceMode::Chat, cx));
                            s.chat.update(cx, |c, cx| c.open(conv_id.clone(), &s, cx));
                        }
                        s.app
                            .update(cx, |app, cx| app.set_page(PageId::Workspace, cx));
                    })
                    .child(icon(row_icon, px(18.0), theme.muted))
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
                                    .child(conv.title.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.0))
                                    .text_color(theme.muted)
                                    .child(preview),
                            ),
                    )
                    .when(is_task, |el| {
                        el.child(Badge::new("Task").tone(BadgeTone::Blue))
                    })
                    .when_some(model_label, |el, lbl| {
                        el.child(Badge::new(lbl).tone(BadgeTone::Gray))
                    })
                    .child(
                        div()
                            .w(px(64.0))
                            .text_right()
                            .text_size(px(12.0))
                            .text_color(theme.muted)
                            .child(format!("{} msgs", conv.message_count)),
                    );

                list = list.child(row);
            }
            list.into_any_element()
        };

        Card::new().child(header).child(body)
    }

    fn render_autonomous_tasks(&self, theme: &OrqisTheme, cx: &gpui::App) -> impl IntoElement {
        let run_store = self.stores.run.read(cx);
        let active_id = run_store.active_run_id.clone();
        let mut runs: Vec<_> = run_store.runs.values().collect();
        runs.sort_by(|a, b| {
            let a_active = active_id.as_deref() == Some(a.id.as_str());
            let b_active = active_id.as_deref() == Some(b.id.as_str());
            b_active.cmp(&a_active).then_with(|| {
                b.created_ts
                    .partial_cmp(&a.created_ts)
                    .unwrap_or(std::cmp::Ordering::Equal)
            })
        });

        let stores = self.stores.clone();
        let header = CardHeader::new("Autonomous tasks")
            .icon(OrqisIcon::Workflow)
            .action(
                Button::new("home-open-autonomous")
                    .ghost()
                    .size(ButtonSize::Sm)
                    .label("Open Autonomous")
                    .on_click({
                        let s = stores.clone();
                        move |_, _, cx| {
                            s.run
                                .update(cx, |r, cx| r.set_mode(WorkspaceMode::Autonomous, cx));
                            s.app
                                .update(cx, |app, cx| app.set_page(PageId::Workspace, cx));
                        }
                    }),
            );

        let body = if runs.is_empty() {
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_3()
                .px_5()
                .pb_4()
                .pt_3()
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(theme.muted)
                        .child("No active or recent multi-agent runs in this session."),
                )
                .child(
                    Button::new("home-start-autonomous-btn")
                        .soft()
                        .size(ButtonSize::Sm)
                        .icon(OrqisIcon::Play)
                        .label("New run")
                        .on_click({
                            let s = stores;
                            move |_, _, cx| {
                                s.run
                                    .update(cx, |r, cx| r.set_mode(WorkspaceMode::Autonomous, cx));
                                s.app
                                    .update(cx, |app, cx| app.set_page(PageId::Workspace, cx));
                            }
                        }),
                )
                .into_any_element()
        } else {
            let mut list = div().flex().flex_col().px_2().pb_2().pt_2();
            for (ix, run) in runs.into_iter().take(3).enumerate() {
                let done_steps = run
                    .steps
                    .iter()
                    .filter(|st| st.status == orqis_protocol::StepStatus::Done)
                    .count();
                let total_steps = run.steps.len();
                let title = if run.title.trim().is_empty() {
                    run.prompt.clone()
                } else {
                    run.title.clone()
                };
                let (status_label, status_tone, status_ic) = match run.status {
                    RunStatus::Planning => ("Planning", BadgeTone::Blue, OrqisIcon::Brain),
                    RunStatus::Running => ("Running", BadgeTone::Green, OrqisIcon::Activity),
                    RunStatus::Awaiting => ("Awaiting", BadgeTone::Amber, OrqisIcon::Clock),
                    RunStatus::Done => ("Done", BadgeTone::Green, OrqisIcon::CheckCircle2),
                    RunStatus::Failed => ("Failed", BadgeTone::Red, OrqisIcon::XCircle),
                    RunStatus::Stopped => ("Stopped", BadgeTone::Gray, OrqisIcon::CircleSlash),
                };
                let run_id = run.id.clone();
                let s = stores.clone();
                let hover_bg = theme.surface_2;

                let row = div()
                    .id(ElementId::Name(format!("home-run-{ix}-{}", run.id).into()))
                    .flex()
                    .w_full()
                    .items_center()
                    .gap_3()
                    .rounded(px(12.0))
                    .px_3()
                    .py(px(10.0))
                    .cursor(CursorStyle::PointingHand)
                    .hover(move |st| st.bg(hover_bg))
                    .on_click(move |_, _, cx| {
                        s.run.update(cx, |r, cx| {
                            r.active_run_id = Some(run_id.clone());
                            r.set_mode(WorkspaceMode::Autonomous, cx);
                        });
                        s.app
                            .update(cx, |app, cx| app.set_page(PageId::Workspace, cx));
                    })
                    .child(icon(status_ic, px(17.0), theme.brand))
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
                                    .child(title),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.0))
                                    .text_color(theme.muted)
                                    .child(format!(
                                        "{done_steps}/{total_steps} steps · {:.1}s · {}",
                                        run.elapsed, run.started_at
                                    )),
                            ),
                    )
                    .child(Badge::new(status_label).tone(status_tone));

                list = list.child(row);
            }
            list.into_any_element()
        };

        Card::new().child(header).child(body)
    }

    fn render_studio_cards(&self, theme: &OrqisTheme, cx: &gpui::App) -> impl IntoElement {
        let stores = self.stores.clone();

        // Assistant card
        let assistant = self.stores.assistant.read(cx);
        let (state_label, state_tone, detail_line) = match &assistant.status {
            Some(st) => {
                let (lbl, tone) = assistant_state_badge(&st.state);
                let detail = if let Some(err) = &st.error {
                    err.clone()
                } else if st.microphone.connected {
                    format!(
                        "Mic: {} · Voice {}",
                        st.microphone.label,
                        if st.voice { "on" } else { "standby" }
                    )
                } else if st.runtime_ready && st.model_ready {
                    "Voice runtime & models ready".to_string()
                } else {
                    "Open Assistant to configure or start voice".to_string()
                };
                (lbl, tone, detail)
            }
            None => (
                "Standby",
                BadgeTone::Gray,
                "Open Assistant to start a local voice or text session".to_string(),
            ),
        };

        let assistant_card = Card::new()
            .child(
                CardHeader::new("Assistant").icon(OrqisIcon::Mic).action(
                    Button::new("home-card-assistant-open")
                        .ghost()
                        .size(ButtonSize::Sm)
                        .label("Open")
                        .on_click({
                            let s = stores.clone();
                            move |_, _, cx| {
                                s.app
                                    .update(cx, |app, cx| app.set_page(PageId::Assistant, cx));
                            }
                        }),
                ),
            )
            .child(
                div()
                    .px_5()
                    .pb_4()
                    .pt_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(theme.muted)
                                    .child("Status"),
                            )
                            .child(Badge::new(state_label).tone(state_tone)),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(theme.muted)
                            .child(detail_line),
                    ),
            );

        // Images card
        let images = self.stores.images.read(cx);
        let gallery_count = images.gallery.len();
        let active_job = images.active_job();
        let (img_badge_label, img_badge_tone, resident_label) = match &images.status {
            Some(st) => {
                let badge = if active_job.is_some() {
                    ("Generating", BadgeTone::Blue)
                } else if st.ready {
                    ("Ready", BadgeTone::Green)
                } else if st.runtime.setting_up {
                    ("Setting up", BadgeTone::Amber)
                } else {
                    ("Not set up", BadgeTone::Gray)
                };
                let resident = st
                    .resident
                    .as_ref()
                    .map(|r| format!("Loaded: {r}"))
                    .unwrap_or_else(|| {
                        let installed = st.models.iter().filter(|m| m.installed).count();
                        format!("{installed} image models installed")
                    });
                (badge.0, badge.1, resident)
            }
            None => (
                "Standby",
                BadgeTone::Gray,
                "Local SDXL / SD generator".to_string(),
            ),
        };

        let images_card = Card::new()
            .child(
                CardHeader::new("Images").icon(OrqisIcon::ImageIcon).action(
                    Button::new("home-card-images-open")
                        .ghost()
                        .size(ButtonSize::Sm)
                        .label("Gallery")
                        .on_click({
                            let s = stores;
                            move |_, _, cx| {
                                s.app.update(cx, |app, cx| app.set_page(PageId::Images, cx));
                            }
                        }),
                ),
            )
            .child(
                div()
                    .px_5()
                    .pb_4()
                    .pt_3()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text)
                                    .child(format!("{gallery_count} in gallery")),
                            )
                            .child(Badge::new(img_badge_label).tone(img_badge_tone)),
                    )
                    .when_some(active_job, |el, job| {
                        let pct = if job.steps > 0 {
                            (job.step as f32 / job.steps as f32) * 100.0
                        } else {
                            0.0
                        };
                        el.child(
                            div()
                                .flex()
                                .flex_col()
                                .gap_1()
                                .child(Progress::new(pct).tone(ProgressTone::Brand))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(11.5))
                                        .text_color(theme.muted)
                                        .child(format!(
                                            "Step {}/{} · {}",
                                            job.step, job.steps, job.prompt
                                        )),
                                ),
                        )
                    })
                    .when(images.active_job().is_none(), |el| {
                        el.child(
                            div()
                                .truncate()
                                .text_size(px(12.5))
                                .text_color(theme.muted)
                                .child(resident_label),
                        )
                    }),
            );

        div()
            .grid()
            .grid_cols(2)
            .gap_4()
            .child(assistant_card)
            .child(images_card)
    }

    fn render_system_card(&self, theme: &OrqisTheme, cx: &gpui::App) -> impl IntoElement {
        let stores = self.stores.clone();
        let conn = self.stores.connection.read(cx);
        let res = self.stores.resources.read(cx);
        let models = self.stores.models.read(cx);
        let app = self.stores.app.read(cx);

        let vram_budget = if models.budget_gb > 0.0 {
            models.budget_gb
        } else {
            app.vram_limit_gb
        };
        let ram_total = conn
            .system
            .as_ref()
            .map(|s| s.ram_total_gb)
            .unwrap_or(app.ram_limit_gb);

        let vram_val = fmt_metric(res.metrics.vram, 1, "");
        let ram_val = format!("{:.1}", res.metrics.ram);
        let gpu_val = fmt_metric(res.metrics.gpu, 0, "%");
        let cpu_val = format!("{:.0}%", res.metrics.cpu);
        let tok_val = if res.metrics.tok_s > 0.0 {
            format!("{:.1}", res.metrics.tok_s)
        } else {
            "0.0".to_string()
        };

        let loaded_count = models.models.iter().filter(|m| m.state == "loaded").count();
        let installed_count = models.models.iter().filter(|m| m.installed).count();
        let committed_pct = if vram_budget > 0.0 {
            ((models.committed_gb / vram_budget) * 100.0) as f32
        } else {
            0.0
        };
        let vram_tone = if committed_pct >= 90.0 {
            ProgressTone::Danger
        } else if committed_pct >= 75.0 {
            ProgressTone::Warn
        } else {
            ProgressTone::Brand
        };

        let hw_line = conn.system.as_ref().map(|sys| {
            let gpu_part = sys
                .gpu
                .as_ref()
                .map(|g| format!("{} ({:.0} GB)", g.name, g.vram_total_gb))
                .unwrap_or_else(|| "No discrete GPU".to_string());
            format!("{} · {gpu_part}", sys.cpu_name)
        });

        Card::new()
            .child(
                CardHeader::new("System").icon(OrqisIcon::Cpu).action(
                    Button::new("home-system-details")
                        .ghost()
                        .size(ButtonSize::Sm)
                        .label("Details")
                        .on_click({
                            let s = stores.clone();
                            move |_, _, cx| {
                                s.app
                                    .update(cx, |app, cx| app.set_page(PageId::Resources, cx));
                            }
                        }),
                ),
            )
            .child(
                div()
                    .px_5()
                    .pt_3()
                    .pb_4()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .child(
                        div()
                            .grid()
                            .grid_cols(2)
                            .gap_2()
                            .child(stat_tile(
                                vram_val,
                                format!("of {vram_budget:.0} GB VRAM"),
                                theme,
                            ))
                            .child(stat_tile(
                                ram_val,
                                format!("of {ram_total:.0} GB RAM"),
                                theme,
                            ))
                            .child(stat_tile(
                                format!("{gpu_val} / {cpu_val}"),
                                "GPU / CPU load",
                                theme,
                            ))
                            .child(stat_tile(tok_val, "live tok/s", theme)),
                    )
                    .when_some(hw_line, |el, line| {
                        el.child(
                            div()
                                .truncate()
                                .text_size(px(12.0))
                                .text_color(theme.muted)
                                .child(line),
                        )
                    })
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(6.0))
                            .pt_1()
                            .border_t_1()
                            .border_color(theme.border)
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .text_size(px(12.5))
                                    .child(div().text_color(theme.muted).child(format!(
                                        "{loaded_count} of {installed_count} models resident"
                                    )))
                                    .child(
                                        div()
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.text)
                                            .child(format!(
                                                "{:.1} / {:.1} GB",
                                                models.committed_gb, vram_budget
                                            )),
                                    ),
                            )
                            .child(Progress::new(committed_pct).tone(vram_tone))
                            .when_some(
                                models
                                    .models
                                    .iter()
                                    .find(|m| m.state == "loaded")
                                    .map(live_model_label),
                                |el, name| {
                                    el.child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .justify_between()
                                            .gap_2()
                                            .child(
                                                div()
                                                    .truncate()
                                                    .text_size(px(12.0))
                                                    .text_color(theme.muted)
                                                    .child(format!("Loaded: {name}")),
                                            )
                                            .child(
                                                Button::new("home-models-link")
                                                    .ghost()
                                                    .size(ButtonSize::Sm)
                                                    .label("Models")
                                                    .on_click({
                                                        let s = stores;
                                                        move |_, _, cx| {
                                                            s.app.update(cx, |app, cx| {
                                                                app.set_page(PageId::Models, cx)
                                                            });
                                                        }
                                                    }),
                                            ),
                                    )
                                },
                            ),
                    ),
            )
    }

    fn render_projects_card(&self, theme: &OrqisTheme, cx: &gpui::App) -> impl IntoElement {
        let stores = self.stores.clone();
        let projects_store = self.stores.projects.read(cx);
        let active_id = projects_store.active_id.clone();
        let active_name = projects_store.active_project().map(|p| p.name.clone());
        let projects = &projects_store.projects;

        let header = CardHeader::new("Projects")
            .icon(OrqisIcon::FolderOpen)
            .action(
                Button::new("home-projects-all")
                    .ghost()
                    .size(ButtonSize::Sm)
                    .label("All")
                    .on_click({
                        let s = stores.clone();
                        move |_, _, cx| {
                            s.app
                                .update(cx, |app, cx| app.set_page(PageId::Projects, cx));
                        }
                    }),
            );

        let body = if projects.is_empty() {
            div()
                .px_5()
                .pb_4()
                .pt_3()
                .text_size(px(12.5))
                .text_color(theme.muted)
                .child("No projects yet.")
                .into_any_element()
        } else {
            let mut container = div().flex().flex_col().px_2().pb_2().pt_2().gap(px(2.0));
            if let Some(active) = active_name {
                container = container.child(
                    div()
                        .mx_2()
                        .mb_1()
                        .flex()
                        .items_center()
                        .justify_between()
                        .rounded(px(10.0))
                        .bg(theme.brand_soft)
                        .px_3()
                        .py(px(6.0))
                        .child(
                            div()
                                .truncate()
                                .text_size(px(12.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.brand_ink)
                                .child(format!("Active: {active}")),
                        )
                        .child(Badge::new("Context").tone(BadgeTone::Green)),
                );
            }

            for (ix, proj) in projects.iter().take(4).enumerate() {
                let pid = proj.id.clone();
                let is_active = active_id.as_deref() == Some(proj.id.as_str());
                let updated = format_short_date(proj.updated_at);
                let s = stores.clone();
                let hover_bg = theme.surface_2;

                let row = div()
                    .id(ElementId::Name(
                        format!("home-proj-{ix}-{}", proj.id).into(),
                    ))
                    .flex()
                    .w_full()
                    .items_center()
                    .gap_3()
                    .rounded(px(12.0))
                    .px_3()
                    .py_2()
                    .cursor(CursorStyle::PointingHand)
                    .hover(move |st| st.bg(hover_bg))
                    .on_click(move |_, _, cx| {
                        s.projects.update(cx, |p, cx| {
                            p.set_active(Some(pid.clone()), cx);
                            p.select(Some(pid.clone()), cx);
                        });
                        s.app
                            .update(cx, |app, cx| app.set_page(PageId::Projects, cx));
                    })
                    .child(icon(
                        OrqisIcon::FolderOpen,
                        px(17.0),
                        if is_active { theme.brand } else { theme.muted },
                    ))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(13.5))
                            .font_weight(if is_active {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(theme.text)
                            .child(proj.name.clone()),
                    )
                    .child(
                        div()
                            .text_size(px(12.0))
                            .text_color(theme.faint)
                            .child(updated),
                    );

                container = container.child(row);
            }

            container.into_any_element()
        };

        Card::new().child(header).child(body)
    }
}

impl Render for HomeView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();

        let hero = self.render_hero(&theme, window, cx);
        let quick_cards = self.render_quick_cards(&theme, cx);
        let recent_convs = self.render_recent_conversations(&theme, cx);
        let autonomous_tasks = self.render_autonomous_tasks(&theme, cx);
        let studio_cards = self.render_studio_cards(&theme, cx);
        let system_card = self.render_system_card(&theme, cx);
        let projects_card = self.render_projects_card(&theme, cx);

        PageContainer::new()
            .max_w(px(1160.0))
            .child(hero)
            .child(quick_cards)
            .child(
                div()
                    .mt_6()
                    .grid()
                    .grid_cols(3)
                    .gap_4()
                    .items_start()
                    .child(
                        div()
                            .col_span(2)
                            .flex()
                            .flex_col()
                            .gap_4()
                            .child(recent_convs)
                            .child(autonomous_tasks)
                            .child(studio_cards),
                    )
                    .child(
                        div()
                            .col_span(1)
                            .flex()
                            .flex_col()
                            .gap_4()
                            .child(system_card)
                            .child(projects_card),
                    ),
            )
    }
}

pub struct ComingSoonView {
    page: PageId,
    stores: AppStores,
}

impl ComingSoonView {
    pub fn new(page: PageId, stores: AppStores, _cx: &mut Context<Self>) -> Self {
        Self { page, stores }
    }

    pub fn set_page(&mut self, page: PageId, cx: &mut Context<Self>) {
        if self.page != page {
            self.page = page;
            cx.notify();
        }
    }
}

impl Render for ComingSoonView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        let stores = self.stores.clone();

        let (ic, title, subtitle, items) = match self.page {
            PageId::Integrations => (
                OrqisIcon::Plug,
                "Integrations",
                "MCP servers, external applications and plugins.",
                [
                    "Connect local MCP servers as agent tools",
                    "Open outputs directly in Excel, VS Code or Obsidian",
                    "Install community plugins for new file types",
                ],
            ),
            _ => (
                OrqisIcon::CalendarClock,
                "Automations",
                "Scheduled tasks and reusable workflows.",
                [
                    "Run a saved workflow every morning",
                    "Watch a folder and process new files",
                    "Prepare a weekly summary of your project",
                ],
            ),
        };

        let mut roadmap = div()
            .mx_auto()
            .mt_2()
            .mb_6()
            .max_w(px(440.0))
            .flex()
            .flex_col()
            .gap_2();

        for item in items {
            roadmap = roadmap.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(10.0))
                    .text_size(px(13.0))
                    .text_color(theme.muted)
                    .child(
                        div()
                            .mt(px(7.0))
                            .size(px(6.0))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(theme.brand),
                    )
                    .child(item),
            );
        }

        let actions = div()
            .flex()
            .items_center()
            .justify_center()
            .gap_2()
            .child(
                Button::new("coming-soon-back-workspace")
                    .primary()
                    .icon(OrqisIcon::ArrowRight)
                    .label("Back to Workspace")
                    .on_click({
                        let s = stores.clone();
                        move |_, _, cx| {
                            s.app
                                .update(cx, |app, cx| app.set_page(PageId::Workspace, cx));
                        }
                    }),
            )
            .child(
                Button::new("coming-soon-open-tools")
                    .secondary()
                    .icon(OrqisIcon::Wrench)
                    .label("Open Tools")
                    .on_click(move |_, _, cx| {
                        stores
                            .app
                            .update(cx, |app, cx| app.set_page(PageId::Tools, cx));
                    }),
            );

        PageContainer::new()
            .max_w(px(760.0))
            .child(
                PageHeader::new(title)
                    .subtitle(subtitle)
                    .action(Badge::new("Phase 3").tone(BadgeTone::Gray)),
            )
            .child(
                Card::new()
                    .pb_8()
                    .child(Empty::new(ic, "Coming in a later release").hint(format!(
                        "{title} will arrive in an upcoming release. Planned capabilities:"
                    )))
                    .child(div().px_6().child(roadmap).child(actions)),
            )
    }
}

fn quick_launch_pill(
    id: &'static str,
    ic: OrqisIcon,
    label: &'static str,
    on_click: impl Fn(&mut gpui::App) + 'static,
) -> Button {
    Button::new(id)
        .secondary()
        .size(ButtonSize::Sm)
        .icon(ic)
        .label(label)
        .on_click(move |_, _, cx| on_click(cx))
}

fn stat_tile(
    value: impl Into<SharedString>,
    label: impl Into<SharedString>,
    theme: &OrqisTheme,
) -> impl IntoElement {
    div()
        .rounded(px(12.0))
        .bg(theme.surface_2)
        .px_2()
        .py_3()
        .text_center()
        .child(
            div()
                .truncate()
                .text_size(px(18.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text)
                .child(value.into()),
        )
        .child(
            div()
                .mt(px(2.0))
                .truncate()
                .text_size(px(11.5))
                .text_color(theme.muted)
                .child(label.into()),
        )
}

fn time_greeting() -> &'static str {
    let hour = Local::now().hour();
    if hour < 12 {
        "Good morning"
    } else if hour < 18 {
        "Good afternoon"
    } else {
        "Good evening"
    }
}

fn format_short_date(ts_secs: f64) -> String {
    if !ts_secs.is_finite() || ts_secs <= 0.0 {
        return String::new();
    }
    let secs = ts_secs.floor() as i64;
    let nanos = ((ts_secs - (secs as f64)).clamp(0.0, 0.999_999) * 1_000_000_000.0) as u32;
    let dt: DateTime<Local> = match Local.timestamp_opt(secs, nanos).single() {
        Some(dt) => dt,
        None => return String::new(),
    };
    dt.format("%b %-d").to_string()
}

fn format_system_chip(sys: &SystemResponse) -> String {
    let gpu = sys
        .gpu
        .as_ref()
        .map(|g| format!("{} · {:.0} GB", g.name, g.vram_total_gb))
        .unwrap_or_else(|| format!("{:.0} GB RAM", sys.ram_total_gb));
    format!("{} · {gpu}", sys.os)
}

fn assistant_state_badge(state: &str) -> (&'static str, BadgeTone) {
    match state {
        "listening" => ("Listening", BadgeTone::Green),
        "speaking" => ("Speaking", BadgeTone::Blue),
        "thinking" => ("Thinking", BadgeTone::Amber),
        "idle" | "ready" => ("Ready", BadgeTone::Green),
        "error" => ("Error", BadgeTone::Red),
        _ => ("Off", BadgeTone::Gray),
    }
}
