use gpui::{div, Context, IntoElement, Render, Window};

pub struct ComposerStub;

impl Render for ComposerStub {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}
