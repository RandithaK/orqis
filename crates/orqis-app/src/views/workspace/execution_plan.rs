use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{
    div, prelude::FluentBuilder as _, px, AnyElement, App, CursorStyle, ElementId, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, TimedTransformation, Transformation, Window,
};
use orqis_protocol::{RunStatus, StepStatus};
use orqis_ui_kit::{
    icon, Badge, BadgeTone, Button, ButtonSize, ButtonVariant, IconTile, MarkdownView, OrqisIcon,
    OrqisTheme, Progress, ProgressTone, ScrollableElement as _, StepStatusMark, ToolCallsList,
};

use super::artifacts::{open_artifact_path, resolve_image_source, show_artifact_in_folder};
use crate::stores::{live_runs, AppStores, LiveRun, LiveStep, PageId, StepIcon};

pub fn step_icon_to_ui(ic: StepIcon) -> OrqisIcon {
    match ic {
        StepIcon::Folder => OrqisIcon::Folder,
        StepIcon::Chart => OrqisIcon::ChartColumn,
        StepIcon::Code => OrqisIcon::Code2,
        StepIcon::Shield => OrqisIcon::ShieldCheck,
        StepIcon::File => OrqisIcon::FileText,
        StepIcon::Search => OrqisIcon::Search,
        StepIcon::Brain => OrqisIcon::Brain,
        StepIcon::Pen => OrqisIcon::PenLine,
    }
}

pub fn run_status_badge(status: RunStatus) -> (&'static str, BadgeTone) {
    match status {
        RunStatus::Planning => ("Planning", BadgeTone::Green),
        RunStatus::Running => ("Running", BadgeTone::Green),
        RunStatus::Failed => ("Failed", BadgeTone::Red),
        RunStatus::Awaiting => ("Needs approval", BadgeTone::Amber),
        RunStatus::Done => ("Completed", BadgeTone::Gray),
        RunStatus::Stopped => ("Stopped", BadgeTone::Red),
    }
}

pub fn fmt_duration(seconds: f64) -> String {
    let total = seconds.max(0.0).round() as u64;
    let h = total / 3600;
    let m = (total % 3600) / 60;
    let s = total % 60;
    if h > 0 {
        format!("{h}h {m:02}m {s:02}s")
    } else if m > 0 {
        format!("{m}:{s:02}")
    } else {
        format!("{s}s")
    }
}

pub fn now_unix_secs() -> f64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs_f64())
        .unwrap_or(0.0)
}

pub fn run_elapsed_secs(run: &LiveRun) -> f64 {
    if run.created_ts > 0.0 {
        let end = run.finished_ts.unwrap_or_else(now_unix_secs);
        (end - run.created_ts).max(0.0)
    } else {
        run.elapsed.max(0.0)
    }
}

pub fn is_run_busy(status: RunStatus) -> bool {
    matches!(
        status,
        RunStatus::Planning | RunStatus::Running | RunStatus::Awaiting
    )
}

#[derive(Default)]
pub struct ExecutionPlanState {
    pub expanded_steps: HashSet<String>,
}

impl ExecutionPlanState {
    pub fn toggle_step(&mut self, step_id: &str) {
        if !self.expanded_steps.insert(step_id.to_string()) {
            self.expanded_steps.remove(step_id);
        }
    }
}

pub type ToggleStepHandler = Rc<dyn Fn(String, &mut Window, &mut App) + 'static>;

