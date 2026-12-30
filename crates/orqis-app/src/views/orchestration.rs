use std::collections::{HashMap, HashSet};

use gpui::{
    canvas, div, point, prelude::FluentBuilder as _, px, Context, CursorStyle,
    InteractiveElement as _, IntoElement, ParentElement, PathBuilder, Point, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, Window,
};
use orqis_protocol::{
    AgentSpec, ModelView, OrchestrationPatch, OrchestrationView as EngineOrchestrationView,
    RoutingStatsResponse, RunStatus, StepStatus,
};
use orqis_ui_kit::{
    icon, Badge, BadgeTone, BarChart, BarDatum, Button, ButtonSize, Card, CardHeader, Empty, Field,
    IconButton, MarkdownView, OrqisIcon, OrqisTheme, PageContainer, PageHeader, Progress,
    ProgressTone, ScatterChart, ScatterPoint, ScatterSeries, ScrollableElement as _, Segmented,
    SegmentedOption, StepStatusMark, Toggle, ToolCallsList, FONT_MONO,
};

use crate::stores::{
    AppStores, LiveRun, LiveStep, RouteEstimateView, RoutingDecision, RunStore, StepIcon,
};

const DAG_NODE_W: f32 = 216.0;
const DAG_NODE_H: f32 = 90.0;
const DAG_GAP_X: f32 = 46.0;
const DAG_GAP_Y: f32 = 22.0;
const DAG_PAD: f32 = 24.0;
const DAG_ARC: f32 = 30.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum StatsChartKind {
    #[default]
    Bar,
    Scatter,
}

#[derive(Debug, Clone, Copy)]
struct NodePos {
    x: f32,
    y: f32,
}

pub struct OrchestrationView {
    stores: AppStores,
    _subscriptions: Vec<Subscription>,
    engine_settings: Option<EngineOrchestrationView>,
    routing_stats: Option<RoutingStatsResponse>,
    loading_settings: bool,
    saving_settings: bool,
    loading_stats: bool,
    chart_kind: StatsChartKind,
    last_stats_key: Option<(String, RunStatus, usize)>,
    was_live: bool,
}

impl OrchestrationView {
    pub fn new(stores: AppStores, cx: &mut Context<Self>) -> Self {
        let initial_live = stores.connection.read(cx).is_live();
        let subs = vec![
            cx.observe(&stores.connection, |this, conn, cx| {
                let live = conn.read(cx).is_live();
                if live && !this.was_live {
                    this.was_live = true;
                    this.fetch_orchestration(cx);
                    this.fetch_routing_stats(cx);
                } else if !live {
                    this.was_live = false;
                }
                cx.notify();
            }),
            cx.observe(&stores.run, |this, run_entity, cx| {
                if this.stores.connection.read(cx).is_live() {
                    let run_store = run_entity.read(cx);
                    let key = resolve_run(run_store)
                        .map(|r| (r.id.clone(), r.status, run_store.decisions.len()));
                    if key != this.last_stats_key {
                        this.last_stats_key = key;
                        this.fetch_routing_stats(cx);
                    }
                }
                cx.notify();
            }),
            cx.observe(&stores.agents, |_, _, cx| cx.notify()),
            cx.observe(&stores.models, |_, _, cx| cx.notify()),
        ];

        let mut view = Self {
            stores,
            _subscriptions: subs,
            engine_settings: None,
            routing_stats: None,
            loading_settings: false,
            saving_settings: false,
            loading_stats: false,
            chart_kind: StatsChartKind::Bar,
            last_stats_key: None,
            was_live: initial_live,
        };

        if initial_live {
            view.fetch_orchestration(cx);
            view.fetch_routing_stats(cx);
        }

        view
    }

