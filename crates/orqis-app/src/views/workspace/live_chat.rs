use gpui::{div, Context, IntoElement, Render, Window};

pub struct LiveChatStub;

impl Render for LiveChatStub {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}
