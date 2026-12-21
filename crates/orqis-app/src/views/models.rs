use std::path::Path;
use std::time::Duration;

use gpui::{
    div, prelude::FluentBuilder as _, px, AppContext as _, Context, CursorStyle, ElementId, Entity,
    Hsla, InteractiveElement as _, IntoElement, ParentElement, Render, SharedString, Styled,
    Subscription, TimedTransformation, Transformation, WeakEntity, Window,
};
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use orqis_protocol::{
    CatalogView, DownloadStatusView, ModelConfigPatch, ModelView, RuntimeInfo, StorageFileEntry,
    StorageResponse,
};
use orqis_ui_kit::{
    icon, Badge, BadgeTone, Button, ButtonSize, ButtonVariant, Card, CardHeader, Empty, Field,
    IconButton, Input, InputEvent, InputState, Modal, OrqisIcon, OrqisTheme, PageContainer,
    PageHeader, Progress, ProgressTone, StackedBar, StackedSegment, TabItem, Tabs,
};

use crate::stores::{AppStores, ModelPendingOp};

const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
const MIB: f64 = 1024.0 * 1024.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum ModelsTab {
    #[default]
    Installed,
    Catalog,
    Storage,
}

struct ConfigureModalState {
    model_id: String,
    ctx: u32,
    gpu_layers: u32,
    min_ctx: u32,
    max_ctx: u32,
    layers: u32,
    ctx_slider: Entity<SliderState>,
    gpu_slider: Entity<SliderState>,
    _subscriptions: Vec<Subscription>,
}

pub struct ModelsView {
    stores: AppStores,
    tab: ModelsTab,
    catalog_query: String,
    catalog_search_input: Option<Entity<InputState>>,
    configure_modal: Option<ConfigureModalState>,
    _subscriptions: Vec<Subscription>,
    _search_subscription: Option<Subscription>,
}

impl ModelsView {
    pub fn new(stores: AppStores, cx: &mut Context<Self>) -> Self {
        let models_sub = cx.observe(&stores.models, |_, _, cx| cx.notify());
        let conn_sub = cx.observe(&stores.connection, |_, _, cx| cx.notify());

        if stores.connection.read(cx).is_live() && stores.models.read(cx).runtime.is_none() {
            let stores_clone = stores.clone();
            stores.models.update(cx, |m, cx| {
                m.refresh(&stores_clone, cx);
                m.refresh_catalog(&stores_clone, cx);
                m.refresh_storage(&stores_clone, cx);
            });
        }

        Self {
            stores,
            tab: ModelsTab::Installed,
            catalog_query: String::new(),
            catalog_search_input: None,
            configure_modal: None,
            _subscriptions: vec![models_sub, conn_sub],
            _search_subscription: None,
        }
    }

    fn set_tab(&mut self, tab: ModelsTab, cx: &mut Context<Self>) {
        if self.tab == tab {
            return;
        }
        self.tab = tab;
        if self.stores.connection.read(cx).is_live() {
            let stores_clone = self.stores.clone();
            match tab {
                ModelsTab::Installed => {
                    self.stores.models.update(cx, |m, cx| {
                        m.refresh(&stores_clone, cx);
                    });
                }
                ModelsTab::Catalog => {
                    self.stores.models.update(cx, |m, cx| {
                        m.refresh_catalog(&stores_clone, cx);
                    });
                }
                ModelsTab::Storage => {
                    self.stores.models.update(cx, |m, cx| {
                        m.refresh_storage(&stores_clone, cx);
                    });
                }
            }
        }
        cx.notify();
    }