pub fn render_execution_plan(
    run: &LiveRun,
    plan_state: &ExecutionPlanState,
    stores: &AppStores,
    on_toggle_step: ToggleStepHandler,
    cx: &App,
    theme: &OrqisTheme,
) -> AnyElement {
    let agents = &stores.agents.read(cx).agents;
    let models = &stores.models.read(cx).models;
    let approvals = &stores.tools.read(cx).approvals;
    let model_name = |id: &str| -> String {
        models
            .iter()
            .find(|m| m.id == id)
            .map(|m| m.name.clone())
            .unwrap_or_else(|| id.to_string())
    };
    let agent_name = |id: &str| -> String {
        agents
            .iter()
            .find(|a| a.id == id)
            .map(|a| a.name.clone())
            .unwrap_or_else(|| id.to_string())
    };

    let step_shorts: HashMap<&str, &str> = run
        .steps
        .iter()
        .map(|s| (s.id.as_str(), s.short.as_str()))
        .collect();

    let (status_label, status_tone) = run_status_badge(run.status);
    let busy = is_run_busy(run.status);
    let elapsed = run_elapsed_secs(run);

    let run_id_stop = run.id.clone();
    let stores_stop = stores.clone();
    let run_id_retry = run.id.clone();
    let stores_retry = stores.clone();
    let stores_wf = stores.clone();

    let header = div()
        .flex()
        .flex_wrap()
        .items_center()
        .gap(px(10.0))
        .px_4()
        .pt(px(14.0))
        .pb_2()
        .child(icon(OrqisIcon::ListChecks, px(18.0), theme.text))
        .child(
            div()
                .min_w_0()
                .flex_1()
                .flex()
                .items_center()
                .gap_2()
                .child(
                    div()
                        .text_size(px(15.0))
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(theme.text)
                        .child("Execution Plan"),
                )
                .child(Badge::new(status_label).tone(status_tone))
                .child(
                    Badge::new(fmt_duration(elapsed))
                        .tone(BadgeTone::Outline)
                        .icon(OrqisIcon::Clock),
                ),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .when(busy, |el| {
                    el.child(
                        Button::new(SharedString::from(format!("plan-stop-{}", run.id)))
                            .variant(ButtonVariant::Secondary)
                            .size(ButtonSize::Sm)
                            .icon(OrqisIcon::Square)
                            .label("Stop")
                            .on_click(move |_, _, cx| {
                                live_runs::stop_run(run_id_stop.clone(), &stores_stop, cx);
                            }),
                    )
                })
                .when(
                    matches!(run.status, RunStatus::Stopped | RunStatus::Failed),
                    |el| {
                        el.child(
                            Button::new(SharedString::from(format!("plan-retry-{}", run.id)))
                                .variant(ButtonVariant::Secondary)
                                .size(ButtonSize::Sm)
                                .icon(OrqisIcon::RotateCcw)
                                .label("Retry")
                                .on_click(move |_, _, cx| {
                                    live_runs::retry_run(run_id_retry.clone(), &stores_retry, cx);
                                }),
                        )
                    },
                )
                .child(
                    Button::new(SharedString::from(format!("plan-wf-{}", run.id)))
                        .variant(ButtonVariant::Secondary)
                        .size(ButtonSize::Sm)
                        .icon(OrqisIcon::ExternalLink)
                        .label("Workflow")
                        .on_click(move |_, _, cx| {
                            stores_wf.app.update(cx, |app, cx| {
                                app.set_page(PageId::Orchestration, cx);
                            });
                        }),
                ),
        );

    let mut card = div()
        .mt_4()
        .rounded(px(16.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface)
        .child(header);

    if run.steps.is_empty() {
        let msg = if run.status == RunStatus::Planning {
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .px_4()
                .pb_4()
                .pt_2()
                .text_size(px(13.0))
                .text_color(theme.muted)
                .child(
                    icon(OrqisIcon::Loader2, px(16.0), theme.brand).with_timed_transformation(
                        TimedTransformation::rotation(
                            Duration::from_millis(900),
                            Transformation::default(),
                        ),
                    ),
                )
                .child("The planner is breaking the task into steps…")
                .into_any_element()
        } else {
            div()
                .px_4()
                .pb_4()
                .pt_2()
                .text_size(px(13.0))
                .text_color(theme.muted)
                .child(match &run.error {
                    Some(err) if !err.is_empty() => format!("No plan was made: {err}"),
                    _ => "No plan was made.".to_string(),
                })
                .into_any_element()
        };
        card = card.child(msg);
        return card.into_any_element();
    }

    let step_count = run.steps.len();
    let mut steps_list = div().flex().flex_col().px_4().pb_3();

    for (ix, step) in run.steps.iter().enumerate() {
        let is_last = ix + 1 == step_count;
        let expandable = !step.output.is_empty()
            || !step.reasoning.is_empty()
            || !step.tool_calls.is_empty()
            || step.error.is_some()
            || step.warning.is_some();
        let expanded = plan_state.expanded_steps.contains(&step.id)
            || (step.status == StepStatus::Running && !step.output.is_empty());

        let m_label = model_name(&step.model_id);
        let a_label = agent_name(&step.agent_id);
        let step_progress = if step.status == StepStatus::Running {
            if step.token_budget > 0 && step.tokens > 0 {
                ((step.tokens as f32 / step.token_budget as f32) * 100.0).clamp(10.0, 95.0)
            } else {
                30.0
            }
        } else {
            step.progress
        };

        let active_tile = matches!(step.status, StepStatus::Running | StepStatus::Loading);
        let step_id_toggle = step.id.clone();
        let toggle_cb = on_toggle_step.clone();

        let dep_labels: Vec<String> = step
            .depends_on
            .iter()
            .map(|dep_id| {
                step_shorts
                    .get(dep_id.as_str())
                    .map(|s| (*s).to_string())
                    .unwrap_or_else(|| dep_id.clone())
            })
            .collect();

        let mut title_row = div()
            .id(ElementId::Name(SharedString::from(format!(
                "plan-step-btn-{}-{}",
                run.id, step.id
            ))))
            .min_w_0()
            .flex_1()
            .flex()
            .flex_col()
            .gap(px(3.0));

        if expandable {
            title_row =
                title_row
                    .cursor(CursorStyle::PointingHand)
                    .on_click(move |_, window, cx| {
                        toggle_cb(step_id_toggle.clone(), window, cx);
                    });
        }

        let chevron_icon = if expanded {
            OrqisIcon::ChevronDown
        } else {
            OrqisIcon::ChevronRight
        };

        let mut meta_parts = vec![a_label.clone(), m_label.clone()];
        if !step.tool_calls.is_empty() {
            let n = step.tool_calls.len();
            meta_parts.push(format!("{n} tool call{}", if n == 1 { "" } else { "s" }));
        }
        if step.approval && step.status == StepStatus::Pending {
            meta_parts.push("asks before running".to_string());
        }

        title_row = title_row
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .when(expandable, |el| {
                        el.child(icon(chevron_icon, px(14.0), theme.faint))
                    })
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .child(format!("{}. {}", ix + 1, step.title)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap(px(6.0))
                    .text_size(px(12.0))
                    .text_color(theme.muted)
                    .child(meta_parts.join(" · "))
                    .when(!dep_labels.is_empty(), |el| {
                        el.child(
                            div()
                                .rounded(px(6.0))
                                .bg(theme.surface_2)
                                .px(px(6.0))
                                .py(px(1.0))
                                .text_size(px(11.0))
                                .text_color(theme.muted)
                                .child(format!("after {}", dep_labels.join(", "))),
                        )
                    })
                    .when(step.tokens > 0, |el| {
                        let tok_label = if step.token_budget > 0 {
                            format!("{} / {} tok", step.tokens, step.token_budget)
                        } else {
                            format!("{} tok", step.tokens)
                        };
                        el.child(
                            div()
                                .text_size(px(11.5))
                                .text_color(theme.faint)
                                .child(tok_label),
                        )
                    }),
            )
            .when(
                step.status == StepStatus::Running && step.tokens > 0 && step.token_budget > 0,
                |el| {
                    let pct = (step.tokens as f32 / step.token_budget as f32) * 100.0;
                    el.child(
                        div()
                            .mt_1()
                            .max_w(px(260.0))
                            .child(Progress::new(pct).tone(ProgressTone::Brand).h(px(4.0))),
                    )
                },
            );

        let right_col = render_step_right(run, step, &m_label, stores, theme);

        let mut step_row = div()
            .relative()
            .flex()
            .flex_col()
            .py(px(8.0))
            .when(!is_last, |el| {
                el.child(
                    div()
                        .absolute()
                        .left(px(10.5))
                        .top(px(34.0))
                        .bottom(px(-4.0))
                        .w(px(1.0))
                        .bg(theme.border),
                )
            })
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(12.0))
                    .child(StepStatusMark::new(step.status).progress(step_progress))
                    .child(IconTile::new(step_icon_to_ui(step.icon)).active(active_tile))
                    .child(title_row)
                    .child(div().flex().flex_shrink_0().justify_end().child(right_col)),
            );

        if let Some(warn) = &step.warning {
            if step.status == StepStatus::Done && !warn.is_empty() {
                step_row = step_row.child(
                    div()
                        .ml(px(74.0))
                        .mt_1()
                        .flex()
                        .items_start()
                        .gap(px(6.0))
                        .text_size(px(12.0))
                        .text_color(theme.warn)
                        .child(icon(OrqisIcon::AlertTriangle, px(14.0), theme.warn))
                        .child(warn.clone()),
                );
            }
        }

        if expanded {
            step_row = step_row.child(render_step_detail(run, step, approvals, stores, theme));
        }

        steps_list = steps_list.child(step_row);
    }

    card = card.child(steps_list);

    // Prominent checkpoint Approve / Reject action bar whenever run or any step is awaiting
    if let Some(awaiting_step) = run
        .steps
        .iter()
        .find(|s| s.status == StepStatus::Awaiting)
        .or_else(|| {
            if run.status == RunStatus::Awaiting {
                run.steps.first()
            } else {
                None
            }
        })
    {
        let run_id_ok = run.id.clone();
        let step_id_ok = awaiting_step.id.clone();
        let stores_ok = stores.clone();

        let run_id_no = run.id.clone();
        let step_id_no = awaiting_step.id.clone();
        let stores_no = stores.clone();

        card = card.child(
            div()
                .mx_4()
                .mb_4()
                .flex()
                .flex_wrap()
                .items_center()
                .justify_between()
                .gap_3()
                .rounded(px(12.0))
                .border_1()
                .border_color(theme.warn.opacity(0.45))
                .bg(theme.warn_soft)
                .px(px(14.0))
                .py(px(10.0))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .items_start()
                        .gap(px(10.0))
                        .child(icon(OrqisIcon::ShieldAlert, px(17.0), theme.warn))
                        .child(
                            div()
                                .text_size(px(12.5))
                                .text_color(theme.warn)
                                .child(format!(
                                    "Approval checkpoint for \"{}\". This step can create or modify files in your folders.",
                                    awaiting_step.title
                                )),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            Button::new(SharedString::from(format!(
                                "cp-reject-{}-{}",
                                run.id, awaiting_step.id
                            )))
                            .variant(ButtonVariant::Secondary)
                            .size(ButtonSize::Sm)
                            .label("Reject")
                            .on_click(move |_, _, cx| {
                                live_runs::answer_checkpoint(
                                    run_id_no.clone(),
                                    step_id_no.clone(),
                                    false,
                                    &stores_no,
                                    cx,
                                );
                            }),
                        )
                        .child(
                            Button::new(SharedString::from(format!(
                                "cp-approve-{}-{}",
                                run.id, awaiting_step.id
                            )))
                            .variant(ButtonVariant::Primary)
                            .size(ButtonSize::Sm)
                            .icon(OrqisIcon::Check)
                            .label("Approve")
                            .on_click(move |_, _, cx| {
                                live_runs::answer_checkpoint(
                                    run_id_ok.clone(),
                                    step_id_ok.clone(),
                                    true,
                                    &stores_ok,
                                    cx,
                                );
                            }),
                        ),
                ),
        );
    }

    card.into_any_element()
}

