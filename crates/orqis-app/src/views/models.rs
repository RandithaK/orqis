use gpui::{div, Context, IntoElement, ParentElement, Render, Styled, Window};
use orqis_ui_kit::{OrqisTheme, PageContainer, PageHeader};

use crate::stores::AppStores;

pub struct ModelsView {
    #[allow(dead_code)]
    stores: AppStores,
}

impl ModelsView {
    pub fn new(stores: AppStores, _cx: &mut Context<Self>) -> Self {
        Self { stores }
    }
}

impl Render for ModelsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        PageContainer::new()
            .child(PageHeader::new("Models").subtitle("Local models, catalog, and residency"))
            .child(div().text_color(theme.muted).child("Models view stub"))
    }
}
