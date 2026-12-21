pub mod approval_dialog;
pub mod sidebar;
pub mod titlebar;

use std::sync::{Arc, Mutex};

use gpui::{
    div, px, AnyWindowHandle, App, AppContext as _, Bounds, Context, FontWeight,
    InteractiveElement as _, IntoElement, ParentElement, Point, Render, Size, Styled, Subscription,
    TitlebarOptions, Window, WindowBounds, WindowDecorations, WindowKind, WindowOptions,
};
use gpui_component::Root;
use orqis_protocol::HealthResponse;
use orqis_ui_kit::{icon, Button, ButtonSize, OrqisIcon, OrqisTheme, ToastStack, FONT_SANS};

use crate::stores::{AppStores, ConnectionStatus};
use crate::views::{AssistantOverlayView, ViewRegistry};

pub use approval_dialog::ApprovalDialog;
pub use sidebar::{engine_status_copy, Sidebar};
pub use titlebar::TitleBar;

pub type SharedOverlayHandle = Arc<Mutex<Option<AnyWindowHandle>>>;

/// Root desktop shell view hosting [`Sidebar`], [`TitleBar`], [`OfflineBanner`],
/// the active page from [`ViewRegistry`], [`ApprovalDialog`], and [`ToastStack`].
pub struct StudioApp {
    stores: AppStores,
    views: ViewRegistry,
    sidebar: Sidebar,
    titlebar: TitleBar,
    approval_dialog: ApprovalDialog,
    checking_health: bool,
    _subscriptions: Vec<Subscription>,
}

impl StudioApp {
    pub fn new(stores: AppStores, cx: &mut Context<Self>) -> Self {
        let views = ViewRegistry::new(stores.clone(), cx);
        let sidebar = Sidebar::new(stores.clone());
        let titlebar = TitleBar::new(stores.clone());
        let approval_dialog = ApprovalDialog::new(stores.clone());

        let subscriptions = vec![
            cx.observe(&stores.app, |_, _, cx| cx.notify()),
            cx.observe(&stores.connection, |_, _, cx| cx.notify()),
            cx.observe(&stores.run, |_, _, cx| cx.notify()),
            cx.observe(&stores.chat, |_, _, cx| cx.notify()),
            cx.observe(&stores.tools, |_, _, cx| cx.notify()),
            cx.observe(&stores.assistant, |_, _, cx| cx.notify()),
        ];

        Self {
            stores,
            views,
            sidebar,
            titlebar,
            approval_dialog,
            checking_health: false,
            _subscriptions: subscriptions,
        }
    }

    pub fn stores(&self) -> &AppStores {
        &self.stores
    }

    pub fn views(&self) -> &ViewRegistry {
        &self.views
    }

    fn trigger_retry_check(&mut self, cx: &mut Context<Self>) {
        if self.checking_health {
            return;
        }
        self.checking_health = true;
        cx.notify();

        let stores = self.stores.clone();
        cx.spawn(async move |this, cx| {
            let res = stores.client.get::<HealthResponse>("/api/health").await;
            let _ = this.update(cx, |app, cx| {
                app.checking_health = false;
                cx.notify();
            });
            match res {
                Ok(health) => {
                    stores.app.update(cx, |a, cx| {
                        a.toast_ok(
                            format!("Engine v{} is reachable — reconnecting", health.version),
                            cx,
                        );
                    });
                }
                Err(err) => {
                    stores.app.update(cx, |a, cx| {
                        a.toast_error(format!("Engine still offline: {err}"), cx);
                    });
                }
            }
        })
        .detach();
    }
}

impl Render for StudioApp {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        let active_page = self.stores.app.read(cx).page;
        let toasts = self.stores.app.read(cx).toasts.clone();
        let conn_status = self.stores.connection.read(cx).status;

        let active_view = self.views.render_page(active_page, cx);
        let offline_banner = if conn_status == ConnectionStatus::Disconnected {
            Some(render_offline_banner(
                self.checking_health,
                cx.listener(|this, _, _, cx| this.trigger_retry_check(cx)),
                &theme,
            ))
        } else {
            None
        };

        let stores_toast = self.stores.clone();

        let main_col = div()
            .min_w_0()
            .flex_1()
            .h_full()
            .flex()
            .flex_col()
            .child(self.titlebar.render(window, cx))
            .children(offline_banner)
            .child(div().min_h_0().flex_1().child(active_view));

