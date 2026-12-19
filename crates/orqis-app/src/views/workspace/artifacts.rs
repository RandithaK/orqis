use std::path::{Path, PathBuf};
use std::rc::Rc;

use gpui::{
    div, img, prelude::FluentBuilder as _, px, App, CursorStyle, ElementId, FontWeight, Hsla,
    ImageSource, InteractiveElement as _, IntoElement, ObjectFit, ParentElement, SharedString,
    StatefulInteractiveElement as _, Styled, StyledImage as _, Window,
};
use orqis_protocol::ArtifactEntry;
use orqis_ui_kit::{icon, is_image_path, Empty, IconButton, OrqisIcon, OrqisTheme, FONT_MONO};

use crate::stores::{file_preview_url, AppStores, ArtifactKind, RunArtifact};

pub type ArtifactAction = Rc<dyn Fn(String, &mut Window, &mut App) + 'static>;

#[derive(Clone, Debug)]
pub struct DeliverableItem {
    pub id: String,
    pub name: String,
    pub kind: ArtifactKind,
    pub subtitle: String,
    pub path: Option<String>,
    pub exists: bool,
}

impl DeliverableItem {
    pub fn from_run_artifact(a: &RunArtifact) -> Self {
        let mut subtitle = kind_label(a.kind).to_string();
        if !a.size.is_empty() {
            subtitle.push_str(" · ");
            subtitle.push_str(&a.size);
        }
        Self {
            id: a.id.clone(),
            name: a.name.clone(),
            kind: a.kind,
            subtitle,
            path: a.path.clone(),
            exists: a
                .path
                .as_deref()
                .map(|p| Path::new(p).exists())
                .unwrap_or(true),
        }
    }

    pub fn from_project_artifact(a: &ArtifactEntry) -> Self {
        let kind = ArtifactKind::from_filename(&a.name);
        let mut parts = vec![kind_label(kind).to_string()];
        if let Some(sz) = a.size {
            parts.push(fmt_bytes(sz));
        }
        if let Some(agent) = &a.agent {
            if !agent.is_empty() {
                parts.push(agent.clone());
            }
        }
        Self {
            id: format!("proj-{}-{}", a.run_id, a.path),
            name: a.name.clone(),
            kind,
            subtitle: parts.join(" · "),
            path: Some(a.path.clone()),
            exists: a.exists,
        }
    }
}

pub fn kind_label(kind: ArtifactKind) -> &'static str {
    match kind {
        ArtifactKind::Chart => "Image / Chart",
        ArtifactKind::Pdf => "PDF",
        ArtifactKind::Csv => "CSV",
        ArtifactKind::Md => "Markdown",
    }
}

fn kind_style(kind: ArtifactKind, theme: &OrqisTheme) -> (OrqisIcon, Hsla, Hsla) {
    match kind {
        ArtifactKind::Chart => (OrqisIcon::ChartColumn, theme.brand_soft, theme.brand_ink),
        ArtifactKind::Pdf => (OrqisIcon::FileText, theme.danger_soft, theme.danger),
        ArtifactKind::Csv => (OrqisIcon::FileType, theme.info_soft, theme.info),
        ArtifactKind::Md => (OrqisIcon::FileText, theme.surface_2, theme.text),
    }
}

pub fn fmt_bytes(bytes: u64) -> String {
    if bytes < 1024 {
        format!("{bytes} B")
    } else if bytes < 1024 * 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{:.1} MB", bytes as f64 / (1024.0 * 1024.0))
    }
}

/// Resolve an image path to a [`gpui::ImageSource`] (direct disk path if local, else engine preview URL).
pub fn resolve_image_source(stores: &AppStores, path: &str) -> ImageSource {
    if Path::new(path).exists() {
        ImageSource::from(PathBuf::from(path))
    } else {
        ImageSource::from(file_preview_url(&stores.client, path))
    }
}

/// Open a path using [`HostBridge::open_path`], surfacing any error as a toast.
pub fn open_artifact_path(path: String, stores: &AppStores, cx: &mut App) {
    if let Err(err) = stores.bridge.open_path(&path) {
        stores.app.update(cx, |app, cx| {
            app.toast_error(err, cx);
        });
    }
}

/// Reveal a path in the OS file manager via [`HostBridge::show_in_folder`], surfacing any error as a toast.
pub fn show_artifact_in_folder(path: String, stores: &AppStores, cx: &mut App) {
    if let Err(err) = stores.bridge.show_in_folder(&path) {
        stores.app.update(cx, |app, cx| {
            app.toast_error(err, cx);
        });
    }
}

