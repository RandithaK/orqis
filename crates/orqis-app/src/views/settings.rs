use gpui::{
    div, prelude::FluentBuilder as _, px, AppContext as _, Context, CursorStyle, Entity,
    FontWeight, InteractiveElement as _, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement as _, Styled, Subscription, Window,
};
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use orqis_protocol::{
    DeleteAllConversationsResponse, RuntimeConfig, SettingsPatch,
    SettingsView as EngineSettingsView,
};
use orqis_ui_kit::{
    icon, logo_mark, Badge, BadgeTone, Button, ButtonSize, Card, Field, Modal, OrqisIcon,
    OrqisTheme, PageContainer, PageHeader, Segmented, SegmentedOption, Toggle, FONT_MONO,
};

use crate::stores::{AppStores, PageId, ThemePref};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum SettingsSection {
    #[default]
    Hardware,
    Engine,
    Appearance,
    Privacy,
    About,
}

impl SettingsSection {
    const ALL: [Self; 5] = [
        Self::Hardware,
        Self::Engine,
        Self::Appearance,
        Self::Privacy,
        Self::About,
    ];

    const fn label(self) -> &'static str {
        match self {
            Self::Hardware => "Hardware budgets",
            Self::Engine => "Inference engine",
            Self::Appearance => "Appearance",
            Self::Privacy => "Privacy & data",
            Self::About => "About",
        }
    }

    const fn icon(self) -> OrqisIcon {
        match self {
            Self::Hardware => OrqisIcon::Cpu,
            Self::Engine => OrqisIcon::Server,
            Self::Appearance => OrqisIcon::Paintbrush,
            Self::Privacy => OrqisIcon::Shield,
            Self::About => OrqisIcon::Info,
        }
    }
}

pub struct SettingsView {
    stores: AppStores,
    section: SettingsSection,
    testing_runtime: bool,
    resetting: bool,
    confirm_clear_history: bool,
    clearing_history: bool,
    vram_slider: Entity<SliderState>,
    ram_slider: Entity<SliderState>,
    threads_slider: Entity<SliderState>,
    gpu_layers_slider: Entity<SliderState>,
    last_sys_max: (f32, f32, f32),
    last_synced: Option<EngineSettingsView>,
    _subscriptions: Vec<Subscription>,
}

impl SettingsView {
    pub fn new(stores: AppStores, cx: &mut Context<Self>) -> Self {
        let mut subscriptions = Vec::new();
        subscriptions.push(cx.observe(&stores.app, |_, _, cx| cx.notify()));
        subscriptions.push(cx.observe(&stores.settings, |_, _, cx| cx.notify()));
        subscriptions.push(cx.observe(&stores.connection, |_, _, cx| cx.notify()));

        let vram_slider = cx.new(|_| {
            SliderState::new()
                .min(1.0)
                .max(24.0)
                .step(0.1)
                .default_value(8.0)
        });
        let ram_slider = cx.new(|_| {
            SliderState::new()
                .min(2.0)
                .max(64.0)
                .step(1.0)
                .default_value(32.0)
        });
        let threads_slider = cx.new(|_| {
            SliderState::new()
                .min(1.0)
                .max(16.0)
                .step(1.0)
                .default_value(8.0)
        });
        let gpu_layers_slider = cx.new(|_| {
            SliderState::new()
                .min(0.0)
                .max(99.0)
                .step(1.0)
                .default_value(99.0)
        });

        let stores_vram = stores.clone();
        subscriptions.push(
            cx.subscribe(&vram_slider, move |_, _, event: &SliderEvent, cx| {
                let val = match event {
                    SliderEvent::Change(v) | SliderEvent::Release(v) => v.end(),
                };
                let rounded = ((f64::from(val)) * 10.0).round() / 10.0;
                let s = stores_vram.clone();
                stores_vram.settings.update(cx, |st, cx| {
                    st.update(
                        SettingsPatch {
                            vram_budget_gb: Some(rounded.max(0.5)),
                            ..Default::default()
                        },
                        &s,
                        cx,
                    );
                });
            }),
        );

        let stores_ram = stores.clone();
        subscriptions.push(
            cx.subscribe(&ram_slider, move |_, _, event: &SliderEvent, cx| {
                let val = match event {
                    SliderEvent::Change(v) | SliderEvent::Release(v) => v.end(),
                };
                let rounded = f64::from(val).round().max(2.0);
                let s = stores_ram.clone();
                stores_ram.settings.update(cx, |st, cx| {
                    st.update(
                        SettingsPatch {
                            ram_budget_gb: Some(rounded),
                            ..Default::default()
                        },
                        &s,
                        cx,
                    );
                });
            }),
        );

        let stores_threads = stores.clone();
        subscriptions.push(
            cx.subscribe(&threads_slider, move |_, _, event: &SliderEvent, cx| {
                let val = match event {
                    SliderEvent::Change(v) | SliderEvent::Release(v) => v.end(),
                };
                let threads = (val.round().max(1.0)) as u32;
                let s = stores_threads.clone();
                stores_threads.settings.update(cx, |st, cx| {
                    st.update(
                        SettingsPatch {
                            threads: Some(threads),
                            ..Default::default()
                        },
                        &s,
                        cx,
                    );
                });
            }),
        );

        let stores_layers = stores.clone();
        subscriptions.push(cx.subscribe(
            &gpu_layers_slider,
            move |_, _, event: &SliderEvent, cx| {
                let val = match event {
                    SliderEvent::Change(v) | SliderEvent::Release(v) => v.end(),
                };
                let layers = (val.round().clamp(0.0, 99.0)) as i64;
                let s = stores_layers.clone();
                stores_layers.settings.update(cx, |st, cx| {
                    st.update(
                        SettingsPatch {
                            gpu_layers: Some(layers),
                            ..Default::default()
                        },
                        &s,
                        cx,
                    );
                });
            },
        ));

        Self {
            stores,
            section: SettingsSection::Hardware,
            testing_runtime: false,
            resetting: false,
            confirm_clear_history: false,
            clearing_history: false,
            vram_slider,
            ram_slider,
            threads_slider,
            gpu_layers_slider,
            last_sys_max: (24.0, 64.0, 16.0),
            last_synced: None,
            _subscriptions: subscriptions,
        }
    }

