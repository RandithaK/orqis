use gpui::{App, Global, Hsla, Rgba, SharedString, px};

/// Sans-serif UI font family embedded by `orqis-ui-kit`.
pub const FONT_SANS: &str = "Inter";

/// Monospace font family embedded by `orqis-ui-kit`.
pub const FONT_MONO: &str = "JetBrains Mono";

/// Active color scheme mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ThemeMode {
    #[default]
    Light,
    Dark,
}

impl ThemeMode {
    pub const fn is_dark(self) -> bool {
        matches!(self, Self::Dark)
    }
}

impl From<ThemeMode> for gpui_component::ThemeMode {
    fn from(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self::Light,
            ThemeMode::Dark => Self::Dark,
        }
    }
}

impl From<gpui_component::ThemeMode> for ThemeMode {
    fn from(mode: gpui_component::ThemeMode) -> Self {
        if mode.is_dark() {
            Self::Dark
        } else {
            Self::Light
        }
    }
}

/// Construct an opaque [`Hsla`] color from 8-bit sRGB channels.
pub fn rgb_u8(r: u8, g: u8, b: u8) -> Hsla {
    Rgba {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: 1.0,
    }
    .into()
}

/// Construct an [`Hsla`] color from 8-bit sRGB channels and a floating alpha in `[0.0, 1.0]`.
pub fn rgba_u8(r: u8, g: u8, b: u8, a: f32) -> Hsla {
    Rgba {
        r: f32::from(r) / 255.0,
        g: f32::from(g) / 255.0,
        b: f32::from(b) / 255.0,
        a: a.clamp(0.0, 1.0),
    }
    .into()
}

/// Exact RGB triplet table for a theme mode (1:1 parity with `index.css` & SPEC §4.2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ThemeRgbTokens {
    pub bg: (u8, u8, u8),
    pub surface: (u8, u8, u8),
    pub surface_2: (u8, u8, u8),
    pub surface_3: (u8, u8, u8),
    pub border: (u8, u8, u8),
    pub text: (u8, u8, u8),
    pub muted: (u8, u8, u8),
    pub faint: (u8, u8, u8),
    pub brand: (u8, u8, u8),
    pub brand_strong: (u8, u8, u8),
    pub brand_soft: (u8, u8, u8),
    pub brand_ink: (u8, u8, u8),
    pub on_brand: (u8, u8, u8),
    pub info: (u8, u8, u8),
    pub info_soft: (u8, u8, u8),
    pub warn: (u8, u8, u8),
    pub warn_soft: (u8, u8, u8),
    pub danger: (u8, u8, u8),
    pub danger_soft: (u8, u8, u8),
    pub series_1: (u8, u8, u8),
    pub series_2: (u8, u8, u8),
    pub series_3: (u8, u8, u8),
    pub grid: (u8, u8, u8),
    pub axis: (u8, u8, u8),
}

impl ThemeRgbTokens {
    pub const LIGHT: Self = Self {
        bg: (246, 247, 246),
        surface: (255, 255, 255),
        surface_2: (243, 245, 244),
        surface_3: (234, 237, 235),
        border: (228, 231, 229),
        text: (22, 27, 24),
        muted: (98, 108, 102),
        faint: (146, 154, 149),
        brand: (30, 125, 79),
        brand_strong: (22, 102, 63),
        brand_soft: (226, 243, 232),
        brand_ink: (21, 98, 60),
        on_brand: (255, 255, 255),
        info: (37, 99, 199),
        info_soft: (230, 239, 252),
        warn: (166, 104, 0),
        warn_soft: (253, 243, 222),
        danger: (196, 48, 49),
        danger_soft: (252, 233, 233),
        series_1: (0x25, 0x7d, 0xe0),
        series_2: (0xf4, 0x72, 0x30),
        series_3: (0x00, 0xb8, 0x94),
        grid: (0xe7, 0xe7, 0xe7),
        axis: (0xc2, 0xc2, 0xc2),
    };

