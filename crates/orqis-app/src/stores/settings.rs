use std::time::Duration;

use gpui::Context;
use orqis_protocol::{RuntimeInfo, SettingsPatch, SettingsView};

use super::AppStores;

pub struct SettingsStore {
    pub settings: Option<SettingsView>,
    pub runtime: Option<RuntimeInfo>,
    queued_patch: SettingsPatch,
    debounce_gen: u64,
}

impl Default for SettingsStore {
    fn default() -> Self {
        Self::new()
    }
}

impl SettingsStore {
    pub fn new() -> Self {
        Self {
            settings: None,
            runtime: None,
            queued_patch: SettingsPatch::default(),
            debounce_gen: 0,
        }
    }

    pub fn ingest(&mut self, settings: SettingsView, stores: &AppStores, cx: &mut Context<Self>) {
        let vram = settings.vram_budget_gb;
        let ram = settings.ram_budget_gb;
        self.settings = Some(settings);
        let app = stores.app.clone();
        cx.spawn(async move |_, cx| {
            app.update(cx, |s, cx| {
                s.set_budgets(vram, ram, cx);
            });
        })
        .detach();
        cx.notify();
    }

    pub fn refresh(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        let client = stores.client.clone();
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            match client.get::<SettingsView>("/api/settings").await {
                Ok(settings) => {
                    let _ = this.update(cx, |store, cx| {
                        store.ingest(settings, &stores_clone, cx);
                    });
                }
                Err(e) => {
                    tracing::warn!("Could not load engine settings: {e}");
                }
            }
            let _ = this.update(cx, |store, cx| {
                store.refresh_runtime(&stores_clone, cx);
            });
        })
        .detach();
    }

    pub fn refresh_runtime(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        let client = stores.client.clone();
        cx.spawn(async move |this, cx| {
            if let Ok(runtime) = client.get::<RuntimeInfo>("/api/runtime").await {
                let _ = this.update(cx, |store, cx| {
                    store.runtime = Some(runtime);
                    cx.notify();
                });
            }
        })
        .detach();
    }

    /// Optimistically applies the patch in the UI and debounces `PUT /api/settings` by 350ms.
    pub fn update(&mut self, patch: SettingsPatch, stores: &AppStores, cx: &mut Context<Self>) {
        if let Some(cur) = self.settings.as_mut() {
            if let Some(v) = patch.vram_budget_gb {
                cur.vram_budget_gb = v;
            }
            if let Some(r) = patch.ram_budget_gb {
                cur.ram_budget_gb = r;
            }
            if let Some(t) = patch.threads {
                cur.threads = t;
            }
            if let Some(b) = patch.batch_size {
                cur.batch_size = b;
            }
            if let Some(g) = patch.gpu_layers {
                cur.gpu_layers = g.max(0) as u32;
            }
            if let Some(f) = patch.flash_attn {
                cur.flash_attn = f;
            }
            cx.notify();
        }

        merge_patch(&mut self.queued_patch, &patch);
        self.debounce_gen = self.debounce_gen.wrapping_add(1);
        let gen = self.debounce_gen;
        let stores_clone = stores.clone();

        cx.spawn(async move |this, cx| {
            cx.background_executor()
                .timer(Duration::from_millis(350))
                .await;

            let maybe_body = this
                .update(cx, |store, _| {
                    if store.debounce_gen != gen {
                        return None;
                    }
                    Some(std::mem::take(&mut store.queued_patch))
                })
                .ok()
                .flatten();

            let Some(body) = maybe_body else {
                return;
            };

            match stores_clone
                .client
                .put::<SettingsView, _>("/api/settings", &body)
                .await
            {
                Ok(updated) => {
                    let _ = this.update(cx, |store, cx| {
                        store.ingest(updated, &stores_clone, cx);
                    });
                }
                Err(e) => {
                    let msg = e.to_string();
                    stores_clone.app.update(cx, |app, cx| {
                        app.toast_error(msg, cx);
                    });
                    let _ = this.update(cx, |store, cx| {
                        store.refresh(&stores_clone, cx);
                    });
                }
            }
        })
        .detach();
    }
}

pub fn merge_patch(dst: &mut SettingsPatch, src: &SettingsPatch) {
    if src.vram_budget_gb.is_some() {
        dst.vram_budget_gb = src.vram_budget_gb;
    }
    if src.ram_budget_gb.is_some() {
        dst.ram_budget_gb = src.ram_budget_gb;
    }
    if src.threads.is_some() {
        dst.threads = src.threads;
    }
    if src.batch_size.is_some() {
        dst.batch_size = src.batch_size;
    }
    if src.gpu_layers.is_some() {
        dst.gpu_layers = src.gpu_layers;
    }
    if src.flash_attn.is_some() {
        dst.flash_attn = src.flash_attn;
    }
}