    fn fetch_orchestration(&mut self, cx: &mut Context<Self>) {
        if self.loading_settings {
            return;
        }
        self.loading_settings = true;
        let client = self.stores.client.clone();
        cx.spawn(async move |this, cx| {
            let res = client
                .get::<EngineOrchestrationView>("/api/orchestration")
                .await;
            let _ = this.update(cx, |view, cx| {
                view.loading_settings = false;
                if let Ok(settings) = res {
                    view.engine_settings = Some(settings);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn save_orchestration(&mut self, patch: OrchestrationPatch, cx: &mut Context<Self>) {
        if !self.stores.connection.read(cx).is_live() {
            return;
        }
        self.saving_settings = true;
        // Optimistic update on local copy
        if let Some(cur) = self.engine_settings.as_mut() {
            if let Some(ref r) = patch.router {
                cur.router = r.clone();
            }
            if let Some(ref p) = patch.residency_policy {
                cur.residency_policy = p.clone();
            }
            if let Some(preload) = patch.preload {
                cur.preload = preload;
            }
            if let Some(approvals) = patch.approvals {
                cur.approvals = approvals;
            }
            cx.notify();
        }

        let stores = self.stores.clone();
        cx.spawn(async move |this, cx| {
            let res = stores
                .client
                .put::<EngineOrchestrationView, _>("/api/orchestration", &patch)
                .await;
            match res {
                Ok(updated) => {
                    let _ = this.update(cx, |view, cx| {
                        view.saving_settings = false;
                        view.engine_settings = Some(updated);
                        cx.notify();
                    });
                }
                Err(e) => {
                    let msg = e.to_string();
                    let _ = this.update(cx, |view, cx| {
                        view.saving_settings = false;
                        view.fetch_orchestration(cx);
                        cx.notify();
                    });
                    stores.app.update(cx, |app, cx| {
                        app.toast_error(msg, cx);
                    });
                }
            }
        })
        .detach();
    }

    fn fetch_routing_stats(&mut self, cx: &mut Context<Self>) {
        if self.loading_stats {
            return;
        }
        self.loading_stats = true;
        let client = self.stores.client.clone();
        cx.spawn(async move |this, cx| {
            let res = client
                .get::<RoutingStatsResponse>("/api/routing/stats")
                .await;
            let _ = this.update(cx, |view, cx| {
                view.loading_stats = false;
                if let Ok(stats) = res {
                    view.routing_stats = Some(stats);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn reset_routing_stats(&mut self, cx: &mut Context<Self>) {
        if !self.stores.connection.read(cx).is_live() {
            return;
        }
        let stores = self.stores.clone();
        cx.spawn(async move |this, cx| {
            let res = stores
                .client
                .delete::<RoutingStatsResponse>("/api/routing/stats")
                .await;
            match res {
                Ok(stats) => {
                    let _ = this.update(cx, |view, cx| {
                        view.routing_stats = Some(stats);
                        cx.notify();
                    });
                    stores.app.update(cx, |app, cx| {
                        app.toast_ok(
                            "Learned speeds cleared; the router uses the model profiles again",
                            cx,
                        );
                    });
                }
                Err(e) => {
                    let msg = e.to_string();
                    stores.app.update(cx, |app, cx| {
                        app.toast_error(msg, cx);
                    });
                }
            }
        })
        .detach();
    }
}

fn resolve_run(store: &RunStore) -> Option<&LiveRun> {
    if let Some(active) = store.active_run() {
        return Some(active);
    }
    store
        .runs
        .values()
        .max_by(|a, b| a.created_ts.total_cmp(&b.created_ts))
}

fn run_badge(status: RunStatus) -> (BadgeTone, &'static str) {
    match status {
        RunStatus::Planning => (BadgeTone::Green, "Planning"),
        RunStatus::Running => (BadgeTone::Green, "Running"),
        RunStatus::Awaiting => (BadgeTone::Amber, "Needs approval"),
        RunStatus::Done => (BadgeTone::Gray, "Completed"),
        RunStatus::Failed => (BadgeTone::Red, "Failed"),
        RunStatus::Stopped => (BadgeTone::Red, "Stopped"),
    }
}

fn step_status_label(status: StepStatus) -> (&'static str, BadgeTone) {
    match status {
        StepStatus::Pending => ("Pending", BadgeTone::Gray),
        StepStatus::Loading => ("Loading model", BadgeTone::Blue),
        StepStatus::Running => ("Running", BadgeTone::Green),
        StepStatus::Awaiting => ("Waiting for approval", BadgeTone::Amber),
        StepStatus::Done => ("Done", BadgeTone::Green),
        StepStatus::Failed => ("Failed", BadgeTone::Red),
        StepStatus::Skipped => ("Skipped", BadgeTone::Outline),
        StepStatus::Cancelled => ("Cancelled", BadgeTone::Red),
    }
}

fn step_icon(ic: StepIcon) -> OrqisIcon {
    match ic {
        StepIcon::Folder => OrqisIcon::Folder,
        StepIcon::Chart => OrqisIcon::ChartColumn,
        StepIcon::Code => OrqisIcon::Code2,
        StepIcon::Shield => OrqisIcon::Shield,
        StepIcon::File => OrqisIcon::FileText,
        StepIcon::Search => OrqisIcon::Search,
        StepIcon::Brain => OrqisIcon::Brain,
        StepIcon::Pen => OrqisIcon::PenLine,
    }
}

fn model_label(id: &str, models: &[ModelView]) -> String {
    if id.is_empty() {
        return String::new();
    }
    models
        .iter()
        .find(|m| m.id == id)
        .map(|m| m.name.clone())
        .unwrap_or_else(|| id.to_string())
}

fn agent_label(id: &str, agents: &[AgentSpec]) -> String {
    agents
        .iter()
        .find(|a| a.id == id)
        .map(|a| a.name.clone())
        .unwrap_or_else(|| id.to_string())
}

fn fmt_sec(s: f64) -> String {
    if s >= 60.0 {
        let mins = (s / 60.0).floor() as u64;
        let rem = (s % 60.0).round() as u64;
        format!("{mins}m {rem}s")
    } else {
        format!("{s:.0}s")
    }
}

fn fmt_tokens_short(tokens: u64) -> String {
    if tokens >= 1_000 {
        format!("{:.1}k", tokens as f64 / 1000.0)
    } else {
        tokens.to_string()
    }
}

fn router_hint(router: &str) -> &'static str {
    match router {
        "greedy" => {
            "Picks the quickest model for each step on its own, counting load time. Agents never get a weaker model."
        }
        "static" => "Every step runs on its agent's own model.",
        _ => "Cost-based workflow router.",
    }
}

fn residency_hint(policy: &str) -> &'static str {
    match policy {
        "static" => "Keeps only the model in use; unloads the others.",
        _ => "Unloads the least recently used model first.",
    }
}

fn compute_dag_layout(steps: &[LiveStep]) -> (HashMap<String, NodePos>, f32, f32) {
    let by_id: HashMap<&str, &LiveStep> = steps.iter().map(|s| (s.id.as_str(), s)).collect();
    let mut depths: HashMap<String, usize> = HashMap::with_capacity(steps.len());

    fn depth_of(
        id: &str,
        by_id: &HashMap<&str, &LiveStep>,
        depths: &mut HashMap<String, usize>,
        visiting: &mut HashSet<String>,
    ) -> usize {
        if let Some(&d) = depths.get(id) {
            return d;
        }
        if !visiting.insert(id.to_string()) {
            return 0;
        }
        let d = match by_id.get(id) {
            Some(step) if !step.depends_on.is_empty() => {
                1 + step
                    .depends_on
                    .iter()
                    .map(|dep| depth_of(dep, by_id, depths, visiting))
                    .max()
                    .unwrap_or(0)
            }
            _ => 0,
        };
        visiting.remove(id);
        depths.insert(id.to_string(), d);
        d
    }

    let mut visiting = HashSet::new();
    for s in steps {
        depth_of(&s.id, &by_id, &mut depths, &mut visiting);
    }

    let mut col_rows: HashMap<usize, usize> = HashMap::new();
    let mut positions: HashMap<String, NodePos> = HashMap::with_capacity(steps.len());
    let mut max_x = DAG_PAD + DAG_NODE_W;
    let mut max_y = DAG_PAD + DAG_ARC + DAG_NODE_H;

    for s in steps {
        let col = depths.get(&s.id).copied().unwrap_or(0);
        let row = col_rows.entry(col).or_insert(0);
        let x = DAG_PAD + col as f32 * (DAG_NODE_W + DAG_GAP_X);
        let y = DAG_PAD + DAG_ARC + (*row as f32) * (DAG_NODE_H + DAG_GAP_Y);
        *row += 1;
        max_x = max_x.max(x + DAG_NODE_W);
        max_y = max_y.max(y + DAG_NODE_H);
        positions.insert(s.id.clone(), NodePos { x, y });
    }

    (positions, max_x + DAG_PAD, max_y + DAG_PAD)
}

fn paint_arrowhead(
    tip: Point<gpui::Pixels>,
    dir_right: bool,
    color: gpui::Hsla,
    window: &mut Window,
) {
    let mut pb = PathBuilder::fill();
    if dir_right {
        pb.move_to(tip);
        pb.line_to(point(tip.x - px(7.0), tip.y - px(4.0)));
        pb.line_to(point(tip.x - px(7.0), tip.y + px(4.0)));
    } else {
        pb.move_to(tip);
        pb.line_to(point(tip.x - px(4.0), tip.y - px(7.0)));
        pb.line_to(point(tip.x + px(4.0), tip.y - px(7.0)));
    }
    pb.close();
    if let Ok(path) = pb.build() {
        window.paint_path(path, color);
    }
}

fn render_stat_card(
    ic: OrqisIcon,
    label: &'static str,
    value: String,
    sub: Option<String>,
    theme: &OrqisTheme,
) -> Card {
    Card::new()
        .flex_1()
        .min_w(px(200.0))
        .px_5()
        .py_4()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(12.5))
                .text_color(theme.muted)
                .child(icon(ic, px(15.0), theme.muted))
                .child(label),
        )
        .child(
            div()
                .mt(px(6.0))
                .text_size(px(24.0))
                .font_weight(gpui::FontWeight::SEMIBOLD)
                .text_color(theme.text)
                .child(value),
        )
        .when_some(sub, |el, s| {
            el.child(
                div()
                    .mt(px(2.0))
                    .text_size(px(12.0))
                    .text_color(theme.muted)
                    .child(s),
            )
        })
}

fn render_policy_bar(
    view: &OrchestrationView,
    live: bool,
    theme: &OrqisTheme,
    cx: &mut Context<OrchestrationView>,
) -> Card {
    let reset_view = cx.entity().clone();
    let header = CardHeader::new("Orchestration policy")
        .icon(OrqisIcon::ShieldCheck)
        .subtitle("Routing mode, VRAM residency policy, preloading, and approval checkpoints")
        .action(
            Button::new("orch-reset-stats-btn")
                .ghost()
                .size(ButtonSize::Sm)
                .icon(OrqisIcon::RotateCcw)
                .label("Reset stats")
                .disabled(!live)
                .on_click(move |_, _, cx| {
                    reset_view.update(cx, |this, cx| {
                        this.reset_routing_stats(cx);
                    });
                }),
        );

    if let Some(cfg) = view.engine_settings.as_ref() {
        let router_val = cfg.router.clone();
        let residency_val = cfg.residency_policy.clone();
        let preload_val = cfg.preload;
        let approvals_val = cfg.approvals;

        let router_view = cx.entity().clone();
        let residency_view = cx.entity().clone();
        let preload_view = cx.entity().clone();
        let approvals_view = cx.entity().clone();

        let router_options: Vec<SegmentedOption<String>> = if cfg.router_info.is_empty() {
            vec![
                SegmentedOption::new("greedy".to_string(), "Greedy"),
                SegmentedOption::new("static".to_string(), "Agent's own model"),
            ]
        } else {
            cfg.router_info
                .iter()
                .map(|r| SegmentedOption::new(r.id.clone(), r.label.clone()))
                .collect()
        };
        let router_desc = cfg
            .router_info
            .iter()
            .find(|r| r.id == router_val)
            .map(|r| r.description.clone())
            .unwrap_or_else(|| router_hint(&router_val).to_string());

        let residency_options: Vec<SegmentedOption<String>> = if cfg.policy_info.is_empty() {
            vec![
                SegmentedOption::new("lru".to_string(), "LRU"),
                SegmentedOption::new("static".to_string(), "Static"),
            ]
        } else {
            cfg.policy_info
                .iter()
                .map(|p| SegmentedOption::new(p.id.clone(), p.label.clone()))
                .collect()
        };
        let residency_desc = cfg
            .policy_info
            .iter()
            .find(|p| p.id == residency_val)
            .map(|p| p.description.clone())
            .unwrap_or_else(|| residency_hint(&residency_val).to_string());

        Card::new().mb_5().child(header).child(
            div()
                .flex()
                .flex_wrap()
                .items_start()
                .gap_6()
                .px_5()
                .pb_5()
                .pt_4()
                .child(
                    div().w(px(290.0)).child(
                        Field::new("Model routing").hint(router_desc).child(
                            Segmented::new("orch-router-seg", router_options, router_val)
                                .size(ButtonSize::Sm)
                                .on_change(move |val, _, cx| {
                                    router_view.update(cx, |this, cx| {
                                        this.save_orchestration(
                                            OrchestrationPatch {
                                                router: Some(val),
                                                ..Default::default()
                                            },
                                            cx,
                                        );
                                    });
                                }),
                        ),
                    ),
                )
                .child(
                    div().w(px(300.0)).child(
                        Field::new("Residency policy").hint(residency_desc).child(
                            Segmented::new("orch-residency-seg", residency_options, residency_val)
                                .size(ButtonSize::Sm)
                                .on_change(move |val, _, cx| {
                                    residency_view.update(cx, |this, cx| {
                                        this.save_orchestration(
                                            OrchestrationPatch {
                                                residency_policy: Some(val),
                                                ..Default::default()
                                            },
                                            cx,
                                        );
                                    });
                                }),
                        ),
                    ),
                )
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_3()
                        .min_w(px(250.0))
                        .flex_1()
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .child(
                                            div()
                                                .text_size(px(13.0))
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(theme.text)
                                                .child("Preload the next model"),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .text_color(theme.muted)
                                                .child(
                                                    "Load while current step runs when VRAM fits",
                                                ),
                                        ),
                                )
                                .child(Toggle::new("orch-preload-toggle", preload_val).on_change(
                                    move |checked, _, cx| {
                                        preload_view.update(cx, |this, cx| {
                                            this.save_orchestration(
                                                OrchestrationPatch {
                                                    preload: Some(checked),
                                                    ..Default::default()
                                                },
                                                cx,
                                            );
                                        });
                                    },
                                )),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .justify_between()
                                .gap_3()
                                .child(
                                    div()
                                        .min_w_0()
                                        .flex_1()
                                        .child(
                                            div()
                                                .text_size(px(13.0))
                                                .font_weight(gpui::FontWeight::MEDIUM)
                                                .text_color(theme.text)
                                                .child("Approval checkpoints"),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(12.0))
                                                .text_color(theme.muted)
                                                .child(
                                                "Pause before steps that create or change files",
                                            ),
                                        ),
                                )
                                .child(
                                    Toggle::new("orch-approvals-toggle", approvals_val).on_change(
                                        move |checked, _, cx| {
                                            approvals_view.update(cx, |this, cx| {
                                                this.save_orchestration(
                                                    OrchestrationPatch {
                                                        approvals: Some(checked),
                                                        ..Default::default()
                                                    },
                                                    cx,
                                                );
                                            });
                                        },
                                    ),
                                ),
                        ),
                ),
        )
    } else {
        Card::new().mb_5().child(header).child(
            div()
                .px_5()
                .pb_4()
                .pt_3()
                .text_size(px(12.5))
                .text_color(theme.muted)
                .child(if live {
                    "Loading orchestration policy from engine..."
                } else {
                    "Connect to the Orqis engine to configure live orchestration policy."
                }),
        )
    }
}

fn render_workflow_dag(
    run: &LiveRun,
    selected_step_id: Option<&str>,
    agents: &[AgentSpec],
    models: &[ModelView],
    theme: &OrqisTheme,
    cx: &mut Context<OrchestrationView>,
) -> Card {
    let header = CardHeader::new("Workflow graph")
        .icon(OrqisIcon::GitBranch)
        .subtitle("Layered DAG of sub-tasks and dependencies. Click any step node to inspect its output and tool calls.");

    if run.steps.is_empty() {
        return Card::new().mb_5().child(header).child(
            div()
                .px_5()
                .pb_5()
                .pt_4()
                .text_size(px(13.0))
                .text_color(theme.muted)
                .child("Planning workflow steps..."),
        );
    }

    let (positions, canvas_w, canvas_h) = compute_dag_layout(&run.steps);

    // Precompute edge specs for canvas painting
    #[derive(Clone)]
    struct EdgeSpec {
        ax: f32,
        ay: f32,
        bx: f32,
        by: f32,
        active: bool,
        done: bool,
    }

    let mut edges: Vec<EdgeSpec> = Vec::new();
    for step in &run.steps {
        let Some(&b) = positions.get(&step.id) else {
            continue;
        };
        let active = matches!(step.status, StepStatus::Running | StepStatus::Loading);
        let done = step.status == StepStatus::Done;
        for dep in &step.depends_on {
            if let Some(&a) = positions.get(dep) {
                edges.push(EdgeSpec {
                    ax: a.x,
                    ay: a.y,
                    bx: b.x,
                    by: b.y,
                    active,
                    done,
                });
            }
        }
    }

    let theme_draw = theme.clone();
    let edge_canvas = canvas(
        |bounds, _, _| bounds,
        move |bounds, _, window, _| {
            let ox = f32::from(bounds.origin.x);
            let oy = f32::from(bounds.origin.y);

            for edge in &edges {
                let stroke_color = if edge.active {
                    theme_draw.brand
                } else if edge.done {
                    theme_draw.brand.opacity(0.55)
                } else {
                    theme_draw.axis
                };
                let stroke_w = if edge.active { 2.0 } else { 1.5 };

                let mut pb = PathBuilder::stroke(px(stroke_w));
                if edge.active {
                    pb = pb.dash_array(&[px(6.0), px(4.0)]);
                }

                let forward = edge.bx > edge.ax + DAG_NODE_W * 0.5;
                if forward {
                    let start = point(
                        px(ox + edge.ax + DAG_NODE_W),
                        px(oy + edge.ay + DAG_NODE_H * 0.5),
                    );
                    let end = point(px(ox + edge.bx - 2.0), px(oy + edge.by + DAG_NODE_H * 0.5));
                    let dx = ((f32::from(end.x) - f32::from(start.x)) * 0.5).max(20.0);
                    let ctrl_a = point(start.x + px(dx), start.y);
                    let ctrl_b = point(end.x - px(dx), end.y);
                    pb.move_to(start);
                    pb.cubic_bezier_to(end, ctrl_a, ctrl_b);
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, stroke_color);
                    }
                    paint_arrowhead(end, true, stroke_color, window);
                } else {
                    let start = point(px(ox + edge.ax + DAG_NODE_W * 0.5), px(oy + edge.ay));
                    let end = point(px(ox + edge.bx + DAG_NODE_W * 0.5), px(oy + edge.by - 2.0));
                    let ctrl_a = point(start.x, start.y - px(DAG_ARC));
                    let ctrl_b = point(end.x, end.y - px(DAG_ARC));
                    pb.move_to(start);
                    pb.cubic_bezier_to(end, ctrl_a, ctrl_b);
                    if let Ok(path) = pb.build() {
                        window.paint_path(path, stroke_color);
                    }
                    paint_arrowhead(end, false, stroke_color, window);
                }
            }
        },
    )
    .absolute()
    .inset_0()
    .size_full();

    let mut graph_layer = div()
        .relative()
        .w(px(canvas_w))
        .h(px(canvas_h))
        .child(edge_canvas);

    for (ix, step) in run.steps.iter().enumerate() {
        let Some(&pos) = positions.get(&step.id) else {
            continue;
        };
        let is_selected = selected_step_id == Some(step.id.as_str());
        let is_active = matches!(step.status, StepStatus::Running | StepStatus::Loading);

        let (border_color, bg_color) = if is_selected {
            (theme.brand, theme.brand_soft.opacity(0.32))
        } else if is_active {
            (theme.brand, theme.surface)
        } else if step.status == StepStatus::Awaiting {
            (theme.warn, theme.surface)
        } else if step.status == StepStatus::Failed {
            (theme.danger, theme.surface)
        } else if step.status == StepStatus::Done {
            (theme.brand.opacity(0.35), theme.surface)
        } else {
            (theme.border, theme.surface)
        };

        let run_store = cx.entity().clone();
        let step_id_click = step.id.clone();
        let ag_name = agent_label(&step.agent_id, agents);
        let mod_name = model_label(&step.model_id, models);

        let metric_chip = if let Some(dur) = step.duration_sec {
            Some(format!("{dur}s"))
        } else if step.tokens > 0 {
            Some(format!("{} tok", fmt_tokens_short(step.tokens)))
        } else {
            None
        };

        let node = div()
            .id(SharedString::from(format!("orch-dag-node-{ix}")))
            .absolute()
            .left(px(pos.x))
            .top(px(pos.y))
            .w(px(DAG_NODE_W))
            .h(px(DAG_NODE_H))
            .cursor(CursorStyle::PointingHand)
            .flex()
            .flex_col()
            .justify_between()
            .rounded(px(12.0))
            .when(is_selected, |el| el.border_2())
            .when(!is_selected, |el| el.border_1())
            .border_color(border_color)
            .bg(bg_color)
            .px_3()
            .py(px(10.0))
            .on_click(move |_, _, cx| {
                let sid = step_id_click.clone();
                run_store.update(cx, |view, cx| {
                    view.stores.run.update(cx, |rs, cx| {
                        let next = if rs.selected_step_id.as_deref() == Some(sid.as_str()) {
                            None
                        } else {
                            Some(sid)
                        };
                        rs.set_selected_step_id(next, cx);
                    });
                });
            })
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap(px(6.0))
                    .child(div().mt(px(1.0)).child(icon(
                        step_icon(step.icon),
                        px(15.0),
                        theme.muted,
                    )))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_size(px(12.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(format!("{}. {}", ix + 1, step.short)),
                    )
                    .child(
                        StepStatusMark::new(step.status)
                            .progress(step.progress)
                            .size(px(16.0)),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(4.0))
                    .text_size(px(10.5))
                    .child(
                        div()
                            .max_w(px(74.0))
                            .truncate()
                            .rounded(px(5.0))
                            .bg(theme.info_soft)
                            .px(px(5.0))
                            .py(px(1.0))
                            .text_color(theme.info)
                            .child(ag_name),
                    )
                    .child(
                        div()
                            .max_w(px(80.0))
                            .truncate()
                            .rounded(px(5.0))
                            .bg(theme.surface_2)
                            .px(px(5.0))
                            .py(px(1.0))
                            .text_color(theme.muted)
                            .child(mod_name),
                    )
                    .when_some(metric_chip, |el, txt| {
                        el.child(div().ml_auto().text_color(theme.faint).child(txt))
                    })
                    .when(step.approval, |el| {
                        el.child(icon(OrqisIcon::Hand, px(12.0), theme.warn))
                    }),
            );

        graph_layer = graph_layer.child(node);
    }

    Card::new().mb_5().child(header).child(
        div()
            .id("orch-dag-scroll")
            .w_full()
            .overflow_x_scrollbar()
            .px_5()
            .pb_5()
            .pt_2()
            .child(graph_layer),
    )
}

fn render_step_inspector(
    step: &LiveStep,
    run: &LiveRun,
    agents: &[AgentSpec],
    models: &[ModelView],
    stores: &AppStores,
    theme: &OrqisTheme,
    cx: &mut Context<OrchestrationView>,
) -> Card {
    let (status_lbl, status_tone) = step_status_label(step.status);
    let ag_name = agent_label(&step.agent_id, agents);
    let mod_name = model_label(&step.model_id, models);
    let close_view = cx.entity().clone();
    let pct = if step.token_budget > 0 {
        (step.tokens as f32 / step.token_budget as f32) * 100.0
    } else {
        0.0
    };

    let deps: Vec<String> = step
        .depends_on
        .iter()
        .map(|dep_id| {
            run.steps
                .iter()
                .find(|s| &s.id == dep_id)
                .map(|s| s.short.clone())
                .unwrap_or_else(|| dep_id.clone())
        })
        .collect();

    let open_bridge = stores.bridge.clone();
    let show_bridge = stores.bridge.clone();
    let app_open = stores.app.clone();
    let app_show = stores.app.clone();

    Card::new()
        .mb_5()
        .child(
            CardHeader::new(step.title.clone())
                .icon(step_icon(step.icon))
                .subtitle(format!("Agent: {ag_name} · Model: {mod_name}"))
                .action(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(Badge::new(status_lbl).tone(status_tone))
                        .child(
                            IconButton::new("orch-inspector-close", OrqisIcon::X).on_click(
                                move |_, _, cx| {
                                    close_view.update(cx, |this, cx| {
                                        this.stores.run.update(cx, |rs, cx| {
                                            rs.set_selected_step_id(None, cx);
                                        });
                                    });
                                },
                            ),
                        ),
                ),
        )
        .child(
            div()
                .flex()
                .flex_col()
                .gap_3()
                .px_5()
                .pb_5()
                .pt_3()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_4()
                        .text_size(px(12.5))
                        .text_color(theme.muted)
                        .child(format!("Tokens: {} / {}", step.tokens, step.token_budget))
                        .when_some(step.duration_sec, |el, dur| {
                            el.child(format!("Duration: {dur}s"))
                        })
                        .when(!deps.is_empty(), |el| {
                            el.child(format!("Depends on: {}", deps.join(", ")))
                        })
                        .when(step.approval, |el| {
                            el.child(
                                Badge::new("Approval checkpoint")
                                    .tone(BadgeTone::Amber)
                                    .icon(OrqisIcon::Hand),
                            )
                        }),
                )
                .child(Progress::new(pct).tone(if pct > 90.0 {
                    ProgressTone::Warn
                } else {
                    ProgressTone::Brand
                }))
                .when_some(step.error.clone(), |el, err| {
                    el.child(
                        div()
                            .rounded(px(10.0))
                            .border_1()
                            .border_color(theme.danger.opacity(0.4))
                            .bg(theme.danger_soft)
                            .px_3()
                            .py_2()
                            .text_size(px(12.5))
                            .text_color(theme.danger)
                            .child(err),
                    )
                })
                .when_some(step.warning.clone(), |el, warn| {
                    el.child(
                        div()
                            .rounded(px(10.0))
                            .border_1()
                            .border_color(theme.warn.opacity(0.4))
                            .bg(theme.warn_soft)
                            .px_3()
                            .py_2()
                            .text_size(px(12.5))
                            .text_color(theme.warn)
                            .child(warn),
                    )
                })
                .when(!step.reasoning.is_empty(), |el| {
                    el.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.faint)
                                    .child("REASONING"),
                            )
                            .child(
                                div()
                                    .id("orch-step-reasoning")
                                    .max_h(px(140.0))
                                    .overflow_y_scrollbar()
                                    .rounded(px(10.0))
                                    .border_1()
                                    .border_color(theme.border)
                                    .bg(theme.surface_2)
                                    .p_3()
                                    .font_family(FONT_MONO)
                                    .text_size(px(11.5))
                                    .text_color(theme.muted)
                                    .child(step.reasoning.clone()),
                            ),
                    )
                })
                .when(!step.tool_calls.is_empty(), |el| {
                    el.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.faint)
                                    .child("TOOL CALLS"),
                            )
                            .child(
                                ToolCallsList::new("orch-step-tools", step.tool_calls.clone())
                                    .on_open_file(move |path, _, cx| {
                                        if let Err(err) = open_bridge.open_path(&path) {
                                            app_open.update(cx, |a, cx| a.toast_error(err, cx));
                                        }
                                    })
                                    .on_show_in_folder(move |path, _, cx| {
                                        if let Err(err) = show_bridge.show_in_folder(&path) {
                                            app_show.update(cx, |a, cx| a.toast_error(err, cx));
                                        }
                                    }),
                            ),
                    )
                })
                .when(!step.output.is_empty(), |el| {
                    el.child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .child(
                                div()
                                    .text_size(px(11.5))
                                    .font_weight(gpui::FontWeight::MEDIUM)
                                    .text_color(theme.faint)
                                    .child("OUTPUT"),
                            )
                            .child(
                                div()
                                    .id("orch-step-output")
                                    .max_h(px(260.0))
                                    .overflow_y_scrollbar()
                                    .rounded(px(10.0))
                                    .border_1()
                                    .border_color(theme.border)
                                    .bg(theme.surface_2.opacity(0.45))
                                    .p_3()
                                    .child(MarkdownView::new(
                                        SharedString::from(format!("orch-step-md-{}", step.id)),
                                        step.output.clone(),
                                    )),
                            ),
                    )
                }),
        )
}

