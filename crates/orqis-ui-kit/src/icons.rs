use gpui::{Hsla, Pixels, Styled, Svg, svg};

use crate::assets::BRAND_MARK_PATH;

macro_rules! define_orqis_icons {
    ($(($variant:ident, $slug:literal)),* $(,)?) => {
        /// Strongly typed enum covering all 107 Lucide v0.454.0 icons bundled in `orqis-ui-kit`.
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum OrqisIcon {
            $($variant,)*
        }

        impl OrqisIcon {
            /// Slice of all 107 bundled icon variants.
            pub const ALL: &'static [OrqisIcon] = &[
                $(OrqisIcon::$variant,)*
            ];

            /// Canonical kebab-case Lucide filename slug (without `.svg`).
            pub const fn slug(self) -> &'static str {
                match self {
                    $(OrqisIcon::$variant => $slug,)*
                }
            }

            /// Asset path served by [`crate::OrqisAssetSource`], e.g. `"icons/activity.svg"`.
            pub const fn asset_path(self) -> &'static str {
                match self {
                    $(OrqisIcon::$variant => concat!("icons/", $slug, ".svg"),)*
                }
            }

            /// Embedded SVG source bytes for this icon.
            pub const fn svg_bytes(self) -> &'static [u8] {
                match self {
                    $(OrqisIcon::$variant => include_bytes!(concat!("../assets/icons/", $slug, ".svg")),)*
                }
            }

            /// Resolve an `"icons/<slug>.svg"` asset path back into an [`OrqisIcon`].
            pub fn from_asset_path(path: &str) -> Option<Self> {
                match path {
                    $(concat!("icons/", $slug, ".svg") => Some(OrqisIcon::$variant),)*
                    _ => None,
                }
            }
        }
    };
}

define_orqis_icons!(
    (Activity, "activity"),
    (AlertCircle, "circle-alert"),
    (AlertTriangle, "triangle-alert"),
    (ArrowRight, "arrow-right"),
    (ArrowUp, "arrow-up"),
    (ArrowUpRight, "arrow-up-right"),
    (Bot, "bot"),
    (Box, "box"),
    (BoxSelect, "square-dashed"),
    (Brain, "brain"),
    (CalendarClock, "calendar-clock"),
    (ChartColumn, "chart-column"),
    (Check, "check"),
    (CheckCircle2, "circle-check"),
    (ChevronDown, "chevron-down"),
    (ChevronRight, "chevron-right"),
    (CircleSlash, "circle-slash"),
    (Clock, "clock"),
    (Code2, "code-xml"),
    (Coins, "coins"),
    (Copy, "copy"),
    (Cpu, "cpu"),
    (Dices, "dices"),
    (Download, "download"),
    (ExternalLink, "external-link"),
    (Eye, "eye"),
    (File, "file"),
    (FileCog, "file-cog"),
    (FilePen, "file-pen"),
    (FileSearch, "file-search"),
    (FileText, "file-text"),
    (FileType, "file-type"),
    (Folder, "folder"),
    (FolderClosed, "folder-closed"),
    (FolderLock, "folder-lock"),
    (FolderOpen, "folder-open"),
    (FolderPlus, "folder-plus"),
    (FolderSearch, "folder-search"),
    (Gauge, "gauge"),
    (GitBranch, "git-branch"),
    (Globe, "globe"),
    (Hand, "hand"),
    (HardDrive, "hard-drive"),
    (Headphones, "headphones"),
    (History, "history"),
    (House, "house"),
    (ImageIcon, "image"),
    (Import, "import"),
    (Info, "info"),
    (Laptop, "laptop"),
    (Layers, "layers"),
    (Link2, "link-2"),
    (ListChecks, "list-checks"),
    (Loader2, "loader-circle"),
    (Lock, "lock"),
    (MemoryStick, "memory-stick"),
    (MessageSquare, "message-square"),
    (MessageSquarePlus, "message-square-plus"),
    (MessageSquareText, "message-square-text"),
    (Mic, "mic"),
    (MicOff, "mic-off"),
    (Minus, "minus"),
    (Monitor, "monitor"),
    (MonitorCheck, "monitor-check"),
    (MonitorCog, "monitor-cog"),
    (Moon, "moon"),
    (Network, "network"),
    (Package, "package"),
    (Paintbrush, "paintbrush"),
    (Paperclip, "paperclip"),
    (PenLine, "pen-line"),
    (Pencil, "pencil"),
    (Play, "play"),
    (Plug, "plug"),
    (PlugZap, "plug-zap"),
    (Plus, "plus"),
    (Power, "power"),
    (RefreshCw, "refresh-cw"),
    (RotateCcw, "rotate-ccw"),
    (Route, "route"),
    (Search, "search"),
    (SendHorizontal, "send-horizontal"),
    (Server, "server"),
    (Settings, "settings"),
    (Settings2, "settings-2"),
    (Share, "share"),
    (Shield, "shield"),
    (ShieldAlert, "shield-alert"),
    (ShieldCheck, "shield-check"),
    (Shuffle, "shuffle"),
    (SlidersHorizontal, "sliders-horizontal"),
    (Sparkles, "sparkles"),
    (Square, "square"),
    (SquareTerminal, "square-terminal"),
    (Sun, "sun"),
    (Table2, "table-2"),
    (Thermometer, "thermometer"),
    (Timer, "timer"),
    (Trash2, "trash-2"),
    (User, "user"),
    (Volume2, "volume-2"),
    (Wand2, "wand-sparkles"),
    (Workflow, "workflow"),
    (Wrench, "wrench"),
    (X, "x"),
    (XCircle, "circle-x"),
    (Zap, "zap"),
);

/// Render a Lucide SVG icon via [`crate::OrqisAssetSource`] at `size`, tinted with `color`.
pub fn icon(which: OrqisIcon, size: impl Into<Pixels>, color: impl Into<Hsla>) -> Svg {
    svg()
        .path(which.asset_path())
        .size(size.into())
        .text_color(color.into())
        .flex_shrink_0()
}

/// Render a Lucide SVG icon directly from its embedded bytes (works even without an `AssetSource`).
pub fn icon_inline(which: OrqisIcon, size: impl Into<Pixels>, color: impl Into<Hsla>) -> Svg {
    svg()
        .data(which.svg_bytes())
        .size(size.into())
        .text_color(color.into())
        .flex_shrink_0()
}

/// Render the Orqis Loom brand mark SVG at `size`, tinted with `color`.
pub fn logo_mark(size: impl Into<Pixels>, color: impl Into<Hsla>) -> Svg {
    svg()
        .path(BRAND_MARK_PATH)
        .size(size.into())
        .text_color(color.into())
        .flex_shrink_0()
}
