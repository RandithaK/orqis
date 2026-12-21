use gpui::{
    div, px, Context, FontWeight, IntoElement, ParentElement, Render, SharedString, Styled,
    Subscription, Window,
};
use orqis_protocol::SystemResponse;
use orqis_ui_kit::{
    icon, Badge, BadgeTone, Card, CardHeader, LineChart, OrqisIcon, OrqisTheme, PageContainer,
    PageHeader, StackedBar, StackedSegment, FONT_MONO,
};

use crate::stores::{fmt_metric, AppStores};

pub struct ResourcesView {
    stores: AppStores,
    _subscriptions: Vec<Subscription>,
}

impl ResourcesView {
    pub fn new(stores: AppStores, cx: &mut Context<Self>) -> Self {
        let subscriptions = vec![
            cx.observe(&stores.resources, |_, _, cx| cx.notify()),
            cx.observe(&stores.connection, |_, _, cx| cx.notify()),
            cx.observe(&stores.app, |_, _, cx| cx.notify()),
            cx.observe(&stores.settings, |_, _, cx| cx.notify()),
        ];

        Self {
            stores,
            _subscriptions: subscriptions,
        }
    }
}

impl Render for ResourcesView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        let conn = self.stores.connection.read(cx);
        let live = conn.is_live();
        let system = conn.system.clone();

        let res = self.stores.resources.read(cx);
        let m = res.metrics.clone();
        let history = res.history.clone();

        let app_store = self.stores.app.read(cx);
        let vram_limit = app_store.vram_limit_gb.max(1.0);
        let ram_limit = app_store.ram_limit_gb.max(1.0);

        let vram_pct = m.vram.map(|v| (v / vram_limit) * 100.0).unwrap_or(0.0);
        let ram_pct = (m.ram / ram_limit) * 100.0;
        let sample_interval_s = system
            .as_ref()
            .map(|s| s.sample_interval_s)
            .filter(|v| *v > 0.0)
            .unwrap_or(1.0);

        let vram_chart_max = system
            .as_ref()
            .and_then(|s| s.gpu.as_ref())
            .map(|g| g.vram_total_gb.ceil())
            .unwrap_or_else(|| vram_limit.ceil())
            .max(1.0);
        let ram_chart_max = system
            .as_ref()
            .map(|s| s.ram_total_gb.ceil())
            .unwrap_or_else(|| ram_limit.ceil())
            .max(1.0);
        let tok_s_max = history
            .tok_s
            .iter()
            .copied()
            .fold(60.0_f64, f64::max)
            .max(60.0);

        let mut page = PageContainer::new().child(
            PageHeader::new("Resources")
                .subtitle("Live hardware usage and the memory footprint of resident models.")
                .action(if live {
                    Badge::new("Live from this machine").tone(BadgeTone::Green)
                } else {
                    Badge::new("Engine offline").tone(BadgeTone::Amber)
                }),
        );

        if vram_pct > 92.0 || ram_pct > 92.0 {
            let pressure_msg = if vram_pct > 92.0 {
                format!(
                    "VRAM is at {}% of your {:.1} GB budget. Orqis will evict idle models before loading new ones.",
                    vram_pct.round() as i64,
                    vram_limit
                )
            } else {
                format!(
                    "RAM is at {}% of your {:.0} GB budget. Orqis will evict idle models before loading new ones.",
                    ram_pct.round() as i64,
                    ram_limit
                )
            };
            page = page.child(
                div()
                    .mb_5()
                    .flex()
                    .items_center()
                    .gap_3()
                    .rounded(px(16.0))
                    .border_1()
                    .border_color(theme.warn.opacity(0.35))
                    .bg(theme.warn_soft)
                    .px_4()
                    .py_3()
                    .text_size(px(13.0))
                    .text_color(theme.warn)
                    .child(icon(OrqisIcon::AlertTriangle, px(18.0), theme.warn))
                    .child(
                        div()
                            .flex_1()
                            .child(format!("Memory pressure. {pressure_msg}")),
                    ),
            );
        }

        // Hardware header cards from ConnectionStore::system
        page = page.child(render_hardware_header_cards(system.as_ref(), &theme));

        // 4 live metric tiles
        let vram_value = fmt_metric(m.vram, 1, " GB");
        let vram_sub = match m.vram {
            None => "No NVIDIA GPU detected".to_string(),
            Some(_) => format!(
                "{}% of {:.1} GB budget",
                vram_pct.round() as i64,
                vram_limit
            ),
        };
        let ram_value = format!("{:.1} GB", m.ram);
        let ram_sub = format!("{}% of {:.0} GB budget", ram_pct.round() as i64, ram_limit);
        let toks_value = if m.tok_s > 0.0 {
            format!("{:.0} tok/s", m.tok_s)
        } else {
            "Idle".to_string()
        };
        let toks_sub = match m.ttft_ms {
            Some(ttft) => format!("{:.0} ms to first token", ttft),
            None => "No model running".to_string(),
        };
        let temp_value = fmt_metric(m.gpu_temp, 0, "°C");
        let temp_sub = format!(
            "{}CPU {}",
            m.gpu_power
                .map(|w| format!("{w:.0} W · "))
                .unwrap_or_default(),
            fmt_metric(m.cpu_temp, 0, "°C")
        );

        page = page.child(
            div()
                .mb_5()
                .flex()
                .flex_wrap()
                .gap_4()
                .child(metric_tile(
                    OrqisIcon::MonitorCog,
                    "VRAM",
                    vram_value,
                    vram_sub,
                    &theme,
                ))
                .child(metric_tile(
                    OrqisIcon::MemoryStick,
                    "RAM",
                    ram_value,
                    ram_sub,
                    &theme,
                ))
                .child(metric_tile(
                    OrqisIcon::Zap,
                    "Inference speed",
                    toks_value,
                    toks_sub,
                    &theme,
                ))
                .child(metric_tile(
                    OrqisIcon::Thermometer,
                    "GPU temperature",
                    temp_value,
                    temp_sub,
                    &theme,
                )),
        );

        // 4 live LineChart cards (CPU %, GPU %, RAM GB, VRAM GB)
        let cpu_chart = LineChart::new("res-chart-cpu", history.cpu.clone(), 100.0, "CPU %")
            .unit("%")
            .seconds_per_point(sample_interval_s)
            .height(px(140.0));
        let gpu_chart = LineChart::new("res-chart-gpu", history.gpu.clone(), 100.0, "GPU %")
            .unit("%")
            .seconds_per_point(sample_interval_s)
            .height(px(140.0));
        let ram_chart = LineChart::new(
            "res-chart-ram",
            history.ram.clone(),
            ram_chart_max,
            "RAM GB",
        )
        .unit(" GB")
        .digits(1)
        .seconds_per_point(sample_interval_s)
        .height(px(140.0));
        let vram_chart = LineChart::new(
            "res-chart-vram",
            history.vram.clone(),
            vram_chart_max,
            "VRAM GB",
        )
        .unit(" GB")
        .digits(1)
        .seconds_per_point(sample_interval_s)
        .height(px(140.0));

        page = page
            .child(
                div()
                    .mb_4()
                    .flex()
                    .flex_wrap()
                    .gap_4()
                    .child(chart_card(
                        OrqisIcon::Cpu,
                        "CPU %",
                        format!("{}%", m.cpu.round() as i64),
                        cpu_chart,
                        &theme,
                    ))
                    .child(chart_card(
                        OrqisIcon::Gauge,
                        "GPU %",
                        fmt_metric(m.gpu, 0, "%"),
                        gpu_chart,
                        &theme,
                    )),
            )
            .child(
                div()
                    .mb_5()
                    .flex()
                    .flex_wrap()
                    .gap_4()
                    .child(chart_card(
                        OrqisIcon::MemoryStick,
                        "RAM GB",
                        format!("{:.1} GB", m.ram),
                        ram_chart,
                        &theme,
                    ))
                    .child(chart_card(
                        OrqisIcon::MonitorCog,
                        "VRAM GB",
                        fmt_metric(m.vram, 1, " GB"),
                        vram_chart,
                        &theme,
                    )),
            );

        // Live tok/s chart + inference/thermal telemetry
        let toks_chart = LineChart::new(
            "res-chart-toks",
            history.tok_s.clone(),
            tok_s_max,
            "Inference speed",
        )
        .unit(" tok/s")
        .seconds_per_point(sample_interval_s)
        .height(px(130.0));

        let telemetry_card = Card::new()
            .mb_5()
            .child(
                CardHeader::new("Live inference & thermals")
                    .icon(OrqisIcon::Zap)
                    .subtitle("Token generation throughput and sensor telemetry")
                    .action(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(14.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(if m.tok_s > 0.0 {
                                format!("{:.1} tok/s", m.tok_s)
                            } else {
                                "Idle".to_string()
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .px_5()
                    .pb_4()
                    .pt_3()
                    .child(toks_chart)
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_3()
                            .border_t_1()
                            .border_color(theme.border)
                            .pt_3()
                            .child(telemetry_pill(
                                "TTFT",
                                fmt_metric(m.ttft_ms, 0, " ms"),
                                &theme,
                            ))
                            .child(telemetry_pill(
                                "GPU temp",
                                fmt_metric(m.gpu_temp, 0, "°C"),
                                &theme,
                            ))
                            .child(telemetry_pill(
                                "CPU temp",
                                fmt_metric(m.cpu_temp, 0, "°C"),
                                &theme,
                            ))
                            .child(telemetry_pill(
                                "GPU power",
                                fmt_metric(m.gpu_power, 0, " W"),
                                &theme,
                            )),
                    ),
            );

        page = page.child(telemetry_card);

        // GPU memory StackedBar + active GPU processes table + budgets card
        let total_vram = system
            .as_ref()
            .and_then(|s| s.gpu.as_ref())
            .map(|g| g.vram_total_gb)
            .unwrap_or(vram_limit);

        let gpu_mem_subtitle = match m.vram {
            None => "No NVIDIA GPU detected".to_string(),
            Some(used) => format!("{used:.2} of {total_vram:.1} GB in use, all processes"),
        };

        let mut gpu_card = Card::new()
            .min_w(px(420.0))
            .flex_1()
            .child(
                CardHeader::new("GPU memory")
                    .icon(OrqisIcon::Layers)
                    .subtitle(gpu_mem_subtitle),
            )
            .child(div().px_5().pb_4().pt_4().child(StackedBar::new(
                "res-gpu-stacked",
                vec![StackedSegment::new(
                    "In use",
                    m.vram.unwrap_or(0.0),
                    theme.series_1,
                )],
                total_vram,
            )));

        let mut procs_section = div()
            .border_t_1()
            .border_color(theme.border)
            .px_5()
            .py_3()
            .child(
                div()
                    .mb_2()
                    .text_size(px(12.0))
                    .font_weight(FontWeight::MEDIUM)
                    .text_color(theme.muted)
                    .child("Active GPU processes"),
            );

        if m.gpu_processes.is_empty() {
            procs_section = procs_section.child(
                div()
                    .text_size(px(12.5))
                    .text_color(theme.muted)
                    .child("No processes are using the GPU right now."),
            );
        } else {
            let mut table = div()
                .flex()
                .flex_col()
                .rounded(px(10.0))
                .border_1()
                .border_color(theme.border)
                .overflow_hidden()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .bg(theme.surface_2)
                        .px_3()
                        .py_2()
                        .text_size(px(11.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.muted)
                        .child(div().flex_1().child("Process"))
                        .child(div().w(px(80.0)).text_right().child("PID"))
                        .child(div().w(px(96.0)).text_right().child("VRAM")),
                );

            for proc_item in &m.gpu_processes {
                let name = proc_item
                    .name
                    .clone()
                    .unwrap_or_else(|| "Unknown process".to_string());
                let vram_str = proc_item
                    .vram_mb
                    .map(|mb| format!("{mb:.0} MB"))
                    .unwrap_or_else(|| "n/a".to_string());
                table = table.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_3()
                        .border_t_1()
                        .border_color(theme.border)
                        .px_3()
                        .py_2()
                        .text_size(px(12.5))
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_color(theme.text)
                                .child(name),
                        )
                        .child(
                            div()
                                .w(px(80.0))
                                .text_right()
                                .font_family(FONT_MONO)
                                .text_color(theme.muted)
                                .child(format!("{}", proc_item.pid)),
                        )
                        .child(
                            div()
                                .w(px(96.0))
                                .text_right()
                                .font_family(FONT_MONO)
                                .text_color(theme.text)
                                .child(vram_str),
                        ),
                );
            }
            procs_section = procs_section.child(table);
        }

        gpu_card = gpu_card.child(procs_section);

        let budgets_card = Card::new()
            .min_w(px(280.0))
            .flex_1()
            .child(
                CardHeader::new("Memory budgets")
                    .icon(OrqisIcon::SlidersHorizontal)
                    .subtitle("Orqis schedules models within these limits"),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .px_5()
                    .pb_5()
                    .pt_4()
                    .child(budget_row("VRAM budget", format!("{vram_limit:.1} GB"), &theme))
                    .child(budget_row("RAM budget", format!("{ram_limit:.0} GB"), &theme))
                    .child(
                        div()
                            .rounded(px(12.0))
                            .bg(theme.surface_2)
                            .px_3()
                            .py(px(10.0))
                            .text_size(px(12.0))
                            .text_color(theme.muted)
                            .child(match &system {
                                Some(sys) => {
                                    let gpu_desc = match &sys.gpu {
                                        Some(g) => format!(
                                            "{} ({:.1} GB, driver {})",
                                            g.name,
                                            g.vram_total_gb,
                                            g.driver.as_deref().unwrap_or("?")
                                        ),
                                        None => "no NVIDIA GPU".to_string(),
                                    };
                                    let cores = sys
                                        .cpu_cores
                                        .map(|c| c.to_string())
                                        .unwrap_or_else(|| "?".to_string());
                                    let threads = sys
                                        .cpu_threads
                                        .map(|t| t.to_string())
                                        .unwrap_or_else(|| "?".to_string());
                                    format!(
                                        "Detected: {gpu_desc} · {:.0} GB RAM · {} ({cores} cores / {threads} threads).",
                                        sys.ram_total_gb, sys.cpu_name
                                    )
                                }
                                None => {
                                    "Hardware details appear when the Orqis engine is running."
                                        .to_string()
                                }
                            }),
                    ),
            );

        page.child(
            div()
                .flex()
                .flex_wrap()
                .items_start()
                .gap_4()
                .child(gpu_card)
                .child(budgets_card),
        )
    }
}