    fn import_gguf(&mut self, cx: &mut Context<Self>) {
        let bridge = self.stores.bridge.clone();
        let stores_clone = self.stores.clone();
        cx.spawn(async move |this, cx| {
            let picked = bridge.pick_gguf_file().await;
            let Some(path) = picked else {
                return;
            };
            let _ = this.update(cx, |view, cx| {
                view.tab = ModelsTab::Installed;
                view.stores.models.update(cx, |m, cx| {
                    m.import_file(path, &stores_clone, cx);
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn refresh_runtime_and_models(&mut self, cx: &mut Context<Self>) {
        let stores_clone = self.stores.clone();
        self.stores.models.update(cx, |m, cx| {
            m.refresh(&stores_clone, cx);
        });
        self.stores.settings.update(cx, |s, cx| {
            s.refresh_runtime(&stores_clone, cx);
        });
    }

    fn open_configure(&mut self, model_id: String, cx: &mut Context<Self>) {
        let (model, runtime) = {
            let store = self.stores.models.read(cx);
            let Some(m) = store.by_id(&model_id).cloned() else {
                return;
            };
            (m, store.runtime.clone())
        };

        let min_ctx = if model.ctx < 1024 {
            512
        } else if model.ctx < 2048 {
            1024
        } else {
            2048
        };
        let step_ctx = if min_ctx < 2048 { 512.0 } else { 1024.0 };
        let max_ctx = model
            .ctx_train
            .unwrap_or(32_768)
            .max(model.ctx)
            .max(min_ctx + 1024);
        let ctx_val = model.ctx.clamp(min_ctx, max_ctx);

        let layers = model.layers.unwrap_or(99).max(1);
        let default_gpu_layers = runtime.as_ref().map(|r| r.default_gpu_layers).unwrap_or(99);
        let override_gpu_layers = model
            .overrides
            .get("gpu_layers")
            .and_then(|v| v.as_u64())
            .map(|v| v as u32);
        let gpu_layers_val = override_gpu_layers
            .unwrap_or(default_gpu_layers)
            .min(layers);

        let ctx_slider = cx.new(|_| {
            SliderState::new()
                .min(min_ctx as f32)
                .max(max_ctx as f32)
                .step(step_ctx)
                .default_value(ctx_val as f32)
        });
        let gpu_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(layers as f32)
                .step(1.0)
                .default_value(gpu_layers_val as f32)
        });

        let ctx_sub = cx.subscribe(&ctx_slider, |this, _, ev: &SliderEvent, cx| {
            let (SliderEvent::Change(val) | SliderEvent::Release(val)) = ev;
            if let Some(modal) = this.configure_modal.as_mut() {
                let next = (val.end().round() as u32).clamp(modal.min_ctx, modal.max_ctx);
                if modal.ctx != next {
                    modal.ctx = next;
                    cx.notify();
                }
            }
        });
        let gpu_sub = cx.subscribe(&gpu_slider, |this, _, ev: &SliderEvent, cx| {
            let (SliderEvent::Change(val) | SliderEvent::Release(val)) = ev;
            if let Some(modal) = this.configure_modal.as_mut() {
                let next = (val.end().round() as u32).clamp(0, modal.layers);
                if modal.gpu_layers != next {
                    modal.gpu_layers = next;
                    cx.notify();
                }
            }
        });

        self.configure_modal = Some(ConfigureModalState {
            model_id,
            ctx: ctx_val,
            gpu_layers: gpu_layers_val,
            min_ctx,
            max_ctx,
            layers,
            ctx_slider,
            gpu_slider,
            _subscriptions: vec![ctx_sub, gpu_sub],
        });
        cx.notify();
    }

    fn close_configure(&mut self, cx: &mut Context<Self>) {
        if self.configure_modal.take().is_some() {
            cx.notify();
        }
    }

    fn save_configure(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.configure_modal.take() else {
            return;
        };
        let gpu_layers = if modal.gpu_layers >= modal.layers {
            99
        } else {
            i64::from(modal.gpu_layers)
        };
        let patch = ModelConfigPatch {
            ctx: Some(modal.ctx),
            gpu_layers: Some(gpu_layers),
        };
        let stores_clone = self.stores.clone();
        self.stores.models.update(cx, |m, cx| {
            m.update_config(modal.model_id, patch, &stores_clone, cx);
        });
        cx.notify();
    }

    fn reset_configure(&mut self, cx: &mut Context<Self>) {
        let Some(modal) = self.configure_modal.take() else {
            return;
        };
        let stores_clone = self.stores.clone();
        self.stores.models.update(cx, |m, cx| {
            m.reset_config(modal.model_id, &stores_clone, cx);
        });
        cx.notify();
    }

    fn ensure_search_input(
        &mut self,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Entity<InputState> {
        if let Some(existing) = &self.catalog_search_input {
            return existing.clone();
        }
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search models, publishers or capabilities…")
        });
        let sub = cx.subscribe(&input, |this, state, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                let val = state.read(cx).value().to_string();
                if this.catalog_query != val {
                    this.catalog_query = val;
                    cx.notify();
                }
            }
        });
        self.catalog_search_input = Some(input.clone());
        self._search_subscription = Some(sub);
        input
    }

    fn open_storage_folder(&mut self, dir: String, cx: &mut Context<Self>) {
        if let Err(err) = self.stores.bridge.open_path(&dir) {
            self.stores.app.update(cx, |app, cx| {
                app.toast_error(err, cx);
            });
        }
    }

    fn show_storage_file(&mut self, dir: &str, file: &str, cx: &mut Context<Self>) {
        let full = Path::new(dir).join(file);
        let full_str = full.to_string_lossy().to_string();
        if let Err(err) = self.stores.bridge.show_in_folder(&full_str) {
            self.stores.app.update(cx, |app, cx| {
                app.toast_error(err, cx);
            });
        }
    }
}

impl Render for ModelsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        let view = cx.entity().downgrade();

        let (models, runtime, budget_gb, catalog, storage, pending) = {
            let store = self.stores.models.read(cx);
            (
                store.models.clone(),
                store.runtime.clone(),
                store.budget_gb.max(0.0),
                store.catalog.clone(),
                store.storage.clone(),
                store.pending.clone(),
            )
        };

        let mut header = PageHeader::new("Models").subtitle(
            "Local GGUF models, what they cost on this machine, and which ones are loaded.",
        );

        if let Some(rt) = &runtime {
            header = header.action(render_runtime_badge(rt));
        }

        let view_for_import = view.clone();
        header = header.action(
            Button::new("models-import-gguf")
                .secondary()
                .icon(OrqisIcon::Import)
                .label("Import GGUF")
                .on_click(move |_, _, cx| {
                    let _ = view_for_import.update(cx, |this, cx| {
                        this.import_gguf(cx);
                    });
                }),
        );

        let runtime_card = runtime
            .as_ref()
            .map(|rt| render_runtime_status_card(rt, &view, &theme));

        let budget_card = render_budget_bar(&models, budget_gb, &theme);

        let view_for_tabs = view.clone();
        let tabs = div().mb_5().max_w(px(460.0)).child(
            Tabs::new(
                "models-tabs",
                vec![
                    TabItem::new(ModelsTab::Installed, "Installed & Configured"),
                    TabItem::new(ModelsTab::Catalog, "Catalog"),
                    TabItem::new(ModelsTab::Storage, "Storage"),
                ],
                self.tab,
            )
            .on_change(move |next_tab, _, cx| {
                let _ = view_for_tabs.update(cx, |this, cx| {
                    this.set_tab(next_tab, cx);
                });
            }),
        );

        let tab_body = match self.tab {
            ModelsTab::Installed => {
                render_installed_tab(&models, &pending, &self.stores, &view, &theme)
            }
            ModelsTab::Catalog => {
                let search_state = self.ensure_search_input(window, cx);
                let wide = f32::from(window.viewport_size().width) >= 1220.0;
                render_catalog_tab(
                    &catalog,
                    &self.catalog_query,
                    &search_state,
                    budget_gb,
                    wide,
                    &self.stores,
                    &theme,
                )
            }
            ModelsTab::Storage => {
                render_storage_tab(storage.as_ref(), &models, &view, &self.stores, &theme)
            }
        };

        let modal = self.configure_modal.as_ref().and_then(|modal_state| {
            let model = models.iter().find(|m| m.id == modal_state.model_id)?;
            Some(render_configure_modal(
                modal_state,
                model,
                runtime.as_ref(),
                &view,
                &theme,
            ))
        });

        div()
            .relative()
            .size_full()
            .child(
                PageContainer::new()
                    .child(header)
                    .when_some(runtime_card, |el, card| el.child(card))
                    .child(budget_card)
                    .child(tabs)
                    .child(tab_body),
            )
            .when_some(modal, |el, m| el.child(m))
    }
}

fn format_provider_name(provider: &str) -> &str {
    match provider {
        "llama_cpp" => "llama.cpp",
        "ollama" => "Ollama",
        other => other,
    }
}

fn render_runtime_badge(rt: &RuntimeInfo) -> Badge {
    let (tone, status_word) = if !rt.available {
        (BadgeTone::Red, "missing")
    } else if rt.version.is_some() {
        (BadgeTone::Green, "ready")
    } else {
        (BadgeTone::Amber, "not verified")
    };

    let provider = format_provider_name(&rt.provider);
    let mut parts = vec![provider.to_string()];
    if let Some(ver) = rt.version.as_deref().filter(|v| !v.is_empty()) {
        parts.push(ver.to_string());
    }
    let label = format!("{} · {status_word}", parts.join(" "));
    Badge::new(label).tone(tone)
}