fn render_decisions_card(
    decisions: &[&RoutingDecision],
    models: &[ModelView],
    theme: &OrqisTheme,
) -> Card {
    let header = CardHeader::new("Routing decisions")
        .icon(OrqisIcon::Route)
        .subtitle("Why each step went to the model it did");

    if decisions.is_empty() {
        return Card::new().flex_1().min_w(px(360.0)).child(header).child(
            div()
                .px_5()
                .pb_5()
                .pt_4()
                .text_size(px(13.0))
                .text_color(theme.muted)
                .child("No routing decisions recorded for this run yet."),
        );
    }

    let mut list = div()
        .id("orch-decisions-list")
        .max_h(px(540.0))
        .overflow_y_scrollbar()
        .px_5()
        .pb_4()
        .pt_2()
        .flex()
        .flex_col();

    for (ix, d) in decisions.iter().rev().enumerate() {
        let chosen_name = model_label(&d.model_id, models);
        let preferred_diff = d
            .preferred
            .as_ref()
            .filter(|p| p.as_str() != d.model_id.as_str())
            .map(|p| model_label(p, models));

        let mut cand_grid = div().mt(px(10.0)).flex().flex_wrap().gap_3();
        for c in &d.candidates {
            let is_chosen = c.model_id == d.model_id;
            let cname = model_label(&c.model_id, models);
            let sub = c.est_sec.map(|est| {
                let sw = c.switches.unwrap_or(0);
                let sw_word = if sw == 1 { "switch" } else { "switches" };
                format!(
                    "~{est:.0}s left · {sw} {sw_word}{}",
                    if c.own { " · own model" } else { "" }
                )
            });

            cand_grid = cand_grid.child(
                div()
                    .w(px(160.0))
                    .flex()
                    .flex_col()
                    .gap_1()
                    .text_size(px(11.5))
                    .child(
                        div()
                            .flex()
                            .justify_between()
                            .gap_2()
                            .child(
                                div()
                                    .truncate()
                                    .font_weight(if is_chosen {
                                        gpui::FontWeight::MEDIUM
                                    } else {
                                        gpui::FontWeight::NORMAL
                                    })
                                    .text_color(if is_chosen { theme.text } else { theme.muted })
                                    .child(cname),
                            )
                            .child(
                                div()
                                    .text_color(theme.muted)
                                    .child(format!("{:.2}", c.score)),
                            ),
                    )
                    .child(
                        Progress::new((c.score * 100.0) as f32)
                            .h(px(6.0))
                            .tone(if is_chosen {
                                ProgressTone::Brand
                            } else {
                                ProgressTone::Light
                            }),
                    )
                    .when_some(sub, |el, s| {
                        el.child(div().text_color(theme.faint).child(s))
                    }),
            );
        }

        let has_switch_box = d.switch_sec.is_some_and(|s| s > 0.0) || !d.evicted.is_empty();

        list = list.child(
            div()
                .when(ix > 0, |el| el.border_t_1().border_color(theme.border))
                .py(px(14.0))
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .text_size(px(13.5))
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_color(theme.text)
                                .child(d.step.clone()),
                        )
                        .child(icon(OrqisIcon::ArrowRight, px(14.0), theme.faint))
                        .child(Badge::new(chosen_name).tone(BadgeTone::Green))
                        .when_some(preferred_diff, |el, pref| {
                            el.child(Badge::new(format!("instead of {pref}")).tone(BadgeTone::Blue))
                        })
                        .when(d.preloaded, |el| {
                            el.child(
                                Badge::new("Preloaded")
                                    .tone(BadgeTone::Gray)
                                    .icon(OrqisIcon::Zap),
                            )
                        })
                        .child(
                            div()
                                .ml_auto()
                                .text_size(px(12.0))
                                .text_color(theme.faint)
                                .child(d.time.clone()),
                        ),
                )
                .child(
                    div()
                        .mt_1()
                        .text_size(px(12.5))
                        .text_color(theme.muted)
                        .child(format!("{} · {}", d.agent, d.reason)),
                )
                .when(!d.candidates.is_empty(), |el| el.child(cand_grid))
                .when(has_switch_box, |el| {
                    el.child(
                        div()
                            .mt(px(10.0))
                            .flex()
                            .flex_col()
                            .gap_1()
                            .rounded(px(8.0))
                            .bg(theme.surface_2)
                            .px_3()
                            .py_2()
                            .text_size(px(12.0))
                            .text_color(theme.muted)
                            .when_some(d.switch_sec.filter(|&s| s > 0.0), |box_el, s| {
                                box_el.child(
                                    div()
                                        .flex()
                                        .items_center()
                                        .gap(px(6.0))
                                        .child(icon(OrqisIcon::Timer, px(14.0), theme.muted))
                                        .child(format!("Model switch: loaded in {s:.1}s")),
                                )
                            })
                            .children(d.evicted.iter().map(|ev| {
                                let mname = model_label(&ev.model_id, models);
                                div().child(format!("Evicted {mname} — {}", ev.why))
                            })),
                    )
                }),
        );
    }

    Card::new()
        .flex_1()
        .min_w(px(360.0))
        .child(header)
        .child(list)
}