fn render_hardware_header_cards(system: Option<&SystemResponse>, theme: &OrqisTheme) -> gpui::Div {
    let os_val = system
        .map(|s| s.os.clone())
        .unwrap_or_else(|| "Unknown".to_string());
    let os_sub = system
        .map(|s| format!("Sample interval {:.1}s", s.sample_interval_s))
        .unwrap_or_else(|| "Engine offline".to_string());

    let cpu_val = system
        .map(|s| s.cpu_name.clone())
        .unwrap_or_else(|| "Unknown CPU".to_string());
    let cpu_sub = system
        .map(|s| {
            format!(
                "{} cores / {} threads",
                s.cpu_cores
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "?".to_string()),
                s.cpu_threads
                    .map(|v| v.to_string())
                    .unwrap_or_else(|| "?".to_string())
            )
        })
        .unwrap_or_else(|| "Hardware details pending".to_string());

    let ram_val = system
        .map(|s| format!("{:.1} GB", s.ram_total_gb))
        .unwrap_or_else(|| "n/a".to_string());
    let ram_sub = system
        .map(|s| format!("Budget {:.0} GB", s.budgets.ram_gb))
        .unwrap_or_else(|| "System memory".to_string());

    let gpu_val = system
        .and_then(|s| s.gpu.as_ref())
        .map(|g| g.name.clone())
        .unwrap_or_else(|| "No NVIDIA GPU".to_string());
    let gpu_sub = system
        .and_then(|s| s.gpu.as_ref())
        .map(|g| {
            format!(
                "{:.1} GB VRAM · driver {}",
                g.vram_total_gb,
                g.driver.as_deref().unwrap_or("?")
            )
        })
        .unwrap_or_else(|| "CPU / fallback mode".to_string());

    div()
        .mb_4()
        .flex()
        .flex_wrap()
        .gap_3()
        .child(hw_header_card(
            OrqisIcon::Laptop,
            "Operating system",
            os_val,
            os_sub,
            theme,
        ))
        .child(hw_header_card(
            OrqisIcon::Cpu,
            "Processor",
            cpu_val,
            cpu_sub,
            theme,
        ))
        .child(hw_header_card(
            OrqisIcon::MemoryStick,
            "System RAM",
            ram_val,
            ram_sub,
            theme,
        ))
        .child(hw_header_card(
            OrqisIcon::Monitor,
            "GPU",
            gpu_val,
            gpu_sub,
            theme,
        ))
}

