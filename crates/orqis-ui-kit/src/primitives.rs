use std::rc::Rc;
use std::sync::Arc;

use gpui::{
    div, point, prelude::FluentBuilder as _, px, rgba, AnyElement, App, BoxShadow, ClickEvent,
    CursorStyle, ElementId, Hsla, InteractiveElement as _, IntoElement, ParentElement, Pixels,
    RenderOnce, SharedString, StatefulInteractiveElement as _, StyleRefinement, Styled, Window,
};

pub use gpui_component::input::{Input, InputEvent, InputState};
pub use gpui_component::scroll::ScrollableElement;

use crate::icons::{icon, OrqisIcon};
use crate::theme::OrqisTheme;

fn active_theme(cx: &App) -> OrqisTheme {
    OrqisTheme::try_global(cx).cloned().unwrap_or_default()
}

pub fn card_shadow() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: rgba(0x0000000f).into(),
        offset: point(px(0.0), px(1.0)),
        blur_radius: px(3.0),
        spread_radius: px(0.0),
        inset: false,
    }]
}

pub fn pop_shadow() -> Vec<BoxShadow> {
    vec![BoxShadow {
        color: rgba(0x00000024).into(),
        offset: point(px(0.0), px(10.0)),
        blur_radius: px(28.0),
        spread_radius: px(-4.0),
        inset: false,
    }]
}

// ===============================================================================================
// Card & CardHeader
// ===============================================================================================

#[derive(IntoElement)]
pub struct Card {
    style: StyleRefinement,
    children: Vec<AnyElement>,
}

impl Default for Card {
    fn default() -> Self {
        Self::new()
    }
}

impl Card {
    pub fn new() -> Self {
        Self {
            style: StyleRefinement::default(),
            children: Vec::new(),
        }
    }
}

impl Styled for Card {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for Card {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Card {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = active_theme(cx);
        let mut root = div()
            .rounded(px(16.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .shadow(card_shadow());
        *root.style() = merge_style(root.style(), self.style);
        root.children(self.children)
    }
}

#[derive(IntoElement)]
pub struct CardHeader {
    icon: Option<OrqisIcon>,
    title: SharedString,
    subtitle: Option<SharedString>,
    action: Option<AnyElement>,
    style: StyleRefinement,
}

impl CardHeader {
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            icon: None,
            title: title.into(),
            subtitle: None,
            action: None,
            style: StyleRefinement::default(),
        }
    }

    pub fn icon(mut self, icon: OrqisIcon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.action = Some(action.into_any_element());
        self
    }
}

impl Styled for CardHeader {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for CardHeader {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = active_theme(cx);
        let mut row = div().flex().items_center().gap_3().px_5().pt_4();
        *row.style() = merge_style(row.style(), self.style);

        row.when_some(self.icon, |el, ic| el.child(icon(ic, px(18.0), theme.text)))
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(15.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(self.title),
                    )
                    .when_some(self.subtitle, |el, sub| {
                        el.child(
                            div()
                                .truncate()
                                .text_size(px(12.5))
                                .text_color(theme.muted)
                                .child(sub),
                        )
                    }),
            )
            .when_some(self.action, |el, act| el.child(act))
    }
}

// ===============================================================================================
// Button & IconButton
// ===============================================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ButtonVariant {
    Primary,
    #[default]
    Secondary,
    Ghost,
    Danger,
    Soft,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ButtonSize {
    Sm,
    #[default]
    Md,
    Lg,
}

type ClickCallback = Rc<dyn Fn(&ClickEvent, &mut Window, &mut App) + 'static>;
type ChangeCallback<T> = Rc<dyn Fn(T, &mut Window, &mut App) + 'static>;
type CloseCallback = Rc<dyn Fn(&mut Window, &mut App) + 'static>;
type DismissCallback = Rc<dyn Fn(SharedString, &mut Window, &mut App) + 'static>;

#[derive(IntoElement)]
pub struct Button {
    id: ElementId,
    variant: ButtonVariant,
    size: ButtonSize,
    icon: Option<OrqisIcon>,
    icon_only: bool,
    label: Option<SharedString>,
    disabled: bool,
    style: StyleRefinement,
    on_click: Option<ClickCallback>,
}

