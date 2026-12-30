use std::path::PathBuf;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use gpui::{
    div, img, prelude::FluentBuilder as _, px, AnyElement, AppContext as _, ClipboardItem, Context,
    CursorStyle, Entity, FontWeight, ImageSource, InteractiveElement as _, IntoElement, ObjectFit,
    ParentElement, Render, SharedString, SharedUri, StatefulInteractiveElement as _, Styled,
    StyledImage as _, Subscription, TimedTransformation, Transformation, Window,
};
use gpui_component::input::{Textarea, TextareaState};
use gpui_component::slider::{Slider, SliderEvent, SliderState};
use orqis_protocol::{
    GalleryEntry, GalleryResponse, ImageGenerateBody, ImageModelView, ImagesStatusView,
};
use orqis_ui_kit::{
    icon, Badge, BadgeTone, Button, ButtonSize, Card, CardHeader, Empty, Field, IconButton,
    IconTile, Input, InputEvent, InputState, Modal, OrqisIcon, OrqisTheme, PageContainer,
    PageHeader, Progress, ScrollableElement as _, Segmented, SegmentedOption, FONT_MONO,
};

use crate::stores::{size_for, AppStores, EngineClient, ImageJob, SizeId};

const GB: f64 = 1024.0 * 1024.0 * 1024.0;
const MB: f64 = 1024.0 * 1024.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum GalleryFilter {
    #[default]
    ActiveProject,
    All,
}

pub struct ImagesView {
    stores: AppStores,
    prompt_input: Option<Entity<TextareaState>>,
    negative_input: Option<Entity<InputState>>,
    seed_input: Option<Entity<InputState>>,
    steps_slider: Entity<SliderState>,
    selected_model_id: Option<String>,
    model_menu_open: bool,
    size: SizeId,
    steps: u32,
    count: u32,
    setup_log_expanded: Option<bool>,
    gallery_filter: GalleryFilter,
    all_gallery: Vec<GalleryEntry>,
    all_gallery_loaded: bool,
    lightbox_image: Option<GalleryEntry>,
    confirm_delete: Option<GalleryEntry>,
    last_live: bool,
    last_project_id: Option<String>,
    last_synced_model_id: Option<String>,
    last_synced_max_steps: u32,
    seed_rng_state: u64,
    _subscriptions: Vec<Subscription>,
}

impl ImagesView {
    pub fn new(stores: AppStores, cx: &mut Context<Self>) -> Self {
        let steps_slider = cx.new(|_| {
            SliderState::new()
                .min(1.0)
                .max(50.0)
                .step(1.0)
                .default_value(1.0)
        });

        let initial_live = stores.connection.read(cx).is_live();
        let initial_project_id = stores.projects.read(cx).active_id.clone();

        let mut subscriptions = Vec::new();

        subscriptions.push(
            cx.subscribe(&steps_slider, |this, _, ev: &SliderEvent, cx| match ev {
                SliderEvent::Change(val) | SliderEvent::Release(val) => {
                    let next = val.end().round().max(1.0) as u32;
                    if this.steps != next {
                        this.steps = next;
                        cx.notify();
                    }
                }
            }),
        );

        subscriptions.push(cx.observe(&stores.images, |this, _, cx| {
            let live = this.stores.connection.read(cx).is_live();
            let has_project = this.stores.projects.read(cx).active_id.is_some();
            if live
                && has_project
                && this.gallery_filter == GalleryFilter::All
                && this.all_gallery_loaded
                && this.stores.images.read(cx).active_job().is_none()
            {
                this.fetch_all_gallery(cx);
            }
            cx.notify();
        }));

        subscriptions.push(cx.observe(&stores.connection, |this, conn, cx| {
            let live = conn.read(cx).is_live();
            if live && !this.last_live {
                this.last_live = true;
                this.refresh_all_data(cx);
            } else if !live {
                this.last_live = false;
            }
            cx.notify();
        }));

        subscriptions.push(cx.observe(&stores.projects, |this, proj, cx| {
            let active_id = proj.read(cx).active_id.clone();
            if active_id != this.last_project_id {
                this.last_project_id = active_id;
                this.all_gallery_loaded = false;
                if this.stores.connection.read(cx).is_live() {
                    let stores = this.stores.clone();
                    stores.images.update(cx, |img, cx| {
                        img.refresh_gallery(&stores, cx);
                    });
                    if this.gallery_filter == GalleryFilter::All && this.last_project_id.is_some() {
                        this.fetch_all_gallery(cx);
                    }
                }
            }
            cx.notify();
        }));

        let seed_rng_state = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x9e37_79b9_7f4a_7c15)
            ^ 0x517c_c1b7_2722_0a95;

        let mut view = Self {
            stores,
            prompt_input: None,
            negative_input: None,
            seed_input: None,
            steps_slider,
            selected_model_id: None,
            model_menu_open: false,
            size: SizeId::Square,
            steps: 1,
            count: 1,
            setup_log_expanded: None,
            gallery_filter: GalleryFilter::ActiveProject,
            all_gallery: Vec::new(),
            all_gallery_loaded: false,
            lightbox_image: None,
            confirm_delete: None,
            last_live: initial_live,
            last_project_id: initial_project_id,
            last_synced_model_id: None,
            last_synced_max_steps: 50,
            seed_rng_state,
            _subscriptions: subscriptions,
        };

        if initial_live {
            view.refresh_all_data(cx);
        }

