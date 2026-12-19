use gpui::Context;
use orqis_protocol::{
    ApprovalRequestView, ApprovalResolveBody, ApprovalResolveResponse, FolderMode, Permission,
    SandboxSetupResponse, SnapshotRestoreBody, SnapshotRestoreResponse, ToolActivityView,
    ToolGroupPatch, ToolRootAddBody, ToolRunBody, ToolRunResponse, ToolsActivityResponse,
    ToolsSettingsPatch, ToolsView,
};
use serde_json::Value;

use super::client::{ApiError, EngineClient};
use super::AppStores;

pub const TOOL_ACTIVITY_CAP: usize = 200;
pub const SANDBOX_LOG_CAP: usize = 200;

pub struct ToolsStore {
    pub info: Option<ToolsView>,
    pub activity: Vec<ToolActivityView>,
    pub approvals: Vec<ApprovalRequestView>,
    pub sandbox_log: Vec<String>,
}

impl Default for ToolsStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ToolsStore {
    pub fn new() -> Self {
        Self {
            info: None,
            activity: Vec::new(),
            approvals: Vec::new(),
            sandbox_log: Vec::new(),
        }
    }

    pub fn refresh(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        let client = stores.client.clone();
        cx.spawn(
            async move |this, cx| match client.get::<ToolsView>("/api/tools").await {
                Ok(info) => {
                    let _ = this.update(cx, |store, cx| {
                        store.approvals = info.approvals.clone();
                        store.info = Some(info);
                        cx.notify();
                    });
                }
                Err(e) => {
                    tracing::warn!("Could not load tools: {e}");
                }
            },
        )
        .detach();
    }

    pub fn refresh_activity(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        let client = stores.client.clone();
        cx.spawn(async move |this, cx| {
            match client
                .get::<ToolsActivityResponse>("/api/tools/activity")
                .await
            {
                Ok(resp) => {
                    let _ = this.update(cx, |store, cx| {
                        let mut list = resp.activity;
                        list.truncate(TOOL_ACTIVITY_CAP);
                        store.activity = list;
                        cx.notify();
                    });
                }
                Err(e) => {
                    tracing::warn!("Could not load tool activity: {e}");
                }
            }
        })
        .detach();
    }