    pub const DARK: Self = Self {
        bg: (14, 17, 15),
        surface: (22, 26, 24),
        surface_2: (29, 34, 31),
        surface_3: (38, 44, 41),
        border: (42, 49, 45),
        text: (232, 236, 233),
        muted: (156, 166, 160),
        faint: (112, 121, 116),
        brand: (62, 178, 116),
        brand_strong: (86, 196, 136),
        brand_soft: (27, 52, 39),
        brand_ink: (118, 214, 160),
        on_brand: (8, 20, 13),
        info: (110, 160, 240),
        info_soft: (28, 40, 62),
        warn: (240, 180, 60),
        warn_soft: (56, 44, 20),
        danger: (240, 110, 110),
        danger_soft: (62, 28, 28),
        series_1: (0x33, 0x8c, 0xed),
        series_2: (0xe7, 0x66, 0x24),
        series_3: (0x00, 0xa8, 0x88),
        grid: (0x30, 0x30, 0x30),
        axis: (0x47, 0x47, 0x47),
    };
}

/// Complete Orqis design system theme registered as a GPUI [`Global`].
#[derive(Debug, Clone, PartialEq)]
pub struct OrqisTheme {
    pub mode: ThemeMode,
    pub raw: ThemeRgbTokens,
    pub bg: Hsla,
    pub surface: Hsla,
    pub surface_2: Hsla,
    pub surface_3: Hsla,
    pub border: Hsla,
    pub text: Hsla,
    pub muted: Hsla,
    pub faint: Hsla,
    pub brand: Hsla,
    pub brand_strong: Hsla,
    pub brand_soft: Hsla,
    pub brand_ink: Hsla,
    pub on_brand: Hsla,
    pub info: Hsla,
    pub info_soft: Hsla,
    pub warn: Hsla,
    pub warn_soft: Hsla,
    pub danger: Hsla,
    pub danger_soft: Hsla,
    pub series_1: Hsla,
    pub series_2: Hsla,
    pub series_3: Hsla,
    pub grid: Hsla,
    pub axis: Hsla,
    /// Dark fenced code block background (`#0f1512`).
    pub code_bg: Hsla,
    /// Light text inside dark fenced code blocks (`#d6e2da`).
    pub code_text: Hsla,
    /// Backdrop inner color for the holographic AssistantFace (`#122c29`).
    pub face_bg_inner: Hsla,
    /// Backdrop outer color for the holographic AssistantFace (`#080f12`).
    pub face_bg_outer: Hsla,
    pub font_sans: SharedString,
    pub font_mono: SharedString,
}

impl Global for OrqisTheme {}

impl Default for OrqisTheme {
    fn default() -> Self {
        Self::light()
    }
}

impl OrqisTheme {
    pub fn light() -> Self {
        Self::from_tokens(ThemeMode::Light, ThemeRgbTokens::LIGHT)
    }

    pub fn dark() -> Self {
        Self::from_tokens(ThemeMode::Dark, ThemeRgbTokens::DARK)
    }

    pub fn for_mode(mode: ThemeMode) -> Self {
        match mode {
            ThemeMode::Light => Self::light(),
            ThemeMode::Dark => Self::dark(),
        }
    }

    fn from_tokens(mode: ThemeMode, raw: ThemeRgbTokens) -> Self {
        let c = |(r, g, b)| rgb_u8(r, g, b);
        Self {
            mode,
            raw,
            bg: c(raw.bg),
            surface: c(raw.surface),
            surface_2: c(raw.surface_2),
            surface_3: c(raw.surface_3),
            border: c(raw.border),
            text: c(raw.text),
            muted: c(raw.muted),
            faint: c(raw.faint),
            brand: c(raw.brand),
            brand_strong: c(raw.brand_strong),
            brand_soft: c(raw.brand_soft),
            brand_ink: c(raw.brand_ink),
            on_brand: c(raw.on_brand),
            info: c(raw.info),
            info_soft: c(raw.info_soft),
            warn: c(raw.warn),
            warn_soft: c(raw.warn_soft),
            danger: c(raw.danger),
            danger_soft: c(raw.danger_soft),
            series_1: c(raw.series_1),
            series_2: c(raw.series_2),
            series_3: c(raw.series_3),
            grid: c(raw.grid),
            axis: c(raw.axis),
            code_bg: rgb_u8(0x0f, 0x15, 0x12),
            code_text: rgb_u8(0xd6, 0xe2, 0xda),
            face_bg_inner: rgb_u8(0x12, 0x2c, 0x29),
            face_bg_outer: rgb_u8(0x08, 0x0f, 0x12),
            font_sans: SharedString::from(FONT_SANS),
            font_mono: SharedString::from(FONT_MONO),
        }
    }

    /// Alias for `self.border` (matching Tailwind `--border` / `line` naming).
    #[inline]
    pub fn line(&self) -> Hsla {
        self.border
    }