fn render_runtime_status_card(
    rt: &RuntimeInfo,
    view: &WeakEntity<ModelsView>,
    theme: &OrqisTheme,
) -> gpui::AnyElement {
    let ready = rt.available && rt.version.is_some();
    let provider = format_provider_name(&rt.provider);
    let view_refresh = view.clone();

    let (bg, border, icon_kind, icon_color) = if ready {
        (theme.surface, theme.border, OrqisIcon::Server, theme.brand)
    } else {
        (
            theme.danger_soft,
            theme.danger.opacity(0.35),
            OrqisIcon::AlertTriangle,
            theme.danger,
        )
    };

    let version_text = match (rt.version.as_deref(), rt.build.as_deref()) {
        (Some(v), Some(b)) if !v.is_empty() && !b.is_empty() => Some(format!("{v} ({b})")),
        (Some(v), _) if !v.is_empty() => Some(v.to_string()),
        (_, Some(b)) if !b.is_empty() => Some(b.to_string()),
        _ => None,
    };

    let badge = if !rt.available {
        Badge::new("Unavailable").tone(BadgeTone::Red)
    } else if rt.version.is_some() {
        Badge::new("Ready").tone(BadgeTone::Green)
    } else {
        Badge::new("Not verified").tone(BadgeTone::Amber)
    };

    let detail_line = if !ready && rt.available {
        format!(
            "{} llama-server is installed but could not be started — Windows may be blocking it (Smart App Control).",
            rt.detail
        )
    } else {
        rt.detail.clone()
    };

    div()
        .mb_4()
        .flex()
        .items_start()
        .justify_between()
        .gap_3()
        .rounded(px(16.0))
        .border_1()
        .border_color(border)
        .bg(bg)
        .px_5()
        .py(px(14.0))
        .child(
            div()
                .flex()
                .min_w_0()
                .flex_1()
                .items_start()
                .gap_3()
                .child(
                    div()
                        .mt(px(2.0))
                        .child(icon(icon_kind, px(18.0), icon_color)),
                )
                .child(
                    div()
                        .min_w_0()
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
                                        .font_weight(gpui::FontWeight::SEMIBOLD)
                                        .text_color(if ready { theme.text } else { theme.danger })
                                        .child(if ready {
                                            format!("Runtime: {provider}")
                                        } else {
                                            format!(
                                                "The inference runtime isn't ready ({provider})."
                                            )
                                        }),
                                )
                                .child(badge)
                                .when_some(version_text, |el, ver| {
                                    el.child(
                                        div()
                                            .font_family(theme.font_mono.clone())
                                            .text_size(px(11.5))
                                            .text_color(if ready {
                                                theme.muted
                                            } else {
                                                theme.danger
                                            })
                                            .child(ver),
                                    )
                                }),
                        )
                        .when(!detail_line.is_empty(), |el| {
                            el.child(
                                div()
                                    .mt_1()
                                    .text_size(px(12.5))
                                    .text_color(if ready { theme.muted } else { theme.danger })
                                    .child(detail_line),
                            )
                        })
                        .child(
                            div()
                                .mt(px(4.0))
                                .flex()
                                .flex_wrap()
                                .gap_x_4()
                                .gap_y_1()
                                .text_size(px(11.5))
                                .text_color(if ready {
                                    theme.faint
                                } else {
                                    theme.danger.opacity(0.85)
                                })
                                .child(format!("KV cache: {}", rt.kv_cache_type))
                                .child(format!("Default GPU layers: {}", rt.default_gpu_layers))
                                .child(format!("Overhead: {:.2} GB", rt.vram_overhead_gb)),
                        ),
                ),
        )
        .child(
            Button::new("models-runtime-refresh")
                .secondary()
                .size(ButtonSize::Sm)
                .icon(OrqisIcon::RefreshCw)
                .label("Refresh")
                .on_click(move |_, _, cx| {
                    let _ = view_refresh.update(cx, |this, cx| {
                        this.refresh_runtime_and_models(cx);
                    });
                }),
        )
        .into_any_element()
}

fn render_budget_bar(models: &[ModelView], budget_gb: f64, theme: &OrqisTheme) -> gpui::AnyElement {
    let resident: Vec<&ModelView> = models
        .iter()
        .filter(|m| m.state == "loaded" || m.state == "loading")
        .collect();

    let palette = [theme.series_1, theme.series_2, theme.series_3, theme.brand];
    let committed: f64 = resident
        .iter()
        .map(|m| m.vram_gb.unwrap_or(0.0).max(0.0))
        .sum();

    let summary = if resident.is_empty() {
        format!("Nothing loaded · 0.0 of {budget_gb:.1} GB committed")
    } else {
        let names = resident
            .iter()
            .map(|m| m.name.as_str())
            .collect::<Vec<_>>()
            .join(" + ");
        format!("{names} · {committed:.1} of {budget_gb:.1} GB committed")
    };

    let segments: Vec<StackedSegment> = resident
        .iter()
        .enumerate()
        .map(|(i, m)| {
            StackedSegment::new(
                m.name.clone(),
                m.vram_gb.unwrap_or(0.0).max(0.0),
                palette[i % palette.len()],
            )
        })
        .collect();

    Card::new()
        .mb_5()
        .px_5()
        .py_4()
        .child(
            div()
                .mb(px(10.0))
                .flex()
                .flex_wrap()
                .items_baseline()
                .justify_between()
                .gap_2()
                .text_size(px(13.0))
                .child(
                    div()
                        .font_weight(gpui::FontWeight::MEDIUM)
                        .text_color(theme.text)
                        .child("VRAM residency budget"),
                )
                .child(div().text_color(theme.muted).child(summary)),
        )
        .child(
            StackedBar::new("models-vram-budget", segments, budget_gb)
                .unit(" GB")
                .show_free(true),
        )
        .into_any_element()
}

fn state_style<'a>(state: &'a str, theme: &OrqisTheme) -> (&'a str, BadgeTone, Hsla, Option<Hsla>) {
    match state {
        "loaded" => ("Loaded", BadgeTone::Green, theme.brand, None),
        "loading" => ("Loading…", BadgeTone::Amber, theme.warn, None),
        "unloading" => ("Unloading…", BadgeTone::Amber, theme.warn, None),
        "on-demand" => (
            "On demand",
            BadgeTone::Gray,
            theme.surface_3,
            Some(theme.border),
        ),
        "downloading" => ("Downloading", BadgeTone::Blue, theme.info, None),
        "not-installed" => (
            "Not downloaded",
            BadgeTone::Outline,
            gpui::transparent_black(),
            Some(theme.border),
        ),
        "error" => ("Error", BadgeTone::Red, theme.danger, None),
        other => (other, BadgeTone::Gray, theme.surface_3, Some(theme.border)),
    }
}