impl Button {
    #[track_caller]
    pub fn new(id: impl Into<ElementId>) -> Self {
        Self {
            id: id.into(),
            variant: ButtonVariant::Secondary,
            size: ButtonSize::Md,
            icon: None,
            icon_only: false,
            label: None,
            disabled: false,
            style: StyleRefinement::default(),
            on_click: None,
        }
    }

    pub fn variant(mut self, variant: ButtonVariant) -> Self {
        self.variant = variant;
        self
    }

    pub fn primary(mut self) -> Self {
        self.variant = ButtonVariant::Primary;
        self
    }

    pub fn secondary(mut self) -> Self {
        self.variant = ButtonVariant::Secondary;
        self
    }

    pub fn ghost(mut self) -> Self {
        self.variant = ButtonVariant::Ghost;
        self
    }

    pub fn danger(mut self) -> Self {
        self.variant = ButtonVariant::Danger;
        self
    }

    pub fn soft(mut self) -> Self {
        self.variant = ButtonVariant::Soft;
        self
    }

    pub fn size(mut self, size: ButtonSize) -> Self {
        self.size = size;
        self
    }

    pub fn icon(mut self, icon: OrqisIcon) -> Self {
        self.icon = Some(icon);
        self
    }

    pub fn icon_only(mut self, icon_only: bool) -> Self {
        self.icon_only = icon_only;
        self
    }

