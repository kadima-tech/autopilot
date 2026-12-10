use crate::theme::{color, text, theme};
use gpui::{div, prelude::*, px, App, SharedString, Window};

#[derive(IntoElement)]
pub struct EmptyNote {
    text: SharedString,
    compact: bool,
}

impl EmptyNote {
    pub fn new(text: impl Into<SharedString>) -> Self {
        Self {
            text: text.into(),
            compact: false,
        }
    }

    pub fn compact(mut self) -> Self {
        self.compact = true;
        self
    }
}

impl RenderOnce for EmptyNote {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let lines: Vec<_> = self
            .text
            .lines()
            .map(|line| div().child(SharedString::from(line.to_owned())))
            .collect();
        div()
            .text_color(color(theme().base.faint))
            .when(self.compact, |el| {
                el.pt(px(8.))
                    .px(px(14.))
                    .pb(px(10.))
                    .text_size(text::mono())
                    .line_height(px(17.))
            })
            .when(!self.compact, |el| {
                el.flex_1().p(px(20.)).text_size(text::control())
            })
            .children(lines)
    }
}