fn render_installed_tab(
    models: &[ModelView],
    pending: &std::collections::HashMap<String, ModelPendingOp>,
    stores: &AppStores,
    view: &WeakEntity<ModelsView>,
    theme: &OrqisTheme,
) -> gpui::AnyElement {
    if models.is_empty() {
        return Card::new()
            .child(
                Empty::new(OrqisIcon::Box, "No models configured")
                    .hint("Add models to configs/models.yaml or import a GGUF file."),
            )
            .into_any_element();
    }

    let mut list = div().flex().flex_col().gap_3();

    for (ix, m) in models.iter().enumerate() {
        let (state_label, state_tone, dot_bg, dot_border) = state_style(&m.state, theme);
        let busy = pending.get(&m.id).copied();

        let mut dot = div()
            .size(px(10.0))
            .flex_shrink_0()
            .rounded_full()
            .bg(dot_bg);
        if let Some(border) = dot_border {
            dot = dot.border_1().border_color(border);
        }

        let show_params = m
            .params
            .as_deref()
            .filter(|p| !p.is_empty() && !m.name.contains(*p));

        let mut meta_parts = vec![m.file.clone()];
        if let Some(q) = m.quant.as_deref().filter(|q| !q.is_empty()) {
            meta_parts.push(q.to_string());
        }
        if let Some(arch) = m.architecture.as_deref().filter(|a| !a.is_empty()) {
            meta_parts.push(arch.to_string());
        }
        let meta_line = meta_parts.join(" · ");

        let actions = render_model_actions(ix, m, busy, stores, view, theme);

        let vram_label = if m.vram_source.as_deref() == Some("estimated") {
            "VRAM (est.)"
        } else {
            "VRAM"
        };
        let ctx_str = format_ctx_short(m.ctx);
        let speed_str = m
            .profile
            .as_ref()
            .and_then(|p| p.tok_s)
            .map(|v| format!("{v:.1} tok/s"))
            .unwrap_or_else(|| "—".to_string());
        let ttft_str = m
            .profile
            .as_ref()
            .and_then(|p| p.ttft_ms)
            .map(|v| format!("{v:.0} ms"))
            .unwrap_or_else(|| "—".to_string());
        let load_str = m
            .profile
            .as_ref()
            .and_then(|p| p.load_s)
            .map(|v| format!("{v:.1}s"))
            .unwrap_or_else(|| "—".to_string());

        let has_overrides = m.overrides.as_object().is_some_and(|obj| !obj.is_empty());

        let card = Card::new()
            .px_5()
            .py_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .child(dot)
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        div()
                                            .text_size(px(14.5))
                                            .font_weight(gpui::FontWeight::SEMIBOLD)
                                            .text_color(theme.text)
                                            .child(m.name.clone()),
                                    )
                                    .when_some(show_params, |el, p| {
                                        el.child(Badge::new(p.to_string()).tone(BadgeTone::Outline))
                                    })
                                    .child(Badge::new(state_label).tone(state_tone))
                                    .when(m.configured, |el| {
                                        el.child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(theme.faint)
                                                .child(format!("role: {}", m.id)),
                                        )
                                    })
                                    .when(has_overrides, |el| {
                                        el.child(Badge::new("custom").tone(BadgeTone::Blue))
                                    }),
                            )
                            .child(
                                div()
                                    .mt(px(2.0))
                                    .truncate()
                                    .font_family(theme.font_mono.clone())
                                    .text_size(px(11.5))
                                    .text_color(theme.muted)
                                    .child(meta_line),
                            ),
                    )
                    .child(actions),
            )
            .when(m.state == "error", |el| {
                el.when_some(m.error.clone(), |el, err| {
                    el.child(
                        div()
                            .mt_3()
                            .max_h(px(112.0))
                            .overflow_hidden()
                            .rounded(px(8.0))
                            .bg(theme.danger_soft)
                            .px_3()
                            .py_2()
                            .font_family(theme.font_mono.clone())
                            .text_size(px(11.5))
                            .text_color(theme.danger)
                            .child(err),
                    )
                })
            })
            .child(
                div()
                    .mt_3()
                    .flex()
                    .flex_wrap()
                    .items_end()
                    .gap_x_6()
                    .gap_y_2()
                    .border_t_1()
                    .border_color(theme.border)
                    .pl(px(26.0))
                    .pt_3()
                    .child(
                        div()
                            .flex()
                            .flex_1()
                            .flex_wrap()
                            .items_center()
                            .gap_1()
                            .children(m.caps.iter().map(|c| {
                                Badge::new(c.clone())
                                    .tone(BadgeTone::Gray)
                                    .py(px(2.0))
                                    .text_size(px(11.0))
                            }))
                            .when(!m.configured, |el| {
                                el.child(
                                    div()
                                        .text_size(px(11.5))
                                        .text_color(theme.faint)
                                        .child("Not assigned to a role yet"),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .gap_6()
                            .text_size(px(12.5))
                            .child(render_stat("Disk", format_gb(m.size_gb, 1), theme))
                            .child(render_stat(vram_label, format_gb(m.vram_gb, 1), theme))
                            .child(render_stat("Context", ctx_str, theme))
                            .child(render_stat("Speed", speed_str, theme))
                            .child(render_stat("First token", ttft_str, theme))
                            .child(render_stat("Load", load_str, theme)),
                    ),
            );

        list = list.child(card);
    }

    list.child(
        div()
            .px_1()
            .pt_1()
            .text_size(px(12.0))
            .text_color(theme.faint)
            .child("Speed, first-token latency, load time and measured VRAM come from Profile, which runs a short fixed prompt on this machine."),
    )
    .into_any_element()
}

fn render_model_actions(
    ix: usize,
    m: &ModelView,
    busy: Option<ModelPendingOp>,
    stores: &AppStores,
    view: &WeakEntity<ModelsView>,
    theme: &OrqisTheme,
) -> gpui::AnyElement {
    let mut row = div().flex().flex_shrink_0().items_center().gap(px(6.0));

    if m.installed {
        let model_id_prof = m.id.clone();
        let stores_prof = stores.clone();
        let profile_disabled = m.profiling || busy.is_some();
        if m.profiling {
            row = row.child(render_spinner_button(
                format!("models-profile-{ix}"),
                ButtonVariant::Ghost,
                "Profiling…",
                px(0.0),
                theme,
            ));
        } else {
            row = row.child(
                Button::new(SharedString::from(format!("models-profile-{ix}")))
                    .ghost()
                    .size(ButtonSize::Sm)
                    .icon(OrqisIcon::Gauge)
                    .label("Profile")
                    .disabled(profile_disabled)
                    .on_click(move |_, _, cx| {
                        let sc = stores_prof.clone();
                        let id = model_id_prof.clone();
                        stores_prof.models.update(cx, |s, cx| {
                            s.profile(id, &sc, cx);
                        });
                    }),
            );
        }

        let model_id_cfg = m.id.clone();
        let view_cfg = view.clone();
        row = row.child(
            Button::new(SharedString::from(format!("models-configure-{ix}")))
                .ghost()
                .size(ButtonSize::Sm)
                .icon(OrqisIcon::SlidersHorizontal)
                .label("Configure")
                .on_click(move |_, _, cx| {
                    let id = model_id_cfg.clone();
                    let _ = view_cfg.update(cx, |this, cx| {
                        this.open_configure(id, cx);
                    });
                }),
        );

        if m.state == "loaded" {
            let model_id_unload = m.id.clone();
            let stores_unload = stores.clone();
            let unload_disabled = busy.is_some() || m.profiling;
            if busy == Some(ModelPendingOp::Unload) {
                row = row.child(render_spinner_button(
                    format!("models-unload-{ix}"),
                    ButtonVariant::Secondary,
                    "Unloading",
                    px(96.0),
                    theme,
                ));
            } else {
                row = row.child(
                    Button::new(SharedString::from(format!("models-unload-{ix}")))
                        .secondary()
                        .size(ButtonSize::Sm)
                        .w(px(96.0))
                        .label("Unload")
                        .disabled(unload_disabled)
                        .on_click(move |_, _, cx| {
                            let sc = stores_unload.clone();
                            let id = model_id_unload.clone();
                            stores_unload.models.update(cx, |s, cx| {
                                s.unload(id, &sc, cx);
                            });
                        }),
                );
            }
        } else if busy == Some(ModelPendingOp::Load) || m.state == "loading" {
            row = row.child(render_spinner_button(
                format!("models-load-{ix}"),
                ButtonVariant::Soft,
                "Loading",
                px(96.0),
                theme,
            ));
        } else {
            let model_id_load = m.id.clone();
            let stores_load = stores.clone();
            let load_disabled = busy.is_some() || m.profiling;
            row = row.child(
                Button::new(SharedString::from(format!("models-load-{ix}")))
                    .soft()
                    .size(ButtonSize::Sm)
                    .w(px(96.0))
                    .label("Load")
                    .disabled(load_disabled)
                    .on_click(move |_, _, cx| {
                        let sc = stores_load.clone();
                        let id = model_id_load.clone();
                        stores_load.models.update(cx, |s, cx| {
                            s.load(id, &sc, cx);
                        });
                    }),
            );
        }
    } else if let Some(dl) = &m.download {
        row = row.child(render_download_progress(
            format!("models-cancel-dl-{ix}"),
            dl,
            stores,
            theme,
        ));
    } else if m.source.is_some() || m.ollama_tag.is_some() {
        let model_id_dl = m.id.clone();
        let stores_dl = stores.clone();
        row = row.child(
            Button::new(SharedString::from(format!("models-download-{ix}")))
                .soft()
                .size(ButtonSize::Sm)
                .icon(OrqisIcon::Download)
                .label("Download")
                .on_click(move |_, _, cx| {
                    let sc = stores_dl.clone();
                    let id = model_id_dl.clone();
                    stores_dl.models.update(cx, |s, cx| {
                        s.download(id, &sc, cx);
                    });
                }),
        );
    }

    row.into_any_element()
}

fn render_spinner_button(
    id: impl Into<SharedString>,
    variant: ButtonVariant,
    label: impl Into<SharedString>,
    width: gpui::Pixels,
    theme: &OrqisTheme,
) -> gpui::AnyElement {
    let (bg, fg, border) = match variant {
        ButtonVariant::Soft => (theme.brand_soft, theme.brand_ink, gpui::transparent_black()),
        ButtonVariant::Ghost => (
            gpui::transparent_black(),
            theme.muted,
            gpui::transparent_black(),
        ),
        _ => (theme.surface, theme.text, theme.border),
    };
    let mut el = div()
        .id(ElementId::Name(id.into()))
        .flex()
        .h(px(32.0))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .gap(px(6.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(border)
        .bg(bg)
        .px(px(10.0))
        .text_size(px(12.5))
        .font_weight(gpui::FontWeight::MEDIUM)
        .text_color(fg)
        .opacity(0.65);

    if f32::from(width) > 0.0 {
        el = el.w(width);
    }

    el.child(
        icon(OrqisIcon::Loader2, px(15.0), fg).with_timed_transformation(
            TimedTransformation::rotation(Duration::from_millis(900), Transformation::default()),
        ),
    )
    .child(label.into())
    .into_any_element()
}

fn render_download_progress(
    cancel_id: impl Into<SharedString>,
    d: &DownloadStatusView,
    stores: &AppStores,
    theme: &OrqisTheme,
) -> gpui::AnyElement {
    let pct = match d.total {
        Some(t) if t > 0 => ((d.received as f64 / t as f64) * 100.0) as f32,
        _ => 0.0,
    };
    let received_str = format!("{:.2}", d.received as f64 / GIB);
    let total_str = d
        .total
        .filter(|&t| t > 0)
        .map(|t| format!("{:.2}", t as f64 / GIB))
        .unwrap_or_else(|| "?".to_string());
    let speed_str = format!("{:.1} MB/s", d.bytes_per_s / MIB);

    let key = d.key.clone();
    let stores_cancel = stores.clone();

    div()
        .w(px(230.0))
        .child(
            div()
                .mb_1()
                .flex()
                .justify_between()
                .text_size(px(11.5))
                .text_color(theme.muted)
                .child(format!("{received_str} / {total_str} GB"))
                .child(speed_str),
        )
        .child(
            div()
                .flex()
                .items_center()
                .gap_2()
                .child(div().flex_1().child(Progress::new(pct)))
                .child(IconButton::new(cancel_id.into(), OrqisIcon::X).on_click(
                    move |_, _, cx| {
                        let sc = stores_cancel.clone();
                        let k = key.clone();
                        stores_cancel.models.update(cx, |s, cx| {
                            s.cancel_download(k, &sc, cx);
                        });
                    },
                )),
        )
        .into_any_element()
}

fn render_stat(label: &str, value: String, theme: &OrqisTheme) -> gpui::AnyElement {
    div()
        .flex()
        .flex_col()
        .child(div().text_color(theme.muted).child(label.to_string()))
        .child(
            div()
                .mt(px(2.0))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.text)
                .child(value),
        )
        .into_any_element()
}

fn render_configure_modal(
    modal: &ConfigureModalState,
    model: &ModelView,
    runtime: Option<&RuntimeInfo>,
    view: &WeakEntity<ModelsView>,
    theme: &OrqisTheme,
) -> gpui::AnyElement {
    let kv_type = runtime.map(|r| r.kv_cache_type.as_str()).unwrap_or("f16");
    let kv_bytes = kv_bytes_per_value(kv_type);
    let overhead = runtime.map(|r| r.vram_overhead_gb).unwrap_or(0.35);

    let on_gpu = (f64::from(modal.gpu_layers) / f64::from(modal.layers)).min(1.0);
    let weights = model.size_gb.unwrap_or(0.0) * on_gpu;
    let kv = model
        .kv_values_per_token
        .map(|v| (v as f64 * f64::from(modal.ctx) * kv_bytes * on_gpu) / GIB);
    let total = weights + kv.unwrap_or(0.0) + overhead;

    let ctx_label = format!("Context length — {} tokens", format_commas(modal.ctx));
    let ctx_hint = format!(
        "Trained up to {}. More context lets agents see more, but the KV cache grows linearly.",
        format_commas(modal.max_ctx)
    );
    let gpu_label = if modal.gpu_layers >= modal.layers {
        format!("GPU layers — all {}", modal.layers)
    } else {
        format!("GPU layers — {} of {}", modal.gpu_layers, modal.layers)
    };

    let view_close = view.clone();
    let view_cancel = view.clone();
    let view_reset = view.clone();
    let view_save = view.clone();

    Modal::new(
        "models-configure-modal",
        true,
        format!("Configure {}", model.name),
    )
    .on_close(move |_, cx| {
        let _ = view_close.update(cx, |this, cx| {
            this.close_configure(cx);
        });
    })
    .child(
        div()
            .flex()
            .flex_col()
            .gap_5()
            .p_5()
            .child(
                Field::new(ctx_label).hint(ctx_hint).child(
                    div()
                        .pt_1()
                        .child(Slider::new(&modal.ctx_slider).horizontal().bg(theme.brand)),
                ),
            )
            .child(
                Field::new(gpu_label)
                    .hint("Layers left on the CPU save VRAM but run much slower.")
                    .child(
                        div()
                            .pt_1()
                            .child(Slider::new(&modal.gpu_slider).horizontal().bg(theme.brand)),
                    ),
            )
            .child(
                div()
                    .rounded(px(12.0))
                    .bg(theme.surface_2)
                    .px_4()
                    .py_3()
                    .text_size(px(12.5))
                    .child(render_estimate_row(
                        "Weights on GPU",
                        format_gb(Some(weights), 2),
                        theme,
                    ))
                    .child(render_estimate_row(
                        &format!("KV cache ({kv_type})"),
                        kv.map(|v| format_gb(Some(v), 2))
                            .unwrap_or_else(|| "unknown".to_string()),
                        theme,
                    ))
                    .child(render_estimate_row(
                        "Runtime overhead",
                        format_gb(Some(overhead), 2),
                        theme,
                    ))
                    .child(
                        div()
                            .mt_2()
                            .flex()
                            .justify_between()
                            .border_t_1()
                            .border_color(theme.border)
                            .pt_2()
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child("Estimated VRAM")
                            .child(format_gb(Some(total), 2)),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.muted)
                    .child("Changes apply the next time the model loads. Re-run Profile afterwards to measure the real cost."),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        Button::new("models-configure-reset")
                            .ghost()
                            .icon(OrqisIcon::RotateCcw)
                            .label("Reset")
                            .on_click(move |_, _, cx| {
                                let _ = view_reset.update(cx, |this, cx| {
                                    this.reset_configure(cx);
                                });
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("models-configure-cancel")
                                    .secondary()
                                    .label("Cancel")
                                    .on_click(move |_, _, cx| {
                                        let _ = view_cancel.update(cx, |this, cx| {
                                            this.close_configure(cx);
                                        });
                                    }),
                            )
                            .child(
                                Button::new("models-configure-save")
                                    .primary()
                                    .label("Save")
                                    .on_click(move |_, _, cx| {
                                        let _ = view_save.update(cx, |this, cx| {
                                            this.save_configure(cx);
                                        });
                                    }),
                            ),
                    ),
            ),
    )
    .into_any_element()
}

fn render_estimate_row(label: &str, value: String, theme: &OrqisTheme) -> gpui::AnyElement {
    div()
        .flex()
        .justify_between()
        .py(px(1.5))
        .child(div().text_color(theme.muted).child(label.to_string()))
        .child(
            div()
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(theme.text)
                .child(value),
        )
        .into_any_element()
}

fn render_catalog_tab(
    catalog: &[CatalogView],
    query: &str,
    search_input: &Entity<InputState>,
    budget_gb: f64,
    wide: bool,
    stores: &AppStores,
    theme: &OrqisTheme,
) -> gpui::AnyElement {
    let q_lower = query.trim().to_lowercase();
    let filtered: Vec<&CatalogView> = catalog
        .iter()
        .filter(|c| {
            if q_lower.is_empty() {
                return true;
            }
            let haystack = format!(
                "{} {} {} {}",
                c.entry.name,
                c.entry.publisher,
                c.entry.repo,
                c.entry.caps.join(" ")
            )
            .to_lowercase();
            haystack.contains(&q_lower)
        })
        .collect();

    let search_bar = div().mb_4().max_w(px(420.0)).child(
        Input::new(search_input)
            .prefix(icon(OrqisIcon::Search, px(15.0), theme.faint))
            .cleanable(true),
    );

    if catalog.is_empty() {
        return div()
            .child(search_bar)
            .child(
                Card::new().child(
                    Empty::new(OrqisIcon::Package, "No catalog models available").hint(
                        "Connect to the Orqis engine to browse curated HuggingFace GGUF models.",
                    ),
                ),
            )
            .into_any_element();
    }

    if filtered.is_empty() {
        return div()
            .child(search_bar)
            .child(
                Card::new().child(
                    Empty::new(OrqisIcon::Search, "No matching models")
                        .hint("Try searching a different model name, publisher, or capability."),
                ),
            )
            .into_any_element();
    }

    let cols = if wide { 3 } else { 2 };
    let mut grid = div().grid().grid_cols(cols).gap_4();

    for (ix, c) in filtered.into_iter().enumerate() {
        let entry = &c.entry;
        let too_large = entry.size_gb + 0.5 > budget_gb;

        let action = if let Some(dl) = &c.download {
            render_download_progress(format!("models-catalog-cancel-{ix}"), dl, stores, theme)
        } else if c.installed {
            Badge::new("Downloaded")
                .tone(BadgeTone::Green)
                .icon(OrqisIcon::Check)
                .into_any_element()
        } else {
            let entry_id = entry.id.clone();
            let stores_dl = stores.clone();
            Button::new(SharedString::from(format!("models-catalog-download-{ix}")))
                .soft()
                .size(ButtonSize::Sm)
                .icon(OrqisIcon::Download)
                .label("Download")
                .on_click(move |_, _, cx| {
                    let sc = stores_dl.clone();
                    let id = entry_id.clone();
                    stores_dl.models.update(cx, |s, cx| {
                        s.download_catalog(id, &sc, cx);
                    });
                })
                .into_any_element()
        };

        let card = Card::new()
            .flex()
            .flex_col()
            .p_5()
            .child(
                div()
                    .text_size(px(14.5))
                    .font_weight(gpui::FontWeight::SEMIBOLD)
                    .text_color(theme.text)
                    .child(entry.name.clone()),
            )
            .child(
                div()
                    .mt(px(2.0))
                    .text_size(px(12.5))
                    .text_color(theme.muted)
                    .child(format!(
                        "{} · {} · {}",
                        entry.publisher, entry.params, entry.quant
                    )),
            )
            .child(
                div()
                    .mt_3()
                    .flex()
                    .flex_wrap()
                    .gap_1()
                    .children(entry.caps.iter().map(|cap| {
                        Badge::new(cap.clone())
                            .tone(BadgeTone::Gray)
                            .py(px(2.0))
                            .text_size(px(11.0))
                    })),
            )
            .child(
                div()
                    .mt_3()
                    .flex_1()
                    .text_size(px(12.5))
                    .text_color(theme.muted)
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_baseline()
                            .gap_x_1()
                            .child(format!(
                                "{:.1} GB · {} ·",
                                entry.size_gb,
                                format_ctx_short(entry.ctx)
                            ))
                            .child(
                                div()
                                    .font_family(theme.font_mono.clone())
                                    .text_size(px(11.5))
                                    .child(entry.repo.clone()),
                            ),
                    )
                    .when(too_large, |el| {
                        el.child(
                            div()
                                .mt(px(6.0))
                                .text_size(px(12.0))
                                .text_color(theme.warn)
                                .child(format!(
                                    "Larger than your {budget_gb:.1} GB VRAM budget: it will only run partly on the CPU."
                                )),
                        )
                    }),
            )
            .child(div().mt_4().flex().items_center().child(action));

        grid = grid.child(card);
    }

    div().child(search_bar).child(grid).into_any_element()
}

fn render_storage_tab(
    storage: Option<&StorageResponse>,
    models: &[ModelView],
    view: &WeakEntity<ModelsView>,
    stores: &AppStores,
    theme: &OrqisTheme,
) -> gpui::AnyElement {
    let Some(st) = storage else {
        let sc = stores.clone();
        return Card::new()
            .child(
                Empty::new(OrqisIcon::HardDrive, "Loading storage info…").action(
                    Button::new("models-storage-refresh")
                        .secondary()
                        .size(ButtonSize::Sm)
                        .icon(OrqisIcon::RefreshCw)
                        .label("Refresh")
                        .on_click(move |_, _, cx| {
                            let s = sc.clone();
                            sc.models.update(cx, |m, cx| m.refresh_storage(&s, cx));
                        }),
                ),
            )
            .into_any_element();
    };

    let mut top: Vec<&StorageFileEntry> = st.files.iter().collect();
    top.sort_by(|a, b| b.size_gb.total_cmp(&a.size_gb));

    let palette = [theme.series_1, theme.series_2, theme.series_3];
    let mut segments: Vec<StackedSegment> = top
        .iter()
        .take(3)
        .enumerate()
        .map(|(i, f)| {
            let label = resolve_storage_model_name(f, models).unwrap_or_else(|| f.file.clone());
            StackedSegment::new(label, f.size_gb.max(0.0), palette[i])
        })
        .collect();
    if top.len() > 3 {
        let other_sum: f64 = top.iter().skip(3).map(|f| f.size_gb.max(0.0)).sum();
        segments.push(StackedSegment::new("Other", other_sum, theme.faint));
    }

    let dir_for_open = st.directory.clone();
    let view_open = view.clone();
    let open_btn = Button::new("models-storage-open-folder")
        .secondary()
        .size(ButtonSize::Sm)
        .icon(OrqisIcon::FolderOpen)
        .label("Open Folder")
        .on_click(move |_, _, cx| {
            let dir = dir_for_open.clone();
            let _ = view_open.update(cx, |this, cx| {
                this.open_storage_folder(dir, cx);
            });
        });

    let disk_used_pct = if st.disk_total_gb > 0.0 {
        (((st.disk_total_gb - st.disk_free_gb) / st.disk_total_gb) * 100.0).clamp(0.0, 100.0) as f32
    } else {
        0.0
    };
    let disk_tone = if disk_used_pct >= 90.0 {
        ProgressTone::Danger
    } else if disk_used_pct >= 75.0 {
        ProgressTone::Warn
    } else {
        ProgressTone::Brand
    };

    let files_card = Card::new()
        .col_span(2)
        .child(
            CardHeader::new("Model files")
                .icon(OrqisIcon::HardDrive)
                .subtitle(st.directory.clone())
                .action(open_btn),
        )
        .child(
            div().px_5().pb_5().pt_4().child(
                StackedBar::new("models-storage-bar", segments, st.used_gb.max(1.0))
                    .unit(" GB")
                    .show_free(false),
            ),
        );

    let summary_card = Card::new()
        .p_5()
        .flex()
        .flex_col()
        .justify_between()
        .child(
            div()
                .child(
                    div()
                        .text_size(px(13.0))
                        .text_color(theme.muted)
                        .child("Used by models"),
                )
                .child(
                    div()
                        .mt_1()
                        .text_size(px(28.0))
                        .font_weight(gpui::FontWeight::SEMIBOLD)
                        .text_color(theme.text)
                        .child(format!("{:.1} GB", st.used_gb)),
                )
                .child(
                    div()
                        .mt_1()
                        .text_size(px(12.5))
                        .text_color(theme.muted)
                        .child(format!(
                            "{:.0} GB free of {:.0} GB on this drive",
                            st.disk_free_gb, st.disk_total_gb
                        )),
                ),
        )
        .child(
            div()
                .mt_4()
                .child(Progress::new(disk_used_pct).tone(disk_tone)),
        );

    let mut table = Card::new().col_span(3).overflow_hidden().child(
        div()
            .flex()
            .items_center()
            .border_b_1()
            .border_color(theme.border)
            .px_5()
            .py(px(10.0))
            .text_size(px(12.0))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(theme.muted)
            .child(div().min_w_0().flex_1().child("File"))
            .child(div().w(px(220.0)).px_3().child("Model"))
            .child(div().w(px(100.0)).text_right().child("Size"))
            .child(div().w(px(44.0))),
    );

    if st.files.is_empty() {
        table = table.child(
            div()
                .px_5()
                .py_6()
                .text_center()
                .text_size(px(13.0))
                .text_color(theme.muted)
                .child("No model files found in this directory."),
        );
    } else {
        let len = st.files.len();
        for (ix, f) in st.files.iter().enumerate() {
            let model_cell: gpui::AnyElement = if f.partial {
                Badge::new("partial download")
                    .tone(BadgeTone::Amber)
                    .into_any_element()
            } else {
                div()
                    .truncate()
                    .text_color(theme.text)
                    .child(resolve_storage_model_name(f, models).unwrap_or_else(|| "—".to_string()))
                    .into_any_element()
            };

            let dir = st.directory.clone();
            let file_name = f.file.clone();
            let view_reveal = view.clone();

            let mut row = div()
                .flex()
                .items_center()
                .px_5()
                .py(px(10.0))
                .text_size(px(13.0));
            if ix + 1 < len {
                row = row.border_b_1().border_color(theme.border);
            }

            row = row
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .truncate()
                        .font_family(theme.font_mono.clone())
                        .text_size(px(12.0))
                        .text_color(theme.text)
                        .child(f.file.clone()),
                )
                .child(
                    div()
                        .w(px(220.0))
                        .px_3()
                        .flex()
                        .items_center()
                        .child(model_cell),
                )
                .child(
                    div()
                        .w(px(100.0))
                        .text_right()
                        .text_color(theme.text)
                        .child(format!("{:.2} GB", f.size_gb)),
                )
                .child(
                    div().w(px(44.0)).flex().justify_end().child(
                        IconButton::new(
                            SharedString::from(format!("models-storage-reveal-{ix}")),
                            OrqisIcon::FolderOpen,
                        )
                        .on_click(move |_, _, cx| {
                            let d = dir.clone();
                            let fname = file_name.clone();
                            let _ = view_reveal.update(cx, |this, cx| {
                                this.show_storage_file(&d, &fname, cx);
                            });
                        }),
                    ),
                );

            table = table.child(row);
        }
    }

    let _ = CursorStyle::PointingHand;

    div()
        .grid()
        .grid_cols(3)
        .gap_4()
        .child(files_card)
        .child(summary_card)
        .child(table)
        .into_any_element()
}

