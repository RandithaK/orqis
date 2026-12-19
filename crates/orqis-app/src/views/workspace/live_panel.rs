use std::collections::HashSet;

use gpui::{
    div, prelude::FluentBuilder as _, px, AnyElement, App, Context, CursorStyle, ElementId,
    FontWeight, Hsla, InteractiveElement as _, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement as _, Styled,
};
use orqis_protocol::{ArtifactEntry, RunStatus, StepStatus};
use orqis_ui_kit::{
    icon, Badge, BadgeTone, Card, CardHeader, Empty, IconTile, OrqisIcon, OrqisTheme, Progress,
    ProgressTone, ScrollableElement as _, StepStatusMark, TabItem, Tabs, FONT_MONO,
};

use super::artifacts::{render_artifacts_list, ArtifactAction, DeliverableItem};
use super::execution_plan::{run_status_badge, step_icon_to_ui};
use crate::stores::{fmt_metric, AppStores, LogLevel, PageId, ProjectsStore, WorkspaceMode};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum LivePanelTab {
    #[default]
    Activity,
    Routing,
    Plan,
    Artifacts,
}

pub struct LivePanelState {
    pub tab: LivePanelTab,
    pub expanded_decisions: HashSet<String>,
    pub project_artifacts: Vec<ArtifactEntry>,
    pub loaded_project_id: Option<String>,
    pub loading_artifacts: bool,
}

impl Default for LivePanelState {
    fn default() -> Self {
        Self::new()
    }
}

impl LivePanelState {
    pub fn new() -> Self {
        Self {
            tab: LivePanelTab::Activity,
            expanded_decisions: HashSet::new(),
            project_artifacts: Vec::new(),
            loaded_project_id: None,
            loading_artifacts: false,
        }
    }

    pub fn toggle_decision(&mut self, id: &str) {
        if !self.expanded_decisions.insert(id.to_string()) {
            self.expanded_decisions.remove(id);
        }
    }

