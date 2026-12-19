use gpui::{div, Context, IntoElement, ParentElement, Render, Styled, Window};
use orqis_ui_kit::{OrqisTheme, PageContainer, PageHeader};

use crate::stores::AppStores;

pub struct AgentsView {
    #[allow(dead_code)]
    stores: AppStores,
}

impl AgentsView {
    pub fn new(stores: AppStores, _cx: &mut Context<Self>) -> Self {
        Self { stores }
    }
}

impl Render for AgentsView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        PageContainer::new()
            .child(PageHeader::new("Agents").subtitle("Specialized roles and tool permissions"))
            .child(div().text_color(theme.muted).child("Agents view stub"))
    }
}