/// Render the deliverables card embedded under an autonomous run message or inside the inspector tab.
pub fn render_artifacts_list(
    id_prefix: &str,
    items: &[DeliverableItem],
    pending_count: usize,
    compact: bool,
    stores: &AppStores,
    on_preview: Option<ArtifactAction>,
    theme: &OrqisTheme,
) -> gpui::AnyElement {
    let mut root = div().flex().flex_col().gap_3();

    if !compact {
        root = root
            .mt_4()
            .rounded(px(16.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .p_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .child(icon(OrqisIcon::Paperclip, px(17.0), theme.text))
                    .child(
                        div()
                            .text_size(px(14.5))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(format!("Artifacts ({})", items.len())),
                    )
                    .when(pending_count > 0, |el| {
                        el.child(
                            div()
                                .text_size(px(12.0))
                                .text_color(theme.muted)
                                .child(format!("· {pending_count} more expected")),
                        )
                    }),
            );
    }

    if items.is_empty() {
        if compact {
            return root
                .child(
                    Empty::new(OrqisIcon::Paperclip, "No artifacts yet").hint(
                        "Files created by autonomous runs or saved to this project appear here.",
                    ),
                )
                .into_any_element();
        }
        return root
            .child(
                div()
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(theme.border)
                    .bg(theme.surface_2.opacity(0.45))
                    .px_4()
                    .py_5()
                    .text_center()
                    .text_size(px(12.5))
                    .text_color(theme.muted)
                    .child("Generated files will appear here as agents finish their steps."),
            )
            .into_any_element();
    }

    let mut list = div().flex().flex_col().gap(px(8.0));
    for (ix, item) in items.iter().enumerate() {
        let (k_icon, k_bg, k_fg) = kind_style(item.kind, theme);
        let is_img = item
            .path
            .as_deref()
            .map(is_image_path)
            .unwrap_or_else(|| is_image_path(&item.name));

        let mut card = div()
            .id(ElementId::Name(SharedString::from(format!(
                "{id_prefix}-art-{ix}"
            ))))
            .flex()
            .flex_col()
            .overflow_hidden()
            .rounded(px(12.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface);

        if is_img {
            if let Some(path) = &item.path {
                let src = resolve_image_source(stores, path);
                let preview_cb = on_preview.clone();
                let preview_path = path.clone();
                let mut preview_box = div()
                    .id(ElementId::Name(SharedString::from(format!(
                        "{id_prefix}-art-img-{ix}"
                    ))))
                    .flex()
                    .w_full()
                    .justify_center()
                    .border_b_1()
                    .border_color(theme.border)
                    .bg(gpui::white())
                    .child(
                        img(src)
                            .max_h(px(if compact { 160.0 } else { 220.0 }))
                            .w_full()
                            .object_fit(ObjectFit::Contain),
                    );
                if let Some(cb) = preview_cb {
                    preview_box = preview_box
                        .cursor(CursorStyle::PointingHand)
                        .on_click(move |_, window, cx| cb(preview_path.clone(), window, cx));
                }
                card = card.child(preview_box);
            }
        }

        let mut row = div()
            .flex()
            .items_center()
            .gap_3()
            .px_3()
            .py(px(10.0))
            .child(
                div()
                    .flex()
                    .size(px(38.0))
                    .flex_shrink_0()
                    .items_center()
                    .justify_center()
                    .rounded(px(10.0))
                    .bg(k_bg)
                    .child(icon(k_icon, px(18.0), k_fg)),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(13.0))
                            .font_weight(FontWeight::MEDIUM)
                            .text_color(theme.text)
                            .child(item.name.clone()),
                    )
                    .child(
                        div()
                            .truncate()
                            .text_size(px(11.5))
                            .text_color(theme.muted)
                            .child(if item.exists {
                                item.subtitle.clone()
                            } else {
                                format!("{} · missing on disk", item.subtitle)
                            }),
                    ),
            );

        if let Some(path) = &item.path {
            if is_img {
                if let Some(cb) = on_preview.clone() {
                    let p = path.clone();
                    row = row.child(
                        IconButton::new(
                            SharedString::from(format!("{id_prefix}-preview-{ix}")),
                            OrqisIcon::Eye,
                        )
                        .on_click(move |_, window, cx| cb(p.clone(), window, cx)),
                    );
                }
            }
            let stores_show = stores.clone();
            let p_show = path.clone();
            row = row.child(
                IconButton::new(
                    SharedString::from(format!("{id_prefix}-show-{ix}")),
                    OrqisIcon::FolderOpen,
                )
                .on_click(move |_, _, cx| {
                    show_artifact_in_folder(p_show.clone(), &stores_show, cx);
                }),
            );

            let stores_open = stores.clone();
            let p_open = path.clone();
            row = row.child(
                IconButton::new(
                    SharedString::from(format!("{id_prefix}-open-{ix}")),
                    OrqisIcon::ExternalLink,
                )
                .on_click(move |_, _, cx| {
                    open_artifact_path(p_open.clone(), &stores_open, cx);
                }),
            );
        }

        if !compact {
            if let Some(path) = &item.path {
                card = card.child(row).child(
                    div()
                        .border_t_1()
                        .border_color(theme.border)
                        .bg(theme.surface_2.opacity(0.4))
                        .px_3()
                        .py_1()
                        .truncate()
                        .font_family(FONT_MONO)
                        .text_size(px(11.0))
                        .text_color(theme.faint)
                        .child(path.clone()),
                );
            } else {
                card = card.child(row);
            }
        } else {
            card = card.child(row);
        }

        list = list.child(card);
    }

    root.child(list).into_any_element()
}