        view
    }

    fn refresh_all_data(&mut self, cx: &mut Context<Self>) {
        let stores = self.stores.clone();
        stores.images.update(cx, |img, cx| {
            img.refresh(&stores, cx);
            img.refresh_gallery(&stores, cx);
        });
        if self.gallery_filter == GalleryFilter::All && self.last_project_id.is_some() {
            self.fetch_all_gallery(cx);
        }
    }

    fn fetch_all_gallery(&mut self, cx: &mut Context<Self>) {
        let client = self.stores.client.clone();
        cx.spawn(async move |this, cx| {
            match client.get::<GalleryResponse>("/api/images/gallery").await {
                Ok(resp) => {
                    let _ = this.update(cx, |view, cx| {
                        view.all_gallery = resp.images;
                        view.all_gallery_loaded = true;
                        cx.notify();
                    });
                }
                Err(e) => {
                    tracing::warn!("Could not load all gallery images: {e}");
                }
            }
        })
        .detach();
    }

    fn ensure_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.prompt_input.is_some() {
            return;
        }

        let prompt_state = cx.new(|cx| {
            TextareaState::new(window, cx)
                .placeholder("e.g. a cozy cabin in snowy mountains at sunset, watercolor")
                .rows(4)
        });
        let negative_state =
            cx.new(|cx| InputState::new(window, cx).placeholder("blurry, text, watermark"));
        let seed_state = cx.new(|cx| InputState::new(window, cx).placeholder("Random"));

        let prompt_sub = cx.subscribe_in(
            &prompt_state,
            window,
            |this, _, ev: &InputEvent, window, cx| match ev {
                InputEvent::Change => {
                    cx.notify();
                }
                InputEvent::PressEnter {
                    secondary: true, ..
                } => {
                    this.submit_generate(window, cx);
                }
                _ => {}
            },
        );

        let seed_sub = cx.subscribe_in(
            &seed_state,
            window,
            |this, state, ev: &InputEvent, window, cx| {
                if matches!(ev, InputEvent::Change) {
                    let raw = state.read(cx).value().to_string();
                    let digits: String = raw.chars().filter(|c| c.is_ascii_digit()).collect();
                    if digits != raw {
                        state.update(cx, |s, cx| {
                            s.set_value(digits, window, cx);
                        });
                    }
                    cx.notify();
                }
                let _ = this;
            },
        );

        self._subscriptions.push(prompt_sub);
        self._subscriptions.push(seed_sub);
        self.prompt_input = Some(prompt_state);
        self.negative_input = Some(negative_state);
        self.seed_input = Some(seed_state);
    }

    fn resolve_selected_model<'a>(
        &self,
        status: &'a ImagesStatusView,
    ) -> Option<&'a ImageModelView> {
        let installed: Vec<&ImageModelView> =
            status.models.iter().filter(|m| m.installed).collect();
        if installed.is_empty() {
            return None;
        }
        if let Some(id) = self.selected_model_id.as_deref() {
            if let Some(found) = installed.iter().copied().find(|m| m.id == id) {
                return Some(found);
            }
        }
        if let Some(default_id) = status.default_model.as_deref() {
            if let Some(found) = installed.iter().copied().find(|m| m.id == default_id) {
                return Some(found);
            }
        }
        installed.into_iter().next()
    }

    fn sync_model_and_steps(
        &mut self,
        status: &ImagesStatusView,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let model = self.resolve_selected_model(status).cloned();
        let model_id = model.as_ref().map(|m| m.id.clone());
        let max_steps = model.as_ref().map(|m| m.max_steps.max(1)).unwrap_or(50);

        if self.selected_model_id != model_id {
            self.selected_model_id = model_id.clone();
        }

        if model_id != self.last_synced_model_id {
            self.last_synced_model_id = model_id;
            if let Some(ref m) = model {
                self.steps = m.steps.clamp(1, max_steps);
            } else {
                self.steps = 1;
            }
            self.last_synced_max_steps = max_steps;
            let next_val = self.steps as f32;
            self.steps_slider.update(cx, |s, cx| {
                s.set_max(max_steps as f32, window, cx);
                s.set_value(next_val, window, cx);
            });
        } else if self.last_synced_max_steps != max_steps {
            self.last_synced_max_steps = max_steps;
            self.steps = self.steps.clamp(1, max_steps);
            let next_val = self.steps as f32;
            self.steps_slider.update(cx, |s, cx| {
                s.set_max(max_steps as f32, window, cx);
                s.set_value(next_val, window, cx);
            });
        }
    }

    fn set_steps(
        &mut self,
        next: u32,
        max_steps: u32,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let clamped = next.clamp(1, max_steps.max(1));
        self.steps = clamped;
        self.steps_slider.update(cx, |s, cx| {
            s.set_value(clamped as f32, window, cx);
        });
        cx.notify();
    }

    fn randomize_seed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let mut x = self.seed_rng_state;
        if x == 0 {
            x = 0x9e37_79b9_7f4a_7c15;
        }
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.seed_rng_state = x;
        let seed_val = (x & 0x7fff_ffff) as u32;
        if let Some(ref input) = self.seed_input {
            input.update(cx, |s, cx| {
                s.set_value(seed_val.to_string(), window, cx);
            });
        }
        cx.notify();
    }

    fn submit_generate(&mut self, _window: &mut Window, cx: &mut Context<Self>) {
        let prompt = self
            .prompt_input
            .as_ref()
            .map(|p| p.read(cx).value().trim().to_string())
            .unwrap_or_default();
        if prompt.is_empty() {
            return;
        }

        let Some(status) = self.stores.images.read(cx).status.clone() else {
            return;
        };
        if status.active.is_some() {
            return;
        }
        let Some(model) = self.resolve_selected_model(&status).cloned() else {
            self.stores.app.update(cx, |app, cx| {
                app.toast_error("Download an image model first", cx);
            });
            return;
        };

        let seed_text = self
            .seed_input
            .as_ref()
            .map(|s| s.read(cx).value().trim().to_string())
            .unwrap_or_default();
        let seed: Option<i64> = if seed_text.is_empty() {
            None
        } else {
            match seed_text.parse::<i64>() {
                Ok(v) if (0..=2_147_483_647).contains(&v) => Some(v),
                _ => {
                    self.stores.app.update(cx, |app, cx| {
                        app.toast_error("The seed must be a whole number (0–2147483647)", cx);
                    });
                    return;
                }
            }
        };

        let uses_guidance = model.guidance > 1.0;
        let negative_prompt = if uses_guidance {
            self.negative_input
                .as_ref()
                .map(|n| n.read(cx).value().to_string())
                .unwrap_or_default()
        } else {
            String::new()
        };

        let (width, height) = size_for(self.size, Some(model.width));
        let steps = self.steps.clamp(1, model.max_steps.max(1));
        let count = self.count.clamp(1, 4);

        let body = ImageGenerateBody {
            prompt,
            model: Some(model.id),
            negative_prompt,
            width: Some(width),
            height: Some(height),
            steps: Some(steps),
            guidance: None,
            seed,
            count,
            project_id: None,
        };

        let stores = self.stores.clone();
        stores.images.update(cx, |img, cx| {
            img.generate(body, &stores, cx);
        });
    }

    fn reuse_image(&mut self, entry: &GalleryEntry, window: &mut Window, cx: &mut Context<Self>) {
        if let Some(ref p) = self.prompt_input {
            let prompt = entry.prompt.clone();
            p.update(cx, |s, cx| s.set_value(prompt, window, cx));
        }
        if let Some(ref n) = self.negative_input {
            let neg = entry.negative_prompt.clone();
            n.update(cx, |s, cx| s.set_value(neg, window, cx));
        }
        if let Some(ref s_in) = self.seed_input {
            let seed = entry.seed.to_string();
            s_in.update(cx, |s, cx| s.set_value(seed, window, cx));
        }

        if let Some(matched_size) = SizeId::ALL.into_iter().find(|&id| {
            size_for(id, Some(512)) == (entry.width, entry.height)
                || size_for(id, Some(1024)) == (entry.width, entry.height)
        }) {
            self.size = matched_size;
        }

        let mut max_steps = 50;
        if let Some(status) = self.stores.images.read(cx).status.as_ref() {
            if let Some(m) = status
                .models
                .iter()
                .find(|m| m.id == entry.model && m.installed)
            {
                self.selected_model_id = Some(m.id.clone());
                self.last_synced_model_id = Some(m.id.clone());
                max_steps = m.max_steps.max(1);
            } else if let Some(m) = self.resolve_selected_model(status) {
                max_steps = m.max_steps.max(1);
            }
        }
        self.last_synced_max_steps = max_steps;
        let clamped_steps = entry.steps.clamp(1, max_steps);
        self.steps = clamped_steps;
        self.steps_slider.update(cx, |s, cx| {
            s.set_max(max_steps as f32, window, cx);
            s.set_value(clamped_steps as f32, window, cx);
        });

        self.lightbox_image = None;
        self.stores.app.update(cx, |app, cx| {
            app.toast_ok("Loaded image parameters", cx);
        });
        cx.notify();
    }

    fn copy_seed(&self, seed: u64, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(seed.to_string()));
        self.stores.app.update(cx, |app, cx| {
            app.toast_ok("Seed copied", cx);
        });
    }

    fn open_image_path(&self, path: &str, cx: &mut Context<Self>) {
        if let Err(err) = self.stores.bridge.open_path(path) {
            self.stores.app.update(cx, |app, cx| {
                app.toast_error(format!("Could not open image: {err}"), cx);
            });
        }
    }

    fn show_image_in_folder(&self, path: &str, cx: &mut Context<Self>) {
        if let Err(err) = self.stores.bridge.show_in_folder(path) {
            self.stores.app.update(cx, |app, cx| {
                app.toast_error(format!("Could not show in folder: {err}"), cx);
            });
        }
    }

    fn request_delete_gallery_image(&mut self, entry: &GalleryEntry, cx: &mut Context<Self>) {
        self.confirm_delete = Some(entry.clone());
        cx.notify();
    }

    fn delete_gallery_image(&mut self, entry: &GalleryEntry, cx: &mut Context<Self>) {
        let id = entry.id.clone();
        let stores = self.stores.clone();
        self.stores.images.update(cx, |store, cx| {
            store.delete_image(id.clone(), &stores, cx);
        });
        self.all_gallery.retain(|g| g.id != id);
        if self
            .lightbox_image
            .as_ref()
            .is_some_and(|open| open.id == id)
        {
            self.lightbox_image = None;
        }
        self.confirm_delete = None;
        cx.notify();
    }

    fn start_full_setup(&self, status: &ImagesStatusView, cx: &mut Context<Self>) {
        let stores = self.stores.clone();
        let rt = &status.runtime;
        let first_id = status.models.first().and_then(|m| {
            if !m.installed && m.download.is_none() {
                Some(m.id.clone())
            } else {
                None
            }
        });
        let need_rt = !rt.ready && !rt.setting_up;
        stores.images.update(cx, |img, cx| {
            if need_rt {
                img.setup(&stores, cx);
            }
            if let Some(id) = first_id {
                img.download_model(id, &stores, cx);
            }
        });
    }

    fn render_header(
        &self,
        status: Option<&ImagesStatusView>,
        active_project_name: Option<String>,
    ) -> PageHeader {
        let mut header = PageHeader::new("Images").subtitle(
            "Create pictures from a description on this computer. Nothing is sent anywhere.",
        );
        if let Some(name) = active_project_name {
            header = header.action(
                Badge::new(name)
                    .tone(BadgeTone::Blue)
                    .icon(OrqisIcon::FolderOpen),
            );
        }
        if let Some(st) = status {
            if let Some(ref resident) = st.resident {
                if !resident.trim().is_empty() {
                    let model_label = st
                        .models
                        .iter()
                        .find(|m| m.id == *resident)
                        .map(|m| m.name.clone())
                        .unwrap_or_else(|| resident.clone());
                    header = header.action(
                        Badge::new(format!("Loaded: {model_label}"))
                            .tone(BadgeTone::Green)
                            .icon(OrqisIcon::Cpu),
                    );
                }
            }
            if let Some(ref device) = st.device {
                if !device.trim().is_empty() {
                    header = header.action(Badge::new(device.clone()).tone(BadgeTone::Gray));
                }
            }
        }
        header
    }

    fn render_disconnected(&self, theme: &OrqisTheme) -> AnyElement {
        Card::new()
            .p_5()
            .child(
                div()
                    .flex()
                    .items_start()
                    .gap_3()
                    .text_size(px(13.0))
                    .text_color(theme.muted)
                    .child(div().mt(px(2.0)).child(icon(
                        OrqisIcon::PlugZap,
                        px(16.0),
                        theme.muted,
                    )))
                    .child(
                        "Image generation runs in the Orqis engine, which isn't connected. Start it to set up and create images.",
                    ),
            )
            .into_any_element()
    }

    fn render_loading(&self, theme: &OrqisTheme) -> AnyElement {
        Card::new()
            .p_8()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_center()
                    .gap_2()
                    .text_size(px(13.0))
                    .text_color(theme.muted)
                    .child(
                        icon(OrqisIcon::Loader2, px(16.0), theme.muted).with_timed_transformation(
                            TimedTransformation::rotation(
                                Duration::from_millis(900),
                                Transformation::default(),
                            ),
                        ),
                    )
                    .child("Loading…"),
            )
            .into_any_element()
    }

    fn render_setup(
        &self,
        status: &ImagesStatusView,
        setup_log: &[String],
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let rt = &status.runtime;
        let first = status.models.first();
        let any_installed = status.models.iter().any(|m| m.installed);
        let downloading = status.models.iter().any(|m| m.download.is_some());
        let busy = rt.setting_up || downloading;

        let desc = match first {
            Some(m) => format!(
                "One click installs the image runtime (ONNX Runtime with DirectML, about 100 MB, Microsoft-signed so Windows allows it) and downloads {} ({:.1} GB). After that, chat, agents and this page can all create images, offline.",
                m.name, m.size_gb
            ),
            None => "One click installs the image runtime (ONNX Runtime with DirectML, about 100 MB, Microsoft-signed so Windows allows it) and downloads a model. After that, chat, agents and this page can all create images, offline.".to_string(),
        };

        let status_for_setup = status.clone();
        let setup_btn_label = if busy {
            "Setting up…"
        } else if !rt.ready {
            "Setup Image Worker"
        } else {
            "Set up image generation"
        };

        let rt_detail: SharedString = if rt.ready {
            "Installed".into()
        } else if let Some(ref err) = rt.error {
            err.clone().into()
        } else if rt.setting_up {
            "Installing…".into()
        } else if rt.packages.is_empty() {
            "ONNX Runtime image worker".into()
        } else {
            rt.packages.join(", ").into()
        };

        let rt_badge = if rt.ready {
            Badge::new("Ready").tone(BadgeTone::Green)
        } else if rt.setting_up {
            Badge::new("Setting up…")
                .tone(BadgeTone::Amber)
                .icon(OrqisIcon::Loader2)
        } else if rt.error.is_some() {
            Badge::new("Error").tone(BadgeTone::Red)
        } else {
            Badge::new("Not installed").tone(BadgeTone::Gray)
        };

        let model_detail: SharedString = if any_installed {
            "Downloaded".into()
        } else if downloading {
            "Downloading…".into()
        } else {
            "Choose one below".into()
        };

        let log_expanded = self
            .setup_log_expanded
            .unwrap_or(rt.setting_up || rt.error.is_some());

        let tail_lines: Vec<String> = setup_log
            .iter()
            .rev()
            .take(40)
            .cloned()
            .collect::<Vec<_>>()
            .into_iter()
            .rev()
            .collect();

        div()
            .mx_auto()
            .w_full()
            .max_w(px(860.0))
            .flex()
            .flex_col()
            .gap_5()
            .child(
                Card::new()
                    .p_6()
                    .child(
                        div()
                            .flex()
                            .items_start()
                            .gap_4()
                            .child(
                                IconTile::new(OrqisIcon::Wand2)
                                    .active(true)
                                    .size(px(48.0))
                                    .rounded(px(16.0)),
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
                                                    .text_size(px(17.0))
                                                    .font_weight(FontWeight::SEMIBOLD)
                                                    .text_color(theme.text)
                                                    .child("Set up image generation"),
                                            )
                                            .child(rt_badge),
                                    )
                                    .child(
                                        div()
                                            .mt_1()
                                            .text_size(px(13.0))
                                            .line_height(px(19.0))
                                            .text_color(theme.muted)
                                            .child(desc),
                                    )
                                    .child(
                                        div().mt_4().flex().items_center().gap_3().child(
                                            Button::new("images-setup-all")
                                                .primary()
                                                .icon(if busy {
                                                    OrqisIcon::Loader2
                                                } else {
                                                    OrqisIcon::Download
                                                })
                                                .label(setup_btn_label)
                                                .disabled(busy || (rt.ready && any_installed))
                                                .on_click(cx.listener(move |this, _, _, cx| {
                                                    this.start_full_setup(&status_for_setup, cx);
                                                })),
                                        ),
                                    ),
                            ),
                    )
                    .when_some(rt.error.as_ref().filter(|_| !rt.setting_up), |el, err| {
                        el.child(
                            div()
                                .mt_4()
                                .flex()
                                .items_start()
                                .gap_2()
                                .rounded(px(10.0))
                                .border_1()
                                .border_color(theme.danger.opacity(0.35))
                                .bg(theme.danger_soft)
                                .px_3()
                                .py(px(10.0))
                                .text_size(px(12.5))
                                .text_color(theme.danger)
                                .child(div().mt(px(1.0)).child(icon(
                                    OrqisIcon::AlertCircle,
                                    px(15.0),
                                    theme.danger,
                                )))
                                .child(div().min_w_0().flex_1().child(err.clone())),
                        )
                    })
                    .child(
                        div()
                            .mt_6()
                            .flex()
                            .flex_col()
                            .gap_3()
                            .border_t_1()
                            .border_color(theme.border)
                            .pt_5()
                            .child(self.render_setup_step(
                                1,
                                rt.ready,
                                rt.setting_up,
                                "Image runtime",
                                rt_detail,
                                rt.error.is_some() && !rt.setting_up,
                                if !rt.ready && !rt.setting_up {
                                    let lbl = if rt.error.is_some() {
                                        "Try again"
                                    } else {
                                        "Setup Image Worker"
                                    };
                                    Some(
                                        Button::new("images-setup-worker-step")
                                            .size(ButtonSize::Sm)
                                            .label(lbl)
                                            .on_click(cx.listener(|this, _, _, cx| {
                                                let stores = this.stores.clone();
                                                stores.images.update(cx, |img, cx| {
                                                    img.setup(&stores, cx);
                                                });
                                            }))
                                            .into_any_element(),
                                    )
                                } else {
                                    None
                                },
                                theme,
                            ))
                            .child(self.render_setup_step(
                                2,
                                any_installed,
                                downloading,
                                "An image model",
                                model_detail,
                                false,
                                None,
                                theme,
                            )),
                    )
                    .when(!setup_log.is_empty(), |el| {
                        el.child(
                            div()
                                .mt_4()
                                .border_t_1()
                                .border_color(theme.border)
                                .pt_3()
                                .child(
                                    div()
                                        .id("images-setup-log-toggle")
                                        .flex()
                                        .cursor(CursorStyle::PointingHand)
                                        .items_center()
                                        .justify_between()
                                        .rounded(px(8.0))
                                        .px_2()
                                        .py_1()
                                        .hover(|s| s.bg(theme.surface_2))
                                        .on_click(cx.listener(move |this, _, _, cx| {
                                            this.setup_log_expanded = Some(!log_expanded);
                                            cx.notify();
                                        }))
                                        .child(
                                            div()
                                                .flex()
                                                .items_center()
                                                .gap(px(6.0))
                                                .text_size(px(12.5))
                                                .font_weight(FontWeight::MEDIUM)
                                                .text_color(theme.muted)
                                                .child(icon(
                                                    if log_expanded {
                                                        OrqisIcon::ChevronDown
                                                    } else {
                                                        OrqisIcon::ChevronRight
                                                    },
                                                    px(14.0),
                                                    theme.muted,
                                                ))
                                                .child(format!(
                                                    "Setup log ({} lines)",
                                                    setup_log.len()
                                                )),
                                        )
                                        .child(
                                            div()
                                                .text_size(px(11.5))
                                                .text_color(theme.faint)
                                                .child(if log_expanded { "Hide" } else { "Show" }),
                                        ),
                                )
                                .when(log_expanded, |el| {
                                    el.child(
                                        div()
                                            .mt_2()
                                            .max_h(px(180.0))
                                            .overflow_y_scrollbar()
                                            .rounded(px(10.0))
                                            .bg(theme.surface_2)
                                            .p_3()
                                            .font_family(FONT_MONO)
                                            .text_size(px(11.0))
                                            .line_height(px(16.0))
                                            .text_color(theme.muted)
                                            .child(tail_lines.join("\n")),
                                    )
                                }),
                        )
                    }),
            )
            .child(self.render_models_card(status, theme, cx))
            .into_any_element()
    }

    #[allow(clippy::too_many_arguments)]
    fn render_setup_step(
        &self,
        n: usize,
        done: bool,
        busy: bool,
        title: &'static str,
        detail: SharedString,
        error: bool,
        action: Option<AnyElement>,
        theme: &OrqisTheme,
    ) -> AnyElement {
        let (circle_bg, circle_fg) = if done {
            (theme.brand, theme.on_brand)
        } else if error {
            (theme.danger_soft, theme.danger)
        } else {
            (theme.surface_2, theme.muted)
        };

        let badge_content = if done {
            icon(OrqisIcon::CheckCircle2, px(15.0), circle_fg).into_any_element()
        } else if busy {
            icon(OrqisIcon::Loader2, px(15.0), circle_fg)
                .with_timed_transformation(TimedTransformation::rotation(
                    Duration::from_millis(900),
                    Transformation::default(),
                ))
                .into_any_element()
        } else {
            div().child(n.to_string()).into_any_element()
        };

        div()
            .flex()
            .items_center()
            .gap_3()
            .child(
                div()
                    .flex()
                    .size(px(28.0))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .bg(circle_bg)
                    .text_size(px(12.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(circle_fg)
                    .child(badge_content),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .text_size(px(13.5))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .child(title),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(12.5))
                            .text_color(if error { theme.danger } else { theme.muted })
                            .child(detail),
                    ),
            )
            .when_some(action, |el, act| el.child(act))
            .into_any_element()
    }

    fn render_models_card(
        &self,
        status: &ImagesStatusView,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let active_model_id = self.stores.images.read(cx).active_job().map(|j| j.model);

        let mut list = div().flex().flex_col().px_5().pb_3();
        for (ix, m) in status.models.iter().enumerate() {
            let busy = active_model_id.as_deref() == Some(m.id.as_str());
            let row = self.render_model_row(ix, m, busy, theme, cx);
            list = list.child(
                div()
                    .when(ix > 0, |el| el.border_t_1().border_color(theme.border))
                    .py(px(14.0))
                    .child(row),
            );
        }

        Card::new()
            .child(
                CardHeader::new("Image models")
                    .icon(OrqisIcon::ImageIcon)
                    .subtitle(
                        "Stable Diffusion-style models in ONNX format, stored in models/images",
                    ),
            )
            .child(list)
            .into_any_element()
    }

    fn render_model_row(
        &self,
        ix: usize,
        m: &ImageModelView,
        busy: bool,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let is_xl = m.architecture.eq_ignore_ascii_case("sdxl") || m.width >= 1024;
        let arch_label = if is_xl { "SDXL" } else { "SD" };
        let model_id = m.id.clone();
        let license_url = m.license_url.clone();

        let action_el: AnyElement = if let Some(ref d) = m.download {
            let pct = if d.total > 0 {
                (d.received as f64 / d.total as f64 * 100.0) as f32
            } else {
                0.0
            };
            let cancel_id = m.id.clone();
            div()
                .w(px(210.0))
                .flex_shrink_0()
                .flex()
                .flex_col()
                .gap(px(4.0))
                .child(
                    div()
                        .flex()
                        .justify_between()
                        .text_size(px(11.5))
                        .text_color(theme.muted)
                        .child(format!(
                            "{:.2} / {:.2} GB",
                            d.received as f64 / GB,
                            d.total as f64 / GB
                        ))
                        .child(format!("{:.1} MB/s", d.bytes_per_s / MB)),
                )
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .child(div().flex_1().child(Progress::new(pct)))
                        .child(
                            IconButton::new(format!("images-cancel-dl-{ix}"), OrqisIcon::X)
                                .color(theme.danger)
                                .on_click(cx.listener(move |this, _, _, cx| {
                                    let stores = this.stores.clone();
                                    let id = cancel_id.clone();
                                    stores.images.update(cx, |img, cx| {
                                        img.cancel_download(id, &stores, cx);
                                    });
                                })),
                        ),
                )
                .into_any_element()
        } else if m.installed {
            Button::new(format!("images-delete-model-{ix}"))
                .ghost()
                .size(ButtonSize::Sm)
                .icon(OrqisIcon::Trash2)
                .label("Delete")
                .disabled(busy || m.optimizing)
                .on_click(cx.listener(move |this, _, _, cx| {
                    let stores = this.stores.clone();
                    let id = model_id.clone();
                    stores.images.update(cx, |img, cx| {
                        img.delete_model(id, &stores, cx);
                    });
                }))
                .into_any_element()
        } else {
            Button::new(format!("images-download-model-{ix}"))
                .secondary()
                .size(ButtonSize::Sm)
                .icon(OrqisIcon::Download)
                .label("Download")
                .on_click(cx.listener(move |this, _, _, cx| {
                    let stores = this.stores.clone();
                    let id = model_id.clone();
                    stores.images.update(cx, |img, cx| {
                        img.download_model(id, &stores, cx);
                    });
                }))
                .into_any_element()
        };

        div()
            .flex()
            .items_center()
            .gap_4()
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .gap(px(4.0))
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
                                    .child(m.name.clone()),
                            )
                            .child(
                                div()
                                    .text_size(px(12.0))
                                    .text_color(theme.faint)
                                    .child(m.publisher.clone()),
                            )
                            .child(Badge::new(arch_label).tone(if is_xl {
                                BadgeTone::Blue
                            } else {
                                BadgeTone::Gray
                            }))
                            .when(m.installed && !m.optimizing, |el| {
                                el.child(Badge::new("Downloaded").tone(BadgeTone::Green))
                            })
                            .when(m.optimizing, |el| {
                                el.child(
                                    Badge::new("Optimizing for your GPU…")
                                        .tone(BadgeTone::Amber)
                                        .icon(OrqisIcon::Loader2),
                                )
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(12.5))
                            .text_color(theme.muted)
                            .child(m.description.clone()),
                    )
                    .when(!m.tags.is_empty() || !m.content_note.is_empty(), |el| {
                        el.child(
                            div()
                                .mt_1()
                                .flex()
                                .flex_wrap()
                                .items_center()
                                .gap_1()
                                .children(
                                    m.tags
                                        .iter()
                                        .map(|t| Badge::new(t.clone()).tone(BadgeTone::Gray)),
                                )
                                .when(!m.content_note.is_empty(), |el| {
                                    el.child(
                                        div()
                                            .text_size(px(11.5))
                                            .text_color(theme.warn)
                                            .child(m.content_note.clone()),
                                    )
                                }),
                        )
                    })
                    .child(
                        div()
                            .mt_1()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_1()
                            .text_size(px(11.5))
                            .text_color(theme.faint)
                            .child(format!(
                                "{:.1} GB · {}×{} · up to ~{:.1} GB VRAM ·",
                                m.size_gb, m.width, m.height, m.vram_gb
                            ))
                            .child(
                                div()
                                    .id(format!("images-license-{ix}"))
                                    .cursor(CursorStyle::PointingHand)
                                    .text_color(theme.muted)
                                    .hover(|s| s.text_color(theme.brand_ink).underline())
                                    .on_click(move |_, _, cx| {
                                        if !license_url.trim().is_empty() {
                                            cx.open_url(&license_url);
                                        }
                                    })
                                    .child(if m.license.is_empty() {
                                        "License".to_string()
                                    } else {
                                        format!("{} ↗", m.license)
                                    }),
                            ),
                    ),
            )
            .child(action_el)
            .into_any_element()
    }

    fn render_studio(
        &mut self,
        status: &ImagesStatusView,
        theme: &OrqisTheme,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        self.ensure_inputs(window, cx);
        self.sync_model_and_steps(status, window, cx);

        let images_store = self.stores.images.read(cx);
        let active_job = images_store.active_job();
        let last_error = images_store.last_error.clone();
        let store_gallery = images_store.gallery.clone();

        let active_project = self.stores.projects.read(cx).active_project().cloned();
        let model = self.resolve_selected_model(status).cloned();
        let uses_guidance = model.as_ref().is_some_and(|m| m.guidance > 1.0);
        let (dim_w, dim_h) = size_for(self.size, model.as_ref().map(|m| m.width));
        let max_steps = model.as_ref().map(|m| m.max_steps.max(1)).unwrap_or(50);

        let prompt_empty = self
            .prompt_input
            .as_ref()
            .is_none_or(|p| p.read(cx).value().trim().is_empty());

        let mut form = div().flex().flex_col().gap_4();

        if let Some(ref prompt_state) = self.prompt_input {
            form = form.child(
                Field::new("Describe the image").child(Textarea::new(prompt_state).h(px(104.0))),
            );
        }

        if uses_guidance {
            if let Some(ref neg_state) = self.negative_input {
                form = form.child(Field::new("Avoid (optional)").child(Input::new(neg_state)));
            }
        }

        // Model selector (shows all status.models with installed indicator + SD/SDXL badge)
        form = form.child(self.render_model_selector(status, model.as_ref(), theme, cx));

        // Size presets
        let size_options: Vec<SegmentedOption<SizeId>> = SizeId::ALL
            .into_iter()
            .map(|id| SegmentedOption::new(id, id.label()))
            .collect();
        let size_hint = if let Some(ref m) = model {
            if dim_w != m.width || dim_h != m.height {
                format!(
                    "{dim_w}×{dim_h} · {} is trained on {}×{}; other sizes can repeat or stretch subjects",
                    m.name, m.width, m.height
                )
            } else {
                format!("{dim_w}×{dim_h}")
            }
        } else {
            format!("{dim_w}×{dim_h}")
        };
        let size_view = cx.entity().clone();
        form = form.child(
            Field::new("Size").hint(size_hint).child(
                Segmented::new("images-size-preset", size_options, self.size)
                    .size(ButtonSize::Sm)
                    .on_change(move |next: SizeId, _, cx| {
                        size_view.update(cx, |this, cx| {
                            this.size = next;
                            cx.notify();
                        });
                    }),
            ),
        );

        // Steps slider + stepper & Count
        let current_steps = self.steps;
        let count_options = vec![
            SegmentedOption::new(1_u32, "1"),
            SegmentedOption::new(2_u32, "2"),
            SegmentedOption::new(3_u32, "3"),
            SegmentedOption::new(4_u32, "4"),
        ];
        let count_view = cx.entity().clone();
        form = form.child(
            div()
                .flex()
                .flex_col()
                .gap_4()
                .child(
                    Field::new(format!("Steps — {current_steps}")).child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(
                                Button::new("images-steps-dec")
                                    .secondary()
                                    .size(ButtonSize::Sm)
                                    .icon(OrqisIcon::Minus)
                                    .icon_only(true)
                                    .disabled(current_steps <= 1)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.set_steps(
                                            this.steps.saturating_sub(1),
                                            max_steps,
                                            window,
                                            cx,
                                        );
                                    })),
                            )
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .child(Slider::new(&self.steps_slider)),
                            )
                            .child(
                                Button::new("images-steps-inc")
                                    .secondary()
                                    .size(ButtonSize::Sm)
                                    .icon(OrqisIcon::Plus)
                                    .icon_only(true)
                                    .disabled(current_steps >= max_steps)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.set_steps(this.steps + 1, max_steps, window, cx);
                                    })),
                            ),
                    ),
                )
                .child(
                    Field::new("Images").child(
                        Segmented::new("images-count", count_options, self.count)
                            .size(ButtonSize::Sm)
                            .on_change(move |next: u32, _, cx| {
                                count_view.update(cx, |this, cx| {
                                    this.count = next;
                                    cx.notify();
                                });
                            }),
                    ),
                ),
        );

        // Seed input + Dices randomize button
        if let Some(ref seed_state) = self.seed_input {
            form = form.child(
                Field::new("Seed")
                    .hint("Leave empty for a new picture each time. The same seed and prompt give the same image.")
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().min_w_0().flex_1().child(Input::new(seed_state)))
                            .child(
                                Button::new("images-random-seed")
                                    .secondary()
                                    .icon(OrqisIcon::Dices)
                                    .icon_only(true)
                                    .on_click(cx.listener(|this, _, window, cx| {
                                        this.randomize_seed(window, cx);
                                    })),
                            ),
                    ),
            );
        }

        // Active job progress OR Generate CTA
        if let Some(ref job) = active_job {
            form = form.child(self.render_job_progress(job, status, theme, cx));
        } else {
            form = form
                .when_some(last_error, |el, err| {
                    el.child(
                        div()
                            .rounded(px(10.0))
                            .border_1()
                            .border_color(theme.danger.opacity(0.35))
                            .bg(theme.danger_soft)
                            .px_3()
                            .py_2()
                            .text_size(px(12.0))
                            .text_color(theme.danger)
                            .child(err),
                    )
                })
                .child(
                    Button::new("images-generate")
                        .primary()
                        .icon(OrqisIcon::Sparkles)
                        .label("Generate")
                        .w_full()
                        .disabled(prompt_empty || model.is_none())
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.submit_generate(window, cx);
                        })),
                )
                .child(
                    div()
                        .text_center()
                        .text_size(px(11.5))
                        .text_color(theme.faint)
                        .child("Ctrl+Enter to generate"),
                );
        }

        let left_col = div()
            .w(px(380.0))
            .flex_shrink_0()
            .flex()
            .flex_col()
            .gap_5()
            .child(Card::new().p_5().child(form))
            .child(self.render_models_card(status, theme, cx));

        let gallery_images: &[GalleryEntry] =
            if active_project.is_some() && self.gallery_filter == GalleryFilter::All {
                &self.all_gallery
            } else {
                &store_gallery
            };

        let right_col = div()
            .min_w_0()
            .flex_1()
            .flex()
            .flex_col()
            .gap_4()
            .child(self.render_gallery_toolbar(
                active_project.as_ref().map(|p| p.name.as_str()),
                gallery_images.len(),
                theme,
                cx,
            ))
            .child(self.render_gallery(
                gallery_images,
                active_project.as_ref().map(|p| p.name.as_str()),
                theme,
                cx,
            ));

        div()
            .flex()
            .items_start()
            .gap_5()
            .child(left_col)
            .child(right_col)
            .into_any_element()
    }

    fn render_model_selector(
        &self,
        status: &ImagesStatusView,
        selected: Option<&ImageModelView>,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let trigger_label: SharedString = selected
            .map(|m| m.name.clone().into())
            .unwrap_or_else(|| "Select a model".into());
        let selected_arch = selected.map(|m| {
            let is_xl = m.architecture.eq_ignore_ascii_case("sdxl") || m.width >= 1024;
            (is_xl, if is_xl { "SDXL" } else { "SD" })
        });
        let menu_open = self.model_menu_open;

        let mut field = Field::new("Model").child(
            div()
                .id("images-model-selector-trigger")
                .flex()
                .w_full()
                .cursor(CursorStyle::PointingHand)
                .items_center()
                .justify_between()
                .gap_2()
                .rounded(px(12.0))
                .border_1()
                .border_color(if menu_open { theme.brand } else { theme.border })
                .bg(theme.surface)
                .px_3()
                .py_2()
                .hover(|s| s.bg(theme.surface_2))
                .on_click(cx.listener(|this, _, _, cx| {
                    this.model_menu_open = !this.model_menu_open;
                    cx.notify();
                }))
                .child(
                    div()
                        .min_w_0()
                        .flex_1()
                        .flex()
                        .items_center()
                        .gap_2()
                        .when(selected.is_some(), |el| {
                            el.child(
                                div()
                                    .size(px(8.0))
                                    .flex_shrink_0()
                                    .rounded_full()
                                    .bg(theme.brand),
                            )
                        })
                        .child(
                            div()
                                .truncate()
                                .text_size(px(13.0))
                                .font_weight(FontWeight::MEDIUM)
                                .text_color(theme.text)
                                .child(trigger_label),
                        ),
                )
                .child(
                    div()
                        .flex()
                        .flex_shrink_0()
                        .items_center()
                        .gap_2()
                        .when_some(selected_arch, |el, (is_xl, label)| {
                            el.child(Badge::new(label).tone(if is_xl {
                                BadgeTone::Blue
                            } else {
                                BadgeTone::Gray
                            }))
                        })
                        .child(icon(
                            if menu_open {
                                OrqisIcon::ChevronDown
                            } else {
                                OrqisIcon::ChevronRight
                            },
                            px(15.0),
                            theme.muted,
                        )),
                ),
        );

        if menu_open {
            let mut list = div()
                .mt_2()
                .flex()
                .flex_col()
                .overflow_hidden()
                .rounded(px(12.0))
                .border_1()
                .border_color(theme.border)
                .bg(theme.surface);

            for (ix, m) in status.models.iter().enumerate() {
                let is_selected = selected.is_some_and(|s| s.id == m.id);
                let is_xl = m.architecture.eq_ignore_ascii_case("sdxl") || m.width >= 1024;
                let arch_label = if is_xl { "SDXL" } else { "SD" };
                let mid = m.id.clone();
                let installed = m.installed;

                let mut row = div()
                    .id(format!("images-model-opt-{ix}"))
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .when(ix > 0, |el| el.border_t_1().border_color(theme.border))
                    .bg(if is_selected {
                        theme.brand_soft.opacity(0.6)
                    } else {
                        theme.surface
                    })
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .flex()
                            .items_center()
                            .gap_2()
                            .child(div().size(px(8.0)).flex_shrink_0().rounded_full().bg(
                                if installed {
                                    theme.brand
                                } else {
                                    theme.faint.opacity(0.5)
                                },
                            ))
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .font_weight(if is_selected {
                                        FontWeight::SEMIBOLD
                                    } else {
                                        FontWeight::MEDIUM
                                    })
                                    .text_color(if installed { theme.text } else { theme.muted })
                                    .child(m.name.clone()),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_shrink_0()
                            .items_center()
                            .gap_1()
                            .when(!installed, |el| {
                                el.child(Badge::new("Not installed").tone(BadgeTone::Outline))
                            })
                            .child(Badge::new(arch_label).tone(if is_xl {
                                BadgeTone::Blue
                            } else {
                                BadgeTone::Gray
                            })),
                    );

                if installed {
                    row = row
                        .cursor(CursorStyle::PointingHand)
                        .hover(|s| s.bg(theme.surface_2))
                        .on_click(cx.listener(move |this, _, _, cx| {
                            this.selected_model_id = Some(mid.clone());
                            this.model_menu_open = false;
                            cx.notify();
                        }));
                } else {
                    row = row.opacity(0.7);
                }

                list = list.child(row);
            }

            field = field.child(list);
        }

        field.into_any_element()
    }

    fn render_job_progress(
        &self,
        job: &ImageJob,
        status: &ImagesStatusView,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let phase = job.phase.as_deref().unwrap_or("");
        let label = match phase {
            "optimizing" => "Optimizing the model for your GPU (once, about 30 s)…".to_string(),
            "loading" => "Loading the model…".to_string(),
            _ if job.owner != "page" => "An agent is creating an image…".to_string(),
            _ => format!(
                "Image {} of {} · step {} of {}",
                job.index + 1,
                job.count.max(1),
                job.step,
                job.steps
            ),
        };

        let pct = if phase == "loading" || phase == "optimizing" {
            5.0
        } else {
            let inner = if job.steps > 0 {
                job.step as f32 / job.steps as f32
            } else {
                0.0
            };
            ((job.index as f32 + inner) / job.count.max(1) as f32) * 100.0
        };

        let resident_badge = status
            .resident
            .as_deref()
            .filter(|s| !s.is_empty())
            .map(|r| {
                status
                    .models
                    .iter()
                    .find(|m| m.id == r)
                    .map(|m| m.name.clone())
                    .unwrap_or_else(|| r.to_string())
            })
            .or_else(|| status.device.clone());

        div()
            .flex()
            .flex_col()
            .gap_2()
            .rounded(px(12.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface_2.opacity(0.6))
            .p_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_2()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .text_size(px(12.5))
                            .text_color(theme.text)
                            .child(label),
                    )
                    .child(
                        Button::new("images-cancel-job")
                            .danger()
                            .size(ButtonSize::Sm)
                            .icon(OrqisIcon::Square)
                            .label("Cancel")
                            .on_click(cx.listener(|this, _, _, cx| {
                                let stores = this.stores.clone();
                                stores.images.update(cx, |img, cx| {
                                    img.cancel_job(&stores, cx);
                                });
                            })),
                    ),
            )
            .child(Progress::new(pct))
            .when_some(resident_badge, |el, badge| {
                el.child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(Badge::new(badge).tone(BadgeTone::Gray).icon(OrqisIcon::Cpu)),
                )
            })
            .into_any_element()
    }

    fn render_gallery_toolbar(
        &self,
        active_project_name: Option<&str>,
        image_count: usize,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let mut bar = div()
            .flex()
            .flex_wrap()
            .items_center()
            .justify_between()
            .gap_3()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child("Gallery"),
                    )
                    .child(Badge::new(image_count.to_string()).tone(BadgeTone::Gray)),
            );

        if let Some(proj_name) = active_project_name {
            let filter_opts = vec![
                SegmentedOption::new(GalleryFilter::ActiveProject, proj_name.to_string())
                    .icon(OrqisIcon::FolderOpen),
                SegmentedOption::new(GalleryFilter::All, "All"),
            ];
            let filter_view = cx.entity().clone();
            bar = bar.child(
                Segmented::new("images-gallery-filter", filter_opts, self.gallery_filter)
                    .size(ButtonSize::Sm)
                    .on_change(move |next: GalleryFilter, _, cx| {
                        filter_view.update(cx, |this, cx| {
                            this.gallery_filter = next;
                            if next == GalleryFilter::All {
                                this.fetch_all_gallery(cx);
                            } else {
                                let stores = this.stores.clone();
                                stores.images.update(cx, |img, cx| {
                                    img.refresh_gallery(&stores, cx);
                                });
                            }
                            cx.notify();
                        });
                    }),
            );
        }

        bar.into_any_element()
    }

    fn render_gallery(
        &self,
        images: &[GalleryEntry],
        active_project_name: Option<&str>,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        if images.is_empty() {
            let hint = match (active_project_name, self.gallery_filter) {
                (Some(name), GalleryFilter::ActiveProject) => {
                    format!("Images for “{name}” are saved in its images folder.")
                }
                _ => "Describe a picture on the left and press Generate.".to_string(),
            };
            return Card::new()
                .flex()
                .items_center()
                .justify_center()
                .child(Empty::new(OrqisIcon::ImageIcon, "No images yet").hint(hint))
                .into_any_element();
        }

        let cards = images
            .iter()
            .enumerate()
            .map(|(ix, entry)| self.render_gallery_card(ix, entry, theme, cx));

        div()
            .grid()
            .grid_cols(3)
            .gap_4()
            .children(cards)
            .into_any_element()
    }

    fn render_gallery_card(
        &self,
        ix: usize,
        entry: &GalleryEntry,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let src = image_source_for(&entry.path, &self.stores.client);
        let inspect_entry = entry.clone();
        let reuse_entry = entry.clone();
        let delete_entry = entry.clone();
        let seed_val = entry.seed;
        let open_path = entry.path.clone();
        let folder_path = entry.path.clone();

        let mut meta = format!(
            "{}×{} · {} step{} · seed {}",
            entry.width,
            entry.height,
            entry.steps,
            if entry.steps == 1 { "" } else { "s" },
            entry.seed
        );
        if let Some(gen_s) = entry.generate_s {
            meta.push_str(&format!(" · {gen_s:.1}s"));
        }

        div()
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(16.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .shadow(orqis_ui_kit::card_shadow())
            .child(
                div()
                    .id(format!("images-thumb-{ix}"))
                    .relative()
                    .w_full()
                    .aspect_square()
                    .cursor(CursorStyle::PointingHand)
                    .bg(theme.surface_2)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.lightbox_image = Some(inspect_entry.clone());
                        cx.notify();
                    }))
                    .child(img(src).size_full().object_fit(ObjectFit::Contain)),
            )
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(6.0))
                    .p_3()
                    .child(
                        div()
                            .line_clamp(2)
                            .text_size(px(12.5))
                            .line_height(px(17.0))
                            .text_color(theme.text)
                            .child(entry.prompt.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(theme.faint)
                            .child(format!("{} · {meta}", entry.model_name)),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .gap_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap(px(2.0))
                                    .child(
                                        IconButton::new(
                                            format!("images-reuse-{ix}"),
                                            OrqisIcon::RotateCcw,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                this.reuse_image(&reuse_entry, window, cx);
                                            }),
                                        ),
                                    )
                                    .child(
                                        IconButton::new(
                                            format!("images-copy-seed-{ix}"),
                                            OrqisIcon::Copy,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.copy_seed(seed_val, cx);
                                            }),
                                        ),
                                    )
                                    .child(
                                        IconButton::new(
                                            format!("images-open-{ix}"),
                                            OrqisIcon::ExternalLink,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.open_image_path(&open_path, cx);
                                            }),
                                        ),
                                    )
                                    .child(
                                        IconButton::new(
                                            format!("images-folder-{ix}"),
                                            OrqisIcon::FolderOpen,
                                        )
                                        .on_click(
                                            cx.listener(move |this, _, _, cx| {
                                                this.show_image_in_folder(&folder_path, cx);
                                            }),
                                        ),
                                    ),
                            )
                            .child(
                                IconButton::new(format!("images-delete-{ix}"), OrqisIcon::Trash2)
                                    .color(theme.danger)
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.request_delete_gallery_image(&delete_entry, cx);
                                    })),
                            ),
                    )
                    .when(entry.source != "page", |el| {
                        el.child(
                            div()
                                .flex()
                                .child(Badge::new("by an agent").tone(BadgeTone::Blue)),
                        )
                    }),
            )
            .into_any_element()
    }

    fn render_lightbox_modal(&self, theme: &OrqisTheme, cx: &mut Context<Self>) -> AnyElement {
        let Some(entry) = self.lightbox_image.clone() else {
            return Modal::new("images-lightbox", false, "").into_any_element();
        };

        let src = image_source_for(&entry.path, &self.stores.client);
        let reuse_entry = entry.clone();
        let delete_entry = entry.clone();
        let open_path = entry.path.clone();
        let folder_path = entry.path.clone();
        let seed_val = entry.seed;
        let close_handler = cx.listener(|this, _, _, cx| {
            this.lightbox_image = None;
            cx.notify();
        });

        let view_entity = cx.entity().clone();
        Modal::new("images-lightbox", true, entry.model_name.clone())
            .width(px(820.0))
            .on_close(move |_, cx| {
                view_entity.update(cx, |this, cx| {
                    this.lightbox_image = None;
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
                            .flex()
                            .max_h(px(460.0))
                            .w_full()
                            .items_center()
                            .justify_center()
                            .overflow_hidden()
                            .rounded(px(12.0))
                            .border_1()
                            .border_color(theme.border)
                            .bg(theme.surface_2)
                            .child(
                                img(src)
                                    .max_h(px(460.0))
                                    .w_full()
                                    .object_fit(ObjectFit::Contain),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .gap_2()
                            .child(
                                div()
                                    .text_size(px(13.5))
                                    .font_weight(FontWeight::MEDIUM)
                                    .text_color(theme.text)
                                    .child(entry.prompt.clone()),
                            )
                            .when(!entry.negative_prompt.is_empty(), |el| {
                                el.child(
                                    div()
                                        .text_size(px(12.0))
                                        .text_color(theme.muted)
                                        .child(format!("Negative: {}", entry.negative_prompt)),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .gap_2()
                            .child(
                                Badge::new(format!("{}×{}", entry.width, entry.height))
                                    .tone(BadgeTone::Gray),
                            )
                            .child(
                                Badge::new(format!(
                                    "{} step{}",
                                    entry.steps,
                                    if entry.steps == 1 { "" } else { "s" }
                                ))
                                .tone(BadgeTone::Gray),
                            )
                            .child(Badge::new(format!("Seed {}", entry.seed)).tone(BadgeTone::Gray))
                            .when_some(entry.generate_s, |el, s| {
                                el.child(Badge::new(format!("{s:.1}s")).tone(BadgeTone::Gray))
                            })
                            .when_some(entry.device.clone(), |el, dev| {
                                el.child(Badge::new(dev).tone(BadgeTone::Gray))
                            })
                            .when(entry.source != "page", |el| {
                                el.child(Badge::new("by an agent").tone(BadgeTone::Blue))
                            }),
                    )
                    .child(
                        div()
                            .truncate()
                            .font_family(FONT_MONO)
                            .text_size(px(11.5))
                            .text_color(theme.faint)
                            .child(entry.path.clone()),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_wrap()
                            .items_center()
                            .justify_between()
                            .gap_2()
                            .border_t_1()
                            .border_color(theme.border)
                            .pt_4()
                            .child(
                                div()
                                    .flex()
                                    .flex_wrap()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Button::new("images-lb-reuse")
                                            .secondary()
                                            .size(ButtonSize::Sm)
                                            .icon(OrqisIcon::RotateCcw)
                                            .label("Use again")
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.reuse_image(&reuse_entry, window, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("images-lb-copy-seed")
                                            .secondary()
                                            .size(ButtonSize::Sm)
                                            .icon(OrqisIcon::Copy)
                                            .label("Copy seed")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.copy_seed(seed_val, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("images-lb-open")
                                            .secondary()
                                            .size(ButtonSize::Sm)
                                            .icon(OrqisIcon::ExternalLink)
                                            .label("Open")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.open_image_path(&open_path, cx);
                                            })),
                                    )
                                    .child(
                                        Button::new("images-lb-folder")
                                            .secondary()
                                            .size(ButtonSize::Sm)
                                            .icon(OrqisIcon::FolderOpen)
                                            .label("Show in folder")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.show_image_in_folder(&folder_path, cx);
                                            })),
                                    ),
                            )
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .gap_2()
                                    .child(
                                        Button::new("images-lb-delete")
                                            .danger()
                                            .size(ButtonSize::Sm)
                                            .icon(OrqisIcon::Trash2)
                                            .label("Delete")
                                            .on_click(cx.listener(move |this, _, _, cx| {
                                                this.request_delete_gallery_image(
                                                    &delete_entry,
                                                    cx,
                                                );
                                            })),
                                    )
                                    .child(
                                        Button::new("images-lb-close")
                                            .ghost()
                                            .size(ButtonSize::Sm)
                                            .label("Close")
                                            .on_click(close_handler),
                                    ),
                            ),
                    ),
            )
            .into_any_element()
    }
}

