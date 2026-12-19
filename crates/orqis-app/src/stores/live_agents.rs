use gpui::Context;
use orqis_protocol::{AgentBody, AgentSpec, AgentsListResponse, DeleteAgentResponse};

use super::AppStores;

pub struct AgentsStore {
    pub agents: Vec<AgentSpec>,
}

impl Default for AgentsStore {
    fn default() -> Self {
        Self::new()
    }
}

impl AgentsStore {
    pub fn new() -> Self {
        Self { agents: Vec::new() }
    }

    pub fn by_id(&self, id: &str) -> Option<&AgentSpec> {
        self.agents.iter().find(|a| a.id == id)
    }

    pub fn refresh(&mut self, stores: &AppStores, cx: &mut Context<Self>) {
        let client = stores.client.clone();
        cx.spawn(async move |this, cx| {
            match client.get::<AgentsListResponse>("/api/agents").await {
                Ok(resp) => {
                    let _ = this.update(cx, |store, cx| {
                        store.agents = resp.agents;
                        cx.notify();
                    });
                }
                Err(e) => {
                    tracing::warn!("Could not load agents: {e}");
                }
            }
        })
        .detach();
    }

    pub fn create(&mut self, body: AgentBody, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            if let Err(e) = stores_clone
                .client
                .post::<AgentSpec, _>("/api/agents", &body)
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

    pub fn update(
        &mut self,
        id: String,
        patch: AgentBody,
        stores: &AppStores,
        cx: &mut Context<Self>,
    ) {
        // Optimistic update
        if let Some(a) = self.agents.iter_mut().find(|a| a.id == id) {
            if let Some(ref name) = patch.name {
                a.name = name.clone();
            }
            if let Some(role) = patch.role {
                a.role = role;
            }
            if let Some(ref model) = patch.model {
                a.model = model.clone();
            }
            if let Some(ref tools) = patch.tools {
                a.tools = tools.clone();
            }
            if let Some(ref desc) = patch.description {
                a.description = desc.clone();
            }
            if let Some(ref instr) = patch.instructions {
                a.instructions = instr.clone();
            }
            if let Some(active) = patch.active {
                a.active = active;
            }
            cx.notify();
        }

        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            if let Err(e) = stores_clone
                .client
                .put::<AgentSpec, _>(&format!("/api/agents/{id}"), &patch)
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

    pub fn delete(&mut self, id: String, stores: &AppStores, cx: &mut Context<Self>) {
        let stores_clone = stores.clone();
        cx.spawn(async move |this, cx| {
            if let Err(e) = stores_clone
                .client
                .delete::<DeleteAgentResponse>(&format!("/api/agents/{id}"))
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

    pub fn on_event(&mut self, event_type: &str, stores: &AppStores, cx: &mut Context<Self>) {
        if event_type == "agents.changed" {
            self.refresh(stores, cx);
        }
    }
}
