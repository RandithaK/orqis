use std::time::Duration;

use futures_util::StreamExt;
use gpui::Context;
use orqis_protocol::{Event, HelloData, HelloEvent, ResourceSample, SettingsView, SystemResponse};
use serde_json::Value;
use tokio_tungstenite::tungstenite::Message as WsMessage;

use super::client::on_tokio;
use super::live_runs;
use super::run::WorkspaceMode;
use super::AppStores;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ConnectionStatus {
    #[default]
    Connecting,
    Live,
    Disconnected,
}

pub struct ConnectionStore {
    pub status: ConnectionStatus,
    pub version: Option<String>,
    pub system: Option<SystemResponse>,
    was_live: bool,
    started: bool,
}

impl Default for ConnectionStore {
    fn default() -> Self {
        Self::new()
    }
}

impl ConnectionStore {
    pub fn new() -> Self {
        Self {
            status: ConnectionStatus::Connecting,
            version: None,
            system: None,
            was_live: false,
            started: false,
        }
    }

    pub fn is_live(&self) -> bool {
        self.status == ConnectionStatus::Live
    }

    /// Start the `/ws` connection loop with 1s -> 10s exponential backoff and 8s handshake watchdog.
    pub fn start(&mut self, stores: AppStores, cx: &mut Context<Self>) {
        if self.started {
            return;
        }
        self.started = true;
        let ws_url = stores.client.ws_events_url();

        cx.spawn(async move |this, cx| {
            let mut delay = Duration::from_secs(1);

            loop {
                let url_for_conn = ws_url.clone();
                let connect_res = on_tokio(async move {
                    tokio_tungstenite::connect_async(&url_for_conn)
                        .await
                        .ok()
                        .map(|(stream, _)| stream)
                })
                .await;

                match connect_res {
                    None => {
                        let _ = this.update(cx, |store, cx| {
                            if store.status != ConnectionStatus::Disconnected {
                                store.status = ConnectionStatus::Disconnected;
                                cx.notify();
                            }
                        });
                    }
                    Some(mut stream) => {
                        // Read frames with an 8s handshake watchdog on the initial frame.
                        let mut first_frame = true;
                        loop {
                            let next_msg = on_tokio(async move {
                                let fut = stream.next();
                                let res = if first_frame {
                                    match tokio::time::timeout(Duration::from_secs(8), fut).await {
                                        Ok(item) => Ok(item),
                                        Err(_) => Err(()),
                                    }
                                } else {
                                    Ok(fut.await)
                                };
                                (stream, res)
                            })
                            .await;
                            stream = next_msg.0;

                            match next_msg.1 {
                                Err(()) => {
                                    // 8s handshake watchdog tripped
                                    break;
                                }
                                Ok(Some(Ok(WsMessage::Text(txt)))) => {
                                    first_frame = false;
                                    delay = Duration::from_secs(1);
                                    let raw = txt.to_string();
                                    let _ = this.update(cx, |store, cx| {
                                        store.ingest_raw_json(&raw, &stores, cx);
                                    });
                                }
                                Ok(Some(Ok(WsMessage::Ping(_))))
                                | Ok(Some(Ok(WsMessage::Pong(_))))
                                | Ok(Some(Ok(WsMessage::Binary(_))))
                                | Ok(Some(Ok(WsMessage::Frame(_)))) => {
                                    first_frame = false;
                                }
                                Ok(Some(Ok(WsMessage::Close(_)))) | Ok(Some(Err(_))) | Ok(None) => {
                                    break;
                                }
                            }
                        }

                        let _ = this.update(cx, |store, cx| {
                            if store.status != ConnectionStatus::Disconnected {
                                store.status = ConnectionStatus::Disconnected;
                                cx.notify();
                            }
                        });
                    }
                }

                cx.background_executor().timer(delay).await;
                delay = (delay * 2).min(Duration::from_secs(10));
            }
        })
        .detach();
    }

    pub fn ingest_raw_json(&mut self, raw: &str, stores: &AppStores, cx: &mut Context<Self>) {
        if let Ok(hello) = serde_json::from_str::<HelloEvent>(raw) {
            if hello.event_type == "hello" {
                self.handle_hello(hello.data, stores, cx);
                return;
            }
        }
        if let Ok(event) = serde_json::from_str::<Event>(raw) {
            self.ingest_event(event, stores, cx);
        } else {
            tracing::warn!("Ignored malformed engine WS frame");
        }
    }

