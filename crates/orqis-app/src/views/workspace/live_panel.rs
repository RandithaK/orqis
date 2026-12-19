use gpui::{div, Context, IntoElement, Render, Window};

pub struct LivePanelStub;

impl Render for LivePanelStub {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}
