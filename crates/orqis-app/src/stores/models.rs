use std::collections::HashMap;
use std::time::Duration;

use gpui::Context;
use orqis_protocol::{
    CancelDownloadResponse, CatalogListResponse, CatalogView, DownloadStartResponse,
    DownloadStatusView, ImportModelBody, LoadModelResponse, ModelConfigPatch, ModelProfile,
    ModelView, ModelsListResponse, ProfileStartResponse, RuntimeInfo, StorageResponse,
    UnloadModelResponse,
};
use serde_json::Value;

use super::AppStores;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelPendingOp {
    Load,
    Unload,
}

pub struct ModelsStore {
    pub models: Vec<ModelView>,
    pub runtime: Option<RuntimeInfo>,
    pub budget_gb: f64,
    pub committed_gb: f64,
    pub catalog: Vec<CatalogView>,
    pub storage: Option<StorageResponse>,
    pub pending: HashMap<String, ModelPendingOp>,
    refresh_gen: u64,
}

impl Default for ModelsStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ModelsStore {
    pub fn new() -> Self {
        Self {
            models: Vec::new(),
            runtime: None,
            budget_gb: 8.0,
            committed_gb: 0.0,
            catalog: Vec::new(),
            storage: None,
            pending: HashMap::new(),
            refresh_gen: 0,
        }
    }

    pub fn by_id(&self, id: &str) -> Option<&ModelView> {
        self.models.iter().find(|m| m.id == id)
    }

