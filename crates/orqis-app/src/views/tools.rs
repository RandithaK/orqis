use std::collections::HashSet;

use chrono::{DateTime, Local, TimeZone};
use gpui::{
    div, prelude::FluentBuilder as _, px, AppContext as _, Context, Entity, FontWeight,
    IntoElement, ParentElement, Render, SharedString, Styled, Subscription, Window,
};
use orqis_protocol::{FolderMode, Permission, ToolActivityView, ToolGroupView, ToolRootView};
use orqis_ui_kit::{
    Badge, BadgeTone, Button, ButtonSize, Card, CardHeader, Empty, IconButton, Input, InputEvent,
    InputState, OrqisIcon, OrqisTheme, PageContainer, PageHeader, ScrollableElement as _,
    Segmented, SegmentedOption, TabItem, Tabs, Toggle, FONT_MONO,
};
use serde_json::json;

use crate::stores::{AppStores, ConnectionStatus, ToolsStore};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ToolsTab {
    #[default]
    PermissionsAndRoots,
    Activity,
    PythonSandbox,
}

#[derive(Debug, Clone)]
struct TerminalLine {
    kind: TerminalLineKind,
    text: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum TerminalLineKind {
    Input,
    Output,
    Error,
}

pub struct ToolsView {
    stores: AppStores,
    tab: ToolsTab,
    add_root_mode: FolderMode,
    picking_folder: bool,
    expanded_activity: HashSet<String>,
    terminal_input: Option<Entity<InputState>>,
    terminal_lines: Vec<TerminalLine>,
    terminal_busy: bool,
    _subscriptions: Vec<Subscription>,
}

impl ToolsView {
    pub fn new(stores: AppStores, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.observe(&stores.tools, |_, _, cx| cx.notify()));
        subscriptions.push(cx.observe(&stores.connection, |this, _, cx| {
            if this.stores.connection.read(cx).status == ConnectionStatus::Live
                && this.stores.tools.read(cx).info.is_none()
            {
                let stores = this.stores.clone();
                this.stores.tools.update(cx, |t, cx| {
                    t.refresh(&stores, cx);
                    t.refresh_activity(&stores, cx);
                });
            }
            cx.notify();
        }));

        Self {
            stores,
            tab: ToolsTab::PermissionsAndRoots,
            add_root_mode: FolderMode::Read,
            picking_folder: false,
            expanded_activity: HashSet::new(),
            terminal_input: None,
            terminal_lines: vec![TerminalLine {
                kind: TerminalLineKind::Output,
                text: "Runs in your default workspace folder. Same rules as agents: allowlisted commands only, no pipes or chaining.".to_string(),
            }],
            terminal_busy: false,
            _subscriptions: subscriptions,
        }
    }