    fn sync_sliders(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(settings) = self.stores.settings.read(cx).settings.clone() else {
            return;
        };
        let sys = self.stores.connection.read(cx).system.clone();
        let vram_max = settings
            .vram_ceiling_gb
            .or_else(|| {
                sys.as_ref()
                    .and_then(|x| x.gpu.as_ref())
                    .map(|g| g.vram_total_gb)
            })
            .unwrap_or(24.0)
            .max(2.0) as f32;
        let ram_max = sys
            .as_ref()
            .map(|x| x.ram_total_gb.floor())
            .unwrap_or(64.0)
            .max(4.0) as f32;
        let thread_max = sys
            .as_ref()
            .and_then(|x| x.cpu_threads)
            .unwrap_or(16)
            .max(1) as f32;

        let next_bounds = (vram_max, ram_max, thread_max);
        if self.last_sys_max != next_bounds {
            self.last_sys_max = next_bounds;
            self.vram_slider
                .update(cx, |st, cx| st.set_max(vram_max, window, cx));
            self.ram_slider
                .update(cx, |st, cx| st.set_max(ram_max, window, cx));
            self.threads_slider
                .update(cx, |st, cx| st.set_max(thread_max, window, cx));
        }

        if self.last_synced.as_ref() != Some(&settings) {
            self.last_synced = Some(settings.clone());
            let target_vram = (settings.vram_budget_gb as f32).clamp(1.0, vram_max);
            if (self.vram_slider.read(cx).value().end() - target_vram).abs() > 0.05 {
                self.vram_slider
                    .update(cx, |st, cx| st.set_value(target_vram, window, cx));
            }
            let target_ram = (settings.ram_budget_gb as f32).clamp(2.0, ram_max);
            if (self.ram_slider.read(cx).value().end() - target_ram).abs() > 0.5 {
                self.ram_slider
                    .update(cx, |st, cx| st.set_value(target_ram, window, cx));
            }
            let target_threads = (settings.threads as f32).clamp(1.0, thread_max);
            if (self.threads_slider.read(cx).value().end() - target_threads).abs() > 0.5 {
                self.threads_slider
                    .update(cx, |st, cx| st.set_value(target_threads, window, cx));
            }
            let target_layers = (settings.gpu_layers as f32).clamp(0.0, 99.0);
            if (self.gpu_layers_slider.read(cx).value().end() - target_layers).abs() > 0.5 {
                self.gpu_layers_slider
                    .update(cx, |st, cx| st.set_value(target_layers, window, cx));
            }
        }
    }