    pub fn label(mut self, label: impl Into<SharedString>) -> Self {
        self.label = Some(label.into());
        self
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl Styled for Button {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Button {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = active_theme(cx);
        let (bg, hover_bg, fg, border) = match self.variant {
            ButtonVariant::Primary => (
                theme.brand,
                theme.brand_strong,
                theme.on_brand,
                gpui::transparent_black(),
            ),
            ButtonVariant::Secondary => (theme.surface, theme.surface_2, theme.text, theme.border),
            ButtonVariant::Ghost => (
                gpui::transparent_black(),
                theme.surface_2,
                theme.muted,
                gpui::transparent_black(),
            ),
            ButtonVariant::Danger => (theme.surface, theme.danger_soft, theme.danger, theme.border),
            ButtonVariant::Soft => (
                theme.brand_soft,
                theme.brand_soft.blend(rgba(0x00000010).into()),
                theme.brand_ink,
                gpui::transparent_black(),
            ),
        };

        let icon_size = match self.size {
            ButtonSize::Lg => px(18.0),
            ButtonSize::Sm | ButtonSize::Md => px(16.0),
        };

        let mut base = div()
            .id(self.id)
            .flex()
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .border_1()
            .border_color(border)
            .bg(bg)
            .text_color(fg)
            .font_weight(gpui::FontWeight::MEDIUM);

        base = if self.icon_only {
            match self.size {
                ButtonSize::Sm => base.size(px(32.0)).rounded(px(8.0)),
                ButtonSize::Md => base.size(px(36.0)).rounded(px(12.0)),
                ButtonSize::Lg => base.size(px(40.0)).rounded(px(12.0)),
            }
        } else {
            match self.size {
                ButtonSize::Sm => base
                    .h(px(32.0))
                    .px(px(10.0))
                    .gap(px(6.0))
                    .rounded(px(8.0))
                    .text_size(px(12.5)),
                ButtonSize::Md => base
                    .h(px(36.0))
                    .px(px(14.0))
                    .gap(px(8.0))
                    .rounded(px(12.0))
                    .text_size(px(13.0)),
                ButtonSize::Lg => base
                    .h(px(40.0))
                    .px(px(16.0))
                    .gap(px(8.0))
                    .rounded(px(12.0))
                    .text_size(px(14.0)),
            }
        };

        if self.disabled {
            base = base.opacity(0.45);
        } else {
            let hover_fg = match self.variant {
                ButtonVariant::Ghost => theme.text,
                _ => fg,
            };
            base = base
                .cursor(CursorStyle::PointingHand)
                .hover(move |s| s.bg(hover_bg).text_color(hover_fg));
            if let Some(cb) = self.on_click {
                base = base.on_click(move |ev, window, cx| cb(ev, window, cx));
            }
        }

        *base.style() = merge_style(base.style(), self.style);

        base.when_some(self.icon, |el, ic| el.child(icon(ic, icon_size, fg)))
            .when(!self.icon_only, |el| {
                el.when_some(self.label, |el, lbl| el.child(lbl))
            })
    }
}

#[derive(IntoElement)]
pub struct IconButton {
    id: ElementId,
    icon: OrqisIcon,
    disabled: bool,
    color: Option<Hsla>,
    on_click: Option<ClickCallback>,
}

impl IconButton {
    pub fn new(id: impl Into<ElementId>, icon: OrqisIcon) -> Self {
        Self {
            id: id.into(),
            icon,
            disabled: false,
            color: None,
            on_click: None,
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn color(mut self, color: Hsla) -> Self {
        self.color = Some(color);
        self
    }

    pub fn on_click(
        mut self,
        handler: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_click = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for IconButton {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = active_theme(cx);
        let fg = self.color.unwrap_or(theme.muted);
        let mut el = div()
            .id(self.id)
            .flex()
            .size(px(32.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded(px(8.0))
            .text_color(fg);

        if self.disabled {
            el = el.opacity(0.4);
        } else {
            el = el
                .cursor(CursorStyle::PointingHand)
                .hover(move |s| s.bg(theme.surface_2).text_color(theme.text));
            if let Some(cb) = self.on_click {
                el = el.on_click(move |ev, window, cx| cb(ev, window, cx));
            }
        }
        el.child(icon(self.icon, px(17.0), fg))
    }
}

// ===============================================================================================
// Badge
// ===============================================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BadgeTone {
    Green,
    #[default]
    Gray,
    Blue,
    Amber,
    Red,
    Outline,
}

#[derive(IntoElement)]
pub struct Badge {
    tone: BadgeTone,
    label: SharedString,
    icon: Option<OrqisIcon>,
    style: StyleRefinement,
}

impl Badge {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            tone: BadgeTone::Gray,
            label: label.into(),
            icon: None,
            style: StyleRefinement::default(),
        }
    }

    pub fn tone(mut self, tone: BadgeTone) -> Self {
        self.tone = tone;
        self
    }

    pub fn icon(mut self, icon: OrqisIcon) -> Self {
        self.icon = Some(icon);
        self
    }
}

impl Styled for Badge {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Badge {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = active_theme(cx);
        let (bg, fg, border) = match self.tone {
            BadgeTone::Green => (theme.brand_soft, theme.brand_ink, gpui::transparent_black()),
            BadgeTone::Gray => (theme.surface_2, theme.muted, gpui::transparent_black()),
            BadgeTone::Blue => (theme.info_soft, theme.info, gpui::transparent_black()),
            BadgeTone::Amber => (theme.warn_soft, theme.warn, gpui::transparent_black()),
            BadgeTone::Red => (theme.danger_soft, theme.danger, gpui::transparent_black()),
            BadgeTone::Outline => (gpui::transparent_black(), theme.muted, theme.border),
        };

        let mut el = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(6.0))
            .rounded_full()
            .border_1()
            .border_color(border)
            .bg(bg)
            .px(px(10.0))
            .py(px(3.0))
            .text_size(px(12.0))
            .font_weight(gpui::FontWeight::MEDIUM)
            .text_color(fg);
        *el.style() = merge_style(el.style(), self.style);
        el.when_some(self.icon, |el, ic| el.child(icon(ic, px(14.0), fg)))
            .child(self.label)
    }
}

// ===============================================================================================
// Progress
// ===============================================================================================

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ProgressTone {
    #[default]
    Brand,
    Light,
    Warn,
    Danger,
}

#[derive(IntoElement)]
pub struct Progress {
    value: f32,
    tone: ProgressTone,
    style: StyleRefinement,
}

impl Progress {
    pub fn new(value: f32) -> Self {
        Self {
            value,
            tone: ProgressTone::Brand,
            style: StyleRefinement::default(),
        }
    }

    pub fn tone(mut self, tone: ProgressTone) -> Self {
        self.tone = tone;
        self
    }
}

impl Styled for Progress {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for Progress {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = active_theme(cx);
        let pct = self.value.clamp(0.0, 100.0) / 100.0;
        let fill = match self.tone {
            ProgressTone::Brand => theme.brand,
            ProgressTone::Light => theme.brand.opacity(0.6),
            ProgressTone::Warn => theme.warn,
            ProgressTone::Danger => theme.danger,
        };

        let mut track = div()
            .h(px(8.0))
            .w_full()
            .overflow_hidden()
            .rounded_full()
            .bg(theme.surface_3);
        *track.style() = merge_style(track.style(), self.style);
        track.child(
            div()
                .h_full()
                .w(gpui::relative(pct))
                .rounded_full()
                .bg(fill),
        )
    }
}

// ===============================================================================================
// Toggle
// ===============================================================================================

type ToggleCallback = Rc<dyn Fn(bool, &mut Window, &mut App) + 'static>;

#[derive(IntoElement)]
pub struct Toggle {
    id: ElementId,
    checked: bool,
    disabled: bool,
    on_change: Option<ToggleCallback>,
}

impl Toggle {
    pub fn new(id: impl Into<ElementId>, checked: bool) -> Self {
        Self {
            id: id.into(),
            checked,
            disabled: false,
            on_change: None,
        }
    }

    pub fn disabled(mut self, disabled: bool) -> Self {
        self.disabled = disabled;
        self
    }

    pub fn on_change(mut self, handler: impl Fn(bool, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for Toggle {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = active_theme(cx);
        let checked = self.checked;
        let track_bg = if checked {
            theme.brand
        } else {
            theme.surface_3
        };
        let border = if checked {
            gpui::transparent_black()
        } else {
            theme.border
        };

        let mut el = div()
            .id(self.id)
            .relative()
            .h(px(22.0))
            .w(px(38.0))
            .flex_shrink_0()
            .rounded_full()
            .border_1()
            .border_color(border)
            .bg(track_bg);

        if self.disabled {
            el = el.opacity(0.4);
        } else {
            el = el.cursor(CursorStyle::PointingHand);
            if let Some(cb) = self.on_change {
                el = el.on_click(move |_, window, cx| cb(!checked, window, cx));
            }
        }

        el.child(
            div()
                .absolute()
                .top(px(2.0))
                .left(px(if checked { 18.0 } else { 2.0 }))
                .size(px(16.0))
                .rounded_full()
                .bg(gpui::white())
                .shadow(card_shadow()),
        )
    }
}

// ===============================================================================================
// Tabs & Segmented
// ===============================================================================================

#[derive(Clone)]
pub struct TabItem<T> {
    pub id: T,
    pub label: SharedString,
}

impl<T> TabItem<T> {
    pub fn new(id: T, label: impl Into<SharedString>) -> Self {
        Self {
            id,
            label: label.into(),
        }
    }
}

#[derive(IntoElement)]
pub struct Tabs<T: Clone + PartialEq + 'static> {
    base_id: ElementId,
    tabs: Vec<TabItem<T>>,
    value: T,
    on_change: Option<ChangeCallback<T>>,
    style: StyleRefinement,
}

impl<T: Clone + PartialEq + 'static> Tabs<T> {
    pub fn new(id: impl Into<ElementId>, tabs: Vec<TabItem<T>>, value: T) -> Self {
        Self {
            base_id: id.into(),
            tabs,
            value,
            on_change: None,
            style: StyleRefinement::default(),
        }
    }

    pub fn on_change(mut self, handler: impl Fn(T, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl<T: Clone + PartialEq + 'static> Styled for Tabs<T> {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl<T: Clone + PartialEq + 'static> RenderOnce for Tabs<T> {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = active_theme(cx);
        let mut bar = div().flex().border_b_1().border_color(theme.border);
        *bar.style() = merge_style(bar.style(), self.style);

        for (ix, tab) in self.tabs.into_iter().enumerate() {
            let active = tab.id == self.value;
            let val = tab.id;
            let cb = self.on_change.clone();
            let item_id =
                ElementId::NamedChild(Arc::new(self.base_id.clone()), ix.to_string().into());
            let mut btn = div()
                .id(item_id)
                .flex()
                .flex_1()
                .justify_center()
                .items_center()
                .cursor(CursorStyle::PointingHand)
                .border_b_2()
                .border_color(if active {
                    theme.brand
                } else {
                    gpui::transparent_black()
                })
                .px_3()
                .pb(px(10.0))
                .pt(px(4.0))
                .text_size(px(13.5))
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(if active { theme.brand_ink } else { theme.muted })
                .when(!active, |el| el.hover(move |s| s.text_color(theme.text)))
                .child(tab.label);
            if let Some(cb) = cb {
                btn = btn.on_click(move |_, window, cx| cb(val.clone(), window, cx));
            }
            bar = bar.child(btn);
        }
        bar
    }
}

#[derive(Clone)]
pub struct SegmentedOption<T> {
    pub id: T,
    pub label: SharedString,
    pub icon: Option<OrqisIcon>,
}

impl<T> SegmentedOption<T> {
    pub fn new(id: T, label: impl Into<SharedString>) -> Self {
        Self {
            id,
            label: label.into(),
            icon: None,
        }
    }

    pub fn icon(mut self, icon: OrqisIcon) -> Self {
        self.icon = Some(icon);
        self
    }
}

#[derive(IntoElement)]
pub struct Segmented<T: Clone + PartialEq + 'static> {
    base_id: ElementId,
    options: Vec<SegmentedOption<T>>,
    value: T,
    size: ButtonSize,
    on_change: Option<ChangeCallback<T>>,
}

impl<T: Clone + PartialEq + 'static> Segmented<T> {
    pub fn new(id: impl Into<ElementId>, options: Vec<SegmentedOption<T>>, value: T) -> Self {
        Self {
            base_id: id.into(),
            options,
            value,
            size: ButtonSize::Md,
            on_change: None,
        }
    }

    pub fn size(mut self, size: ButtonSize) -> Self {
        self.size = size;
        self
    }

    pub fn on_change(mut self, handler: impl Fn(T, &mut Window, &mut App) + 'static) -> Self {
        self.on_change = Some(Rc::new(handler));
        self
    }
}

impl<T: Clone + PartialEq + 'static> RenderOnce for Segmented<T> {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = active_theme(cx);
        let mut group = div()
            .flex()
            .items_center()
            .rounded(px(12.0))
            .bg(theme.surface_2)
            .p(px(4.0));

        for (ix, opt) in self.options.into_iter().enumerate() {
            let active = opt.id == self.value;
            let val = opt.id;
            let cb = self.on_change.clone();
            let fg = if active { theme.text } else { theme.muted };
            let item_id =
                ElementId::NamedChild(Arc::new(self.base_id.clone()), ix.to_string().into());
            let mut btn = div()
                .id(item_id)
                .flex()
                .items_center()
                .gap(px(6.0))
                .rounded(px(8.0))
                .cursor(CursorStyle::PointingHand)
                .font_weight(gpui::FontWeight::MEDIUM)
                .text_color(fg);

            btn = match self.size {
                ButtonSize::Sm => btn.px(px(10.0)).py(px(4.0)).text_size(px(12.0)),
                ButtonSize::Md | ButtonSize::Lg => btn.px(px(12.0)).py(px(6.0)).text_size(px(13.0)),
            };

            if active {
                btn = btn.bg(theme.surface).shadow(card_shadow());
            } else {
                btn = btn.hover(move |s| s.text_color(theme.text));
            }
            if let Some(ic) = opt.icon {
                btn = btn.child(icon(ic, px(14.0), fg));
            }
            btn = btn.child(opt.label);
            if let Some(cb) = cb {
                btn = btn.on_click(move |_, window, cx| cb(val.clone(), window, cx));
            }
            group = group.child(btn);
        }
        group
    }
}

// ===============================================================================================
// PageHeader, PageContainer, Field, FieldGroup
// ===============================================================================================

#[derive(IntoElement)]
pub struct PageHeader {
    title: SharedString,
    subtitle: Option<SharedString>,
    actions: Vec<AnyElement>,
}

impl PageHeader {
    pub fn new(title: impl Into<SharedString>) -> Self {
        Self {
            title: title.into(),
            subtitle: None,
            actions: Vec::new(),
        }
    }

