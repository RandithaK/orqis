pub mod artifacts;
pub mod composer;
pub mod execution_plan;
pub mod live_chat;
pub mod live_panel;

use gpui::{div, Context, IntoElement, ParentElement, Render, Styled, Window};
use orqis_ui_kit::{OrqisTheme, PageContainer, PageHeader};

use crate::stores::AppStores;

pub struct WorkspaceView {
    #[allow(dead_code)]
    stores: AppStores,
}

impl WorkspaceView {
    pub fn new(stores: AppStores, _cx: &mut Context<Self>) -> Self {
        Self { stores }
    }
}

impl Render for WorkspaceView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        PageContainer::new()
            .child(PageHeader::new("Workspace").subtitle("Chat, Autonomous runs, and Images"))
            .child(div().text_color(theme.muted).child("Workspace view stub"))
    }
}