fn render_plan_vs_actual_card(
    run: &LiveRun,
    est: &RouteEstimateView,
    models: &[ModelView],
    theme: &OrqisTheme,
) -> Card {
    let cost_based = est.router != "static";
    let router_title = if est.router == "static" {
        "Static plan".to_string()
    } else {
        let mut chars = est.router.chars();
        match chars.next() {
            Some(first) => format!("{}{} plan", first.to_uppercase(), chars.as_str()),
            None => "Cost plan".to_string(),
        }
    };

    let rows = [
        (format!("{router_title} (this run)"), &est.plan, true),
        (
            format!("Baseline ({})", est.baseline_label),
            &est.baseline,
            false,
        ),
    ];

    let max_s = est.plan.total_s.max(est.baseline.total_s).max(1.0);
    let saved = est.baseline.total_s - est.plan.total_s;

    let sequence: Vec<String> = est
        .plan
        .steps
        .iter()
        .map(|s| model_label(&s.model_id, models))
        .collect();

    let mut content = div().flex().flex_col().gap_4().px_5().pb_5().pt_4();

    for (label, cost, current) in rows {
        let exec_pct = (cost.exec_s / max_s).clamp(0.0, 1.0) as f32;
        let load_pct = (cost.load_s / max_s).clamp(0.0, 1.0) as f32;
        let sw_word = if cost.switches == 1 {
            "switch"
        } else {
            "switches"
        };

        content = content.child(
            div()
                .flex()
                .flex_col()
                .gap(px(6.0))
                .child(
                    div()
                        .flex()
                        .items_baseline()
                        .justify_between()
                        .gap_3()
                        .text_size(px(12.5))
                        .child(
                            div()
                                .font_weight(if current {
                                    gpui::FontWeight::MEDIUM
                                } else {
                                    gpui::FontWeight::NORMAL
                                })
                                .text_color(if current { theme.text } else { theme.muted })
                                .child(label),
                        )
                        .child(div().text_color(theme.muted).child(format!(
                            "~{} · {} {sw_word}",
                            fmt_sec(cost.total_s),
                            cost.switches
                        ))),
                )
                .child(
                    div()
                        .flex()
                        .h(px(10.0))
                        .w_full()
                        .overflow_hidden()
                        .rounded_full()
                        .bg(theme.surface_2)
                        .child(div().h_full().w(gpui::relative(exec_pct)).bg(if current {
                            theme.brand
                        } else {
                            theme.brand.opacity(0.45)
                        }))
                        .when(cost.load_s > 0.0, |el| {
                            el.child(
                                div()
                                    .ml(px(2.0))
                                    .h_full()
                                    .w(gpui::relative(load_pct))
                                    .bg(theme.warn),
                            )
                        }),
                ),
        );
    }

    content = content.child(
        div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_4()
            .text_size(px(11.5))
            .text_color(theme.muted)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().size(px(8.0)).rounded(px(2.0)).bg(theme.brand))
                    .child("Generating"),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.0))
                    .child(div().size(px(8.0)).rounded(px(2.0)).bg(theme.warn))
                    .child("Switching models"),
            )
            .when(cost_based && saved.abs() >= 0.5, |el| {
                el.child(
                    div()
                        .ml_auto()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .child(if saved > 0.0 {
                            format!("~{} faster than baseline", fmt_sec(saved))
                        } else {
                            format!("~{} slower than baseline", fmt_sec(-saved))
                        }),
                )
            }),
    );

    if !sequence.is_empty() || est.actual.is_some() {
        let mut box_el = div()
            .flex()
            .flex_col()
            .gap_1()
            .rounded(px(10.0))
            .bg(theme.surface_2)
            .px_3()
            .py_2()
            .text_size(px(12.0))
            .text_color(theme.muted);

        if !sequence.is_empty() {
            box_el = box_el.child(format!("Planned models: {}", sequence.join(" → ")));
        }

        if let Some(actual) = &est.actual {
            let sw_word = if actual.switches == 1 {
                "switch"
            } else {
                "switches"
            };
            let hidden = actual
                .hidden_load_s
                .filter(|&h| h > 0.0)
                .map(|h| format!(", {h:.1}s hidden by preloading"))
                .unwrap_or_default();
            box_el = box_el.child(format!(
                "Plan vs Actual: {} vs {} {sw_word} · {:.1}s planned vs {:.1}s actual switch load{hidden} · {:.1}s elapsed",
                est.plan.switches,
                actual.switches,
                est.plan.load_s,
                actual.load_s,
                run.elapsed,
            ));
        }

        content = content.child(box_el);
    }

    Card::new()
        .child(
            CardHeader::new("Routing plan vs actual")
                .icon(OrqisIcon::Gauge)
                .subtitle("Expected plan time & switch overhead vs live actuals"),
        )
        .child(content)
}