    pub fn subtitle(mut self, subtitle: impl Into<SharedString>) -> Self {
        self.subtitle = Some(subtitle.into());
        self
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }

    pub fn actions(mut self, actions: impl IntoIterator<Item = AnyElement>) -> Self {
        self.actions.extend(actions);
        self
    }
}

impl RenderOnce for PageHeader {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = active_theme(cx);
        div()
            .mb_6()
            .flex()
            .items_center()
            .justify_between()
            .gap_4()
            .child(
                div()
                    .min_w_0()
                    .child(
                        div()
                            .truncate()
                            .text_size(px(22.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(self.title),
                    )
                    .when_some(self.subtitle, |el, sub| {
                        el.child(
                            div()
                                .mt(px(2.0))
                                .text_size(px(13.0))
                                .text_color(theme.muted)
                                .child(sub),
                        )
                    }),
            )
            .when(!self.actions.is_empty(), |el| {
                el.child(div().flex().items_center().gap_2().children(self.actions))
            })
    }
}

#[derive(IntoElement)]
pub struct PageContainer {
    style: StyleRefinement,
    children: Vec<AnyElement>,
}

impl Default for PageContainer {
    fn default() -> Self {
        Self::new()
    }
}

impl PageContainer {
    pub fn new() -> Self {
        Self {
            style: StyleRefinement::default(),
            children: Vec::new(),
        }
    }
}

impl Styled for PageContainer {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl ParentElement for PageContainer {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for PageContainer {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let mut inner = div()
            .mx_auto()
            .w_full()
            .max_w(px(1280.0))
            .px_8()
            .pb_10()
            .pt_2();
        *inner.style() = merge_style(inner.style(), self.style);
        div()
            .size_full()
            .overflow_y_scrollbar()
            .child(inner.children(self.children))
    }
}

#[derive(IntoElement)]
pub struct Field {
    label: SharedString,
    hint: Option<SharedString>,
    children: Vec<AnyElement>,
}

impl Field {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            hint: None,
            children: Vec::new(),
        }
    }

