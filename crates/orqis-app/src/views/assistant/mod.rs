pub mod overlay;

use gpui::{div, Context, IntoElement, ParentElement, Render, Styled, Window};
use orqis_ui_kit::{OrqisTheme, PageContainer, PageHeader};

use crate::stores::AppStores;

pub use overlay::AssistantOverlayView;

pub struct AssistantView {
    #[allow(dead_code)]
    stores: AppStores,
}

impl AssistantView {
    pub fn new(stores: AppStores, _cx: &mut Context<Self>) -> Self {
        Self { stores }
    }
}

impl Render for AssistantView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        PageContainer::new()
            .child(PageHeader::new("Assistant").subtitle("Voice and desktop assistant"))
            .child(div().text_color(theme.muted).child("Assistant view stub"))
    }
}
