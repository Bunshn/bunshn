use gpui_kit::component::label::Label;
use gpui_kit::*;

struct TernApp;

impl Render for TernApp {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .flex()
            .flex_col()
            .size_full()
            .items_center()
            .justify_center()
            .child(Label::new("Tern"))
            .child(Label::new(format!(
                "server: ws://{}",
                tern_protocol::DEFAULT_ADDR
            )))
    }
}

fn main() {
    application().with_assets(assets::Assets).run(|cx| {
        init(cx);
        open_window(WindowOptions::default(), cx, |_, cx| cx.new(|_| TernApp))
            .expect("failed to open window");
    });
}