    pub fn hint(mut self, hint: impl Into<SharedString>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

impl ParentElement for Field {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Field {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = active_theme(cx);
        div()
            .flex()
            .flex_col()
            .child(
                div()
                    .mb(px(6.0))
                    .text_size(px(12.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme.text)
                    .child(self.label),
            )
            .children(self.children)
            .when_some(self.hint, |el, hint| {
                el.child(
                    div()
                        .mt_1()
                        .text_size(px(12.0))
                        .text_color(theme.muted)
                        .child(hint),
                )
            })
    }
}

#[derive(IntoElement)]
pub struct FieldGroup {
    label: SharedString,
    hint: Option<SharedString>,
    children: Vec<AnyElement>,
}

impl FieldGroup {
    pub fn new(label: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            hint: None,
            children: Vec::new(),
        }
    }

    pub fn hint(mut self, hint: impl Into<SharedString>) -> Self {
        self.hint = Some(hint.into());
        self
    }
}

impl ParentElement for FieldGroup {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for FieldGroup {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = active_theme(cx);
        div()
            .min_w_0()
            .flex()
            .flex_col()
            .child(
                div()
                    .mb(px(6.0))
                    .text_size(px(12.5))
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme.text)
                    .child(self.label),
            )
            .children(self.children)
            .when_some(self.hint, |el, hint| {
                el.child(
                    div()
                        .mt_1()
                        .text_size(px(12.0))
                        .text_color(theme.muted)
                        .child(hint),
                )
            })
    }
}

// ===============================================================================================
// Modal, IconTile, Empty, ToastStack
// ===============================================================================================

#[derive(IntoElement)]
pub struct Modal {
    id: ElementId,
    open: bool,
    title: SharedString,
    width: Pixels,
    on_close: Option<CloseCallback>,
    children: Vec<AnyElement>,
}

impl Modal {
    pub fn new(id: impl Into<ElementId>, open: bool, title: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            open,
            title: title.into(),
            width: px(560.0),
            on_close: None,
            children: Vec::new(),
        }
    }