    fn reset_settings(&mut self, cx: &mut Context<Self>) {
        if self.resetting {
            return;
        }
        self.resetting = true;
        cx.notify();

        let stores = self.stores.clone();
        let default_rt = RuntimeConfig::default();
        let default_layers = stores
            .settings
            .read(cx)
            .runtime
            .as_ref()
            .map(|r| r.default_gpu_layers as i64)
            .unwrap_or(default_rt.gpu_layers as i64);
        let (default_vram, default_ram) = stores
            .connection
            .read(cx)
            .system
            .as_ref()
            .map(|s| (s.budgets.vram_gb, s.budgets.ram_gb))
            .unwrap_or((8.0, 32.0));

        cx.spawn(async move |this, cx| {
            let res = stores
                .client
                .post_empty::<EngineSettingsView>("/api/settings/reset")
                .await;

            match res {
                Ok(view) => {
                    let s = stores.clone();
                    stores.settings.update(cx, |st, cx| {
                        st.ingest(view, &s, cx);
                    });
                    stores.app.update(cx, |app, cx| {
                        app.toast_ok("Engine settings reset to defaults", cx);
                    });
                }
                Err(err) if matches!(err.status, Some(404 | 405)) => {
                    let fallback = SettingsPatch {
                        vram_budget_gb: Some(default_vram),
                        ram_budget_gb: Some(default_ram),
                        threads: Some(default_rt.threads),
                        batch_size: Some(default_rt.batch_size),
                        gpu_layers: Some(default_layers),
                        flash_attn: Some(default_rt.flash_attn),
                    };
                    let s = stores.clone();
                    stores.settings.update(cx, |st, cx| {
                        st.update(fallback, &s, cx);
                    });
                    stores.app.update(cx, |app, cx| {
                        app.toast_ok("Engine settings reset to defaults", cx);
                    });
                }
                Err(err) => {
                    let msg = err.to_string();
                    stores.app.update(cx, |app, cx| {
                        app.toast_error(msg, cx);
                    });
                }
            }

            let _ = this.update(cx, |view, cx| {
                view.resetting = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn test_runtime(&mut self, cx: &mut Context<Self>) {
        if self.testing_runtime {
            return;
        }
        self.testing_runtime = true;
        cx.notify();

        let stores = self.stores.clone();
        cx.spawn(async move |this, cx| {
            match stores
                .client
                .get::<orqis_protocol::RuntimeInfo>("/api/runtime")
                .await
            {
                Ok(runtime) => {
                    let ok = runtime.available;
                    let msg = if ok {
                        format!(
                            "{} {} is ready",
                            runtime.provider,
                            runtime.version.as_deref().unwrap_or("")
                        )
                        .trim()
                        .to_string()
                    } else {
                        format!("{}: {}", runtime.provider, runtime.detail)
                    };
                    stores.settings.update(cx, |st, cx| {
                        st.runtime = Some(runtime);
                        cx.notify();
                    });
                    stores.app.update(cx, |app, cx| {
                        if ok {
                            app.toast_ok(msg, cx);
                        } else {
                            app.toast_error(msg, cx);
                        }
                    });
                }
                Err(e) => {
                    let msg = e.to_string();
                    stores.app.update(cx, |app, cx| {
                        app.toast_error(msg, cx);
                    });
                }
            }

            let _ = this.update(cx, |view, cx| {
                view.testing_runtime = false;
                cx.notify();
            });
        })
        .detach();
    }

    fn clear_all_history(&mut self, cx: &mut Context<Self>) {
        if self.clearing_history {
            return;
        }
        self.clearing_history = true;
        cx.notify();

        let stores = self.stores.clone();
        cx.spawn(async move |this, cx| {
            match stores
                .client
                .delete::<DeleteAllConversationsResponse>("/api/conversations")
                .await
            {
                Ok(resp) => {
                    let s = stores.clone();
                    stores.chat.update(cx, |chat, cx| {
                        chat.new_chat(&s, cx);
                        chat.refresh_list(None, &s, cx);
                    });
                    stores.projects.update(cx, |p, cx| {
                        p.refresh(&s, cx);
                    });
                    let suffix = if resp.deleted == 1 { "" } else { "s" };
                    stores.app.update(cx, |app, cx| {
                        app.toast_ok(format!("Deleted {} conversation{suffix}", resp.deleted), cx);
                    });
                    let _ = this.update(cx, |view, cx| {
                        view.confirm_clear_history = false;
                        view.clearing_history = false;
                        cx.notify();
                    });
                }
                Err(e) => {
                    let msg = e.to_string();
                    stores.app.update(cx, |app, cx| {
                        app.toast_error(msg, cx);
                    });
                    let _ = this.update(cx, |view, cx| {
                        view.clearing_history = false;
                        cx.notify();
                    });
                }
            }
        })
        .detach();
    }

    fn render_customised_bar(
        &self,
        settings: &EngineSettingsView,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        if settings.customised.is_empty() {
            return div().into_any_element();
        }
        let entity_reset = cx.entity().clone();
        let fields = settings.customised.join(", ");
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
            .py(px(10.0))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_2()
                    .child(Badge::new("Customised").tone(BadgeTone::Blue))
                    .child(
                        div()
                            .font_family(FONT_MONO)
                            .text_size(px(11.5))
                            .text_color(theme.muted)
                            .child(fields),
                    ),
            )
            .child(
                Button::new("settings-reset-btn")
                    .secondary()
                    .size(ButtonSize::Sm)
                    .icon(OrqisIcon::RotateCcw)
                    .label(if self.resetting {
                        "Resetting…"
                    } else {
                        "Reset"
                    })
                    .disabled(self.resetting)
                    .on_click(move |_, _, cx| {
                        entity_reset.update(cx, |view, cx| {
                            view.reset_settings(cx);
                        });
                    }),
            )
            .into_any_element()
    }

    fn render_hardware_section(
        &self,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let live = self.stores.connection.read(cx).is_live();
        let sys = self.stores.connection.read(cx).system.clone();
        let settings = self.stores.settings.read(cx).settings.clone();

        let header = section_header(
            "Hardware budgets",
            Some("Orqis never loads models beyond these limits. Changes apply to the next model load."),
            theme,
        );

        let Some(s) = settings.filter(|_| live) else {
            return div()
                .flex()
                .flex_col()
                .gap_5()
                .child(header)
                .child(engine_offline_banner(theme))
                .into_any_element();
        };

        let vram_max = s
            .vram_ceiling_gb
            .or_else(|| {
                sys.as_ref()
                    .and_then(|x| x.gpu.as_ref())
                    .map(|g| g.vram_total_gb)
            })
            .unwrap_or(24.0);
        let vram_hint = match sys.as_ref().and_then(|x| x.gpu.as_ref()) {
            Some(g) => format!(
                "{}: {:.1} GB, of which up to {:.1} GB is usable for models (the display driver and runtime keep the rest).",
                g.name, g.vram_total_gb, vram_max
            ),
            None => "No NVIDIA GPU detected".to_string(),
        };
        let ram_hint = sys
            .as_ref()
            .map(|x| format!("{:.1} GB installed", x.ram_total_gb))
            .unwrap_or_else(|| "System RAM limit".to_string());
        let threads_hint = sys
            .as_ref()
            .map(|x| {
                format!(
                    "{} cores / {} threads available. Used for layers that run on the CPU.",
                    x.cpu_cores
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "?".to_string()),
                    x.cpu_threads
                        .map(|v| v.to_string())
                        .unwrap_or_else(|| "?".to_string())
                )
            })
            .unwrap_or_else(|| "CPU threads used for CPU layers".to_string());

        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(header)
            .child(self.render_customised_bar(&s, theme, cx))
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_6()
                    .child(
                        div().min_w(px(260.0)).flex_1().child(
                            Field::new(format!("VRAM budget — {:.1} GB", s.vram_budget_gb))
                                .hint(vram_hint)
                                .child(
                                    Slider::new(&self.vram_slider)
                                        .bg(theme.brand)
                                        .text_color(theme.surface),
                                ),
                        ),
                    )
                    .child(
                        div().min_w(px(260.0)).flex_1().child(
                            Field::new(format!("RAM budget — {:.0} GB", s.ram_budget_gb))
                                .hint(ram_hint)
                                .child(
                                    Slider::new(&self.ram_slider)
                                        .bg(theme.brand)
                                        .text_color(theme.surface),
                                ),
                        ),
                    )
                    .child(
                        div().min_w(px(260.0)).flex_1().child(
                            Field::new(format!("CPU threads — {}", s.threads))
                                .hint(threads_hint)
                                .child(
                                    Slider::new(&self.threads_slider)
                                        .bg(theme.brand)
                                        .text_color(theme.surface),
                                ),
                        ),
                    ),
            )
            .child(
                div()
                    .text_size(px(12.0))
                    .text_color(theme.muted)
                    .child("Each model's context window is set per model on the Models page."),
            )
            .into_any_element()
    }

    fn render_engine_section(
        &self,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let live = self.stores.connection.read(cx).is_live();
        let settings_store = self.stores.settings.read(cx);
        let settings = settings_store.settings.clone();
        let runtime = settings_store.runtime.clone();

        let header = section_header(
            "Inference engine",
            Some("How models are run. Set in configs/models.yaml; the options below override it and apply to the next model load."),
            theme,
        );

        let Some(s) = settings.filter(|_| live) else {
            return div()
                .flex()
                .flex_col()
                .gap_5()
                .child(header)
                .child(engine_offline_banner(theme))
                .into_any_element();
        };

        let provider_name = runtime
            .as_ref()
            .map(|r| r.provider.clone())
            .unwrap_or_else(|| s.provider.clone());
        let rt_available = runtime.as_ref().is_some_and(|r| r.available);
        let rt_detail = runtime
            .as_ref()
            .map(|r| {
                format!(
                    "{} · KV cache {} · {:.2} GB overhead",
                    r.detail, r.kv_cache_type, r.vram_overhead_gb
                )
            })
            .unwrap_or_else(|| "Checking runtime…".to_string());

        let entity_test = cx.entity().clone();
        let stores_batch = self.stores.clone();
        let stores_flash = self.stores.clone();
        let stores_orch = self.stores.clone();

        let gpu_layers_label = if s.gpu_layers >= 99 {
            "Default GPU layers — all".to_string()
        } else {
            format!("Default GPU layers — {}", s.gpu_layers)
        };

        let flash_hint = if s.provider == "ollama" {
            "Faster and lets the KV cache be quantised (less VRAM). Ollama reads this when it starts, so it applies after restarting Orqis."
        } else {
            "Faster and lets the KV cache be quantised (less VRAM)."
        };

        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(header)
            .child(self.render_customised_bar(&s, theme, cx))
            // Runtime info card
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_4()
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(theme.border)
                    .px_4()
                    .py_3()
                    .child(if rt_available {
                        icon(OrqisIcon::CheckCircle2, px(20.0), theme.brand)
                    } else {
                        icon(OrqisIcon::XCircle, px(20.0), theme.danger)
                    })
                    .child(
                        div()
                            .min_w(px(200.0))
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
                                            .child(provider_name),
                                    )
                                    .when_some(
                                        runtime.as_ref().and_then(|r| r.version.clone()),
                                        |el, ver| el.child(Badge::new(ver).tone(BadgeTone::Gray)),
                                    )
                                    .when_some(
                                        runtime.as_ref().and_then(|r| r.build.clone()),
                                        |el, bld| {
                                            el.child(
                                                div()
                                                    .font_family(FONT_MONO)
                                                    .text_size(px(11.5))
                                                    .text_color(theme.faint)
                                                    .child(bld),
                                            )
                                        },
                                    ),
                            )
                            .child(
                                div()
                                    .mt(px(2.0))
                                    .truncate()
                                    .text_size(px(12.5))
                                    .text_color(theme.muted)
                                    .child(rt_detail),
                            ),
                    )
                    .child(
                        Button::new("settings-runtime-test")
                            .secondary()
                            .size(ButtonSize::Sm)
                            .label(if self.testing_runtime {
                                "Testing…"
                            } else {
                                "Test"
                            })
                            .disabled(self.testing_runtime)
                            .on_click(move |_, _, cx| {
                                entity_test.update(cx, |view, cx| {
                                    view.test_runtime(cx);
                                });
                            }),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap_6()
                    .child(
                        div().min_w(px(260.0)).flex_1().child(
                            Field::new(gpu_layers_label)
                                .hint("Layers kept on the GPU. Fewer saves VRAM but runs slower. Models can override this on the Models page.")
                                .child(
                                    Slider::new(&self.gpu_layers_slider)
                                        .bg(theme.brand)
                                        .text_color(theme.surface),
                                ),
                        ),
                    )
                    .child(
                        div().min_w(px(280.0)).flex_1().child(
                            Field::new("Batch size")
                                .hint("Tokens processed per step while reading the prompt.")
                                .child(
                                    Segmented::new(
                                        "settings-batch-size",
                                        vec![
                                            SegmentedOption::new(128_u32, "128"),
                                            SegmentedOption::new(256_u32, "256"),
                                            SegmentedOption::new(512_u32, "512"),
                                            SegmentedOption::new(1024_u32, "1024"),
                                            SegmentedOption::new(2048_u32, "2048"),
                                        ],
                                        s.batch_size,
                                    )
                                    .size(ButtonSize::Sm)
                                    .on_change(move |batch, _, cx| {
                                        let st = stores_batch.clone();
                                        stores_batch.settings.update(cx, |set, cx| {
                                            set.update(
                                                SettingsPatch {
                                                    batch_size: Some(batch),
                                                    ..Default::default()
                                                },
                                                &st,
                                                cx,
                                            );
                                        });
                                    }),
                                ),
                        ),
                    ),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .child(
                        div()
                            .flex_1()
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text)
                                    .child("Flash attention"),
                            )
                            .child(
                                div()
                                    .text_size(px(12.5))
                                    .text_color(theme.muted)
                                    .child(flash_hint),
                            ),
                    )
                    .child(Toggle::new("settings-flash-attn", s.flash_attn).on_change(
                        move |v, _, cx| {
                            let st = stores_flash.clone();
                            stores_flash.settings.update(cx, |set, cx| {
                                set.update(
                                    SettingsPatch {
                                        flash_attn: Some(v),
                                        ..Default::default()
                                    },
                                    &st,
                                    cx,
                                );
                            });
                        },
                    )),
            )
            .when(s.restart_required, |el| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .rounded(px(12.0))
                        .bg(theme.warn_soft)
                        .px_3()
                        .py_2()
                        .text_size(px(12.5))
                        .text_color(theme.warn)
                        .child(icon(OrqisIcon::AlertTriangle, px(16.0), theme.warn))
                        .child("Restart Orqis Studio to apply the flash attention change."),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .items_center()
                    .gap_3()
                    .border_t_1()
                    .border_color(theme.border)
                    .pt_5()
                    .text_size(px(12.5))
                    .text_color(theme.muted)
                    .child(icon(OrqisIcon::Route, px(16.0), theme.muted))
                    .child(
                        div()
                            .flex_1()
                            .child("Model routing, residency policy, preloading and approvals are on the Orchestration page."),
                    )
                    .child(
                        Button::new("settings-open-orch")
                            .secondary()
                            .size(ButtonSize::Sm)
                            .label("Open Orchestration")
                            .on_click(move |_, _, cx| {
                                stores_orch.app.update(cx, |app, cx| {
                                    app.set_page(PageId::Orchestration, cx);
                                });
                            }),
                    ),
            )
            .into_any_element()
    }

    fn render_appearance_section(
        &self,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let current_theme = self.stores.app.read(cx).theme;
        let stores_theme = self.stores.clone();

        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(section_header(
                "Appearance",
                Some("Choose how Orqis Studio looks across windows."),
                theme,
            ))
            .child(
                Field::new("Theme").child(
                    Segmented::new(
                        "settings-theme-pref",
                        vec![
                            SegmentedOption::new(ThemePref::Light, "Light").icon(OrqisIcon::Sun),
                            SegmentedOption::new(ThemePref::Dark, "Dark").icon(OrqisIcon::Moon),
                            SegmentedOption::new(ThemePref::System, "System")
                                .icon(OrqisIcon::Laptop),
                        ],
                        current_theme,
                    )
                    .on_change(move |pref, _, cx| {
                        stores_theme.app.update(cx, |app, cx| {
                            app.set_theme(pref, cx);
                        });
                    }),
                ),
            )
    }

    fn render_privacy_section(
        &self,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let live = self.stores.connection.read(cx).is_live();
        let entity_open_modal = cx.entity().clone();

        div()
            .flex()
            .flex_col()
            .gap_5()
            .child(section_header(
                "Privacy & data",
                Some("Orqis works fully offline: models run on this computer and nothing is sent anywhere."),
                theme,
            ))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .text_size(px(13.0))
                    .text_color(theme.muted)
                    .child("• Conversations, agent runs and projects are stored locally in .orqis/orqis.db.")
                    .child("• Files agents change are copied to .orqis/snapshots first; restore them from Tools → Activity.")
                    .child("• Orqis collects no usage statistics."),
            )
            .child(
                div()
                    .border_t_1()
                    .border_color(theme.border)
                    .pt_5()
                    .child(
                        Button::new("settings-clear-history")
                            .danger()
                            .label("Clear all conversation history")
                            .disabled(!live)
                            .on_click(move |_, _, cx| {
                                entity_open_modal.update(cx, |view, cx| {
                                    view.confirm_clear_history = true;
                                    cx.notify();
                                });
                            }),
                    )
                    .when(!live, |el| {
                        el.child(
                            div()
                                .mt_2()
                                .text_size(px(12.0))
                                .text_color(theme.faint)
                                .child("Needs the Orqis engine."),
                        )
                    }),
            )
    }

    fn render_about_section(&self, theme: &OrqisTheme, cx: &mut Context<Self>) -> impl IntoElement {
        let conn = self.stores.connection.read(cx);
        let live = conn.is_live();
        let version = conn
            .version
            .clone()
            .unwrap_or_else(|| env!("CARGO_PKG_VERSION").to_string());
        let base_url = self.stores.client.base_url().to_string();

        let status_line = if live {
            format!(
                "Connected to Orqis engine {version} at {base_url}. Models, chat, tools, projects and agent runs are all live."
            )
        } else {
            format!("Orqis engine not reachable at {base_url}.")
        };

        div()
            .flex()
            .items_center()
            .gap_4()
            .child(logo_mark(px(48.0), theme.brand))
            .child(
                div()
                    .flex_1()
                    .child(
                        div()
                            .text_size(px(17.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child("Orqis Studio"),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme.muted)
                            .child(format!(
                                "Version {} · Local multi-agent AI workspace",
                                env!("CARGO_PKG_VERSION")
                            )),
                    )
                    .child(
                        div()
                            .mt_1()
                            .text_size(px(12.5))
                            .text_color(theme.muted)
                            .child(status_line),
                    ),
            )
    }
}

