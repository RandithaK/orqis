use gpui::{div, Context, IntoElement, Render, Window};

pub struct ExecutionPlanStub;

impl Render for ExecutionPlanStub {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        div()
    }
}
