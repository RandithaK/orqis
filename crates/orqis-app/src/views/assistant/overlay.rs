use gpui::{div, Context, IntoElement, ParentElement, Render, Styled, Window};
use orqis_ui_kit::OrqisTheme;

use crate::stores::AppStores;

pub struct AssistantOverlayView {
    #[allow(dead_code)]
    stores: AppStores,
}

impl AssistantOverlayView {
    pub fn new(stores: AppStores, _cx: &mut Context<Self>) -> Self {
        Self { stores }
    }
}

impl Render for AssistantOverlayView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        div()
            .size_full()
            .bg(theme.surface)
            .text_color(theme.text)
            .child("Assistant overlay stub")
    }
}
