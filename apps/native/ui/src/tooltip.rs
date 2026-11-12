//! A one-line tooltip, the web's `title` attribute.

use crate::theme::{color, text, theme};
use gpui::{div, prelude::*, px, AnyView, App, Context, SharedString, Window};

struct Tip(SharedString);

impl Render for Tip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let base = theme().base;
        div()
            .px(px(7.))
            .py(px(4.))
            .rounded(px(5.))
            .border_1()
            .border_color(color(base.line))
            .bg(color(base.panel_3))
            .text_size(text::small())
            .text_color(color(base.text))
            .child(self.0.clone())
    }
}

/// For `.tooltip(…)` on a stateful element.
pub fn tooltip(
    text_: impl Into<SharedString>,
) -> impl Fn(&mut Window, &mut App) -> AnyView + 'static {
    let text_ = text_.into();
    move |_, cx| cx.new(|_| Tip(text_.clone())).into()
}