    pub fn sync_project_artifacts<V: Render + 'static>(
        &mut self,
        stores: &AppStores,
        cx: &mut Context<V>,
        get_state: impl Fn(&mut V) -> &mut LivePanelState + Copy + 'static,
    ) {
        let active_pid = stores.projects.read(cx).active_id.clone();
        if active_pid == self.loaded_project_id || self.loading_artifacts {
            return;
        }
        if !stores.connection.read(cx).is_live() {
            return;
        }
        self.loaded_project_id = active_pid.clone();
        let Some(pid) = active_pid else {
            self.project_artifacts.clear();
            return;
        };

        self.loading_artifacts = true;
        let st = stores.clone();
        cx.spawn(async move |this, cx| {
            let res = ProjectsStore::fetch_artifacts(&st, &pid).await;
            let _ = this.update(cx, |view, cx| {
                let panel = get_state(view);
                panel.loading_artifacts = false;
                if panel.loaded_project_id.as_deref() == Some(pid.as_str()) {
                    if let Ok(list) = res {
                        panel.project_artifacts = list;
                    } else {
                        panel.project_artifacts.clear();
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }
}

fn log_level_color(level: LogLevel, theme: &OrqisTheme) -> (Hsla, &'static str) {
    match level {
        LogLevel::Info => (theme.faint, "INFO"),
        LogLevel::Route => (theme.info, "ROUTE"),
        LogLevel::Tool => (orqis_ui_kit::rgb_u8(0x8b, 0x5c, 0xf6), "TOOL"),
        LogLevel::Warn => (theme.warn, "WARN"),
        LogLevel::Error => (theme.danger, "ERR"),
        LogLevel::Ok => (theme.brand, "OK"),
    }
}

fn model_name(id: &str, stores: &AppStores, cx: &App) -> String {
    stores
        .models
        .read(cx)
        .models
        .iter()
        .find(|m| m.id == id)
        .map(|m| m.name.clone())
        .unwrap_or_else(|| id.to_string())
}

pub fn render_live_panel<V: Render + 'static>(
    state: &LivePanelState,
    stores: &AppStores,
    cx: &mut Context<V>,
    get_state: impl Fn(&mut V) -> &mut LivePanelState + Copy + 'static,
    on_preview_artifact: ArtifactAction,
    theme: &OrqisTheme,
) -> AnyElement {
    let mode = stores.run.read(cx).mode;
    let active_run = stores.run.read(cx).active_run().cloned();
    let streaming_chat = stores.chat.read(cx).active_message_id.is_some();

    let header_badge = if mode != WorkspaceMode::Autonomous {
        if streaming_chat {
            Badge::new("Generating").tone(BadgeTone::Green)
        } else {
            Badge::new("Idle").tone(BadgeTone::Gray)
        }
    } else if let Some(run) = &active_run {
        let (lbl, tone) = run_status_badge(run.status);
        Badge::new(lbl).tone(tone)
    } else {
        Badge::new("Ready").tone(BadgeTone::Gray)
    };

    let tabs = Tabs::new(
        "live-panel-tabs",
        vec![
            TabItem::new(LivePanelTab::Activity, "Activity"),
            TabItem::new(LivePanelTab::Routing, "Routing"),
            TabItem::new(LivePanelTab::Plan, "Plan"),
            TabItem::new(LivePanelTab::Artifacts, "Artifacts"),
        ],
        state.tab,
    )
    .on_change({
        let view = cx.entity().downgrade();
        move |next_tab: LivePanelTab, _, cx| {
            let _ = view.update(cx, |this, cx| {
                get_state(this).tab = next_tab;
                cx.notify();
            });
        }
    });

    let tab_body: AnyElement = match state.tab {
        LivePanelTab::Activity => render_activity_tab(mode, stores, cx, theme),
        LivePanelTab::Routing => render_routing_tab(state, stores, cx, get_state, theme),
        LivePanelTab::Plan => render_plan_tab(stores, cx, theme),
        LivePanelTab::Artifacts => {
            render_artifacts_tab(state, stores, on_preview_artifact, cx, theme)
        }
    };

    let inspector_card = Card::new()
        .flex()
        .min_h(px(280.0))
        .flex_1()
        .flex_col()
        .overflow_hidden()
        .child(
            CardHeader::new(if mode == WorkspaceMode::Autonomous {
                "Live Execution"
            } else {
                "Inspector"
            })
            .icon(OrqisIcon::Activity)
            .action(header_badge),
        )
        .child(div().mx_4().mt_2().child(tabs))
        .child(
            div()
                .min_h_0()
                .flex_1()
                .overflow_y_scrollbar()
                .px_4()
                .py_3()
                .child(tab_body),
        );

    let residency_card = render_model_residency_card(stores, cx, theme);
    let resources_card = render_system_resources_card(stores, cx, theme);

    div()
        .flex()
        .h_full()
        .w(px(360.0))
        .flex_shrink_0()
        .flex_col()
        .gap_3()
        .child(inspector_card)
        .child(residency_card)
        .child(resources_card)
        .into_any_element()
}

fn render_activity_tab(
    mode: WorkspaceMode,
    stores: &AppStores,
    cx: &App,
    theme: &OrqisTheme,
) -> AnyElement {
    let logs = &stores.run.read(cx).logs;
    let mut root = div().flex().flex_col().gap_3();

    if mode != WorkspaceMode::Autonomous {
        root = root.child(render_chat_stats_summary(stores, cx, theme));
    }

    if !logs.is_empty() {
        let mut log_box = div().flex().flex_col().gap(px(6.0));
        if mode != WorkspaceMode::Autonomous {
            log_box = log_box.child(
                div()
                    .mt_1()
                    .text_size(px(11.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.faint)
                    .child("ENGINE LOGS"),
            );
        }
        let tail_start = logs.len().saturating_sub(80);
        for entry in &logs[tail_start..] {
            let (dot_color, lvl_label) = log_level_color(entry.level, theme);
            log_box = log_box.child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(8.0))
                    .font_family(FONT_MONO)
                    .text_size(px(11.5))
                    .line_height(px(17.0))
                    .child(
                        div()
                            .flex_shrink_0()
                            .text_color(theme.faint)
                            .child(entry.time.clone()),
                    )
                    .child(
                        div()
                            .mt(px(5.0))
                            .size(px(6.0))
                            .flex_shrink_0()
                            .rounded_full()
                            .bg(dot_color),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(6.0))
                                    .child(
                                        div()
                                            .text_size(px(10.0))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(dot_color)
                                            .child(lvl_label),
                                    )
                                    .when(!entry.source.is_empty(), |el| {
                                        el.child(
                                            div()
                                                .text_size(px(11.0))
                                                .text_color(theme.muted)
                                                .child(entry.source.clone()),
                                        )
                                    }),
                            )
                            .child(div().text_color(theme.text).child(entry.msg.clone())),
                    ),
            );
        }
        root = root.child(log_box);
    } else if mode == WorkspaceMode::Autonomous {
        root = root.child(
            Empty::new(OrqisIcon::Activity, "No activity logs yet").hint(
                "Events, tool runs, and model switches appear here during an autonomous run.",
            ),
        );
    }

    root.into_any_element()
}

fn render_chat_stats_summary(stores: &AppStores, cx: &App, theme: &OrqisTheme) -> AnyElement {
    let chat = stores.chat.read(cx);
    let models = &stores.models.read(cx).models;
    let replies: Vec<_> = chat
        .messages
        .iter()
        .filter(|m| m.role == "assistant")
        .collect();
    let last_reply = replies.last().copied();
    let last_stats = replies.iter().rev().find_map(|m| m.stats.as_ref());
    let last_model = last_reply
        .and_then(|m| m.model_id.as_deref())
        .and_then(|id| models.iter().find(|m| m.id == id));

    let used_chars: usize = chat
        .messages
        .iter()
        .map(|m| {
            m.content.len()
                + m.attachments
                    .as_ref()
                    .map(|a| {
                        a.iter()
                            .map(|x| x.content.as_ref().map(|s| s.len()).unwrap_or(0))
                            .sum::<usize>()
                    })
                    .unwrap_or(0)
        })
        .sum();
    let used_tokens = ((used_chars as f64) / 3.5).round() as u64;
    let switches = replies
        .iter()
        .filter(|m| m.stats.as_ref().and_then(|s| s.switch_s).unwrap_or(0.0) > 0.05)
        .count();

    let model_setting_label = if chat.model == "auto" {
        "Auto".to_string()
    } else {
        model_name(&chat.model, stores, cx)
    };
    let last_reply_label = last_reply
        .and_then(|m| m.model_id.as_deref())
        .map(|id| model_name(id, stores, cx))
        .unwrap_or_else(|| "—".to_string());

    let kv_row = |k: &'static str, v: String| -> AnyElement {
        div()
            .flex()
            .items_center()
            .justify_between()
            .gap_3()
            .py(px(3.0))
            .text_size(px(12.5))
            .child(div().text_color(theme.muted).child(k))
            .child(
                div()
                    .truncate()
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.text)
                    .child(v),
            )
            .into_any_element()
    };

    let mut box_el = div()
        .flex()
        .flex_col()
        .gap(px(2.0))
        .child(
            div()
                .mb_1()
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.faint)
                .child("ROUTING"),
        )
        .child(kv_row("Model setting", model_setting_label))
        .child(kv_row("Last reply", last_reply_label));

    if let Some(reason) = last_reply.and_then(|m| m.route_reason.as_deref()) {
        if !reason.is_empty() {
            box_el = box_el.child(
                div()
                    .pb_1()
                    .text_size(px(11.5))
                    .text_color(theme.muted)
                    .child(reason.to_string()),
            );
        }
    }

    box_el = box_el
        .child(kv_row(
            "Thinking",
            if chat.thinking { "On" } else { "Off" }.to_string(),
        ))
        .child(kv_row(
            "Model switches",
            format!("{switches} of {} replies", replies.len()),
        ))
        .child(
            div()
                .mb_1()
                .mt_3()
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.faint)
                .child("LAST REPLY"),
        )
        .child(kv_row(
            "First token",
            last_stats
                .and_then(|s| s.ttft_ms)
                .map(|v| format!("{} ms", v.round() as i64))
                .unwrap_or_else(|| "—".to_string()),
        ))
        .child(kv_row(
            "Speed",
            last_stats
                .and_then(|s| s.tok_s)
                .map(|v| format!("{v:.1} tok/s"))
                .unwrap_or_else(|| "—".to_string()),
        ))
        .child(kv_row(
            "Tokens",
            last_stats
                .and_then(|s| s.completion_tokens)
                .map(|v| v.to_string())
                .unwrap_or_else(|| "—".to_string()),
        ))
        .child(kv_row(
            "Switch time",
            last_stats
                .and_then(|s| s.switch_s)
                .filter(|&v| v > 0.0)
                .map(|v| format!("{v:.1}s"))
                .unwrap_or_else(|| "—".to_string()),
        ))
        .child(
            div()
                .mb_1()
                .mt_3()
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.faint)
                .child("CONTEXT"),
        )
        .child(kv_row(
            "Conversation size",
            format!("~{used_tokens} tokens"),
        ));

    if let Some(m) = last_model {
        box_el = box_el.child(kv_row(
            "Model window",
            format!("{} ({} tok)", m.name, m.ctx),
        ));
        if (used_tokens as f64) > (m.ctx as f64) * 0.6 {
            box_el = box_el.child(
                div()
                    .mt_1()
                    .flex()
                    .items_start()
                    .gap(px(6.0))
                    .text_size(px(12.0))
                    .text_color(theme.warn)
                    .child(icon(OrqisIcon::Clock, px(13.0), theme.warn))
                    .child(
                        "Older messages are left out once the conversation outgrows the window.",
                    ),
            );
        }
    }

    box_el.into_any_element()
}