fn resolve_storage_model_name(entry: &StorageFileEntry, models: &[ModelView]) -> Option<String> {
    let mid = entry.model_id.as_deref()?;
    models.iter().find(|m| m.id == mid).map(|m| m.name.clone())
}

fn kv_bytes_per_value(kv_cache_type: &str) -> f64 {
    match kv_cache_type {
        "f16" | "bf16" => 2.0,
        "q8_0" => 1.0625,
        "q5_1" => 0.75,
        "q5_0" => 0.6875,
        "q4_1" => 0.625,
        "q4_0" => 0.5625,
        _ => 2.0,
    }
}

fn format_gb(v: Option<f64>, decimals: usize) -> String {
    match v {
        Some(n) if n.is_finite() => format!("{n:.decimals$} GB"),
        _ => "—".to_string(),
    }
}

fn format_ctx_short(ctx: u32) -> String {
    if ctx >= 1024 {
        if ctx.is_multiple_of(1024) {
            format!("{}k", ctx / 1024)
        } else {
            format!("{:.1}k", f64::from(ctx) / 1024.0)
        }
    } else {
        ctx.to_string()
    }
}

fn format_commas(n: u32) -> String {
    let s = n.to_string();
    let bytes = s.as_bytes();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (i, &b) in bytes.iter().enumerate() {
        if i > 0 && (bytes.len() - i).is_multiple_of(3) {
            out.push(',');
        }
        out.push(b as char);
    }
    out
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::TestAppContext;
    use orqis_protocol::{
        CatalogEntry, CatalogView, DownloadStatusView, ModelProfile, ModelSource, ModelView,
        RuntimeInfo, StorageFileEntry, StorageResponse,
    };
    use serde_json::json;

    use super::*;
    use crate::stores::NoopHostBridge;

    fn test_stores(cx: &mut TestAppContext) -> AppStores {
        cx.background_executor.allow_parking();
        let tmp = std::env::temp_dir().join(format!(
            "orqis-models-view-test-{}.json",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        ));
        std::env::set_var("ORQIS_UI_PREFS_PATH", &tmp);
        cx.update(|cx| {
            AppStores::new(
                Some("http://127.0.0.1:18765".to_string()),
                Some(Arc::new(NoopHostBridge)),
                cx,
            )
        })
    }

    fn sample_runtime(available: bool, version: Option<&str>) -> RuntimeInfo {
        RuntimeInfo {
            provider: "llama_cpp".to_string(),
            available,
            detail: if available {
                "llama-server ready".to_string()
            } else {
                "llama-server binary not found".to_string()
            },
            version: version.map(str::to_string),
            build: Some("b4820".to_string()),
            kv_cache_type: "q8_0".to_string(),
            vram_overhead_gb: 0.35,
            default_gpu_layers: 99,
        }
    }

    fn sample_model(id: &str, name: &str, state: &str, installed: bool) -> ModelView {
        ModelView {
            id: id.to_string(),
            name: name.to_string(),
            file: format!("{id}.gguf"),
            configured: true,
            installed,
            state: state.to_string(),
            error: if state == "error" {
                Some("Out of VRAM".to_string())
            } else {
                None
            },
            size_gb: Some(4.8),
            ctx: 8192,
            caps: vec!["chat".to_string(), "code".to_string()],
            params: Some("7B".to_string()),
            quant: Some("Q4_K_M".to_string()),
            architecture: Some("qwen2".to_string()),
            ctx_train: Some(32768),
            layers: Some(32),
            kv_values_per_token: Some(131_072),
            overrides: json!({}),
            source: Some(ModelSource {
                repo: "Qwen/Qwen2.5-7B-Instruct-GGUF".to_string(),
                file: format!("{id}.gguf"),
            }),
            source_kind: "hf".to_string(),
            ollama_tag: None,
            vram_gb: Some(5.4),
            vram_source: Some("measured".to_string()),
            profile: Some(ModelProfile {
                load_s: Some(1.4),
                warmup_s: Some(0.3),
                vram_gb: Some(5.4),
                vram_source: Some("measured".to_string()),
                ttft_ms: Some(120.0),
                tok_s: Some(64.2),
                prompt_tok_s: Some(420.0),
                completion_tokens: Some(128),
                ctx: Some(8192),
                gpu_layers: Some(32),
                runtime_build: Some("b4820".to_string()),
                measured_at: Some(1_700_000_000.0),
            }),
            profiling: false,
            download: None,
        }
    }

    #[test]
    fn formatting_helpers_handle_edge_cases() {
        assert_eq!(format_provider_name("llama_cpp"), "llama.cpp");
        assert_eq!(format_provider_name("ollama"), "Ollama");
        assert_eq!(format_provider_name("custom"), "custom");

        assert_eq!(format_gb(None, 1), "—");
        assert_eq!(format_gb(Some(f64::NAN), 1), "—");
        assert_eq!(format_gb(Some(5.432), 1), "5.4 GB");
        assert_eq!(format_gb(Some(5.432), 2), "5.43 GB");

        assert_eq!(format_ctx_short(8192), "8k");
        assert_eq!(format_ctx_short(32768), "32k");
        assert_eq!(format_ctx_short(1536), "1.5k");
        assert_eq!(format_ctx_short(512), "512");

        assert_eq!(format_commas(512), "512");
        assert_eq!(format_commas(8192), "8,192");
        assert_eq!(format_commas(32768), "32,768");

        assert_eq!(kv_bytes_per_value("q8_0"), 1.0625);
        assert_eq!(kv_bytes_per_value("f16"), 2.0);
        assert_eq!(kv_bytes_per_value("q4_0"), 0.5625);
    }

    #[gpui::test]
    fn models_view_renders_all_tabs_and_configure_modal(cx: &mut TestAppContext) {
        let stores = test_stores(cx);

        cx.update(|cx| {
            stores.models.update(cx, |m, cx| {
                m.runtime = Some(sample_runtime(true, Some("0.1.0")));
                m.budget_gb = 12.0;
                m.committed_gb = 5.4;
                let mut dl_model = sample_model("coder", "DeepSeek Coder", "downloading", false);
                dl_model.download = Some(DownloadStatusView {
                    key: "coder".to_string(),
                    file: "coder.gguf".to_string(),
                    received: 1_073_741_824,
                    total: Some(2_147_483_648),
                    bytes_per_s: 52_428_800.0,
                    status: "running".to_string(),
                    error: None,
                });
                let err_model = sample_model("broken", "Broken Model", "error", true);
                m.models = vec![
                    sample_model("fast", "Qwen 2.5 7B", "loaded", true),
                    dl_model,
                    err_model,
                ];
                m.catalog = vec![
                    CatalogView {
                        entry: CatalogEntry {
                            id: "cat-1".to_string(),
                            name: "Llama 3.1 8B".to_string(),
                            publisher: "Meta".to_string(),
                            params: "8B".to_string(),
                            quant: "Q4_K_M".to_string(),
                            repo: "bartowski/Meta-Llama-3.1-8B-Instruct-GGUF".to_string(),
                            file: "Meta-Llama-3.1-8B-Instruct-Q4_K_M.gguf".to_string(),
                            size_gb: 4.9,
                            ctx: 16384,
                            caps: vec!["chat".to_string(), "tools".to_string()],
                        },
                        installed: false,
                        download: None,
                    },
                    CatalogView {
                        entry: CatalogEntry {
                            id: "cat-2".to_string(),
                            name: "Huge 70B".to_string(),
                            publisher: "Meta".to_string(),
                            params: "70B".to_string(),
                            quant: "Q4_K_M".to_string(),
                            repo: "bartowski/Llama-70B-GGUF".to_string(),
                            file: "Llama-70B-Q4_K_M.gguf".to_string(),
                            size_gb: 42.0,
                            ctx: 8192,
                            caps: vec!["reasoning".to_string()],
                        },
                        installed: true,
                        download: None,
                    },
                ];
                m.storage = Some(StorageResponse {
                    directory: "/tmp/orqis-models".to_string(),
                    files: vec![
                        StorageFileEntry {
                            file: "fast.gguf".to_string(),
                            size_gb: 4.8,
                            model_id: Some("fast".to_string()),
                            partial: false,
                        },
                        StorageFileEntry {
                            file: "coder.gguf.part".to_string(),
                            size_gb: 1.0,
                            model_id: None,
                            partial: true,
                        },
                        StorageFileEntry {
                            file: "extra1.gguf".to_string(),
                            size_gb: 2.0,
                            model_id: None,
                            partial: false,
                        },
                        StorageFileEntry {
                            file: "extra2.gguf".to_string(),
                            size_gb: 0.5,
                            model_id: None,
                            partial: false,
                        },
                    ],
                    used_gb: 8.3,
                    disk_free_gb: 120.0,
                    disk_total_gb: 500.0,
                });
                cx.notify();
            });
        });

        let (view, vcx) = cx.add_window_view(|_, cx| ModelsView::new(stores.clone(), cx));
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
        });

        // Open Configure modal and verify slider bounds & close
        vcx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.open_configure("fast".to_string(), cx);
                let modal = v.configure_modal.as_ref().expect("configure modal open");
                assert_eq!(modal.ctx, 8192);
                assert_eq!(modal.gpu_layers, 32);
                assert_eq!(modal.max_ctx, 32768);
                assert_eq!(modal.layers, 32);
            });
            window.draw(cx).clear(cx);

            view.update(cx, |v, cx| {
                v.close_configure(cx);
                assert!(v.configure_modal.is_none());
            });
        });

        // Switch to Catalog tab and filter
        vcx.update(|window, cx| {
            view.update(cx, |v, cx| {
                v.set_tab(ModelsTab::Catalog, cx);
                v.catalog_query = "llama".to_string();
            });
            window.draw(cx).clear(cx);
        });

        // Switch to Storage tab + unavailable runtime state
        vcx.update(|window, cx| {
            stores.models.update(cx, |m, cx| {
                m.runtime = Some(sample_runtime(false, None));
                cx.notify();
            });
            view.update(cx, |v, cx| {
                v.set_tab(ModelsTab::Storage, cx);
            });
            window.draw(cx).clear(cx);
        });
    }
}