    /// Alias for `self.text` (matching Tailwind `--text` / `ink` naming).
    #[inline]
    pub fn ink(&self) -> Hsla {
        self.text
    }

    /// Retrieve the global [`OrqisTheme`], or default to Light if not yet installed.
    #[inline]
    pub fn global(cx: &App) -> &Self {
        cx.global::<OrqisTheme>()
    }

    /// Retrieve the global [`OrqisTheme`] if installed.
    #[inline]
    pub fn try_global(cx: &App) -> Option<&Self> {
        cx.try_global::<OrqisTheme>()
    }

    /// Install [`OrqisTheme`] and synchronize `gpui-component` theme globals.
    pub fn install(mode: ThemeMode, cx: &mut App) {
        let theme = Self::for_mode(mode);
        cx.set_global(theme.clone());
        sync_gpui_component_theme(&theme, cx);
    }

    /// Update the active [`ThemeMode`] globally and refresh windows.
    pub fn set_mode(mode: ThemeMode, cx: &mut App) {
        let theme = Self::for_mode(mode);
        cx.set_global(theme.clone());
        sync_gpui_component_theme(&theme, cx);
        cx.refresh_windows();
    }
}

/// Extension trait for reading [`OrqisTheme`] directly from `cx`.
pub trait ActiveOrqisTheme {
    fn orqis_theme(&self) -> &OrqisTheme;
}

impl ActiveOrqisTheme for App {
    #[inline]
    fn orqis_theme(&self) -> &OrqisTheme {
        OrqisTheme::global(self)
    }
}

/// Synchronize `gpui_component::Theme` with [`OrqisTheme`] tokens so embedded
/// `gpui-component` controls (`Input`, scrollbars, etc.) match Orqis Light/Dark themes.
pub fn sync_gpui_component_theme(orqis: &OrqisTheme, cx: &mut App) {
    if !cx.has_global::<gpui_component::Theme>() {
        gpui_component::init(cx);
    }
    gpui_component::Theme::update(cx, |theme| {
        theme.mode = orqis.mode.into();
        theme.font_family = orqis.font_sans.clone();
        theme.mono_font_family = orqis.font_mono.clone();
        theme.font_size = px(13.5);
        theme.mono_font_size = px(12.0);
        theme.radius = px(12.0);
        theme.radius_lg = px(16.0);

        let c = &mut theme.colors;
        c.background = orqis.bg;
        c.foreground = orqis.text;
        c.popover = orqis.surface;
        c.popover_foreground = orqis.text;
        c.primary = orqis.brand;
        c.primary_hover = orqis.brand_strong;
        c.primary_active = orqis.brand_strong;
        c.primary_foreground = orqis.on_brand;
        c.secondary = orqis.surface_2;
        c.secondary_hover = orqis.surface_3;
        c.secondary_active = orqis.surface_3;
        c.secondary_foreground = orqis.text;
        c.muted = orqis.surface_2;
        c.muted_foreground = orqis.muted;
        c.accent = orqis.brand_soft;
        c.accent_foreground = orqis.brand_ink;
        c.border = orqis.border;
        c.input = orqis.border;
        c.ring = orqis.brand.opacity(0.6);
        c.caret = orqis.brand;
        c.selection = orqis.brand_soft;
        c.info = orqis.info;
        c.info_foreground = orqis.on_brand;
        c.warning = orqis.warn;
        c.warning_foreground = orqis.on_brand;
        c.danger = orqis.danger;
        c.danger_foreground = orqis.on_brand;
        c.success = orqis.brand;
        c.success_foreground = orqis.on_brand;
        c.scrollbar = gpui::transparent_black();
        c.scrollbar_thumb = orqis.border;
        c.scrollbar_thumb_hover = orqis.faint;
        c.chart_1 = orqis.series_1;
        c.chart_2 = orqis.series_2;
        c.chart_3 = orqis.series_3;
        c.chart_grid = orqis.grid;
        c.sidebar = orqis.surface;
        c.sidebar_foreground = orqis.text;
        c.sidebar_border = orqis.border;
        c.sidebar_accent = orqis.brand_soft;
        c.sidebar_accent_foreground = orqis.brand_ink;
        c.sidebar_primary = orqis.brand;
        c.sidebar_primary_foreground = orqis.on_brand;
        c.title_bar = orqis.bg;
        c.title_bar_border = orqis.border;
    });
}