fn render_step_right(
    run: &LiveRun,
    step: &LiveStep,
    model_name: &str,
    stores: &AppStores,
    theme: &OrqisTheme,
) -> AnyElement {
    match step.status {
        StepStatus::Done => Badge::new(format!("Completed ({}s)", step.duration_sec.unwrap_or(0)))
            .tone(BadgeTone::Green)
            .icon(OrqisIcon::Check)
            .into_any_element(),
        StepStatus::Running => {
            let elapsed = step
                .started_at
                .map(|t| (now_unix_secs() - t).max(0.0).round() as u64)
                .unwrap_or(0);
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .text_size(px(12.5))
                .font_weight(FontWeight::MEDIUM)
                .text_color(theme.brand_ink)
                .child(
                    icon(OrqisIcon::Loader2, px(14.0), theme.brand_ink).with_timed_transformation(
                        TimedTransformation::rotation(
                            Duration::from_millis(900),
                            Transformation::default(),
                        ),
                    ),
                )
                .child(format!("Working · {elapsed}s"))
                .into_any_element()
        }
        StepStatus::Loading => div()
            .text_size(px(12.0))
            .font_weight(FontWeight::MEDIUM)
            .text_color(theme.brand_ink)
            .child(format!("Loading {model_name}…"))
            .into_any_element(),
        StepStatus::Pending => div()
            .text_size(px(12.5))
            .text_color(theme.muted)
            .child("Pending")
            .into_any_element(),
        StepStatus::Cancelled => div()
            .text_size(px(12.5))
            .text_color(theme.danger)
            .child("Cancelled")
            .into_any_element(),
        StepStatus::Failed => div()
            .text_size(px(12.5))
            .text_color(theme.danger)
            .child("Failed")
            .into_any_element(),
        StepStatus::Skipped => div()
            .text_size(px(12.5))
            .text_color(theme.muted)
            .child("Skipped")
            .into_any_element(),
        StepStatus::Awaiting => {
            let r_ok = run.id.clone();
            let s_ok = step.id.clone();
            let st_ok = stores.clone();
            let r_no = run.id.clone();
            let s_no = step.id.clone();
            let st_no = stores.clone();
            div()
                .flex()
                .items_center()
                .gap(px(6.0))
                .child(
                    Button::new(SharedString::from(format!(
                        "step-reject-{}-{}",
                        run.id, step.id
                    )))
                    .variant(ButtonVariant::Secondary)
                    .size(ButtonSize::Sm)
                    .label("Reject")
                    .on_click(move |_, _, cx| {
                        live_runs::answer_checkpoint(r_no.clone(), s_no.clone(), false, &st_no, cx);
                    }),
                )
                .child(
                    Button::new(SharedString::from(format!(
                        "step-approve-{}-{}",
                        run.id, step.id
                    )))
                    .variant(ButtonVariant::Primary)
                    .size(ButtonSize::Sm)
                    .icon(OrqisIcon::Check)
                    .label("Approve")
                    .on_click(move |_, _, cx| {
                        live_runs::answer_checkpoint(r_ok.clone(), s_ok.clone(), true, &st_ok, cx);
                    }),
                )
                .into_any_element()
        }
    }
}