impl Render for SettingsView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.sync_sliders(window, cx);
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();

        let mut nav = div()
            .w(px(220.0))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap(px(2.0));
        for (ix, sec) in SettingsSection::ALL.iter().enumerate() {
            let sec_val = *sec;
            let active = self.section == sec_val;
            let entity = cx.entity().clone();
            let fg = if active { theme.text } else { theme.muted };
            let mut btn = div()
                .id(SharedString::from(format!("settings-nav-{ix}")))
                .flex()
                .h(px(36.0))
                .w_full()
                .items_center()
                .gap(px(10.0))
                .rounded(px(12.0))
                .px_3()
                .cursor(CursorStyle::PointingHand)
                .text_size(px(13.5))
                .text_color(fg);
            if active {
                btn = btn
                    .bg(theme.surface)
                    .font_weight(FontWeight::MEDIUM)
                    .border_1()
                    .border_color(theme.border);
            } else {
                btn = btn.hover(move |s| s.text_color(theme.text));
            }
            btn = btn
                .child(icon(sec_val.icon(), px(16.0), fg))
                .child(sec_val.label())
                .on_click(move |_, _, cx| {
                    entity.update(cx, |view, cx| {
                        view.section = sec_val;
                        cx.notify();
                    });
                });
            nav = nav.child(btn);
        }

        let panel_body = match self.section {
            SettingsSection::Hardware => {
                self.render_hardware_section(&theme, cx).into_any_element()
            }
            SettingsSection::Engine => self.render_engine_section(&theme, cx).into_any_element(),
            SettingsSection::Appearance => self
                .render_appearance_section(&theme, cx)
                .into_any_element(),
            SettingsSection::Privacy => self.render_privacy_section(&theme, cx).into_any_element(),
            SettingsSection::About => self.render_about_section(&theme, cx).into_any_element(),
        };

        let entity_close = cx.entity().clone();
        let entity_cancel = cx.entity().clone();
        let entity_confirm = cx.entity().clone();

        div()
            .relative()
            .size_full()
            .child(
                PageContainer::new()
                    .max_w(px(1080.0))
                    .child(PageHeader::new("Settings"))
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_start()
                            .gap_6()
                            .child(nav)
                            .child(Card::new().min_w(px(420.0)).flex_1().p_6().child(panel_body)),
                    ),
            )
            .child(
                Modal::new(
                    "settings-clear-history-modal",
                    self.confirm_clear_history,
                    "Clear all history?",
                )
                .width(px(440.0))
                .on_close(move |_, cx| {
                    entity_close.update(cx, |view, cx| {
                        view.confirm_clear_history = false;
                        cx.notify();
                    });
                })
                .child(
                    div()
                        .flex()
                        .flex_col()
                        .gap_4()
                        .p_5()
                        .child(
                            div()
                                .text_size(px(13.5))
                                .text_color(theme.text)
                                .child(
                                    "Every chat and agent task, with its messages and run details, is deleted. Projects, files and model settings are kept. This can't be undone.",
                                ),
                        )
                        .child(
                            div()
                                .flex()
                                .justify_end()
                                .gap_2()
                                .child(
                                    Button::new("settings-clear-cancel")
                                        .secondary()
                                        .label("Cancel")
                                        .on_click(move |_, _, cx| {
                                            entity_cancel.update(cx, |view, cx| {
                                                view.confirm_clear_history = false;
                                                cx.notify();
                                            });
                                        }),
                                )
                                .child(
                                    Button::new("settings-clear-confirm")
                                        .danger()
                                        .label(if self.clearing_history {
                                            "Deleting…"
                                        } else {
                                            "Delete everything"
                                        })
                                        .disabled(self.clearing_history)
                                        .on_click(move |_, _, cx| {
                                            entity_confirm.update(cx, |view, cx| {
                                                view.clear_all_history(cx);
                                            });
                                        }),
                                ),
                        ),
                ),
            )
    }
}