fn render_token_budget_card(run: &LiveRun, theme: &OrqisTheme) -> Card {
    let mut list = div().flex().flex_col().gap_3().px_5().pb_5().pt_4();

    for step in &run.steps {
        let pct = if step.token_budget > 0 {
            (step.tokens as f32 / step.token_budget as f32) * 100.0
        } else {
            0.0
        };
        list = list.child(
            div()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .text_size(px(12.5))
                        .child(
                            div()
                                .truncate()
                                .text_color(if step.status == StepStatus::Pending {
                                    theme.muted
                                } else {
                                    theme.text
                                })
                                .child(step.short.clone()),
                        )
                        .child(div().text_color(theme.muted).child(format!(
                            "{} / {}k",
                            step.tokens,
                            (step.token_budget as f64 / 1000.0).round() as u64
                        ))),
                )
                .child(Progress::new(pct).h(px(6.0)).tone(if pct > 90.0 {
                    ProgressTone::Warn
                } else {
                    ProgressTone::Brand
                })),
        );
    }

    Card::new()
        .child(
            CardHeader::new("Context & token budget")
                .icon(OrqisIcon::Coins)
                .subtitle("Per-step budgets; older context is compressed past 90%"),
        )
        .child(list)
}

fn render_learned_stats_card(
    stats: Option<&RoutingStatsResponse>,
    chart_kind: StatsChartKind,
    live: bool,
    theme: &OrqisTheme,
    cx: &mut Context<OrchestrationView>,
) -> Card {
    let toggle_view = cx.entity().clone();
    let chart_toggle = Segmented::new(
        "orch-stats-chart-kind",
        vec![
            SegmentedOption::new(StatsChartKind::Bar, "Bar"),
            SegmentedOption::new(StatsChartKind::Scatter, "Scatter"),
        ],
        chart_kind,
    )
    .size(ButtonSize::Sm)
    .on_change(move |kind, _, cx| {
        toggle_view.update(cx, |this, cx| {
            this.chart_kind = kind;
            cx.notify();
        });
    });

    let reset_view = cx.entity().clone();
    let header = CardHeader::new("Learned EMA speeds & model profiles")
        .icon(OrqisIcon::Timer)
        .subtitle("Measured during real tasks vs static profile estimates")
        .action(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(chart_toggle)
                .child(
                    Button::new("orch-learned-reset-btn")
                        .ghost()
                        .size(ButtonSize::Sm)
                        .icon(OrqisIcon::RotateCcw)
                        .label("Reset")
                        .disabled(!live)
                        .on_click(move |_, _, cx| {
                            reset_view.update(cx, |this, cx| {
                                this.reset_routing_stats(cx);
                            });
                        }),
                ),
        );

    let Some(stats) = stats else {
        return Card::new().child(header).child(
            div()
                .px_5()
                .pb_5()
                .pt_3()
                .text_size(px(12.5))
                .text_color(theme.muted)
                .child(if live {
                    "Loading routing stats..."
                } else {
                    "Connect to the engine to view learned EMA speeds."
                }),
        );
    };

    let mut ids: Vec<&String> = stats.costs.keys().collect();
    ids.sort_by(|a, b| {
        stats.costs[*a]
            .capability
            .total_cmp(&stats.costs[*b].capability)
    });

    if ids.is_empty() {
        return Card::new().child(header).child(
            div()
                .px_5()
                .pb_5()
                .pt_3()
                .text_size(px(12.5))
                .text_color(theme.muted)
                .child("No model cost profiles available yet."),
        );
    }

    let mut table = div().flex().flex_col().text_size(px(12.5)).child(
        div()
            .flex()
            .items_center()
            .pb(px(6.0))
            .text_size(px(11.5))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(theme.muted)
            .child(div().flex_1().child("Model"))
            .child(div().w(px(88.0)).text_right().child("Generate"))
            .child(div().w(px(96.0)).text_right().child("Prompt"))
            .child(div().w(px(68.0)).text_right().child("Switch")),
    );

    let mut bar_data: Vec<BarDatum> = Vec::with_capacity(ids.len());
    let mut measured_pts: Vec<ScatterPoint> = Vec::new();
    let mut estimate_pts: Vec<ScatterPoint> = Vec::new();
    let max_cap = ids
        .iter()
        .map(|id| stats.costs[*id].capability)
        .fold(1.0_f64, f64::max);

    for id in &ids {
        let c = &stats.costs[*id];
        let m = stats.stats.models.get(*id);
        let gen_measured = m.is_some_and(|st| st.gen_n > 0);
        let prefill_measured = m.is_some_and(|st| st.prefill_n > 0 || st.prefill_tps.is_some());
        let load_measured = m.is_some_and(|st| st.load_n > 0);

        let gen_tag = if gen_measured { "" } else { "*" };
        let prefill_tag = if prefill_measured { "" } else { "*" };
        let load_tag = if load_measured { "" } else { "*" };

        table = table.child(
            div()
                .flex()
                .items_center()
                .border_t_1()
                .border_color(theme.border)
                .py(px(6.0))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .child(c.name.clone()),
                )
                .child(
                    div()
                        .w(px(88.0))
                        .text_right()
                        .text_color(theme.text)
                        .child(format!("{:.0} tok/s{gen_tag}", c.gen_tps)),
                )
                .child(
                    div()
                        .w(px(96.0))
                        .text_right()
                        .text_color(theme.text)
                        .child(format!("{:.0} tok/s{prefill_tag}", c.prefill_tps)),
                )
                .child(
                    div()
                        .w(px(68.0))
                        .text_right()
                        .text_color(theme.text)
                        .child(format!("{:.1}s{load_tag}", c.load_s)),
                ),
        );

        let short_name = c.name.replace("Qwen3 ", "").replace("Qwen ", "");
        bar_data.push(BarDatum::new(short_name.clone(), c.gen_tps));

        let cap_pct = ((c.capability / max_cap) * 100.0).clamp(5.0, 100.0);
        let pt = ScatterPoint::new(c.gen_tps, cap_pct, short_name);
        if gen_measured {
            measured_pts.push(pt);
        } else {
            estimate_pts.push(pt);
        }
    }

    let chart_el = match chart_kind {
        StatsChartKind::Bar => BarChart::new("orch-throughput-bar", bar_data, "Generate")
            .height(px(190.0))
            .unit(" tok/s")
            .into_any_element(),
        StatsChartKind::Scatter => {
            let mut series = Vec::new();
            if !measured_pts.is_empty() {
                series.push(ScatterSeries::new(
                    "Measured (EMA)",
                    theme.brand,
                    measured_pts,
                ));
            }
            if !estimate_pts.is_empty() {
                series.push(ScatterSeries::new(
                    "Profile estimate",
                    theme.series_2,
                    estimate_pts,
                ));
            }
            ScatterChart::new(
                "orch-throughput-scatter",
                series,
                "Generate speed",
                "Capability",
            )
            .height(px(210.0))
            .x_unit(" tok/s")
            .y_unit("%")
            .into_any_element()
        }
    };

    let agent_count = stats.stats.agents.len();
    let footnote = if agent_count > 0 {
        let word = if agent_count == 1 { "agent" } else { "agents" };
        format!("* profile estimate, not yet measured in a task. Token use is learned for {agent_count} {word}.")
    } else {
        "* profile estimate, not yet measured in a task.".to_string()
    };

    Card::new().child(header).child(
        div()
            .flex()
            .flex_col()
            .gap_4()
            .px_5()
            .pb_5()
            .pt_3()
            .child(table)
            .child(
                div()
                    .border_t_1()
                    .border_color(theme.border)
                    .pt_3()
                    .child(chart_el),
            )
            .child(
                div()
                    .text_size(px(11.5))
                    .text_color(theme.muted)
                    .child(footnote),
            ),
    )
}