fn render_routing_tab<V: Render + 'static>(
    state: &LivePanelState,
    stores: &AppStores,
    cx: &mut Context<V>,
    get_state: impl Fn(&mut V) -> &mut LivePanelState + Copy + 'static,
    theme: &OrqisTheme,
) -> AnyElement {
    let run_store = stores.run.read(cx);
    let decisions = run_store.decisions.clone();
    let estimate = run_store.active_run().and_then(|r| r.estimate.clone());

    if decisions.is_empty() && estimate.is_none() {
        return Empty::new(OrqisIcon::Route, "No routing decisions yet")
            .hint("Candidate scores, switch costs, and evicted models appear here as steps are routed.")
            .into_any_element();
    }

    let mut list = div().flex().flex_col().gap(px(10.0));

    if let Some(est) = estimate {
        let is_adaptive = est.router != "static";
        let mut est_card = div()
            .flex()
            .flex_col()
            .gap(px(6.0))
            .rounded(px(12.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface_2.opacity(0.6))
            .p_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child("Plan Estimate"),
                    )
                    .child(
                        Badge::new(if is_adaptive { "Adaptive" } else { "Static" }).tone(
                            if is_adaptive {
                                BadgeTone::Blue
                            } else {
                                BadgeTone::Gray
                            },
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .text_size(px(11.5))
                    .text_color(theme.muted)
                    .child(format!(
                        "Plan: {:.1}s ({} switch{})",
                        est.plan.total_s,
                        est.plan.switches,
                        if est.plan.switches == 1 { "" } else { "es" }
                    ))
                    .child(format!(
                        "· {}: {:.1}s ({} sw)",
                        est.baseline_label, est.baseline.total_s, est.baseline.switches
                    )),
            );

        if let Some(actual) = est.actual {
            est_card = est_card.child(div().text_size(px(11.5)).text_color(theme.brand_ink).child(
                format!(
                    "Actual: {} switch{} · {:.1}s load",
                    actual.switches,
                    if actual.switches == 1 { "" } else { "es" },
                    actual.load_s
                ),
            ));
        }
        list = list.child(est_card);
    }

    for (ix, dec) in decisions.iter().rev().enumerate() {
        let dec_id = dec.id.clone();
        let expanded = state.expanded_decisions.contains(&dec_id) || ix == 0;
        let chosen_name = model_name(&dec.model_id, stores, cx);
        let router_str = dec.router.as_deref().unwrap_or("static");
        let is_adaptive = router_str != "static";

        let mut card = div()
            .id(ElementId::Name(SharedString::from(format!(
                "route-dec-{ix}"
            ))))
            .flex()
            .flex_col()
            .gap(px(6.0))
            .rounded(px(12.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .p_3();

        let dec_id_click = dec_id.clone();
        let header = div()
            .id(ElementId::Name(SharedString::from(format!(
                "route-dec-hdr-{ix}"
            ))))
            .flex()
            .cursor(CursorStyle::PointingHand)
            .items_start()
            .justify_between()
            .gap_2()
            .on_click(cx.listener(move |view, _, _, cx| {
                get_state(view).toggle_decision(&dec_id_click);
                cx.notify();
            }))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(6.0))
                            .child(icon(
                                if expanded {
                                    OrqisIcon::ChevronDown
                                } else {
                                    OrqisIcon::ChevronRight
                                },
                                px(13.0),
                                theme.faint,
                            ))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(format!("{} · {}", dec.step, dec.agent)),
                            ),
                    )
                    .child(
                        div()
                            .mt(px(2.0))
                            .truncate()
                            .text_size(px(12.0))
                            .text_color(theme.brand_ink)
                            .child(chosen_name),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .items_end()
                    .gap(px(4.0))
                    .child(
                        Badge::new(if is_adaptive { "Adaptive" } else { "Static" }).tone(
                            if is_adaptive {
                                BadgeTone::Blue
                            } else {
                                BadgeTone::Gray
                            },
                        ),
                    )
                    .child(
                        div()
                            .text_size(px(11.0))
                            .text_color(theme.faint)
                            .child(dec.time.clone()),
                    ),
            );

        card = card.child(header);

        let mut badges = div().flex().flex_wrap().gap(px(4.0));
        if dec.preloaded {
            badges = badges.child(Badge::new("Preloaded").tone(BadgeTone::Green));
        }
        if let Some(sw) = dec.switch_sec {
            if sw > 0.05 {
                badges =
                    badges.child(Badge::new(format!("Switch {sw:.1}s")).tone(BadgeTone::Amber));
            }
        }
        if !dec.evicted.is_empty() {
            badges = badges
                .child(Badge::new(format!("Evicted {}", dec.evicted.len())).tone(BadgeTone::Red));
        }
        card = card.child(badges);

        if !dec.reason.is_empty() {
            card = card.child(
                div()
                    .text_size(px(11.5))
                    .text_color(theme.muted)
                    .child(dec.reason.clone()),
            );
        }

        if expanded {
            if !dec.evicted.is_empty() {
                let mut ev_box = div()
                    .flex()
                    .flex_col()
                    .gap(px(2.0))
                    .rounded(px(8.0))
                    .bg(theme.danger_soft.opacity(0.6))
                    .px(px(8.0))
                    .py(px(6.0));
                for ev in &dec.evicted {
                    let ev_name = model_name(&ev.model_id, stores, cx);
                    ev_box = ev_box.child(
                        div()
                            .text_size(px(11.5))
                            .text_color(theme.danger)
                            .child(format!("Unloaded {ev_name}: {}", ev.why)),
                    );
                }
                card = card.child(ev_box);
            }

            if !dec.candidates.is_empty() {
                let mut cand_box = div()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.surface_2.opacity(0.5))
                    .p(px(8.0))
                    .child(
                        div()
                            .text_size(px(10.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.faint)
                            .child("CANDIDATES"),
                    );

                for cand in &dec.candidates {
                    let c_name = model_name(&cand.model_id, stores, cx);
                    let chosen = cand.model_id == dec.model_id;
                    let mut meta = vec![format!("score {:.2}", cand.score)];
                    if let Some(est) = cand.est_sec {
                        meta.push(format!("{est:.1}s"));
                    }
                    if let Some(sw) = cand.switches {
                        meta.push(format!("{sw} sw"));
                    }
                    cand_box = cand_box.child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .text_size(px(11.5))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .items_center()
                                    .gap(px(4.0))
                                    .child(
                                        div()
                                            .truncate()
                                            .font_weight(if chosen {
                                                FontWeight::SEMIBOLD
                                            } else {
                                                FontWeight::NORMAL
                                            })
                                            .text_color(if chosen {
                                                theme.brand_ink
                                            } else {
                                                theme.text
                                            })
                                            .child(c_name),
                                    )
                                    .when(cand.own, |el| {
                                        el.child(Badge::new("preferred").tone(BadgeTone::Outline))
                                    }),
                            )
                            .child(
                                div()
                                    .flex_shrink_0()
                                    .font_family(FONT_MONO)
                                    .text_size(px(11.0))
                                    .text_color(theme.muted)
                                    .child(meta.join(" · ")),
                            ),
                    );
                }
                card = card.child(cand_box);
            }
        }

        list = list.child(card);
    }

    list.into_any_element()
}