        div()
            .id("orqis-studio-root")
            .relative()
            .size_full()
            .flex()
            .bg(theme.bg)
            .text_color(theme.text)
            .font_family(FONT_SANS)
            .child(self.sidebar.render(window, cx))
            .child(main_col)
            .child(self.approval_dialog.render(cx))
            .child(ToastStack::new(toasts).on_dismiss(move |id, _, cx| {
                stores_toast.app.update(cx, |app, cx| {
                    app.dismiss_toast(id.as_ref(), cx);
                });
            }))
    }
}

fn render_offline_banner(
    checking: bool,
    on_retry: impl Fn(&gpui::ClickEvent, &mut Window, &mut App) + 'static,
    theme: &OrqisTheme,
) -> impl IntoElement {
    div()
        .id("orqis-offline-banner")
        .mx_8()
        .mb_2()
        .flex()
        .items_center()
        .justify_between()
        .gap_3()
        .rounded(px(12.0))
        .border_1()
        .border_color(theme.warn.opacity(0.45))
        .bg(theme.warn_soft)
        .px_4()
        .py(px(8.0))
        .child(
            div()
                .flex()
                .min_w_0()
                .items_center()
                .gap(px(10.0))
                .child(icon(OrqisIcon::AlertTriangle, px(16.0), theme.warn))
                .child(
                    div()
                        .min_w_0()
                        .truncate()
                        .text_size(px(12.5))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .child("Local Orqis engine is offline — retrying automatically."),
                ),
        )
        .child(
            Button::new("offline-banner-retry")
                .size(ButtonSize::Sm)
                .icon(OrqisIcon::RefreshCw)
                .label(if checking { "Checking…" } else { "Retry" })
                .disabled(checking)
                .on_click(on_retry),
        )
}

/// Compute `410x390` bottom-right bounds on the given display work area (`x = w - 430, y = h - 410`).
pub fn assistant_overlay_bounds(display_size: Size<gpui::Pixels>) -> Bounds<gpui::Pixels> {
    let w = px(410.0);
    let h = px(390.0);
    let x = (display_size.width - px(430.0)).max(px(0.0));
    let y = (display_size.height - px(410.0)).max(px(0.0));
    Bounds::new(Point::new(x, y), Size::new(w, h))
}

/// Open (or focus) the floating `410x390` borderless `AssistantOverlay` window.
pub fn open_assistant_overlay(stores: AppStores, overlay_slot: &SharedOverlayHandle, cx: &mut App) {
    if let Ok(guard) = overlay_slot.lock() {
        if let Some(existing) = *guard {
            if existing
                .update(cx, |_, window, _| {
                    window.activate_window();
                })
                .is_ok()
            {
                return;
            }
        }
    }

    let display_size = cx
        .primary_display()
        .map(|d| d.bounds().size)
        .unwrap_or_else(|| Size::new(px(1280.0), px(800.0)));
    let bounds = assistant_overlay_bounds(display_size);

    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: Some(TitlebarOptions {
            title: Some("Orqis Assistant".into()),
            appears_transparent: true,
            traffic_light_position: None,
        }),
        focus: false,
        show: true,
        kind: WindowKind::PopUp,
        is_movable: true,
        is_resizable: false,
        is_minimizable: false,
        window_decorations: Some(WindowDecorations::Client),
        app_id: Some("app.orqis.studio.assistant".to_string()),
        ..Default::default()
    };

    let open_task = cx.open_window(options, move |window, cx| {
        let overlay = cx.new(|cx| AssistantOverlayView::new(stores, cx));
        cx.new(|cx| Root::new(overlay, window, cx))
    });
    let slot = overlay_slot.clone();
    cx.spawn(async move |_| match open_task.await {
        Ok(handle) => {
            if let Ok(mut guard) = slot.lock() {
                *guard = Some(handle.into());
            }
        }
        Err(err) => {
            tracing::warn!("Failed to open AssistantOverlay window: {err:#}");
        }
    })
    .detach();
}