impl Render for ImagesView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        let live = self.stores.connection.read(cx).is_live();
        let images_store = self.stores.images.read(cx);
        let status = images_store.status.clone();
        let setup_log = images_store.setup_log.clone();
        let active_project_name = self
            .stores
            .projects
            .read(cx)
            .active_project()
            .map(|p| p.name.clone());

        let header = self.render_header(status.as_ref(), active_project_name);

        let body = if !live {
            self.render_disconnected(&theme)
        } else {
            match status {
                None => self.render_loading(&theme),
                Some(ref st) if !st.ready => self.render_setup(st, &setup_log, &theme, cx),
                Some(ref st) => self.render_studio(st, &theme, window, cx),
            }
        };

        let lightbox = self.render_lightbox_modal(&theme, cx);
        let confirm_modal = self.render_confirm_delete_modal(&theme, cx);

        div()
            .relative()
            .size_full()
            .child(PageContainer::new().child(header).child(body))
            .child(lightbox)
            .child(confirm_modal)
    }
}

impl ImagesView {
    fn render_confirm_delete_modal(
        &self,
        theme: &OrqisTheme,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        let Some(entry) = self.confirm_delete.clone() else {
            return Modal::new("images-confirm-delete", false, "").into_any_element();
        };
        let confirm_entry = entry.clone();
        let view_entity = cx.entity().clone();
        Modal::new("images-confirm-delete", true, "Delete image")
            .width(px(420.0))
            .on_close(move |_, cx| {
                view_entity.update(cx, |this, cx| {
                    this.confirm_delete = None;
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
                            .text_color(theme.muted)
                            .child("Delete this image? The file is removed from your computer."),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_end()
                            .gap_2()
                            .child(
                                Button::new("images-confirm-delete-cancel")
                                    .secondary()
                                    .size(ButtonSize::Sm)
                                    .label("Cancel")
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.confirm_delete = None;
                                        cx.notify();
                                    })),
                            )
                            .child(
                                Button::new("images-confirm-delete-ok")
                                    .danger()
                                    .size(ButtonSize::Sm)
                                    .icon(OrqisIcon::Trash2)
                                    .label("Delete")
                                    .on_click(cx.listener(move |this, _, _, cx| {
                                        this.delete_gallery_image(&confirm_entry, cx);
                                    })),
                            ),
                    ),
            )
            .into_any_element()
    }
}