    fn schedule_refresh(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        self.refresh_gen = self.refresh_gen.wrapping_add(1);
        let gen = self.refresh_gen;
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(150))
                .await;
            let should_run = this
                .update(cx, |store, _| store.refresh_gen == gen)
                .unwrap_or(false);
            if should_run {
                let _ = this.update(cx, |store, cx| {
                    store.refresh(&stores_clone, cx);
                });
            }
        })
        .detach();
    }

    pub fn refresh(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        let client = stores.client.clone();
        cx.spawn(async move |this, cx| {
            match client.get::<ModelsListResponse>("/api/models").await {
                Ok(resp) => {
                    let _ = this.update(cx, |store, cx| {
                        store.models = resp.models;
                        store.runtime = Some(resp.runtime);
                        store.budget_gb = resp.budget_gb;
                        store.committed_gb = resp.committed_gb;
                        cx.notify();
                    });
                }
                Err(e) => {
                    tracing::warn!("Could not load models: {e}");
                }
            }
        })
        .detach();
    }

    pub fn refresh_catalog(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        let client = stores.client.clone();
        cx.spawn(async move |this, cx| {
            match client.get::<CatalogListResponse>("/api/catalog").await {
                Ok(resp) => {
                    let _ = this.update(cx, |store, cx| {
                        store.catalog = resp.models;
                        cx.notify();
                    });
                }
                Err(e) => {
                    tracing::warn!("Could not load catalog: {e}");
                }
            }
        })
        .detach();
    }

    pub fn refresh_storage(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        let client = stores.client.clone();
        cx.spawn(
            async move |this, cx| match client.get::<StorageResponse>("/api/storage").await {
                Ok(resp) => {
                    let _ = this.update(cx, |store, cx| {
                        store.storage = Some(resp);
                        cx.notify();
                    });
                }
                Err(e) => {
                    tracing::warn!("Could not load storage: {e}");
                }
            },
        )
        .detach();
    }

    pub fn load(&mut self, id: String, stores: &AppStores, cx: &mut Context<Self>) {
        self.pending.insert(id.clone(), ModelPendingOp::Load);
        cx.notify();
        let stores_clone = stores.clone();
        let model_name = self
            .models
            .iter()
            .find(|m| m.id == id)
            .map(|m| m.name.clone())
            .unwrap_or_else(|| id.clone());

        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .post_empty::<LoadModelResponse>(&format!("/api/models/{id}/load"))
                .await
            {
                Ok(resp) => {
                    stores_clone.app.update(cx, |app, cx| {
                        app.toast_ok(format!("{model_name} loaded in {:.1}s", resp.load_s), cx);
                    });
                }
                Err(e) => {
                    let msg = e.to_string();
                    stores_clone.app.update(cx, |app, cx| {
                        app.toast_error(msg, cx);
                    });
                }
            }
            let _ = this.update(cx, |store, cx| {
                store.pending.remove(&id);
                store.refresh(&stores_clone, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn unload(&mut self, id: String, stores: &AppStores, cx: &mut Context<Self>) {
        self.pending.insert(id.clone(), ModelPendingOp::Unload);
        cx.notify();
        let stores_clone = stores.clone();

        cx.spawn(async move |this, cx| {
            if let Err(e) = stores_clone
                .client
                .post_empty::<UnloadModelResponse>(&format!("/api/models/{id}/unload"))
                .await
            {
                let msg = e.to_string();
                stores_clone.app.update(cx, |app, cx| {
                    app.toast_error(msg, cx);
                });
            }
            let _ = this.update(cx, |store, cx| {
                store.pending.remove(&id);
                store.refresh(&stores_clone, cx);
                cx.notify();
            });
        })
        .detach();
    }

    pub fn profile(&mut self, id: String, stores: &AppStores, cx: &mut Context<Self>) {
        if let Some(m) = self.models.iter_mut().find(|m| m.id == id) {
            m.profiling = true;
            cx.notify();
        }
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            if let Err(e) = stores_clone
                .client
                .post_empty::<ProfileStartResponse>(&format!("/api/models/{id}/profile"))
                .await
            {
                let msg = e.to_string();
                let _ = this.update(cx, |store, cx| {
                    if let Some(m) = store.models.iter_mut().find(|m| m.id == id) {
                        m.profiling = false;
                        cx.notify();
                    }
                });
                stores_clone.app.update(cx, |app, cx| {
                    app.toast_error(msg, cx);
                });
            }
        })
        .detach();
    }

    pub fn update_config(
        &mut self,
        id: String,
        patch: ModelConfigPatch,
        stores: &AppStores,
        cx: &mut Context<Self>,
    ) {
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .put::<ModelView, _>(&format!("/api/models/{id}/config"), &patch)
                .await
            {
                Ok(updated) => {
                    let msg = format!(
                        "{} will use {} tokens of context next time it loads",
                        updated.name, updated.ctx
                    );
                    let _ = this.update(cx, |store, cx| {
                        if let Some(slot) = store.models.iter_mut().find(|m| m.id == id) {
                            *slot = updated;
                        }
                        cx.notify();
                    });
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

    pub fn reset_config(&mut self, id: String, stores: &AppStores, cx: &mut Context<Self>) {
        let default_layers = self
            .runtime
            .as_ref()
            .map(|r| r.default_gpu_layers as i64)
            .unwrap_or(99);
        self.update_config(
            id,
            ModelConfigPatch {
                ctx: Some(8192),
                gpu_layers: Some(default_layers),
            },
            stores,
            cx,
        );
    }

    pub fn download(&mut self, id: String, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        cx.spawn(async move |_, cx| {
            if let Err(e) = stores_clone
                .client
                .post_empty::<DownloadStartResponse>(&format!("/api/models/{id}/download"))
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

    pub fn download_catalog(&mut self, id: String, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        cx.spawn(async move |_, cx| {
            if let Err(e) = stores_clone
                .client
                .post_empty::<DownloadStartResponse>(&format!("/api/catalog/{id}/download"))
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

    pub fn cancel_download(&mut self, key: String, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        let encoded: String = url::form_urlencoded::byte_serialize(key.as_bytes()).collect();
        cx.spawn(async move |_, cx| {
            if let Err(e) = stores_clone
                .client
                .delete::<CancelDownloadResponse>(&format!("/api/downloads/{encoded}"))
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

    pub fn import_file(&mut self, path: String, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .post::<ModelView, _>("/api/models/import", &ImportModelBody { path })
                .await
            {
                Ok(model) => {
                    let msg = format!(
                        "Imported {}. Profile it so Orqis knows what it costs.",
                        model.name
                    );
                    stores_clone.app.update(cx, |app, cx| {
                        app.toast_ok(msg, cx);
                    });
                    let _ = this.update(cx, |store, cx| {
                        store.refresh(&stores_clone, cx);
                        store.refresh_storage(&stores_clone, cx);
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

    pub fn on_event(
        &mut self,
        event_type: &str,
        data: &Value,
        stores: &AppStores,
        cx: &mut Context<Self>,
    ) {
        match event_type {
            "model.state" => {
                if let Some(id) = data.get("id").and_then(|v| v.as_str()) {
                    let state = data
                        .get("state")
                        .and_then(|v| v.as_str())
                        .unwrap_or("on-demand")
                        .to_string();
                    let error = data
                        .get("error")
                        .and_then(|v| v.as_str())
                        .map(str::to_string);
                    if let Some(m) = self.models.iter_mut().find(|m| m.id == id) {
                        m.state = state;
                        m.error = error;
                    }
                    cx.notify();
                }
                self.schedule_refresh(stores, cx);
            }
            "models.changed" => {
                self.schedule_refresh(stores, cx);
                self.refresh_storage(stores, cx);
                self.refresh_catalog(stores, cx);
            }
            "model.evicted" => {
                let id = data.get("id").and_then(|v| v.as_str()).unwrap_or("");
                let reason = data
                    .get("reason")
                    .and_then(|v| v.as_str())
                    .unwrap_or("evicted");
                let name = self
                    .models
                    .iter()
                    .find(|m| m.id == id)
                    .map(|m| m.name.clone())
                    .unwrap_or_else(|| id.to_string());
                let msg = format!("{name} was unloaded: {reason}");
                let app = stores.app.clone();
                cx.spawn(async move |_, cx| {
                    app.update(cx, |a, cx| a.toast_error(msg, cx));
                })
                .detach();
                self.schedule_refresh(stores, cx);
            }
            "model.profiling" => {
                if let Some(id) = data.get("id").and_then(|v| v.as_str()) {
                    let active = data
                        .get("active")
                        .and_then(|v| v.as_bool())
                        .unwrap_or(false);
                    if let Some(m) = self.models.iter_mut().find(|m| m.id == id) {
                        m.profiling = active;
                    }
                    cx.notify();
                }
            }
            "model.profile" => {
                if let Some(err) = data.get("error").and_then(|v| v.as_str()) {
                    let msg = format!("Profiling failed: {err}");
                    let app = stores.app.clone();
                    cx.spawn(async move |_, cx| {
                        app.update(cx, |a, cx| a.toast_error(msg, cx));
                    })
                    .detach();
                } else if let Some(prof_val) = data.get("profile") {
                    if let Ok(p) = serde_json::from_value::<ModelProfile>(prof_val.clone()) {
                        let tok = p
                            .tok_s
                            .map(|v| format!("{v:.1}"))
                            .unwrap_or_else(|| "?".to_string());
                        let ttft = p
                            .ttft_ms
                            .map(|v| format!("{v:.0}"))
                            .unwrap_or_else(|| "?".to_string());
                        let vram = p
                            .vram_gb
                            .map(|v| format!("{v:.1}"))
                            .unwrap_or_else(|| "?".to_string());
                        let msg =
                            format!("Profiled: {tok} tok/s, {ttft} ms first token, {vram} GB VRAM");
                        let app = stores.app.clone();
                        cx.spawn(async move |_, cx| {
                            app.update(cx, |a, cx| a.toast_ok(msg, cx));
                        })
                        .detach();
                    }
                }
                self.schedule_refresh(stores, cx);
            }
            "model.download" => {
                if let Ok(dl) = serde_json::from_value::<DownloadStatusView>(data.clone()) {
                    let running = if dl.status == "running" {
                        Some(dl.clone())
                    } else {
                        None
                    };
                    if let Some(cid) = dl.key.strip_prefix("catalog:") {
                        if let Some(c) = self.catalog.iter_mut().find(|c| c.entry.id == cid) {
                            c.download = running;
                        }
                    } else if let Some(m) = self.models.iter_mut().find(|m| m.id == dl.key) {
                        m.download = running;
                    }
                    cx.notify();

                    if dl.status == "error" {
                        let msg = format!(
                            "Download of {} failed: {}",
                            dl.file,
                            dl.error.as_deref().unwrap_or("unknown error")
                        );
                        let app = stores.app.clone();
                        cx.spawn(async move |_, cx| {
                            app.update(cx, |a, cx| a.toast_error(msg, cx));
                        })
                        .detach();
                    } else if dl.status == "done" {
                        let msg = format!("{} downloaded", dl.file);
                        let app = stores.app.clone();
                        cx.spawn(async move |_, cx| {
                            app.update(cx, |a, cx| a.toast_ok(msg, cx));
                        })
                        .detach();
                    }
                }
            }
            "model.import" if data.get("status").and_then(|v| v.as_str()) == Some("done") => {
                self.schedule_refresh(stores, cx);
                self.refresh_storage(stores, cx);
            }
            _ => {}
        }
    }
}

pub fn live_model_label(m: &ModelView) -> String {
    match &m.params {
        Some(p) if !p.is_empty() && !m.name.contains(p.as_str()) => {
            format!("{} ({p})", m.name)
        }
        _ => m.name.clone(),
    }
}