fn render_plan_tab(stores: &AppStores, cx: &App, theme: &OrqisTheme) -> AnyElement {
    let run_store = stores.run.read(cx);
    let Some(run) = run_store.active_run().cloned() else {
        return Empty::new(OrqisIcon::ListChecks, "No active workflow plan")
            .hint("Switch to Autonomous mode and submit a task to see its live workflow plan.")
            .into_any_element();
    };
    let selected_step_id = run_store.selected_step_id.clone();
    let agents = &stores.agents.read(cx).agents;

    let mut root = div().flex().flex_col().gap_4();

    if run.steps.is_empty() {
        root = root.child(div().text_size(px(12.5)).text_color(theme.muted).child(
            if run.status == RunStatus::Planning {
                "Planning workflow steps…"
            } else {
                "No steps in this run."
            },
        ));
    } else {
        let mut steps_col = div().relative().flex().flex_col().gap(px(6.0)).pl_2();
        for (ix, st) in run.steps.iter().enumerate() {
            let active = matches!(
                st.status,
                StepStatus::Running | StepStatus::Loading | StepStatus::Awaiting
            );
            let selected = selected_step_id.as_deref() == Some(st.id.as_str());
            let step_id = st.id.clone();
            let st_sel = stores.clone();

            steps_col = steps_col.child(
                div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "panel-plan-step-{ix}"
                    ))))
                    .flex()
                    .cursor(CursorStyle::PointingHand)
                    .items_center()
                    .gap_3()
                    .rounded_full()
                    .border_1()
                    .border_color(if selected {
                        theme.brand.opacity(0.5)
                    } else {
                        gpui::transparent_black()
                    })
                    .bg(if active {
                        theme.brand_soft
                    } else {
                        gpui::transparent_black()
                    })
                    .pl_1()
                    .pr_3()
                    .py_1()
                    .hover(|s| {
                        s.bg(if active {
                            theme.brand_soft
                        } else {
                            theme.surface_2
                        })
                    })
                    .on_click(move |_, _, cx| {
                        st_sel.run.update(cx, |r, cx| {
                            r.set_selected_step_id(Some(step_id.clone()), cx);
                        });
                    })
                    .child(IconTile::new(step_icon_to_ui(st.icon)).active(active))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(13.0))
                            .font_weight(if active || selected {
                                FontWeight::SEMIBOLD
                            } else {
                                FontWeight::NORMAL
                            })
                            .text_color(theme.text)
                            .child(st.short.clone()),
                    )
                    .child(
                        StepStatusMark::new(st.status)
                            .progress(st.progress)
                            .size(px(20.0)),
                    ),
            );
        }
        root = root.child(steps_col);

        // Agents summary
        let mut seen_agents = Vec::new();
        for st in &run.steps {
            if !seen_agents.contains(&st.agent_id) {
                seen_agents.push(st.agent_id.clone());
            }
        }
        let mut agents_col = div().flex().flex_col().gap(px(4.0)).child(
            div()
                .mt_1()
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.faint)
                .child("AGENTS"),
        );

        for aid in seen_agents {
            let agent_steps: Vec<_> = run.steps.iter().filter(|s| s.agent_id == aid).collect();
            let working = agent_steps
                .iter()
                .find(|s| matches!(s.status, StepStatus::Running | StepStatus::Loading));
            let waiting = agent_steps.iter().any(|s| s.status == StepStatus::Awaiting);
            let done = agent_steps.iter().all(|s| s.status == StepStatus::Done);
            let name = agents
                .iter()
                .find(|a| a.id == aid)
                .map(|a| a.name.clone())
                .unwrap_or_else(|| aid.clone());
            let m_id = agent_steps
                .first()
                .map(|s| s.model_id.as_str())
                .unwrap_or("");
            let m_name = model_name(m_id, stores, cx);

            let (lbl, tone, dot) = if let Some(w) = working {
                (
                    if w.status == StepStatus::Loading {
                        "Loading model"
                    } else {
                        "Working"
                    },
                    BadgeTone::Green,
                    theme.brand,
                )
            } else if waiting {
                ("Waiting", BadgeTone::Amber, theme.warn)
            } else if done {
                ("Done", BadgeTone::Outline, theme.brand.opacity(0.4))
            } else {
                ("Queued", BadgeTone::Gray, theme.border)
            };

            agents_col = agents_col.child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .rounded(px(10.0))
                    .px_2()
                    .py(px(6.0))
                    .child(div().size(px(8.0)).rounded_full().bg(dot))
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
                                    .child(name),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(11.5))
                                    .text_color(theme.muted)
                                    .child(m_name),
                            ),
                    )
                    .child(Badge::new(lbl).tone(tone)),
            );
        }
        root = root.child(agents_col);
    }

    root.into_any_element()
}

