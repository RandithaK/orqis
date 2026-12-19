use gpui::{
    div, prelude::FluentBuilder as _, px, App, FontWeight, InteractiveElement as _, IntoElement,
    ParentElement, Styled,
};
use orqis_ui_kit::{
    icon, Button, ButtonSize, Modal, OrqisIcon, OrqisTheme, ScrollableElement as _, FONT_MONO,
};

use crate::stores::{AppStores, PageId};

/// Global FIFO modal showing the oldest pending tool approval in `ToolsStore::approvals`.
#[derive(Clone)]
pub struct ApprovalDialog {
    stores: AppStores,
}

impl ApprovalDialog {
    pub fn new(stores: AppStores) -> Self {
        Self { stores }
    }

    pub fn render(&self, cx: &mut App) -> impl IntoElement {
        let tools = self.stores.tools.read(cx);
        let Some(req) = tools.approvals.first().cloned() else {
            return div().into_any_element();
        };
        let remaining = tools.approvals.len().saturating_sub(1);
        let group = tools
            .info
            .as_ref()
            .and_then(|info| info.groups.iter().find(|g| g.id == req.group))
            .cloned();

        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        let group_name = group
            .as_ref()
            .map(|g| g.name.clone())
            .unwrap_or_else(|| req.group.clone());
        let always_ask = group.as_ref().is_some_and(|g| g.always_ask);
        let has_session = req
            .context
            .get("session_id")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty());
        let has_conversation = req
            .context
            .get("conversation_id")
            .and_then(|v| v.as_str())
            .is_some_and(|s| !s.is_empty());
        let allow_always = !always_ask && !has_session;
        let is_code = req.tool == "run_python" || req.tool == "run_command";

        let subtitle = if remaining > 0 {
            format!("{group_name} · requested by an agent · {remaining} more waiting")
        } else {
            format!("{group_name} · requested by an agent")
        };

        let req_id_close = req.id.clone();
        let req_id_deny = req.id.clone();
        let req_id_always = req.id.clone();
        let req_id_once = req.id.clone();

        let stores_close = self.stores.clone();
        let stores_jump = self.stores.clone();
        let stores_deny = self.stores.clone();
        let stores_always = self.stores.clone();
        let stores_once = self.stores.clone();

        let jump_target = if has_session {
            PageId::Assistant
        } else {
            PageId::Workspace
        };

        let mut actions = div().mt_5().flex().flex_wrap().items_center().gap_2();
        if has_conversation {
            actions = actions.child(
                Button::new("approval-show-conversation")
                    .ghost()
                    .size(ButtonSize::Sm)
                    .label("Show conversation")
                    .on_click(move |_, _, cx| {
                        stores_jump.app.update(cx, |app, cx| {
                            app.set_page(jump_target, cx);
                        });
                    }),
            );
        }
        actions = actions
            .child(div().flex_1())
            .child(
                Button::new("approval-deny-btn")
                    .label("Deny")
                    .on_click(move |_, _, cx| {
                        let id = req_id_deny.clone();
                        let s = stores_deny.clone();
                        stores_deny.tools.update(cx, |t, cx| {
                            t.answer(id, false, false, &s, cx);
                        });
                    }),
            )
            .when(allow_always, |el| {
                el.child(
                    Button::new("approval-always-btn")
                        .label("Always allow")
                        .on_click(move |_, _, cx| {
                            let id = req_id_always.clone();
                            let s = stores_always.clone();
                            stores_always.tools.update(cx, |t, cx| {
                                t.answer(id, true, true, &s, cx);
                            });
                        }),
                )
            })
            .child(
                Button::new("approval-once-btn")
                    .primary()
                    .label("Allow once")
                    .on_click(move |_, _, cx| {
                        let id = req_id_once.clone();
                        let s = stores_once.clone();
                        stores_once.tools.update(cx, |t, cx| {
                            t.answer(id, true, false, &s, cx);
                        });
                    }),
            );

        let body = div()
            .p_5()
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .size(px(40.0))
                            .flex_shrink_0()
                            .items_center()
                            .justify_center()
                            .rounded(px(12.0))
                            .bg(theme.warn_soft)
                            .child(icon(OrqisIcon::ShieldAlert, px(20.0), theme.warn)),
                    )
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .text_size(px(15.0))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme.text)
                                    .child(req.title.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(theme.muted)
                                    .child(subtitle),
                            ),
                    ),
            )
            .when(!req.detail.trim().is_empty(), |el| {
                el.child(
                    div()
                        .id("approval-detail-scroll")
                        .mt_4()
                        .max_h(px(256.0))
                        .overflow_y_scrollbar()
                        .rounded(px(12.0))
                        .border_1()
                        .border_color(theme.border)
                        .bg(theme.surface_2)
                        .p_3()
                        .text_size(px(12.0))
                        .text_color(theme.text)
                        .when(is_code, |d| d.font_family(FONT_MONO))
                        .child(req.detail.clone()),
                )
            })
            .child(actions);

        Modal::new("global-approval-modal", true, "Allow this action?")
            .width(px(600.0))
            .on_close(move |_, cx| {
                let id = req_id_close.clone();
                let s = stores_close.clone();
                stores_close.tools.update(cx, |t, cx| {
                    t.answer(id, false, false, &s, cx);
                });
            })
            .child(body)
            .into_any_element()
    }
}
