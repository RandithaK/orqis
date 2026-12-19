use gpui::{div, Context, IntoElement, Render, Window};

pub struct ArtifactsStub;

impl Render for ArtifactsStub {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}