    pub fn width(mut self, width: Pixels) -> Self {
        self.width = width;
        self
    }

    pub fn on_close(mut self, handler: impl Fn(&mut Window, &mut App) + 'static) -> Self {
        self.on_close = Some(Rc::new(handler));
        self
    }
}

impl ParentElement for Modal {
    fn extend(&mut self, elements: impl IntoIterator<Item = AnyElement>) {
        self.children.extend(elements);
    }
}

impl RenderOnce for Modal {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        if !self.open {
            return div().into_any_element();
        }
        let theme = active_theme(cx);
        let backdrop_cb = self.on_close.clone();
        let close_cb = self.on_close;

        let mut backdrop = div()
            .id(self.id)
            .absolute()
            .inset_0()
            .flex()
            .items_center()
            .justify_center()
            .bg(rgba(0x0000004d))
            .p_6();

        if let Some(cb) = backdrop_cb {
            backdrop = backdrop.on_click(move |_, window, cx| cb(window, cx));
        }

        let dialog = div()
            .id("orqis-modal-dialog")
            .occlude()
            .flex()
            .max_h_full()
            .w_full()
            .max_w(self.width)
            .flex_col()
            .overflow_hidden()
            .rounded(px(16.0))
            .border_1()
            .border_color(theme.border)
            .bg(theme.surface)
            .shadow(pop_shadow())
            .on_click(|_, _, _| {})
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .border_b_1()
                    .border_color(theme.border)
                    .px_5()
                    .py(px(14.0))
                    .child(
                        div()
                            .text_size(px(15.0))
                            .font_weight(gpui::FontWeight::SEMIBOLD)
                            .text_color(theme.text)
                            .child(self.title),
                    )
                    .child({
                        let mut btn = IconButton::new("orqis-modal-close", OrqisIcon::X);
                        if let Some(cb) = close_cb {
                            btn = btn.on_click(move |_, window, cx| cb(window, cx));
                        }
                        btn
                    }),
            )
            .child(
                div()
                    .flex_1()
                    .overflow_y_scrollbar()
                    .children(self.children),
            );