fn hw_header_card(
    ic: OrqisIcon,
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    sub: impl Into<SharedString>,
    theme: &OrqisTheme,
) -> Card {
    Card::new()
        .min_w(px(220.0))
        .flex_1()
        .px_4()
        .py_3()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(12.0))
                .text_color(theme.muted)
                .child(icon(ic, px(14.0), theme.muted))
                .child(label.into()),
        )
        .child(
            div()
                .mt_1()
                .truncate()
                .text_size(px(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text)
                .child(value.into()),
        )
        .child(
            div()
                .truncate()
                .text_size(px(11.5))
                .text_color(theme.faint)
                .child(sub.into()),
        )
}

fn metric_tile(
    ic: OrqisIcon,
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    sub: impl Into<SharedString>,
    theme: &OrqisTheme,
) -> Card {
    Card::new()
        .min_w(px(210.0))
        .flex_1()
        .px_5()
        .py_4()
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .text_size(px(12.5))
                .text_color(theme.muted)
                .child(icon(ic, px(16.0), theme.muted))
                .child(label.into()),
        )
        .child(
            div()
                .mt(px(6.0))
                .text_size(px(24.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text)
                .child(value.into()),
        )
        .child(
            div()
                .truncate()
                .text_size(px(12.0))
                .text_color(theme.muted)
                .child(sub.into()),
        )
}