fn image_source_for(entry_path: &str, client: &EngineClient) -> ImageSource {
    let pb = PathBuf::from(entry_path);
    if pb.exists() {
        ImageSource::from(pb)
    } else {
        ImageSource::from(SharedUri::from(client.file_preview_url(entry_path)))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui::TestAppContext;
    use orqis_protocol::{GalleryEntry, ImageModelView, ImageRuntimeView, ImagesStatusView};
    use serde_json::json;

    use super::*;
    use crate::stores::{ConnectionStatus, NoopHostBridge};

    fn sample_model(
        id: &str,
        name: &str,
        arch: &str,
        width: u32,
        installed: bool,
    ) -> ImageModelView {
        ImageModelView {
            id: id.to_string(),
            name: name.to_string(),
            publisher: "TestLab".to_string(),
            description: "Local diffusion model".to_string(),
            repo: "test/model".to_string(),
            revision: "main".to_string(),
            include: vec![],
            size_gb: 2.5,
            vram_gb: 4.0,
            width,
            height: width,
            steps: if arch == "sdxl" { 4 } else { 1 },
            max_steps: if arch == "sdxl" { 25 } else { 8 },
            guidance: if arch == "sdxl" { 7.5 } else { 0.0 },
            architecture: arch.to_string(),
            sampler: "euler".to_string(),
            timestep_spacing: None,
            cpu_text_encoders: false,
            fp16: true,
            tags: vec!["fast".to_string()],
            content_note: String::new(),
            license: "Apache-2.0".to_string(),
            license_url: "https://example.com/license".to_string(),
            installed,
            optimized: true,
            optimizing: false,
            download: None,
        }
    }

    #[gpui::test]
    fn images_view_renders_setup_and_studio_states(cx: &mut TestAppContext) {
        cx.background_executor.allow_parking();
        let stores = cx.update(|cx| {
            AppStores::new(
                Some("http://127.0.0.1:18765".to_string()),
                Some(Arc::new(NoopHostBridge)),
                cx,
            )
        });

        let (view, cx_win) = cx.add_window_view(|_, cx| ImagesView::new(stores.clone(), cx));
        cx_win.run_until_parked();

        // Transition connection to Live with setup state (!ready) without spawning HTTP requests
        cx_win.update(|_, cx| {
            stores.connection.update(cx, |conn, cx| {
                conn.status = ConnectionStatus::Live;
                cx.notify();
            });
            view.update(cx, |v, _| {
                v.last_live = true;
            });

            stores.images.update(cx, |img, cx| {
                img.setup_log = vec!["Installing onnxruntime".to_string()];
                img.status = Some(ImagesStatusView {
                    runtime: ImageRuntimeView {
                        ready: false,
                        setting_up: false,
                        error: Some("Missing wheel".to_string()),
                        log: vec![],
                        packages: vec!["onnxruntime-directml".to_string()],
                        path: "/tmp/rt".to_string(),
                    },
                    models: vec![sample_model("sd-turbo", "SD Turbo", "sd", 512, false)],
                    ready: false,
                    default_model: None,
                    active: None,
                    resident: None,
                    device: Some("CPU".to_string()),
                    output_folder: "images".to_string(),
                });
                cx.notify();
            });
        });
        cx_win.run_until_parked();

        // Transition to Studio state (ready) with installed SD & SDXL models, active job & gallery
        cx_win.update(|_, cx| {
            stores.images.update(cx, |img, cx| {
                img.status = Some(ImagesStatusView {
                    runtime: ImageRuntimeView {
                        ready: true,
                        setting_up: false,
                        error: None,
                        log: vec![],
                        packages: vec![],
                        path: "/tmp/rt".to_string(),
                    },
                    models: vec![
                        sample_model("sd-turbo", "SD Turbo", "sd", 512, true),
                        sample_model("sdxl-hyper", "SDXL Hyper", "sdxl", 1024, true),
                    ],
                    ready: true,
                    default_model: Some("sdxl-hyper".to_string()),
                    active: Some(json!({
                        "id": "job-1",
                        "model": "sdxl-hyper",
                        "owner": "page",
                        "count": 2,
                        "index": 0,
                        "step": 2,
                        "steps": 4,
                        "prompt": "alpine cabin",
                        "started_at": 100.0,
                        "phase": "generating"
                    })),
                    resident: Some("sdxl-hyper".to_string()),
                    device: Some("DirectML".to_string()),
                    output_folder: "images".to_string(),
                });
                img.gallery = vec![GalleryEntry {
                    id: "img-1".to_string(),
                    path: "/tmp/nonexistent-test-image.png".to_string(),
                    prompt: "watercolor mountain cabin".to_string(),
                    negative_prompt: "blurry".to_string(),
                    width: 1024,
                    height: 1024,
                    steps: 4,
                    guidance: 7.5,
                    seed: 42,
                    model: "sdxl-hyper".to_string(),
                    model_name: "SDXL Hyper".to_string(),
                    load_s: Some(1.2),
                    generate_s: Some(2.4),
                    device: Some("DirectML".to_string()),
                    source: "page".to_string(),
                    created_at: 100.0,
                    project_id: None,
                    folder: None,
                    conversation_id: None,
                }];
                cx.notify();
            });
        });
        cx_win.run_until_parked();

        // Verify model resolution, steps sync, seed randomization, reuse_image, and lightbox
        cx_win.update(|window, cx| {
            view.update(cx, |v, cx| {
                assert_eq!(v.selected_model_id.as_deref(), Some("sdxl-hyper"));
                assert_eq!(v.steps, 4);

                v.randomize_seed(window, cx);
                let rand_seed = v.seed_input.as_ref().unwrap().read(cx).value().to_string();
                assert!(!rand_seed.is_empty());
                assert!(rand_seed.chars().all(|c| c.is_ascii_digit()));

                let entry = stores.images.read(cx).gallery[0].clone();
                v.lightbox_image = Some(entry.clone());
                v.reuse_image(&entry, window, cx);
                assert!(v.lightbox_image.is_none());
                assert_eq!(
                    v.prompt_input.as_ref().unwrap().read(cx).value().as_ref(),
                    "watercolor mountain cabin"
                );
                assert_eq!(
                    v.negative_input.as_ref().unwrap().read(cx).value().as_ref(),
                    "blurry"
                );
                assert_eq!(
                    v.seed_input.as_ref().unwrap().read(cx).value().as_ref(),
                    "42"
                );

                v.request_delete_gallery_image(&entry, cx);
                assert_eq!(
                    v.confirm_delete.as_ref().map(|e| e.id.as_str()),
                    Some("img-1")
                );
            });
        });
        cx_win.run_until_parked();

        // Confirm delete closes modal + lightbox and removes from local gallery cache
        cx_win.update(|_, cx| {
            view.update(cx, |v, cx| {
                let entry = stores.images.read(cx).gallery[0].clone();
                v.all_gallery = vec![entry.clone()];
                v.lightbox_image = Some(entry.clone());
                v.delete_gallery_image(&entry, cx);
                assert!(v.confirm_delete.is_none());
                assert!(v.lightbox_image.is_none());
                assert!(v.all_gallery.is_empty());
            });
        });
        cx_win.run_until_parked();
    }
}