    fn ensure_terminal_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(existing) = &self.terminal_input {
            return existing.clone();
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx)
                .placeholder("Run allowlisted command (e.g. ls, pwd, python --version)…")
        });
        let sub = cx.subscribe_in(
            &input,
            window,
            |this, state, event: &InputEvent, window, cx| {
                if let InputEvent::PressEnter { .. } = event {
                    let cmd = state.read(cx).value().trim().to_string();
                    state.update(cx, |s, cx| {
                        s.set_value("", window, cx);
                    });
                    if !cmd.is_empty() && !this.terminal_busy {
                        this.run_terminal_command(cmd, cx);
                    }
                }
            },
        );
        self._subscriptions.push(sub);
        self.terminal_input = Some(input.clone());
        input
    }

    fn run_terminal_command(&mut self, cmd: String, cx: &mut Context<Self>) {
        if cmd == "clear" {
            self.terminal_lines.clear();
            cx.notify();
            return;
        }
        self.terminal_lines.push(TerminalLine {
            kind: TerminalLineKind::Input,
            text: cmd.clone(),
        });
        self.terminal_busy = true;
        cx.notify();

        let stores = self.stores.clone();
        cx.spawn(async move |this, cx| {
            let res = ToolsStore::run_tool(
                &stores,
                "run_command".to_string(),
                json!({ "command": cmd }),
            )
            .await;

            let _ = this.update(cx, |view, cx| {
                view.terminal_busy = false;
                match res {
                    Ok(resp) => {
                        let out = resp
                            .output
                            .as_ref()
                            .and_then(|v| v.get("output"))
                            .and_then(|v| v.as_str())
                            .map(|s| s.trim_end().to_string())
                            .filter(|s| !s.is_empty())
                            .or_else(|| resp.activity.error.clone())
                            .unwrap_or_else(|| "(no output)".to_string());
                        view.terminal_lines.push(TerminalLine {
                            kind: if resp.activity.status == "ok" {
                                TerminalLineKind::Output
                            } else {
                                TerminalLineKind::Error
                            },
                            text: out,
                        });
                    }
                    Err(e) => {
                        view.terminal_lines.push(TerminalLine {
                            kind: TerminalLineKind::Error,
                            text: e.to_string(),
                        });
                    }
                }
                if view.terminal_lines.len() > 200 {
                    let drop_n = view.terminal_lines.len() - 200;
                    view.terminal_lines.drain(0..drop_n);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn pick_and_add_root(&mut self, cx: &mut Context<Self>) {
        if self.picking_folder {
            return;
        }
        self.picking_folder = true;
        cx.notify();

        let mode = self.add_root_mode;
        let stores = self.stores.clone();
        let fut = stores.bridge.pick_folder();
        cx.spawn(async move |this, cx| {
            let picked = fut.await;
            let _ = this.update(cx, |view, cx| {
                view.picking_folder = false;
                if let Some(path) = picked {
                    let stores_inner = view.stores.clone();
                    view.stores.tools.update(cx, |t, cx| {
                        t.add_root(path, mode, &stores_inner, cx);
                    });
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn render_tabs(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let entity = cx.entity().clone();
        Tabs::new(
            "tools-tabs",
            vec![
                TabItem::new(ToolsTab::PermissionsAndRoots, "Permissions & Roots"),
                TabItem::new(ToolsTab::Activity, "Activity"),
                TabItem::new(ToolsTab::PythonSandbox, "Python Sandbox"),
            ],
            self.tab,
        )
        .mb_5()
        .on_change(move |next, _, cx| {
            entity.update(cx, |view, cx| {
                view.tab = next;
                cx.notify();
            });
        })
    }

    fn render_permissions_tab(
        &mut self,
        theme: &OrqisTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let tools_store = self.stores.tools.read(cx);
        let Some(info) = tools_store.info.clone() else {
            return Card::new()
                .child(
                    Empty::new(
                        OrqisIcon::ShieldCheck,
                        if self.stores.connection.read(cx).is_live() {
                            "Loading tools configuration…"
                        } else {
                            "Waiting for Orqis engine"
                        },
                    )
                    .hint("Tool permissions, workspace roots, and safety settings load once the engine is connected."),
                )
                .into_any_element();
        };
        let approvals = tools_store.approvals.clone();

        let permissions_card = self.render_tool_groups_card(&info.groups, theme, cx);
        let roots_card = self.render_roots_card(&info.roots, theme, cx);
        let safety_card = self.render_safety_card(info.snapshot, theme, cx);
        let terminal_card = self.render_terminal_card(&info.shell_allowlist, theme, window, cx);

        div()
            .flex()
            .flex_col()
            .gap_5()
            .when(!approvals.is_empty(), |el| {
                el.child(self.render_pending_approvals(&approvals, theme, cx))
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_start()
                    .gap_5()
                    .child(div().min_w(px(500.0)).flex_1().child(permissions_card))
                    .child(
                        div()
                            .min_w(px(320.0))
                            .flex_1()
                            .flex()
                            .flex_col()
                            .gap_5()
                            .child(roots_card)
                            .child(safety_card),
                    ),
            )
            .child(terminal_card)
            .into_any_element()
    }

    fn render_pending_approvals(
        &self,
        approvals: &[orqis_protocol::ApprovalRequestView],
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut card = Card::new().border_color(theme.warn.opacity(0.45)).child(
            CardHeader::new("Pending tool approvals")
                .icon(OrqisIcon::Hand)
                .subtitle("Agents are waiting for your decision")
                .action(Badge::new(format!("{} waiting", approvals.len())).tone(BadgeTone::Amber)),
        );

        let mut list = div().flex().flex_col().gap_2().px_5().pb_4().pt_3();
        for ap in approvals {
            let id_allow = ap.id.clone();
            let id_remember = ap.id.clone();
            let id_deny = ap.id.clone();
            let stores_allow = self.stores.clone();
            let stores_rem = self.stores.clone();
            let stores_deny = self.stores.clone();

            list = list.child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.surface_2)
                    .px_4()
                    .py_3()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_size(px(13.5))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.text)
                                            .child(ap.title.clone()),
                                    )
                                    .child(Badge::new(ap.group.clone()).tone(BadgeTone::Gray)),
                            )
                            .child(
                                div()
                                    .mt_1()
                                    .text_size(px(12.0))
                                    .text_color(theme.muted)
                                    .child(ap.detail.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new(SharedString::from(format!("ap-deny-{}", ap.id)))
                                    .danger()
                                    .size(ButtonSize::Sm)
                                    .label("Deny")
                                    .on_click(move |_, _, cx| {
                                        let s = stores_deny.clone();
                                        let id = id_deny.clone();
                                        stores_deny.tools.update(cx, |t, cx| {
                                            t.answer(id, false, false, &s, cx);
                                        });
                                    }),
                            )
                            .child(
                                Button::new(SharedString::from(format!("ap-allow-{}", ap.id)))
                                    .primary()
                                    .size(ButtonSize::Sm)
                                    .label("Allow once")
                                    .on_click(move |_, _, cx| {
                                        let s = stores_allow.clone();
                                        let id = id_allow.clone();
                                        stores_allow.tools.update(cx, |t, cx| {
                                            t.answer(id, true, false, &s, cx);
                                        });
                                    }),
                            )
                            .child(
                                Button::new(SharedString::from(format!("ap-rem-{}", ap.id)))
                                    .soft()
                                    .size(ButtonSize::Sm)
                                    .label("Always allow")
                                    .on_click(move |_, _, cx| {
                                        let s = stores_rem.clone();
                                        let id = id_remember.clone();
                                        stores_rem.tools.update(cx, |t, cx| {
                                            t.answer(id, true, true, &s, cx);
                                        });
                                    }),
                            ),
                    ),
            );
        }
        let _ = cx;
        card = card.child(list);
        card
    }

    fn render_tool_groups_card(
        &self,
        groups: &[ToolGroupView],
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut list = div().flex().flex_col().px_5().pb_3().pt_2();
        for (ix, g) in groups.iter().enumerate() {
            let gid_perm = g.id.clone();
            let gid_toggle = g.id.clone();
            let stores_perm = self.stores.clone();
            let stores_toggle = self.stores.clone();

            let mut row = div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap_4()
                .py(px(14.0))
                .when(ix > 0, |el| el.border_t_1().border_color(theme.border))
                .when(!g.enabled, |el| el.opacity(0.55));

            let mut tool_chips = div().mt(px(6.0)).flex().flex_wrap().gap_1();
            for tool_name in &g.tools {
                tool_chips = tool_chips.child(
                    div()
                        .rounded(px(6.0))
                        .bg(theme.surface_2)
                        .px(px(6.0))
                        .py(px(2.0))
                        .font_family(FONT_MONO)
                        .text_size(px(11.0))
                        .text_color(theme.muted)
                        .child(tool_name.clone()),
                );
            }

            let left = div()
                .min_w(px(220.0))
                .flex_1()
                .child(
                    div()
                        .flex()
                        .flex_wrap()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .text_size(px(13.5))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text)
                                .child(g.name.clone()),
                        )
                        .when(g.sandboxed, |el| {
                            el.child(Badge::new("Separate process").tone(BadgeTone::Blue))
                        })
                        .when(g.destructive, |el| {
                            el.child(Badge::new("Can change things").tone(BadgeTone::Red))
                        })
                        .when(g.always_ask, |el| {
                            el.child(Badge::new("Always asks").tone(BadgeTone::Amber))
                        }),
                )
                .child(
                    div()
                        .mt(px(2.0))
                        .text_size(px(12.5))
                        .text_color(theme.muted)
                        .child(g.description.clone()),
                )
                .child(tool_chips);

            let seg = Segmented::new(
                SharedString::from(format!("tool-perm-{}", g.id)),
                vec![
                    SegmentedOption::new(Permission::Allow, "Allow"),
                    SegmentedOption::new(Permission::Ask, "Ask"),
                    SegmentedOption::new(Permission::Deny, "Deny"),
                ],
                g.permission,
            )
            .size(ButtonSize::Sm)
            .on_change(move |perm, _, cx| {
                let s = stores_perm.clone();
                let id = gid_perm.clone();
                stores_perm.tools.update(cx, |t, cx| {
                    t.set_group(id, Some(perm), None, &s, cx);
                });
            });

            let toggle = Toggle::new(SharedString::from(format!("tool-en-{}", g.id)), g.enabled)
                .on_change(move |enabled, _, cx| {
                    let s = stores_toggle.clone();
                    let id = gid_toggle.clone();
                    stores_toggle.tools.update(cx, |t, cx| {
                        t.set_group(id, None, Some(enabled), &s, cx);
                    });
                });

            row = row
                .child(left)
                .child(div().flex().items_center().gap_3().child(seg).child(toggle));
            list = list.child(row);
        }

        let _ = cx;
        Card::new()
            .child(
                CardHeader::new("Tool permissions")
                    .icon(OrqisIcon::ShieldCheck)
                    .subtitle("Allow runs without asking · Ask pauses for your approval · Deny hides the tool from agents"),
            )
            .child(list)
    }

    fn render_roots_card(
        &self,
        roots: &[ToolRootView],
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let mut list = div().flex().flex_col().gap_2().px_5().pb_3().pt_3();

        for (ix, r) in roots.iter().enumerate() {
            let open_path = r.path.clone();
            let bridge_open = self.stores.bridge.clone();
            let stores_open = self.stores.clone();

            let remove_path = r.path.clone();
            let stores_remove = self.stores.clone();

            let mode_path = r.path.clone();
            let stores_mode = self.stores.clone();

            let mut item = div()
                .rounded(px(12.0))
                .border_1()
                .border_color(theme.border)
                .px_3()
                .py(px(10.0))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text)
                                .child(r.label.clone()),
                        )
                        .when(r.default, |el| {
                            el.child(Badge::new("default").tone(BadgeTone::Green))
                        })
                        .when(r.builtin, |el| {
                            el.child(Badge::new("builtin").tone(BadgeTone::Gray))
                        })
                        .when(!r.exists, |el| {
                            el.child(Badge::new("missing").tone(BadgeTone::Red))
                        })
                        .child(
                            IconButton::new(
                                SharedString::from(format!("root-open-{ix}")),
                                OrqisIcon::FolderOpen,
                            )
                            .on_click(move |_, _, cx| {
                                if let Err(err) = bridge_open.open_path(&open_path) {
                                    stores_open.app.update(cx, |a, cx| a.toast_error(err, cx));
                                }
                            }),
                        )
                        .when(!r.builtin, |el| {
                            el.child(
                                IconButton::new(
                                    SharedString::from(format!("root-rm-{ix}")),
                                    OrqisIcon::Trash2,
                                )
                                .color(theme.muted)
                                .on_click(move |_, _, cx| {
                                    let s = stores_remove.clone();
                                    let p = remove_path.clone();
                                    stores_remove.tools.update(cx, |t, cx| {
                                        t.remove_root(p, &s, cx);
                                    });
                                }),
                            )
                        }),
                )
                .child(
                    div()
                        .mt(px(2.0))
                        .truncate()
                        .font_family(FONT_MONO)
                        .text_size(px(11.0))
                        .text_color(theme.muted)
                        .child(r.path.clone()),
                );

            if r.builtin {
                item = item.child(
                    div()
                        .mt_1()
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap_2()
                        .child(div().text_size(px(11.5)).text_color(theme.faint).child(
                            "Orqis's own working folder, used when no other folder is connected.",
                        ))
                        .child(
                            Badge::new(if r.mode == FolderMode::Readwrite {
                                "Read & write"
                            } else {
                                "Read only"
                            })
                            .tone(BadgeTone::Gray),
                        ),
                );
            } else {
                item = item.child(
                    div().mt_2().flex().items_center().justify_between().child(
                        Segmented::new(
                            SharedString::from(format!("root-mode-{ix}")),
                            vec![
                                SegmentedOption::new(FolderMode::Read, "Read"),
                                SegmentedOption::new(FolderMode::Readwrite, "ReadWrite"),
                            ],
                            r.mode,
                        )
                        .size(ButtonSize::Sm)
                        .on_change(move |mode, _, cx| {
                            let s = stores_mode.clone();
                            let p = mode_path.clone();
                            stores_mode.tools.update(cx, |t, cx| {
                                t.add_root(p, mode, &s, cx);
                            });
                        }),
                    ),
                );
            }

            list = list.child(item);
        }

        let entity_mode = cx.entity().clone();
        let entity_pick = cx.entity().clone();

        Card::new()
            .child(
                CardHeader::new("Workspace folders")
                    .icon(OrqisIcon::FolderLock)
                    .subtitle("Agents can't touch anything outside these"),
            )
            .child(list)
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_5()
                    .pb_5()
                    .pt_1()
                    .child(
                        Segmented::new(
                            "add-root-mode",
                            vec![
                                SegmentedOption::new(FolderMode::Read, "Read"),
                                SegmentedOption::new(FolderMode::Readwrite, "ReadWrite"),
                            ],
                            self.add_root_mode,
                        )
                        .size(ButtonSize::Sm)
                        .on_change(move |mode, _, cx| {
                            entity_mode.update(cx, |view, cx| {
                                view.add_root_mode = mode;
                                cx.notify();
                            });
                        }),
                    )
                    .child(
                        Button::new("add-root-folder")
                            .size(ButtonSize::Sm)
                            .icon(OrqisIcon::FolderPlus)
                            .label(if self.picking_folder {
                                "Choosing…"
                            } else {
                                "+ Add Folder"
                            })
                            .disabled(self.picking_folder)
                            .on_click(move |_, _, cx| {
                                entity_pick.update(cx, |view, cx| {
                                    view.pick_and_add_root(cx);
                                });
                            }),
                    ),
            )
    }

    fn render_safety_card(
        &self,
        snapshot: bool,
        theme: &OrqisTheme,
        _cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let stores_snap = self.stores.clone();

        Card::new()
            .child(CardHeader::new("Safety").icon(OrqisIcon::Lock))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_4()
                    .px_5()
                    .pb_5()
                    .pt_4()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.text)
                                            .child("Snapshot before edits"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(theme.muted)
                                            .child("Keep a copy of files before agents edit or delete them"),
                                    ),
                            )
                            .child(Toggle::new("tools-snapshot-toggle", snapshot).on_change(
                                move |val, _, cx| {
                                    let s = stores_snap.clone();
                                    stores_snap.tools.update(cx, |t, cx| {
                                        t.set_snapshot(val, &s, cx);
                                    });
                                },
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_3()
                            .child(
                                div()
                                    .flex_1()
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .font_weight(FontWeight::MEDIUM)
                                            .text_color(theme.text)
                                            .child("Deleting always asks"),
                                    )
                                    .child(
                                        div()
                                            .text_size(px(12.0))
                                            .text_color(theme.muted)
                                            .child("Can't be turned off"),
                                    ),
                            )
                            .child(Toggle::new("tools-delete-always-asks", true).disabled(true)),
                    )
                    .child(
                        div()
                            .rounded(px(12.0))
                            .bg(theme.warn_soft)
                            .px_3()
                            .py(px(10.0))
                            .text_size(px(12.0))
                            .text_color(theme.warn)
                            .child(
                                "Python and terminal commands run as separate processes with time limits, inside a connected folder. That is not a security sandbox: code can still reach the network and local files your account can access. Use \"Ask\" if you want to review code first.",
                            ),
                    ),
            )
    }

    fn render_terminal_card(
        &mut self,
        allowlist: &[String],
        theme: &OrqisTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let input_state = self.ensure_terminal_input(window, cx);
        let subtitle = if allowlist.is_empty() {
            "Allowlisted shell commands".to_string()
        } else {
            format!("Allowed: {}", allowlist.join(", "))
        };
        let entity_run = cx.entity().clone();
        let input_for_run = input_state.clone();
        let busy = self.terminal_busy;

        let mut log_el = div()
            .flex()
            .flex_col()
            .gap_1()
            .h(px(200.0))
            .overflow_y_scrollbar()
            .rounded(px(12.0))
            .bg(theme.code_bg)
            .p_4()
            .font_family(FONT_MONO)
            .text_size(px(12.5))
            .line_height(px(19.0));

        for line in &self.terminal_lines {
            match line.kind {
                TerminalLineKind::Input => {
                    log_el = log_el.child(
                        div()
                            .flex()
                            .gap_2()
                            .text_color(theme.code_text)
                            .child(div().text_color(theme.brand).child("orqis>"))
                            .child(line.text.clone()),
                    );
                }
                TerminalLineKind::Output => {
                    log_el =
                        log_el.child(div().text_color(theme.code_text).child(line.text.clone()));
                }
                TerminalLineKind::Error => {
                    log_el = log_el.child(div().text_color(theme.warn).child(line.text.clone()));
                }
            }
        }

        Card::new()
            .child(
                CardHeader::new("Terminal")
                    .icon(OrqisIcon::SquareTerminal)
                    .subtitle(subtitle),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_3()
                    .px_5()
                    .pb_5()
                    .pt_3()
                    .child(log_el)
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .flex_1()
                                    .child(Input::new(&input_state).cleanable(true).disabled(busy)),
                            )
                            .child(
                                Button::new("tools-terminal-run")
                                    .primary()
                                    .size(ButtonSize::Sm)
                                    .icon(OrqisIcon::Play)
                                    .label(if busy { "Running…" } else { "Run" })
                                    .disabled(busy)
                                    .on_click(move |_, window, cx| {
                                        let cmd = input_for_run.read(cx).value().trim().to_string();
                                        input_for_run.update(cx, |s, cx| {
                                            s.set_value("", window, cx);
                                        });
                                        if !cmd.is_empty() {
                                            entity_run.update(cx, |view, cx| {
                                                view.run_terminal_command(cmd, cx);
                                            });
                                        }
                                    }),
                            ),
                    ),
            )
    }

    fn render_activity_tab(&self, theme: &OrqisTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let activity = self.stores.tools.read(cx).activity.clone();
        let stores_refresh = self.stores.clone();

        let mut card = Card::new().child(
            CardHeader::new("Activity")
                .icon(OrqisIcon::Activity)
                .subtitle("Every tool call since the engine started")
                .action(
                    Button::new("tools-activity-refresh")
                        .ghost()
                        .size(ButtonSize::Sm)
                        .icon(OrqisIcon::RefreshCw)
                        .label("Refresh")
                        .on_click(move |_, _, cx| {
                            let s = stores_refresh.clone();
                            stores_refresh.tools.update(cx, |t, cx| {
                                t.refresh_activity(&s, cx);
                            });
                        }),
                ),
        );

        if activity.is_empty() {
            card = card.child(Empty::new(OrqisIcon::Activity, "No tool calls yet").hint(
                "Ask something in the Workspace with Tools on, or run a command in the Terminal.",
            ));
            return card;
        }

        let mut list = div().flex().flex_col().px_5().pb_3().pt_2();
        for (ix, item) in activity.iter().take(50).enumerate() {
            list = list.child(self.render_activity_row(ix, item, theme, cx));
        }

        card.child(list)
    }

    fn render_activity_row(
        &self,
        ix: usize,
        item: &ToolActivityView,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let (status_label, status_tone) = match item.status.as_str() {
            "ok" => ("Done", BadgeTone::Green),
            "error" => ("Failed", BadgeTone::Red),
            _ => ("Not allowed", BadgeTone::Gray),
        };
        let is_expanded = self.expanded_activity.contains(&item.id);
        let toggle_id = item.id.clone();
        let entity_toggle = cx.entity().clone();
        let duration = format!("{:.1}s", item.duration_ms as f64 / 1000.0);
        let time_str = format_hms(item.started_at);

        let mut row = div()
            .flex()
            .flex_col()
            .gap_2()
            .py(px(10.0))
            .when(ix > 0, |el| el.border_t_1().border_color(theme.border));

        let mut header = div()
            .flex()
            .flex_wrap()
            .items_center()
            .gap_3()
            .child(
                IconButton::new(
                    SharedString::from(format!("act-exp-{ix}")),
                    if is_expanded {
                        OrqisIcon::ChevronDown
                    } else {
                        OrqisIcon::ChevronRight
                    },
                )
                .on_click(move |_, _, cx| {
                    entity_toggle.update(cx, |view, cx| {
                        if !view.expanded_activity.remove(&toggle_id) {
                            view.expanded_activity.insert(toggle_id.clone());
                        }
                        cx.notify();
                    });
                }),
            )
            .child(
                div()
                    .w(px(72.0))
                    .flex_shrink_0()
                    .font_family(FONT_MONO)
                    .text_size(px(11.5))
                    .text_color(theme.faint)
                    .child(time_str),
            )
            .child(
                div()
                    .min_w(px(160.0))
                    .flex_1()
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(13.0))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text)
                                    .child(item.title.clone()),
                            )
                            .child(Badge::new(item.group.clone()).tone(BadgeTone::Gray)),
                    )
                    .when_some(item.error.clone(), |el, err| {
                        el.child(
                            div()
                                .mt(px(2.0))
                                .text_size(px(12.0))
                                .text_color(theme.danger)
                                .child(err),
                        )
                    }),
            )
            .when_some(item.approval.clone(), |el, ap| {
                let txt = if ap == "auto" {
                    "allowed".to_string()
                } else {
                    ap
                };
                el.child(div().text_size(px(11.5)).text_color(theme.faint).child(txt))
            })
            .child(
                div()
                    .w(px(48.0))
                    .text_right()
                    .font_family(FONT_MONO)
                    .text_size(px(12.0))
                    .text_color(theme.faint)
                    .child(duration),
            )
            .child(Badge::new(status_label).tone(status_tone));

        if let Some(snap) = item.snapshot.clone() {
            let stores_restore = self.stores.clone();
            header = header.child(
                Button::new(SharedString::from(format!("act-restore-{ix}")))
                    .ghost()
                    .size(ButtonSize::Sm)
                    .icon(OrqisIcon::RotateCcw)
                    .label("Restore Snapshot")
                    .on_click(move |_, _, cx| {
                        let s = stores_restore.clone();
                        let snap_id = snap.clone();
                        stores_restore.tools.update(cx, |t, cx| {
                            t.restore(snap_id, &s, cx);
                        });
                    }),
            );
        }

        row = row.child(header);

        if !item.files_abs.is_empty() {
            let mut files_row = div().flex().flex_wrap().gap_2().pl(px(44.0));
            for (fix, abs_path) in item.files_abs.iter().enumerate() {
                let label = item
                    .files
                    .get(fix)
                    .cloned()
                    .unwrap_or_else(|| abs_path.clone());
                let open_path = abs_path.clone();
                let show_path = abs_path.clone();
                let bridge_open = self.stores.bridge.clone();
                let bridge_show = self.stores.bridge.clone();
                let stores_open = self.stores.clone();
                let stores_show = self.stores.clone();

                files_row = files_row.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1()
                        .rounded(px(8.0))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.surface_2)
                        .px_2()
                        .py_1()
                        .child(
                            div()
                                .max_w(px(260.0))
                                .truncate()
                                .font_family(FONT_MONO)
                                .text_size(px(11.5))
                                .text_color(theme.text)
                                .child(label),
                        )
                        .child(
                            IconButton::new(
                                SharedString::from(format!("act-file-open-{ix}-{fix}")),
                                OrqisIcon::ExternalLink,
                            )
                            .on_click(move |_, _, cx| {
                                if let Err(err) = bridge_open.open_path(&open_path) {
                                    stores_open.app.update(cx, |a, cx| a.toast_error(err, cx));
                                }
                            }),
                        )
                        .child(
                            IconButton::new(
                                SharedString::from(format!("act-file-show-{ix}-{fix}")),
                                OrqisIcon::FolderOpen,
                            )
                            .on_click(move |_, _, cx| {
                                if let Err(err) = bridge_show.show_in_folder(&show_path) {
                                    stores_show.app.update(cx, |a, cx| a.toast_error(err, cx));
                                }
                            }),
                        ),
                );
            }
            row = row.child(files_row);
        }

        if is_expanded && !item.preview.trim().is_empty() {
            row = row.child(
                div()
                    .ml(px(44.0))
                    .max_h(px(200.0))
                    .overflow_y_scrollbar()
                    .rounded(px(8.0))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.surface_2)
                    .p_3()
                    .font_family(FONT_MONO)
                    .text_size(px(11.5))
                    .text_color(theme.text)
                    .child(item.preview.clone()),
            );
        } else if !item.preview.trim().is_empty() {
            row = row.child(
                div()
                    .pl(px(44.0))
                    .truncate()
                    .text_size(px(12.0))
                    .text_color(theme.muted)
                    .child(item.preview.clone()),
            );
        }

        row
    }

    fn render_sandbox_tab(&self, theme: &OrqisTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let tools_store = self.stores.tools.read(cx);
        let Some(info) = tools_store.info.clone() else {
            return Card::new()
                .child(
                    Empty::new(OrqisIcon::Package, "Python sandbox status unavailable").hint(
                        "Connect to the Orqis engine to inspect or set up the Python sandbox.",
                    ),
                )
                .into_any_element();
        };

        let sandbox = info.sandbox;
        let sandbox_log = tools_store.sandbox_log.clone();
        let stores_setup = self.stores.clone();

        let (badge_label, badge_tone) = if sandbox.setting_up {
            ("Setting up…", BadgeTone::Blue)
        } else if sandbox.ready {
            ("Ready", BadgeTone::Green)
        } else {
            ("Setup needed", BadgeTone::Amber)
        };

        let mut pkg_chips = div().flex().flex_wrap().gap_2();
        for pkg in &sandbox.packages_wanted {
            pkg_chips = pkg_chips.child(Badge::new(pkg.clone()).tone(BadgeTone::Gray));
        }

        let btn_label = if sandbox.setting_up {
            "Setting up…"
        } else {
            "Setup / Repair Sandbox"
        };

        let mut body = div()
            .flex()
            .flex_col()
            .gap_4()
            .px_5()
            .pb_5()
            .pt_4()
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .child("Environment path"),
                    )
                    .child(
                        div()
                            .rounded(px(8.0))
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.surface_2)
                            .px_3()
                            .py_2()
                            .font_family(FONT_MONO)
                            .text_size(px(12.0))
                            .text_color(theme.text)
                            .child(sandbox.path.clone()),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(12.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .child("Wanted packages"),
                    )
                    .child(pkg_chips),
            )
            .child(
                div().flex().items_center().gap_3().child(
                    Button::new("tools-sandbox-setup")
                        .primary()
                        .size(ButtonSize::Md)
                        .icon(OrqisIcon::Code2)
                        .label(btn_label)
                        .disabled(sandbox.setting_up)
                        .on_click(move |_, _, cx| {
                            let s = stores_setup.clone();
                            stores_setup.tools.update(cx, |t, cx| {
                                t.setup_sandbox(&s, cx);
                            });
                        }),
                ),
            );

        if !sandbox_log.is_empty() {
            let tail: Vec<String> = sandbox_log.iter().rev().take(60).rev().cloned().collect();
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap_1()
                    .child(
                        div()
                            .text_size(px(12.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.muted)
                            .child("Setup output"),
                    )
                    .child(
                        div()
                            .max_h(px(260.0))
                            .overflow_y_scrollbar()
                            .rounded(px(12.0))
                            .bg(theme.code_bg)
                            .p_4()
                            .font_family(FONT_MONO)
                            .text_size(px(11.5))
                            .line_height(px(18.0))
                            .text_color(theme.code_text)
                            .child(tail.join("\n")),
                    ),
            );
        }

        Card::new()
            .child(
                CardHeader::new("Python sandbox")
                    .icon(OrqisIcon::Package)
                    .subtitle(if sandbox.ready {
                        "Isolated virtual environment is ready"
                    } else {
                        "Isolated virtual environment for Python data & script tools"
                    })
                    .action(Badge::new(badge_label).tone(badge_tone)),
            )
            .child(body)
            .into_any_element()
    }
}

