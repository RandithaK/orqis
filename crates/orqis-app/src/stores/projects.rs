use gpui::Context;
use orqis_protocol::{
    ArtifactEntry, DeleteProjectResponse, ProjectArtifactsResponse, ProjectCreateBody,
    ProjectFilesResponse, ProjectUpdateBody, ProjectView, ProjectsListResponse,
};

use super::client::ApiError;
use super::prefs;
use super::AppStores;

pub struct ProjectsStore {
    pub projects: Vec<ProjectView>,
    pub loaded: bool,
    pub active_id: Option<String>,
    pub selected_id: Option<String>,
}

impl Default for ProjectsStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ProjectsStore {
    pub fn new() -> Self {
        let loaded_prefs = prefs::load_ui_prefs();
        Self {
            projects: Vec::new(),
            loaded: false,
            active_id: loaded_prefs.active_project_id,
            selected_id: None,
        }
    }

    pub fn set_active(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.active_id = id.clone();
        prefs::update_ui_prefs(|p| p.active_project_id = id.clone());
        cx.notify();
    }

    pub fn select(&mut self, id: Option<String>, cx: &mut Context<Self>) {
        self.selected_id = id;
        cx.notify();
    }

    pub fn active_project(&self) -> Option<&ProjectView> {
        let id = self.active_id.as_deref()?;
        self.projects.iter().find(|p| p.id == id)
    }

    pub fn selected_project(&self) -> Option<&ProjectView> {
        let id = self.selected_id.as_deref()?;
        self.projects.iter().find(|p| p.id == id)
    }

    pub fn refresh(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        let client = stores.client.clone();
        cx.spawn(async move |this, cx| {
            match client.get::<ProjectsListResponse>("/api/projects").await {
                Ok(resp) => {
                    let _ = this.update(cx, |store, cx| {
                        store.projects = resp.projects;
                        store.loaded = true;
                        if let Some(active) = store.active_id.clone() {
                            if !store.projects.iter().any(|p| p.id == active) {
                                store.set_active(None, cx);
                                return;
                            }
                        }
                        cx.notify();
                    });
                }
                Err(e) => {
                    tracing::warn!("Could not load projects: {e}");
                }
            }
        })
        .detach();
    }

    pub fn create(&mut self, body: ProjectCreateBody, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .post::<ProjectView, _>("/api/projects", &body)
                .await
            {
                Ok(created) => {
                    let _ = this.update(cx, |store, cx| {
                        store.projects.retain(|p| p.id != created.id);
                        store.selected_id = Some(created.id.clone());
                        store.projects.insert(0, created);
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

    pub fn update(
        &mut self,
        id: String,
        patch: ProjectUpdateBody,
        stores: &AppStores,
        cx: &mut Context<Self>,
    ) {
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .put::<ProjectView, _>(&format!("/api/projects/{id}"), &patch)
                .await
            {
                Ok(updated) => {
                    let _ = this.update(cx, |store, cx| {
                        if let Some(slot) = store.projects.iter_mut().find(|p| p.id == id) {
                            *slot = updated;
                        }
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

    pub fn remove(&mut self, id: String, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            match stores_clone
                .client
                .delete::<DeleteProjectResponse>(&format!("/api/projects/{id}"))
                .await
            {
                Ok(_) => {
                    let _ = this.update(cx, |store, cx| {
                        store.projects.retain(|p| p.id != id);
                        if store.selected_id.as_deref() == Some(id.as_str()) {
                            store.selected_id = None;
                        }
                        if store.active_id.as_deref() == Some(id.as_str()) {
                            store.set_active(None, cx);
                        } else {
                            cx.notify();
                        }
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

    pub fn on_event(&mut self, event_type: &str, stores: &AppStores, cx: &mut Context<Self>) {
        if event_type == "projects.changed" {
            self.refresh(stores, cx);
        }
    }

    pub async fn fetch_files(
        stores: &AppStores,
        id: &str,
    ) -> Result<ProjectFilesResponse, ApiError> {
        stores
            .client
            .get(&format!("/api/projects/{id}/files"))
            .await
    }

    pub async fn fetch_artifacts(
        stores: &AppStores,
        id: &str,
    ) -> Result<Vec<ArtifactEntry>, ApiError> {
        let resp: ProjectArtifactsResponse = stores
            .client
            .get(&format!("/api/projects/{id}/artifacts"))
            .await?;
        Ok(resp.artifacts)
    }
}