/// Close the floating `AssistantOverlay` window if open.
pub fn close_assistant_overlay(overlay_slot: &SharedOverlayHandle, cx: &mut App) {
    let handle = overlay_slot.lock().ok().and_then(|mut g| g.take());
    if let Some(h) = handle {
        let _ = h.update(cx, |_, window, _| {
            window.remove_window();
        });
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::{px, size, TestAppContext};
    use orqis_protocol::{
        ApprovalRequestView, FolderMode, Permission, RoutePlanSummary, RunStatus,
        SandboxStatusView, ToolGroupView, ToolLimits, ToolRootView, ToolsView,
    };
    use orqis_ui_kit::register_orqis_fonts;
    use serde_json::json;

    use super::*;
    use crate::stores::{LiveRun, NoopHostBridge, PageId, WorkspaceMode};

    fn make_test_stores(cx: &mut App) -> AppStores {
        let tmp = std::env::temp_dir().join("orqis-shell-test-prefs.json");
        std::env::set_var("ORQIS_UI_PREFS_PATH", &tmp);
        register_orqis_fonts(cx);
        AppStores::new(
            Some("http://127.0.0.1:18765".to_string()),
            Some(Arc::new(NoopHostBridge)),
            cx,
        )
    }

    #[gpui::test]
    fn studio_app_instantiates_and_renders_all_14_pages_banner_and_approval_dialog(
        cx: &mut TestAppContext,
    ) {
        cx.background_executor.allow_parking();
        let stores = cx.update(make_test_stores);
        let (_view, visual_cx) = cx.add_window_view(|_, cx| StudioApp::new(stores.clone(), cx));

        // Render every single one of the 14 PageIds.
        for page in PageId::ALL {
            visual_cx.update(|window, cx| {
                stores.app.update(cx, |app, cx| {
                    app.set_page(page, cx);
                });
                window.refresh();
                window.draw(cx).clear(cx);
            });
        }

        // Render OfflineBanner + ToastStack + active run dot on Sidebar.
        visual_cx.update(|window, cx| {
            stores.connection.update(cx, |conn, cx| {
                conn.status = ConnectionStatus::Disconnected;
                cx.notify();
            });
            stores.run.update(cx, |r, cx| {
                r.active_run_id = Some("run-1".to_string());
                r.runs.insert(
                    "run-1".to_string(),
                    LiveRun {
                        id: "run-1".to_string(),
                        title: "Quarterly audit".to_string(),
                        prompt: "Audit Q4".to_string(),
                        steps: Vec::new(),
                        status: RunStatus::Running,
                        elapsed: 1.5,
                        artifacts: Vec::new(),
                        started_at: "10:00".to_string(),
                        conversation_id: "conv-1".to_string(),
                        message_id: "msg-1".to_string(),
                        error: None,
                        final_output: String::new(),
                        created_ts: 1.0,
                        finished_ts: None,
                        plan_sec: Some(0.2),
                        estimate: Some(crate::stores::RouteEstimateView {
                            router: "adaptive".to_string(),
                            policy: "workflow".to_string(),
                            plan: RoutePlanSummary {
                                load_s: 0.0,
                                exec_s: 1.0,
                                total_s: 1.0,
                                switches: 0,
                                steps: Vec::new(),
                            },
                            baseline: RoutePlanSummary {
                                load_s: 0.0,
                                exec_s: 1.0,
                                total_s: 1.0,
                                switches: 0,
                                steps: Vec::new(),
                            },
                            baseline_label: "static".to_string(),
                            actual: None,
                        }),
                    },
                );
                cx.notify();
            });
            stores.app.update(cx, |app, cx| {
                app.toast_ok("Saved settings", cx);
                app.toast_error("Connection lost", cx);
            });
            window.refresh();
            window.draw(cx).clear(cx);
        });

        // Render ApprovalDialog with FIFO queue (workspace approval -> assistant approval).
        visual_cx.update(|window, cx| {
            stores.tools.update(cx, |t, cx| {
                t.info = Some(ToolsView {
                    groups: vec![ToolGroupView {
                        id: "filesystem".to_string(),
                        name: "Filesystem".to_string(),
                        description: "Read/write files".to_string(),
                        destructive: true,
                        sandboxed: false,
                        always_ask: false,
                        permission: Permission::Ask,
                        effective: Permission::Ask,
                        enabled: true,
                        tools: vec!["write_file".to_string()],
                    }],
                    roots: vec![ToolRootView {
                        path: "/tmp/orqis".to_string(),
                        mode: FolderMode::Readwrite,
                        label: "Scratch".to_string(),
                        builtin: true,
                        exists: true,
                        default: true,
                    }],
                    snapshot: true,
                    shell_allowlist: Vec::new(),
                    limits: ToolLimits::default(),
                    sandbox: SandboxStatusView {
                        ready: false,
                        path: "/tmp/sandbox".to_string(),
                        packages_wanted: Vec::new(),
                        setting_up: false,
                    },
                    approvals: Vec::new(),
                });
                t.approvals = vec![
                    ApprovalRequestView {
                        id: "ap-1".to_string(),
                        tool: "run_python".to_string(),
                        group: "filesystem".to_string(),
                        title: "Run analysis.py".to_string(),
                        detail: "print('hello')".to_string(),
                        context: json!({ "conversation_id": "conv-1" }),
                        created_at: 100.0,
                    },
                    ApprovalRequestView {
                        id: "ap-2".to_string(),
                        tool: "browser_click".to_string(),
                        group: "browser".to_string(),
                        title: "Click submit".to_string(),
                        detail: "button#submit".to_string(),
                        context: json!({ "conversation_id": "conv-2", "session_id": "sess-1" }),
                        created_at: 101.0,
                    },
                ];
                cx.notify();
            });
            window.refresh();
            window.draw(cx).clear(cx);
        });

        // Resolve first approval and verify FIFO advances cleanly.
        visual_cx.update(|window, cx| {
            let s = stores.clone();
            stores.tools.update(cx, |t, cx| {
                t.answer("ap-1".to_string(), true, false, &s, cx);
            });
            assert_eq!(stores.tools.read(cx).approvals.len(), 1);
            assert_eq!(stores.tools.read(cx).approvals[0].id, "ap-2");
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }

    #[gpui::test]
    fn sidebar_and_titlebar_helpers_match_contract(cx: &mut TestAppContext) {
        cx.background_executor.allow_parking();
        assert_eq!(
            engine_status_copy(ConnectionStatus::Connecting, None)
                .0
                .as_ref(),
            "Connecting…"
        );
        assert_eq!(
            engine_status_copy(ConnectionStatus::Live, Some("0.1.0"))
                .0
                .as_ref(),
            "Live · v0.1.0"
        );
        assert_eq!(
            engine_status_copy(ConnectionStatus::Disconnected, None)
                .0
                .as_ref(),
            "Engine offline"
        );

        let stores = cx.update(make_test_stores);
        let titlebar = TitleBar::new(stores.clone());

        cx.update(|cx| {
            stores
                .app
                .update(cx, |app, cx| app.set_page(PageId::Models, cx));
            assert_eq!(titlebar.breadcrumb_parts(cx), ("Models".into(), None));

            stores
                .app
                .update(cx, |app, cx| app.set_page(PageId::Workspace, cx));
            stores.connection.update(cx, |conn, cx| {
                conn.status = ConnectionStatus::Live;
                cx.notify();
            });
            stores.chat.update(cx, |c, cx| {
                c.title = "Quarterly analysis".to_string();
                cx.notify();
            });
            assert_eq!(
                titlebar.breadcrumb_parts(cx),
                ("Workspace".into(), Some("Quarterly analysis".into()))
            );

            stores.run.update(cx, |r, cx| {
                r.set_mode(WorkspaceMode::Autonomous, cx);
                r.active_run_id = Some("run-1".to_string());
                r.runs.insert(
                    "run-1".to_string(),
                    LiveRun {
                        id: "run-1".to_string(),
                        title: "Multi-agent brief".to_string(),
                        prompt: "Write brief".to_string(),
                        steps: Vec::new(),
                        status: RunStatus::Done,
                        elapsed: 2.0,
                        artifacts: Vec::new(),
                        started_at: "10:00".to_string(),
                        conversation_id: "conv-1".to_string(),
                        message_id: "msg-1".to_string(),
                        error: None,
                        final_output: String::new(),
                        created_ts: 1.0,
                        finished_ts: None,
                        plan_sec: None,
                        estimate: None,
                    },
                );
            });
            assert_eq!(
                titlebar.breadcrumb_parts(cx),
                ("Workspace".into(), Some("Multi-agent brief".into()))
            );
        });
    }

    #[test]
    fn overlay_bounds_positions_410x390_at_bottom_right_and_clamps() {
        let b = assistant_overlay_bounds(size(px(1920.0), px(1080.0)));
        assert_eq!(b.origin.x, px(1490.0));
        assert_eq!(b.origin.y, px(670.0));
        assert_eq!(b.size.width, px(410.0));
        assert_eq!(b.size.height, px(390.0));

        let small = assistant_overlay_bounds(size(px(320.0), px(240.0)));
        assert_eq!(small.origin.x, px(0.0));
        assert_eq!(small.origin.y, px(0.0));
    }
}
