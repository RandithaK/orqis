pub mod assets;
pub mod assistant_face;
pub mod charts;
pub mod icons;
pub mod markdown;
pub mod primitives;
pub mod step_status;
pub mod theme;
pub mod tool_calls;

pub use assets::{
    register_orqis_fonts, OrqisAssetSource, BRAND_MARK_PATH, BRAND_MARK_SVG, EMBEDDED_FONTS,
};
pub use assistant_face::{
    create_head_mesh, gaussian, project_point, surface_point, AssistantFace, AssistantVisualState,
    Point3, Wire,
};
pub use charts::{
    BarChart, BarDatum, LineChart, ScatterChart, ScatterPoint, ScatterSeries, StackedBar,
    StackedSegment,
};
pub use icons::{icon, icon_inline, logo_mark, OrqisIcon};
pub use markdown::{parse_markdown, InlineSpan, ListItem, MarkdownBlock, MarkdownView, TableAlign};
pub use primitives::{
    card_shadow, pop_shadow, Badge, BadgeTone, Button, ButtonSize, ButtonVariant, Card, CardHeader,
    Empty, Field, FieldGroup, IconButton, IconTile, Input, InputEvent, InputState, Modal,
    PageContainer, PageHeader, Progress, ProgressTone, ScrollableElement, Segmented,
    SegmentedOption, TabItem, Tabs, ToastItem, ToastStack, ToastTone, Toggle,
};
pub use step_status::StepStatusMark;
pub use theme::{
    rgb_u8, rgba_u8, sync_gpui_component_theme, ActiveOrqisTheme, OrqisTheme, ThemeMode,
    ThemeRgbTokens, FONT_MONO, FONT_SANS,
};
pub use tool_calls::{is_image_path, ImagePreviewResolver, ToolCallsList, ToolFileAction};