impl Render for ToolsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();

        let body = match self.tab {
            ToolsTab::PermissionsAndRoots => self
                .render_permissions_tab(&theme, window, cx)
                .into_any_element(),
            ToolsTab::Activity => self.render_activity_tab(&theme, cx).into_any_element(),
            ToolsTab::PythonSandbox => self.render_sandbox_tab(&theme, cx).into_any_element(),
        };

        PageContainer::new()
            .child(PageHeader::new("Tools & permissions").subtitle(
                "What agents may do on this computer, where, and when they must ask you first.",
            ))
            .child(self.render_tabs(cx))
            .child(body)
    }
}

fn format_hms(ts_secs: f64) -> String {
    let secs = ts_secs.floor() as i64;
    let nanos = ((ts_secs - (secs as f64)).clamp(0.0, 0.999999) * 1_000_000_000.0) as u32;
    let dt: DateTime<Local> = match Local.timestamp_opt(secs, nanos).single() {
        Some(dt) => dt,
        None => Local::now(),
    };
    dt.format("%H:%M:%S").to_string()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::TestAppContext;
    use orqis_protocol::{
        FolderMode, Permission, SandboxStatusView, ToolActivityView, ToolGroupView, ToolLimits,
        ToolRootView, ToolsView as ToolsProtocolView,
    };
    use orqis_ui_kit::register_orqis_fonts;

    use super::*;
    use crate::stores::NoopHostBridge;

    #[gpui::test]
    fn tools_view_renders_all_tabs_with_populated_store(cx: &mut TestAppContext) {
        cx.background_executor.allow_parking();
        let tmp = std::env::temp_dir().join("orqis-tools-view-test-prefs.json");
        std::env::set_var("ORQIS_UI_PREFS_PATH", &tmp);

        let stores = cx.update(|cx| {
            register_orqis_fonts(cx);
            let stores = AppStores::new(
                Some("http://127.0.0.1:18765".to_string()),
                Some(Arc::new(NoopHostBridge)),
                cx,
            );
            stores.tools.update(cx, |t, cx| {
                t.info = Some(ToolsProtocolView {
                    groups: vec![ToolGroupView {
                        id: "filesystem".to_string(),
                        name: "Filesystem".to_string(),
                        description: "Read and write files".to_string(),
                        destructive: true,
                        sandboxed: false,
                        always_ask: true,
                        permission: Permission::Ask,
                        effective: Permission::Ask,
                        enabled: true,
                        tools: vec!["read_file".to_string(), "write_file".to_string()],
                    }],
                    roots: vec![
                        ToolRootView {
                            path: "/tmp/orqis-work".to_string(),
                            mode: FolderMode::Readwrite,
                            label: "Workspace".to_string(),
                            builtin: true,
                            exists: true,
                            default: true,
                        },
                        ToolRootView {
                            path: "/tmp/extra".to_string(),
                            mode: FolderMode::Read,
                            label: "Extra".to_string(),
                            builtin: false,
                            exists: false,
                            default: false,
                        },
                    ],
                    snapshot: true,
                    shell_allowlist: vec!["ls".to_string(), "pwd".to_string()],
                    limits: ToolLimits::default(),
                    sandbox: SandboxStatusView {
                        ready: false,
                        path: "/tmp/sandbox".to_string(),
                        packages_wanted: vec!["numpy".to_string(), "pandas".to_string()],
                        setting_up: false,
                    },
                    approvals: Vec::new(),
                });
                t.activity = vec![ToolActivityView {
                    id: "act-1".to_string(),
                    name: "write_file".to_string(),
                    group: "filesystem".to_string(),
                    title: "Write report.md".to_string(),
                    status: "ok".to_string(),
                    error: None,
                    preview: "Saved 128 bytes".to_string(),
                    duration_ms: 42,
                    snapshot: Some("snap-1".to_string()),
                    files: vec!["report.md".to_string()],
                    files_abs: vec!["/tmp/orqis-work/report.md".to_string()],
                    approval: Some("auto".to_string()),
                    started_at: 1_700_000_000.0,
                }];
                t.sandbox_log = vec!["Creating venv...".to_string()];
                cx.notify();
            });
            stores
        });

        let (view, visual_cx) = cx.add_window_view(|_, cx| ToolsView::new(stores, cx));
        visual_cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });

        visual_cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.tab = ToolsTab::Activity;
                cx.notify();
            });
            window.refresh();
            window.draw(cx).clear(cx);
        });

        visual_cx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.tab = ToolsTab::PythonSandbox;
                cx.notify();
            });
            window.refresh();
            window.draw(cx).clear(cx);
        });
    }
}