fn render_artifacts_tab(
    state: &LivePanelState,
    stores: &AppStores,
    on_preview_artifact: ArtifactAction,
    cx: &App,
    theme: &OrqisTheme,
) -> AnyElement {
    let mut items: Vec<DeliverableItem> = Vec::new();
    let mut seen_paths: HashSet<String> = HashSet::new();

    if let Some(run) = stores.run.read(cx).active_run() {
        for art in &run.artifacts {
            if let Some(p) = &art.path {
                seen_paths.insert(p.clone());
            }
            items.push(DeliverableItem::from_run_artifact(art));
        }
    }

    for pa in &state.project_artifacts {
        if seen_paths.insert(pa.path.clone()) {
            items.push(DeliverableItem::from_project_artifact(pa));
        }
    }

    render_artifacts_list(
        "panel-artifacts",
        &items,
        0,
        true,
        stores,
        Some(on_preview_artifact),
        theme,
    )
}

fn render_model_residency_card(stores: &AppStores, cx: &App, theme: &OrqisTheme) -> AnyElement {
    let models_store = stores.models.read(cx);
    let installed: Vec<_> = models_store.models.iter().filter(|m| m.installed).collect();
    let budget_gb = models_store.budget_gb;
    let committed_gb = models_store.committed_gb;
    let st_manage = stores.clone();

    let mut list = div()
        .flex()
        .max_h(px(170.0))
        .flex_col()
        .gap(px(4.0))
        .overflow_y_scrollbar()
        .px_5()
        .pb_4()
        .pt_2();

    if installed.is_empty() {
        list = list.child(
            div()
                .text_size(px(12.5))
                .text_color(theme.muted)
                .child("No models downloaded yet."),
        );
    } else {
        for m in installed {
            let (label, tone, dot) = match m.state.as_str() {
                "loaded" => ("Loaded", BadgeTone::Green, theme.brand),
                "loading" => ("Loading…", BadgeTone::Amber, theme.warn),
                "unloading" => ("Unloading…", BadgeTone::Amber, theme.warn),
                "error" => ("Error", BadgeTone::Red, theme.danger),
                _ => ("On Demand", BadgeTone::Gray, theme.faint),
            };

            list = list.child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .py(px(3.0))
                    .child(div().size(px(8.0)).flex_shrink_0().rounded_full().bg(dot))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(13.0))
                            .text_color(theme.text)
                            .child(m.name.clone()),
                    )
                    .when(m.state == "loaded", |el| {
                        el.when_some(m.vram_gb, |el, gb| {
                            el.child(
                                div()
                                    .font_family(FONT_MONO)
                                    .text_size(px(11.5))
                                    .text_color(theme.muted)
                                    .child(format!("{gb:.1} GB")),
                            )
                        })
                    })
                    .child(Badge::new(label).tone(tone)),
            );
        }
    }

    Card::new()
        .child(
            CardHeader::new("Model Residency")
                .icon(OrqisIcon::Layers)
                .subtitle(format!("{committed_gb:.1} / {budget_gb:.1} GB VRAM"))
                .action(
                    div()
                        .id("residency-manage-btn")
                        .cursor(CursorStyle::PointingHand)
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.brand_ink)
                        .on_click(move |_, _, cx| {
                            st_manage.app.update(cx, |app, cx| {
                                app.set_page(PageId::Models, cx);
                            });
                        })
                        .child("Manage"),
                ),
        )
        .child(list)
        .into_any_element()
}