impl Render for OrchestrationView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        let live = self.stores.connection.read(cx).is_live();
        let agents = self.stores.agents.read(cx).agents.clone();
        let models = self.stores.models.read(cx).models.clone();

        let (run_opt, all_decisions, selected_step_id) = {
            let rs = self.stores.run.read(cx);
            (
                resolve_run(rs).cloned(),
                rs.decisions.clone(),
                rs.selected_step_id.clone(),
            )
        };

        let mut header = PageHeader::new("Orchestration").subtitle(match &run_opt {
            Some(run) => format!(
                "How Orqis is decomposing, routing and scheduling \"{}\".",
                run.title
            ),
            None => "How Orqis plans, routes and schedules multi-agent tasks.".to_string(),
        });
        if let Some(run) = &run_opt {
            let (tone, lbl) = run_badge(run.status);
            header = header.action(Badge::new(lbl).tone(tone));
        }

        let policy_bar = render_policy_bar(self, live, &theme, cx);

        let mut container = PageContainer::new().child(header).child(policy_bar);

        let Some(run) = run_opt else {
            return container
                .child(
                    Card::new().mb_5().child(
                        Empty::new(OrqisIcon::Workflow, "No workflow run yet").hint(
                            "Start a task in the Workspace (Autonomous mode) and its live DAG, routing decisions, and token usage will appear here.",
                        ),
                    ),
                )
                .child(render_learned_stats_card(
                    self.routing_stats.as_ref(),
                    self.chart_kind,
                    live,
                    &theme,
                    cx,
                ));
        };

        let decisions: Vec<&RoutingDecision> = all_decisions
            .iter()
            .filter(|d| d.run_id.as_deref().is_none_or(|rid| rid == run.id))
            .collect();

        let done_steps = run
            .steps
            .iter()
            .filter(|s| s.status == StepStatus::Done)
            .count();
        let tokens: u64 = run.steps.iter().map(|s| s.tokens).sum();
        let budget: u64 = run.steps.iter().map(|s| s.token_budget as u64).sum();
        let switches = decisions
            .iter()
            .filter(|d| d.switch_sec.is_some_and(|s| s > 0.0))
            .count();
        let switch_time: f64 = decisions.iter().filter_map(|d| d.switch_sec).sum();
        let switch_sub = match &run.estimate {
            Some(est) if est.router != "static" => est.actual.as_ref().map(|act| {
                format!(
                    "{switch_time:.1}s loading · {} during steps vs {} static",
                    act.switches, est.baseline.switches
                )
            }),
            _ => None,
        }
        .unwrap_or_else(|| format!("{switch_time:.1}s spent loading"));

        let stats_row = div()
            .mb_5()
            .flex()
            .flex_wrap()
            .gap_4()
            .child(render_stat_card(
                OrqisIcon::GitBranch,
                "Steps completed",
                format!("{done_steps} / {}", run.steps.len()),
                None,
                &theme,
            ))
            .child(render_stat_card(
                OrqisIcon::Route,
                "Routing decisions",
                decisions.len().to_string(),
                None,
                &theme,
            ))
            .child(render_stat_card(
                OrqisIcon::Shuffle,
                "Model switches",
                switches.to_string(),
                Some(switch_sub),
                &theme,
            ))
            .child(render_stat_card(
                OrqisIcon::Coins,
                "Tokens used",
                tokens.to_string(),
                Some(format!("of {budget} budgeted")),
                &theme,
            ));

        let dag_card = render_workflow_dag(
            &run,
            selected_step_id.as_deref(),
            &agents,
            &models,
            &theme,
            cx,
        );

        let inspector_card = selected_step_id
            .as_deref()
            .and_then(|sid| run.steps.iter().find(|s| s.id == sid))
            .map(|step| {
                render_step_inspector(step, &run, &agents, &models, &self.stores, &theme, cx)
            });

        let decisions_card = render_decisions_card(&decisions, &models, &theme);

        let right_col = div()
            .w(px(440.0))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_5()
            .when_some(run.estimate.as_ref(), |el, est| {
                el.child(render_plan_vs_actual_card(&run, est, &models, &theme))
            })
            .child(render_token_budget_card(&run, &theme))
            .child(render_learned_stats_card(
                self.routing_stats.as_ref(),
                self.chart_kind,
                live,
                &theme,
                cx,
            ));

        let lower_grid = div()
            .flex()
            .flex_wrap()
            .items_start()
            .gap_5()
            .child(decisions_card)
            .child(right_col);

        container = container
            .child(stats_row)
            .child(dag_card)
            .when_some(inspector_card, |el, insp| el.child(insp))
            .child(lower_grid);

        container
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn step_with_deps(id: &str, deps: &[&str]) -> LiveStep {
        LiveStep {
            id: id.to_string(),
            title: format!("Step {id}"),
            short: id.to_string(),
            agent_id: "coding".to_string(),
            model_id: "qwen-4b".to_string(),
            icon: StepIcon::Code,
            depends_on: deps.iter().map(|s| (*s).to_string()).collect(),
            status: StepStatus::Pending,
            progress: 0.0,
            duration_sec: None,
            tokens: 0,
            token_budget: 8192,
            approval: false,
            output: String::new(),
            reasoning: String::new(),
            tool_calls: Vec::new(),
            files: Vec::new(),
            files_abs: Vec::new(),
            error: None,
            warning: None,
            started_at: None,
            finished_at: None,
        }
    }

    #[test]
    fn dag_layout_layers_topological_depths_and_handles_cycles() {
        let steps = vec![
            step_with_deps("s1", &[]),
            step_with_deps("s2", &["s1"]),
            step_with_deps("s3", &["s1"]),
            step_with_deps("s4", &["s2", "s3"]),
        ];
        let (pos, w, h) = compute_dag_layout(&steps);
        assert!(pos["s1"].x < pos["s2"].x);
        assert_eq!(pos["s2"].x, pos["s3"].x);
        assert!(pos["s2"].y < pos["s3"].y);
        assert!(pos["s3"].x < pos["s4"].x);
        assert!(w > pos["s4"].x + DAG_NODE_W);
        assert!(h > pos["s3"].y + DAG_NODE_H);

        // Guard against cyclic depends_on without infinite recursion
        let cyclic = vec![step_with_deps("a", &["b"]), step_with_deps("b", &["a"])];
        let (cpos, _, _) = compute_dag_layout(&cyclic);
        assert_eq!(cpos.len(), 2);
    }

    #[test]
    fn resolve_run_falls_back_to_latest_when_active_cleared() {
        let mut store = RunStore::new();
        let make_run = |id: &str, created_ts: f64| LiveRun {
            id: id.to_string(),
            title: id.to_string(),
            prompt: "p".to_string(),
            steps: Vec::new(),
            status: RunStatus::Done,
            elapsed: 1.0,
            artifacts: Vec::new(),
            started_at: "10:00".to_string(),
            conversation_id: "c1".to_string(),
            message_id: "m1".to_string(),
            error: None,
            final_output: String::new(),
            created_ts,
            finished_ts: Some(created_ts + 1.0),
            plan_sec: None,
            estimate: None,
        };
        store
            .runs
            .insert("older".to_string(), make_run("older", 10.0));
        store
            .runs
            .insert("newer".to_string(), make_run("newer", 20.0));
        assert_eq!(resolve_run(&store).map(|r| r.id.as_str()), Some("newer"));
        store.active_run_id = Some("older".to_string());
        assert_eq!(resolve_run(&store).map(|r| r.id.as_str()), Some("older"));
    }
}
