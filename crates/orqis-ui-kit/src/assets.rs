use std::borrow::Cow;

use gpui::{App, AssetSource, Result, SharedString};

use crate::icons::OrqisIcon;

/// Asset path for the embedded Orqis Loom brand mark SVG.
pub const BRAND_MARK_PATH: &str = "brand/orqis-mark.svg";

/// Raw SVG bytes for the embedded Orqis Loom brand mark.
pub const BRAND_MARK_SVG: &[u8] = include_bytes!("../assets/brand/orqis-mark.svg");

/// Embedded TrueType fonts shipped with `orqis-ui-kit`.
pub const EMBEDDED_FONTS: &[(&str, &[u8])] = &[
    (
        "fonts/Inter-Regular.ttf",
        include_bytes!("../assets/fonts/Inter-Regular.ttf"),
    ),
    (
        "fonts/Inter-Medium.ttf",
        include_bytes!("../assets/fonts/Inter-Medium.ttf"),
    ),
    (
        "fonts/Inter-SemiBold.ttf",
        include_bytes!("../assets/fonts/Inter-SemiBold.ttf"),
    ),
    (
        "fonts/Inter-Bold.ttf",
        include_bytes!("../assets/fonts/Inter-Bold.ttf"),
    ),
    (
        "fonts/JetBrainsMono-Regular.ttf",
        include_bytes!("../assets/fonts/JetBrainsMono-Regular.ttf"),
    ),
    (
        "fonts/JetBrainsMono-Medium.ttf",
        include_bytes!("../assets/fonts/JetBrainsMono-Medium.ttf"),
    ),
];

/// GPUI [`AssetSource`] serving the embedded Orqis brand mark, 107 Lucide icons, and fonts.
#[derive(Debug, Clone, Copy, Default)]
pub struct OrqisAssetSource;

impl AssetSource for OrqisAssetSource {
    fn load(&self, path: &str) -> Result<Option<Cow<'static, [u8]>>> {
        if path == BRAND_MARK_PATH {
            return Ok(Some(Cow::Borrowed(BRAND_MARK_SVG)));
        }
        if let Some(icon) = OrqisIcon::from_asset_path(path) {
            return Ok(Some(Cow::Borrowed(icon.svg_bytes())));
        }
        if let Some((_, bytes)) = EMBEDDED_FONTS.iter().find(|(p, _)| *p == path) {
            return Ok(Some(Cow::Borrowed(bytes)));
        }
        Ok(None)
    }

    fn list(&self, path: &str) -> Result<Vec<SharedString>> {
        let prefix = path.trim_end_matches('/');
        let mut out = Vec::new();
        if prefix.is_empty() || prefix == "brand" {
            out.push(SharedString::from(BRAND_MARK_PATH));
        }
        if prefix.is_empty() || prefix == "icons" {
            for icon in OrqisIcon::ALL {
                out.push(SharedString::from(icon.asset_path()));
            }
        }
        if prefix.is_empty() || prefix == "fonts" {
            for (font_path, _) in EMBEDDED_FONTS {
                out.push(SharedString::from(*font_path));
            }
        }
        Ok(out)
    }
}

/// Register the embedded Inter and JetBrains Mono TTF fonts with GPUI's text system.
///
/// Logs a warning rather than panicking if the underlying font system is unavailable
/// (for instance in minimal headless test environments).
pub fn register_orqis_fonts(cx: &mut App) {
    let fonts: Vec<Cow<'static, [u8]>> = EMBEDDED_FONTS
        .iter()
        .map(|(_, bytes)| Cow::Borrowed(*bytes))
        .collect();
    if let Err(err) = cx.text_system().add_fonts(fonts) {
        tracing::warn!("Failed to register embedded Orqis fonts: {err:#}");
    }
}