fn chart_card(
    ic: OrqisIcon,
    title: impl Into<SharedString>,
    value: impl Into<SharedString>,
    chart: LineChart,
    theme: &OrqisTheme,
) -> Card {
    Card::new()
        .min_w(px(380.0))
        .flex_1()
        .child(
            CardHeader::new(title).icon(ic).action(
                div()
                    .font_family(FONT_MONO)
                    .text_size(px(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(theme.text)
                    .child(value.into()),
            ),
        )
        .child(div().px_4().pb_3().pt_3().child(chart))
}

fn telemetry_pill(
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    theme: &OrqisTheme,
) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .gap_2()
        .rounded(px(8.0))
        .bg(theme.surface_2)
        .px_3()
        .py(px(6.0))
        .text_size(px(12.0))
        .child(div().text_color(theme.muted).child(label.into()))
        .child(
            div()
                .font_family(FONT_MONO)
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text)
                .child(value.into()),
        )
}

fn budget_row(
    label: impl Into<SharedString>,
    value: impl Into<SharedString>,
    theme: &OrqisTheme,
) -> gpui::Div {
    div()
        .flex()
        .items_center()
        .justify_between()
        .rounded(px(10.0))
        .border_1()
        .border_color(theme.border)
        .px_3()
        .py(px(8.0))
        .child(
            div()
                .text_size(px(12.5))
                .text_color(theme.muted)
                .child(label.into()),
        )
        .child(
            div()
                .font_family(FONT_MONO)
                .text_size(px(13.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text)
                .child(value.into()),
        )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::TestAppContext;
    use orqis_protocol::{
        GpuProcessView, ResourceSample, SystemBudgets, SystemGpuView, SystemResponse,
    };
    use orqis_ui_kit::register_orqis_fonts;

    use super::*;
    use crate::stores::{ConnectionStatus, NoopHostBridge};

    #[gpui::test]
    fn resources_view_renders_four_charts_and_gpu_processes(cx: &mut TestAppContext) {
        cx.background_executor.allow_parking();
        let tmp = std::env::temp_dir().join("orqis-resources-view-test-prefs.json");
        std::env::set_var("ORQIS_UI_PREFS_PATH", &tmp);

        let stores = cx.update(|cx| {
            register_orqis_fonts(cx);
            let stores = AppStores::new(
                Some("http://127.0.0.1:18765".to_string()),
                Some(Arc::new(NoopHostBridge)),
                cx,
            );
            stores.connection.update(cx, |conn, cx| {
                conn.status = ConnectionStatus::Live;
                conn.system = Some(SystemResponse {
                    os: "Linux".to_string(),
                    cpu_name: "Ryzen 9".to_string(),
                    cpu_cores: Some(12),
                    cpu_threads: Some(24),
                    ram_total_gb: 64.0,
                    gpu: Some(SystemGpuView {
                        name: "RTX 4090".to_string(),
                        vram_total_gb: 24.0,
                        driver: Some("550.0".to_string()),
                    }),
                    budgets: SystemBudgets {
                        vram_gb: 20.0,
                        ram_gb: 48.0,
                    },
                    sample_interval_s: 1.0,
                });
                cx.notify();
            });
            let sample = ResourceSample {
                ts: 100.0,
                cpu_percent: 32.0,
                ram_used_gb: 18.5,
                ram_total_gb: 64.0,
                gpu_util_percent: Some(64.0),
                vram_used_gb: Some(11.2),
                vram_total_gb: Some(24.0),
                gpu_temp_c: Some(61.0),
                gpu_power_w: Some(145.0),
                cpu_temp_c: Some(54.0),
                gpu_processes: vec![GpuProcessView {
                    pid: 4242,
                    name: Some("llama-server".to_string()),
                    vram_mb: Some(9800.0),
                }],
            };
            stores.resources.update(cx, |res, cx| {
                res.ingest_history(std::slice::from_ref(&sample), cx);
                res.ingest(sample, 48.0, Some(85.0), cx);
            });
            stores
        });

        let (_view, visual_cx) = cx.add_window_view(|_, cx| ResourcesView::new(stores, cx));
        visual_cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }
}