        backdrop.child(dialog).into_any_element()
    }
}

#[derive(IntoElement)]
pub struct IconTile {
    icon: OrqisIcon,
    active: bool,
    style: StyleRefinement,
}

impl IconTile {
    pub fn new(icon: OrqisIcon) -> Self {
        Self {
            icon,
            active: false,
            style: StyleRefinement::default(),
        }
    }

    pub fn active(mut self, active: bool) -> Self {
        self.active = active;
        self
    }
}

impl Styled for IconTile {
    fn style(&mut self) -> &mut StyleRefinement {
        &mut self.style
    }
}

impl RenderOnce for IconTile {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = active_theme(cx);
        let (border, bg, fg) = if self.active {
            (theme.brand.opacity(0.3), theme.brand_soft, theme.brand_ink)
        } else {
            (theme.border, theme.surface, theme.text)
        };
        let mut tile = div()
            .flex()
            .size(px(40.0))
            .flex_shrink_0()
            .items_center()
            .justify_center()
            .rounded_full()
            .border_1()
            .border_color(border)
            .bg(bg);
        *tile.style() = merge_style(tile.style(), self.style);
        tile.child(icon(self.icon, px(18.0), fg))
    }
}

#[derive(IntoElement)]
pub struct Empty {
    icon: OrqisIcon,
    title: SharedString,
    hint: Option<SharedString>,
    action: Option<AnyElement>,
}

impl Empty {
    pub fn new(icon: OrqisIcon, title: impl Into<SharedString>) -> Self {
        Self {
            icon,
            title: title.into(),
            hint: None,
            action: None,
        }
    }