fn render_system_resources_card(stores: &AppStores, cx: &App, theme: &OrqisTheme) -> AnyElement {
    let m = &stores.resources.read(cx).metrics;
    let app = stores.app.read(cx);
    let vram_lim = app.vram_limit_gb.max(0.1);
    let ram_lim = app.ram_limit_gb.max(0.1);

    let vram_pct = m
        .vram
        .map(|v| ((v / vram_lim) * 100.0) as f32)
        .unwrap_or(0.0);
    let vram_val = match m.vram {
        Some(v) => format!("{v:.1} / {vram_lim:.1} GB ({}%)", vram_pct.round() as i32),
        None => "n/a".to_string(),
    };
    let ram_pct = ((m.ram / ram_lim) * 100.0) as f32;
    let ram_val = format!(
        "{:.1} / {ram_lim:.1} GB ({}%)",
        m.ram,
        ram_pct.round() as i32
    );
    let gpu_pct = m.gpu.unwrap_or(0.0) as f32;
    let gpu_val = fmt_metric(m.gpu, 0, "%");
    let cpu_pct = m.cpu as f32;
    let cpu_val = format!("{}%", m.cpu.round() as i32);

    let row = |label: &'static str, val: String, pct: f32, light: bool| -> AnyElement {
        let tone = if pct > 92.0 {
            ProgressTone::Warn
        } else if light {
            ProgressTone::Light
        } else {
            ProgressTone::Brand
        };
        div()
            .flex()
            .flex_col()
            .gap(px(4.0))
            .child(
                div()
                    .flex()
                    .justify_between()
                    .text_size(px(12.0))
                    .child(div().text_color(theme.text).child(label))
                    .child(div().text_color(theme.muted).child(val)),
            )
            .child(Progress::new(pct).tone(tone).h(px(6.0)))
            .into_any_element()
    };

    Card::new()
        .child(CardHeader::new("System Resources").icon(OrqisIcon::Monitor))
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(10.0))
                .px_5()
                .pb_4()
                .pt_3()
                .child(row("VRAM (GPU)", vram_val, vram_pct, false))
                .child(row("RAM", ram_val, ram_pct, false))
                .child(row("GPU Utilisation", gpu_val, gpu_pct, false))
                .child(row("CPU Utilisation", cpu_val, cpu_pct, true)),
        )
        .into_any_element()
}