    pub fn set_group(
        &mut self,
        id: String,
        permission: Option<Permission>,
        enabled: Option<bool>,
        stores: &AppStores,
        cx: &mut Context<Self>,
    ) {
        let stores_clone = stores.clone();
        let patch = ToolGroupPatch {
            permission,
            enabled,
        };
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .put::<ToolsView, _>(&format!("/api/tools/groups/{id}"), &patch)
                .await
            {
                Ok(info) => {
                    let _ = this.update(cx, |store, cx| {
                        store.info = Some(info);
                        cx.notify();
                    });
                }
                Err(e) => {
                    let msg = e.to_string();
                    stores_clone.app.update(cx, |app, cx| {
                        app.toast_error(msg, cx);
                    });
                }
            }
        })
        .detach();
    }

    pub fn add_root(
        &mut self,
        path: String,
        mode: FolderMode,
        stores: &AppStores,
        cx: &mut Context<Self>,
    ) {
        let stores_clone = stores.clone();
        let body = ToolRootAddBody { path, mode };
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .post::<ToolsView, _>("/api/tools/roots", &body)
                .await
            {
                Ok(info) => {
                    let _ = this.update(cx, |store, cx| {
                        store.info = Some(info);
                        cx.notify();
                    });
                }
                Err(e) => {
                    let msg = e.to_string();
                    stores_clone.app.update(cx, |app, cx| {
                        app.toast_error(msg, cx);
                    });
                }
            }
        })
        .detach();
    }

    pub fn remove_root(&mut self, path: String, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        let encoded: String = url::form_urlencoded::byte_serialize(path.as_bytes()).collect();
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .delete::<ToolsView>(&format!("/api/tools/roots?path={encoded}"))
                .await
            {
                Ok(info) => {
                    let _ = this.update(cx, |store, cx| {
                        store.info = Some(info);
                        cx.notify();
                    });
                }
                Err(e) => {
                    let msg = e.to_string();
                    stores_clone.app.update(cx, |app, cx| {
                        app.toast_error(msg, cx);
                    });
                }
            }
        })
        .detach();
    }

    pub fn set_snapshot(&mut self, snapshot: bool, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        let patch = ToolsSettingsPatch {
            snapshot: Some(snapshot),
        };
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .put::<ToolsView, _>("/api/tools/settings", &patch)
                .await
            {
                Ok(info) => {
                    let _ = this.update(cx, |store, cx| {
                        store.info = Some(info);
                        cx.notify();
                    });
                }
                Err(e) => {
                    let msg = e.to_string();
                    stores_clone.app.update(cx, |app, cx| {
                        app.toast_error(msg, cx);
                    });
                }
            }
        })
        .detach();
    }

    pub fn setup_sandbox(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        self.sandbox_log.clear();
        cx.notify();
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .post_empty::<SandboxSetupResponse>("/api/tools/sandbox/setup")
                .await
            {
                Ok(_) => {
                    let _ = this.update(cx, |store, cx| {
                        store.refresh(&stores_clone, cx);
                    });
                }
                Err(e) => {
                    let msg = e.to_string();
                    stores_clone.app.update(cx, |app, cx| {
                        app.toast_error(msg, cx);
                    });
                }
            }
        })
        .detach();
    }

    pub fn answer(
        &mut self,
        id: String,
        approve: bool,
        remember: bool,
        stores: &AppStores,
        cx: &mut Context<Self>,
    ) {
        self.approvals.retain(|a| a.id != id);
        cx.notify();
        let stores_clone = stores.clone();
        let body = ApprovalResolveBody { approve, remember };
        cx.spawn(async move |_, cx| {
            if let Err(e) = stores_clone
                .client
                .post::<ApprovalResolveResponse, _>(&format!("/api/approvals/{id}"), &body)
                .await
            {
                let msg = e.to_string();
                stores_clone.app.update(cx, |app, cx| {
                    app.toast_error(msg, cx);
                });
            }
        })
        .detach();
    }

    pub fn restore(&mut self, snapshot: String, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        let body = SnapshotRestoreBody { snapshot };
        cx.spawn(async move |_, cx| {
            match stores_clone
                .client
                .post::<SnapshotRestoreResponse, _>("/api/tools/snapshots/restore", &body)
                .await
            {
                Ok(resp) => {
                    let msg = format!("Restored {}", resp.restored);
                    stores_clone.app.update(cx, |app, cx| {
                        app.toast_ok(msg, cx);
                    });
                }
                Err(e) => {
                    let msg = e.to_string();
                    stores_clone.app.update(cx, |app, cx| {
                        app.toast_error(msg, cx);
                    });
                }
            }
        })
        .detach();
    }

    pub async fn run_tool(
        stores: &AppStores,
        name: String,
        args: Value,
    ) -> Result<ToolRunResponse, ApiError> {
        stores
            .client
            .post("/api/tools/run", &ToolRunBody { name, args })
            .await
    }

    pub fn on_event(
        &mut self,
        event_type: &str,
        data: &Value,
        stores: &AppStores,
        cx: &mut Context<Self>,
    ) {
        match event_type {
            "tools.changed" => {
                self.refresh(stores, cx);
            }
            "tool.activity" => {
                if let Ok(item) = serde_json::from_value::<ToolActivityView>(data.clone()) {
                    self.activity.retain(|a| a.id != item.id);
                    self.activity.insert(0, item);
                    self.activity.truncate(TOOL_ACTIVITY_CAP);
                    cx.notify();
                }
            }
            "approval.requested" => {
                if let Ok(req) = serde_json::from_value::<ApprovalRequestView>(data.clone()) {
                    self.approvals.retain(|a| a.id != req.id);
                    self.approvals.push(req);
                    cx.notify();
                }
            }
            "approval.resolved" => {
                if let Some(id) = data.get("id").and_then(|v| v.as_str()) {
                    let before = self.approvals.len();
                    self.approvals.retain(|a| a.id != id);
                    if self.approvals.len() != before {
                        cx.notify();
                    }
                }
            }
            "tools.sandbox" => {
                let line = data
                    .get("line")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .to_string();
                self.sandbox_log.push(line.clone());
                if self.sandbox_log.len() > SANDBOX_LOG_CAP {
                    let drop_n = self.sandbox_log.len() - SANDBOX_LOG_CAP;
                    self.sandbox_log.drain(0..drop_n);
                }
                if data.get("done").and_then(|v| v.as_bool()).unwrap_or(false) {
                    let ok = data.get("ok").and_then(|v| v.as_bool()).unwrap_or(false);
                    let app = stores.app.clone();
                    cx.spawn(async move |_, cx| {
                        app.update(cx, |a, cx| {
                            if ok {
                                a.toast_ok("Python sandbox is ready", cx);
                            } else {
                                a.toast_error(format!("Sandbox setup failed: {line}"), cx);
                            }
                        });
                    })
                    .detach();
                    self.refresh(stores, cx);
                }
                cx.notify();
            }
            _ => {}
        }
    }
}

pub fn file_preview_url(client: &EngineClient, abs_path: &str) -> String {
    client.file_preview_url(abs_path)
}