    pub fn hint(mut self, hint: impl Into<SharedString>) -> Self {
        self.hint = Some(hint.into());
        self
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.action = Some(action.into_any_element());
        self
    }
}

impl RenderOnce for Empty {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        let theme = active_theme(cx);
        div()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .px_6()
            .py_12()
            .child(
                div()
                    .mb_3()
                    .flex()
                    .size(px(44.0))
                    .items_center()
                    .justify_center()
                    .rounded(px(16.0))
                    .bg(theme.surface_2)
                    .child(icon(self.icon, px(20.0), theme.muted)),
            )
            .child(
                div()
                    .font_weight(gpui::FontWeight::MEDIUM)
                    .text_color(theme.text)
                    .child(self.title),
            )
            .when_some(self.hint, |el, hint| {
                el.child(
                    div()
                        .mt_1()
                        .max_w(px(384.0))
                        .text_center()
                        .text_size(px(12.5))
                        .text_color(theme.muted)
                        .child(hint),
                )
            })
            .when_some(self.action, |el, act| el.child(div().mt_4().child(act)))
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToastTone {
    #[default]
    Ok,
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToastItem {
    pub id: SharedString,
    pub message: SharedString,
    pub tone: ToastTone,
}

impl ToastItem {
    pub fn ok(id: impl Into<SharedString>, message: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            message: message.into(),
            tone: ToastTone::Ok,
        }
    }

    pub fn error(id: impl Into<SharedString>, message: impl Into<SharedString>) -> Self {
        Self {
            id: id.into(),
            message: message.into(),
            tone: ToastTone::Error,
        }
    }
}

#[derive(IntoElement)]
pub struct ToastStack {
    toasts: Vec<ToastItem>,
    on_dismiss: Option<DismissCallback>,
}

impl ToastStack {
    pub fn new(toasts: Vec<ToastItem>) -> Self {
        Self {
            toasts,
            on_dismiss: None,
        }
    }

    pub fn on_dismiss(
        mut self,
        handler: impl Fn(SharedString, &mut Window, &mut App) + 'static,
    ) -> Self {
        self.on_dismiss = Some(Rc::new(handler));
        self
    }
}

impl RenderOnce for ToastStack {
    fn render(self, _window: &mut Window, cx: &mut App) -> impl IntoElement {
        if self.toasts.is_empty() {
            return div().into_any_element();
        }
        let theme = active_theme(cx);
        let mut stack = div()
            .absolute()
            .bottom_5()
            .right_5()
            .flex()
            .flex_col()
            .items_end()
            .gap_2();

        for toast in self.toasts {
            let (ic, ic_color) = match toast.tone {
                ToastTone::Ok => (OrqisIcon::CheckCircle2, theme.brand),
                ToastTone::Error => (OrqisIcon::AlertCircle, theme.danger),
            };
            let id_for_cb = toast.id.clone();
            let dismiss_cb = self.on_dismiss.clone();
            let mut item = div()
                .id(ElementId::Name(format!("toast-{}", toast.id).into()))
                .flex()
                .max_w(px(460.0))
                .items_start()
                .gap_2()
                .rounded(px(12.0))
                .border_1()
                .border_color(theme.border)
                .bg(theme.surface)
                .px(px(14.0))
                .py(px(10.0))
                .text_size(px(13.0))
                .text_color(theme.text)
                .shadow(pop_shadow())
                .child(div().mt(px(1.0)).child(icon(ic, px(16.0), ic_color)))
                .child(div().flex_1().child(toast.message));

            if let Some(cb) = dismiss_cb {
                item = item
                    .cursor(CursorStyle::PointingHand)
                    .on_click(move |_, window, cx| cb(id_for_cb.clone(), window, cx));
            }
            stack = stack.child(item);
        }

        stack.into_any_element()
    }
}

fn merge_style(base: &StyleRefinement, overlay: StyleRefinement) -> StyleRefinement {
    let mut merged = base.clone();
    gpui::Refineable::refine(&mut merged, &overlay);
    merged
}
