use crate::theme::{color, theme};
use gpui::{div, prelude::*, px, App, Window};

#[derive(IntoElement)]
pub struct Ring {
    running: bool,
}

impl Ring {
    pub fn new(running: bool) -> Self {
        Self { running }
    }
}

impl RenderOnce for Ring {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let base = theme().base;
        let (radius, border) = if self.running {
            (6., base.accent)
        } else {
            (3., base.dim)
        };
        div()
            .flex_none()
            .size(px(12.))
            .rounded(px(radius))
            .border_2()
            .border_color(color(border))
    }
}