fn section_header(title: &str, desc: Option<&str>, theme: &OrqisTheme) -> gpui::Div {
    div()
        .child(
            div()
                .text_size(px(16.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(theme.text)
                .child(title.to_string()),
        )
        .when_some(desc, |el, d| {
            el.child(
                div()
                    .mt(px(2.0))
                    .text_size(px(12.5))
                    .text_color(theme.muted)
                    .child(d.to_string()),
            )
        })
}

fn engine_offline_banner(theme: &OrqisTheme) -> gpui::Div {
    div()
        .flex()
        .items_start()
        .gap_3()
        .rounded(px(12.0))
        .border_1()
        .border_color(theme.border)
        .bg(theme.surface_2)
        .px_4()
        .py_3()
        .text_size(px(13.0))
        .text_color(theme.muted)
        .child(div().mt(px(2.0)).child(icon(OrqisIcon::PlugZap, px(16.0), theme.muted)))
        .child(
            div()
                .flex_1()
                .child("These settings belong to the Orqis engine, which isn't running. Start it to inspect or change them."),
        )
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::TestAppContext;
    use orqis_protocol::{RuntimeInfo, SettingsView as EngineSettingsView};
    use orqis_ui_kit::{register_orqis_fonts, OrqisTheme, ThemeMode};

    use super::*;
    use crate::stores::{ConnectionStatus, NoopHostBridge};

    #[gpui::test]
    fn settings_view_renders_all_sections_and_switches_theme(cx: &mut TestAppContext) {
        cx.background_executor.allow_parking();
        let tmp = std::env::temp_dir().join("orqis-settings-view-test-prefs.json");
        std::env::set_var("ORQIS_UI_PREFS_PATH", &tmp);

        let stores = cx.update(|cx| {
            register_orqis_fonts(cx);
            let stores = AppStores::new(
                Some("http://127.0.0.1:18765".to_string()),
                Some(Arc::new(NoopHostBridge)),
                cx,
            );
            stores.connection.update(cx, |conn, cx| {
                conn.status = ConnectionStatus::Live;
                cx.notify();
            });
            stores.settings.update(cx, |st, cx| {
                st.settings = Some(EngineSettingsView {
                    vram_budget_gb: 8.0,
                    vram_ceiling_gb: Some(12.0),
                    ram_budget_gb: 24.0,
                    threads: 8,
                    batch_size: 512,
                    gpu_layers: 99,
                    flash_attn: true,
                    provider: "ollama".to_string(),
                    restart_required: true,
                    customised: vec!["threads".to_string(), "flash_attn".to_string()],
                });
                st.runtime = Some(RuntimeInfo {
                    provider: "ollama".to_string(),
                    available: true,
                    detail: "Ready".to_string(),
                    version: Some("0.5.0".to_string()),
                    build: Some("cuda".to_string()),
                    kv_cache_type: "q8_0".to_string(),
                    vram_overhead_gb: 0.35,
                    default_gpu_layers: 99,
                });
                cx.notify();
            });
            stores
        });

        let (view, visual_cx) = cx.add_window_view(|_, cx| SettingsView::new(stores.clone(), cx));
        visual_cx.update(|window, cx| {
            window.refresh();
            window.draw(cx).clear(cx);
        });

        for sec in SettingsSection::ALL {
            visual_cx.update(|window, cx| {
                view.update(cx, |v, cx| {
                    v.section = sec;
                    cx.notify();
                });
                window.refresh();
                window.draw(cx).clear(cx);
            });
        }

        visual_cx.update(|_, cx| {
            stores.app.update(cx, |app, cx| {
                app.set_theme(ThemePref::Dark, cx);
            });
            assert_eq!(OrqisTheme::global(cx).mode, ThemeMode::Dark);
        });
    }
}
