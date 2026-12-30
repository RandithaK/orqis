use std::time::Duration;

use gpui::Context;
use orqis_protocol::{
    CancelImageDownloadResponse, CancelImageResponse, DeleteImageResponse, GalleryEntry,
    GalleryResponse, ImageDownloadStateView, ImageGenerateBody, ImageGenerateResponse,
    ImagesStatusView,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::AppStores;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SizeId {
    #[default]
    Square,
    Landscape,
    Portrait,
    Banner,
}

impl SizeId {
    pub const ALL: [Self; 4] = [Self::Square, Self::Landscape, Self::Portrait, Self::Banner];

    pub const fn label(self) -> &'static str {
        match self {
            Self::Square => "Square",
            Self::Landscape => "Landscape",
            Self::Portrait => "Portrait",
            Self::Banner => "Banner",
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Square => "square",
            Self::Landscape => "landscape",
            Self::Portrait => "portrait",
            Self::Banner => "banner",
        }
    }
}

/// Pixel dimensions for a preset: SDXL-class models (native >= 1024) get ~1MP, SD 1.5/2.x get ~0.25MP.
pub fn size_for(id: SizeId, model_native_width: Option<u32>) -> (u32, u32) {
    let xl = model_native_width.unwrap_or(512) >= 1024;
    match (id, xl) {
        (SizeId::Square, false) => (512, 512),
        (SizeId::Square, true) => (1024, 1024),
        (SizeId::Landscape, false) => (768, 512),
        (SizeId::Landscape, true) => (1216, 832),
        (SizeId::Portrait, false) => (512, 768),
        (SizeId::Portrait, true) => (832, 1216),
        (SizeId::Banner, false) => (768, 384),
        (SizeId::Banner, true) => (1344, 768),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ImageJob {
    pub id: String,
    pub model: String,
    pub owner: String,
    pub count: u32,
    pub index: u32,
    pub step: u32,
    pub steps: u32,
    pub prompt: String,
    pub started_at: f64,
    #[serde(default)]
    pub phase: Option<String>,
}

pub struct ImagesStore {
    pub status: Option<ImagesStatusView>,
    pub setup_log: Vec<String>,
    pub gallery: Vec<GalleryEntry>,
    pub gallery_project: Option<String>,
    pub last_error: Option<String>,
    pub pick_model: Option<String>,
    pub pick_size: SizeId,
    refresh_gen: u64,
}

impl Default for ImagesStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ImagesStore {
    pub fn new() -> Self {
        Self {
            status: None,
            setup_log: Vec::new(),
            gallery: Vec::new(),
            gallery_project: None,
            last_error: None,
            pick_model: None,
            pick_size: SizeId::Square,
            refresh_gen: 0,
        }
    }

    pub fn set_pick_model(&mut self, model: Option<String>, cx: &mut Context<Self>) {
        self.pick_model = model;
        cx.notify();
    }

    pub fn set_pick_size(&mut self, size: SizeId, cx: &mut Context<Self>) {
        self.pick_size = size;
        cx.notify();
    }

    pub fn active_job(&self) -> Option<ImageJob> {
        let active_val = self.status.as_ref()?.active.as_ref()?;
        serde_json::from_value(active_val.clone()).ok()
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
        cx.spawn(
            async move |this, cx| match client.get::<ImagesStatusView>("/api/images").await {
                Ok(status) => {
                    let _ = this.update(cx, |store, cx| {
                        if store.setup_log.is_empty() {
                            store.setup_log = status.runtime.log.clone();
                        }
                        store.status = Some(status);
                        cx.notify();
                    });
                }
                Err(e) => {
                    tracing::warn!("Could not load image generation status: {e}");
                }
            },
        )
        .detach();
    }

    pub fn refresh_gallery(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        let project = stores.projects.read(cx).active_id.clone();
        let client = stores.client.clone();
        cx.spawn(async move |this, cx| {
            let path = match &project {
                Some(p) => {
                    let enc: String = url::form_urlencoded::byte_serialize(p.as_bytes()).collect();
                    format!("/api/images/gallery?project={enc}")
                }
                None => "/api/images/gallery".to_string(),
            };
            match client.get::<GalleryResponse>(&path).await {
                Ok(resp) => {
                    let _ = this.update(cx, |store, cx| {
                        store.gallery = resp.images;
                        store.gallery_project = project;
                        cx.notify();
                    });
                }
                Err(e) => {
                    tracing::warn!("Could not load the image gallery: {e}");
                }
            }
        })
        .detach();
    }

    pub fn setup(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        self.setup_log.clear();
        cx.notify();
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            if let Err(e) = stores_clone
                .client
                .post_empty::<ImagesStatusView>("/api/images/setup")
                .await
            {
                let msg = e.to_string();
                stores_clone.app.update(cx, |app, cx| {
                    app.toast_error(msg, cx);
                });
            }
            let _ = this.update(cx, |store, cx| {
                store.refresh(&stores_clone, cx);
            });
        })
        .detach();
    }

    pub fn download_model(&mut self, id: String, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            if let Err(e) = stores_clone
                .client
                .post_empty::<ImagesStatusView>(&format!("/api/images/models/{id}/download"))
                .await
            {
                let msg = e.to_string();
                stores_clone.app.update(cx, |app, cx| {
                    app.toast_error(msg, cx);
                });
            }
            let _ = this.update(cx, |store, cx| {
                store.refresh(&stores_clone, cx);
            });
        })
        .detach();
    }

    pub fn cancel_download(&mut self, id: String, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        cx.spawn(async move |_, cx| {
            if let Err(e) = stores_clone
                .client
                .delete::<CancelImageDownloadResponse>(&format!("/api/images/models/{id}/download"))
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

    pub fn delete_model(&mut self, id: String, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .delete::<ImagesStatusView>(&format!("/api/images/models/{id}"))
                .await
            {
                Ok(_) => {
                    stores_clone.app.update(cx, |app, cx| {
                        app.toast_ok("Image model deleted", cx);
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
                store.refresh(&stores_clone, cx);
            });
        })
        .detach();
    }

    pub fn delete_image(&mut self, id: String, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            let enc: String = url::form_urlencoded::byte_serialize(id.as_bytes()).collect();
            match stores_clone
                .client
                .delete::<DeleteImageResponse>(&format!("/api/images/gallery/{enc}"))
                .await
            {
                Ok(_) => {
                    let _ = this.update(cx, |store, cx| {
                        store.gallery.retain(|g| g.id != id);
                        cx.notify();
                    });
                    stores_clone.app.update(cx, |app, cx| {
                        app.toast_ok("Image deleted", cx);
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

    pub fn generate(
        &mut self,
        mut body: ImageGenerateBody,
        stores: &AppStores,
        cx: &mut Context<Self>,
    ) {
        self.last_error = None;
        if body.project_id.is_none() {
            body.project_id = stores.projects.read(cx).active_id.clone();
        }
        cx.notify();
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            if let Err(e) = stores_clone
                .client
                .post::<ImageGenerateResponse, _>("/api/images/generate", &body)
                .await
            {
                let msg = e.to_string();
                let _ = this.update(cx, |store, cx| {
                    store.last_error = Some(msg.clone());
                    cx.notify();
                });
                stores_clone.app.update(cx, |app, cx| {
                    app.toast_error(msg, cx);
                });
            }
        })
        .detach();
    }

    pub fn cancel_job(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        cx.spawn(async move |_, cx| {
            if let Err(e) = stores_clone
                .client
                .post_empty::<CancelImageResponse>("/api/images/cancel")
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

    pub fn on_event(
        &mut self,
        event_type: &str,
        data: &Value,
        stores: &AppStores,
        cx: &mut Context<Self>,
    ) {
        match event_type {
            "images.setup" => {
                if let Some(line) = data.get("line").and_then(|v| v.as_str()) {
                    self.setup_log.push(line.to_string());
                    if self.setup_log.len() > 200 {
                        let drop_n = self.setup_log.len() - 200;
                        self.setup_log.drain(0..drop_n);
                    }
                    cx.notify();
                }
                let st = data.get("status").and_then(|v| v.as_str()).unwrap_or("");
                if st == "done" {
                    let app = stores.app.clone();
                    cx.spawn(async move |_, cx| {
                        app.update(cx, |a, cx| a.toast_ok("Image generation is set up", cx));
                    })
                    .detach();
                } else if st == "error" {
                    let err = data
                        .get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown error");
                    let msg = format!("Image setup failed: {err}");
                    let app = stores.app.clone();
                    cx.spawn(async move |_, cx| {
                        app.update(cx, |a, cx| a.toast_error(msg, cx));
                    })
                    .detach();
                }
                if st != "running" {
                    self.schedule_refresh(stores, cx);
                }
            }
            "images.download" => {
                if let Ok(dl) = serde_json::from_value::<ImageDownloadStateView>(data.clone()) {
                    if let Some(status) = self.status.as_mut() {
                        if let Some(m) = status.models.iter_mut().find(|m| m.id == dl.model_id) {
                            m.download = if dl.status == "running" {
                                Some(dl.clone())
                            } else {
                                None
                            };
                        }
                        cx.notify();
                    }
                    if dl.status == "done" {
                        let app = stores.app.clone();
                        cx.spawn(async move |_, cx| {
                            app.update(cx, |a, cx| a.toast_ok("Image model downloaded", cx));
                        })
                        .detach();
                    } else if dl.status == "error" {
                        let msg = format!(
                            "Download failed: {}",
                            dl.error.as_deref().unwrap_or("unknown error")
                        );
                        let app = stores.app.clone();
                        cx.spawn(async move |_, cx| {
                            app.update(cx, |a, cx| a.toast_error(msg, cx));
                        })
                        .detach();
                    }
                    if dl.status != "running" {
                        self.schedule_refresh(stores, cx);
                    }
                }
            }
            "images.optimize" => {
                let model_id = data.get("model_id").and_then(|v| v.as_str());
                let st = data.get("status").and_then(|v| v.as_str()).unwrap_or("");
                if let (Some(status), Some(mid)) = (self.status.as_mut(), model_id) {
                    if let Some(m) = status.models.iter_mut().find(|m| m.id == mid) {
                        m.optimizing = st == "running";
                    }
                    cx.notify();
                }
                if st == "done" {
                    let app = stores.app.clone();
                    cx.spawn(async move |_, cx| {
                        app.update(cx, |a, cx| {
                            a.toast_ok("Image model optimized for your GPU", cx);
                        });
                    })
                    .detach();
                } else if st == "error" {
                    let err = data
                        .get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown error");
                    let msg = format!("Optimizing the image model failed: {err}");
                    let app = stores.app.clone();
                    cx.spawn(async move |_, cx| {
                        app.update(cx, |a, cx| a.toast_error(msg, cx));
                    })
                    .detach();
                }
                if st != "running" {
                    self.schedule_refresh(stores, cx);
                }
            }
            "images.changed" => {
                self.schedule_refresh(stores, cx);
            }
            "image.started" | "image.progress" => {
                if let Some(status) = self.status.as_mut() {
                    status.active = Some(data.clone());
                    cx.notify();
                }
            }
            "image.created" => {
                if let Ok(entry) = serde_json::from_value::<GalleryEntry>(data.clone()) {
                    let matches_project = match &self.gallery_project {
                        None => true,
                        Some(p) => {
                            entry.project_id.as_deref() == Some(p.as_str())
                                || entry.source != "page"
                        }
                    };
                    if matches_project {
                        self.gallery.retain(|g| g.id != entry.id);
                        self.gallery.insert(0, entry);
                        cx.notify();
                    }
                }
            }
            "image.done" => {
                if let Some(status) = self.status.as_mut() {
                    status.active = None;
                }
                if data.get("status").and_then(|v| v.as_str()) == Some("error") {
                    let err = data
                        .get("error")
                        .and_then(|v| v.as_str())
                        .unwrap_or("unknown error")
                        .to_string();
                    self.last_error = Some(err.clone());
                    if err != "Cancelled" {
                        let msg = format!("Image failed: {err}");
                        let app = stores.app.clone();
                        cx.spawn(async move |_, cx| {
                            app.update(cx, |a, cx| a.toast_error(msg, cx));
                        })
                        .detach();
                    }
                }
                cx.notify();
                self.schedule_refresh(stores, cx);
            }
            _ => {}
        }
    }
}