fn render_step_detail(
    run: &LiveRun,
    step: &LiveStep,
    approvals: &[orqis_protocol::ApprovalRequestView],
    stores: &AppStores,
    theme: &OrqisTheme,
) -> AnyElement {
    let waiting_tools: Vec<String> = approvals
        .iter()
        .filter(|a| a.context.get("step_id").and_then(|v| v.as_str()) == Some(step.id.as_str()))
        .map(|a| a.tool.clone())
        .collect();

    let mut box_el = div()
        .ml(px(74.0))
        .mt_2()
        .flex()
        .flex_col()
        .gap_2()
        .rounded(px(12.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface_2.opacity(0.45))
        .p_3();

    if !step.tool_calls.is_empty() {
        let stores_open = stores.clone();
        let stores_show = stores.clone();
        let stores_img = stores.clone();
        let tool_list = ToolCallsList::new(
            SharedString::from(format!("step-tools-{}-{}", run.id, step.id)),
            step.tool_calls.clone(),
        )
        .waiting_tool_names(waiting_tools)
        .image_preview_resolver(move |path| Some(resolve_image_source(&stores_img, path)))
        .on_open_file(move |path, _, cx| {
            open_artifact_path(path, &stores_open, cx);
        })
        .on_show_in_folder(move |path, _, cx| {
            show_artifact_in_folder(path, &stores_show, cx);
        });
        box_el = box_el.child(tool_list);
    }

    if !step.output.is_empty() {
        let stores_link = stores.clone();
        box_el = box_el.child(
            div().max_h(px(320.0)).overflow_y_scrollbar().child(
                MarkdownView::new(
                    SharedString::from(format!("step-md-{}-{}", run.id, step.id)),
                    step.output.clone(),
                )
                .streaming(step.status == StepStatus::Running)
                .on_open_link(move |url, _, cx| {
                    open_artifact_path(url, &stores_link, cx);
                }),
            ),
        );
    }

    if let Some(err) = &step.error {
        if !err.is_empty() {
            box_el = box_el.child(
                div()
                    .rounded(px(8.0))
                    .bg(theme.danger_soft)
                    .px_3()
                    .py_2()
                    .text_size(px(12.5))
                    .text_color(theme.danger)
                    .child(err.clone()),
            );
        }
    }

    box_el.into_any_element()
}
