use gpui::{div, Context, IntoElement, ParentElement, Render, Styled, Window};
use orqis_ui_kit::{OrqisTheme, PageContainer, PageHeader};

use crate::stores::{AppStores, PageId};

pub struct HomeView {
    #[allow(dead_code)]
    stores: AppStores,
}

impl HomeView {
    pub fn new(stores: AppStores, _cx: &mut Context<Self>) -> Self {
        Self { stores }
    }
}

impl Render for HomeView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        PageContainer::new()
            .child(PageHeader::new("Home").subtitle("Local AI workspace overview"))
            .child(div().text_color(theme.muted).child("Home view stub"))
    }
}

pub struct ComingSoonView {
    page: PageId,
    #[allow(dead_code)]
    stores: AppStores,
}

impl ComingSoonView {
    pub fn new(page: PageId, stores: AppStores, _cx: &mut Context<Self>) -> Self {
        Self { page, stores }
    }

    pub fn set_page(&mut self, page: PageId, cx: &mut Context<Self>) {
        if self.page != page {
            self.page = page;
            cx.notify();
        }
    }
}

impl Render for ComingSoonView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = OrqisTheme::try_global(cx).cloned().unwrap_or_default();
        PageContainer::new()
            .child(PageHeader::new(self.page.label()).subtitle("Coming soon"))
            .child(div().text_color(theme.muted).child(format!(
                "{} is planned for a future release.",
                self.page.label()
            )))
    }
}