    pub fn handle_hello(&mut self, hello: HelloData, stores: &AppStores, cx: &mut Context<Self>) {
        self.status = ConnectionStatus::Live;
        self.version = Some(hello.version);
        self.system = Some(hello.system.clone());
        let first_live = !self.was_live;
        self.was_live = true;
        cx.notify();

        let vram_gb = hello.system.budgets.vram_gb;
        let ram_gb = hello.system.budgets.ram_gb;
        let history = hello.history;
        let stores_clone = stores.clone();

        cx.spawn(async move |_, cx| {
            cx.update(|cx| {
                stores_clone.app.update(cx, |app, cx| {
                    app.set_budgets(vram_gb, ram_gb, cx);
                });
                stores_clone.resources.update(cx, |res, cx| {
                    res.ingest_history(&history, cx);
                });
                stores_clone.models.update(cx, |m, cx| {
                    m.refresh(&stores_clone, cx);
                    m.refresh_catalog(&stores_clone, cx);
                    m.refresh_storage(&stores_clone, cx);
                });
                stores_clone.chat.update(cx, |c, cx| {
                    c.refresh_list(None, &stores_clone, cx);
                });
                stores_clone.tools.update(cx, |t, cx| {
                    t.refresh(&stores_clone, cx);
                    t.refresh_activity(&stores_clone, cx);
                });
                stores_clone.agents.update(cx, |a, cx| {
                    a.refresh(&stores_clone, cx);
                });
                stores_clone.projects.update(cx, |p, cx| {
                    p.refresh(&stores_clone, cx);
                });
                stores_clone.images.update(cx, |i, cx| {
                    i.refresh(&stores_clone, cx);
                });
                stores_clone.assistant.update(cx, |a, cx| {
                    a.refresh(&stores_clone, cx);
                });
                stores_clone.settings.update(cx, |s, cx| {
                    s.refresh(&stores_clone, cx);
                });

                if first_live {
                    live_runs::reset_for_live(&stores_clone, cx);
                    stores_clone.run.update(cx, |r, cx| {
                        r.set_mode(WorkspaceMode::Chat, cx);
                    });
                }
            });
        })
        .detach();
    }

    /// Dispatch a parsed [`Event`] (`hello` or any of the 50 EventBus event types) to the owning store.
    pub fn ingest_event(&mut self, event: Event, stores: &AppStores, cx: &mut Context<Self>) {
        let etype = event.event_type;
        let data = event.data;

        if etype == "hello" {
            if let Ok(hello) = serde_json::from_value::<HelloData>(data) {
                self.handle_hello(hello, stores, cx);
            }
            return;
        }

        if etype == "resources.sample" {
            if let Ok(sample) = serde_json::from_value::<ResourceSample>(data) {
                let stores_clone = stores.clone();
                cx.spawn(async move |_, cx| {
                    cx.update(|cx| {
                        let (tok_s, ttft_ms) = {
                            let chat = stores_clone.chat.read(cx);
                            (
                                chat.live_tokens_per_second(),
                                chat.last_stats.as_ref().and_then(|s| s.ttft_ms),
                            )
                        };
                        stores_clone.resources.update(cx, |res, cx| {
                            res.ingest(sample, tok_s, ttft_ms, cx);
                        });
                    });
                })
                .detach();
            }
            return;
        }

        let stores_clone = stores.clone();
        cx.spawn(async move |_, cx| {
            cx.update(|cx| {
                dispatch_domain_event(&etype, &data, &stores_clone, cx);
            });
        })
        .detach();
    }
}

pub fn dispatch_domain_event(etype: &str, data: &Value, stores: &AppStores, cx: &mut gpui::App) {
    if etype.starts_with("assistant.") {
        stores.assistant.update(cx, |a, cx| {
            a.on_event(etype, data, stores, cx);
        });
    } else if etype.starts_with("model.") || etype.starts_with("models.") {
        stores.models.update(cx, |m, cx| {
            m.on_event(etype, data, stores, cx);
        });
    } else if etype.starts_with("chat.") {
        stores.chat.update(cx, |c, cx| {
            c.on_event(etype, data, stores, cx);
        });
    } else if etype.starts_with("run.") || etype.starts_with("step.") || etype == "route.decided" {
        live_runs::on_run_event(etype, data, stores, cx);
    } else if etype == "agents.changed" {
        stores.agents.update(cx, |a, cx| {
            a.on_event(etype, stores, cx);
        });
    } else if etype == "projects.changed" {
        stores.projects.update(cx, |p, cx| {
            p.on_event(etype, stores, cx);
        });
    } else if etype == "settings.changed" {
        if let Ok(settings) = serde_json::from_value::<SettingsView>(data.clone()) {
            stores.settings.update(cx, |s, cx| {
                s.ingest(settings, stores, cx);
            });
        }
    } else if etype.starts_with("tool.")
        || etype.starts_with("tools.")
        || etype.starts_with("approval.")
    {
        stores.tools.update(cx, |t, cx| {
            t.on_event(etype, data, stores, cx);
        });
    } else if etype.starts_with("image.") || etype.starts_with("images.") {
        stores.images.update(cx, |i, cx| {
            i.on_event(etype, data, stores, cx);
        });
    }
}
