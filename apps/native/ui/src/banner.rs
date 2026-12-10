use crate::theme::{color, text, theme};
use gpui::{div, prelude::*, px, AnyElement, App, SharedString, Window};

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum BannerKind {
    #[default]
    Error,
    Neutral,
    Warning,
}

#[derive(IntoElement)]
pub struct Banner {
    kind: BannerKind,
    message: SharedString,
    action: Option<AnyElement>,
}

impl Banner {
    pub fn error(message: impl Into<SharedString>) -> Self {
        Self {
            kind: BannerKind::Error,
            message: message.into(),
            action: None,
        }
    }

    pub fn neutral(message: impl Into<SharedString>) -> Self {
        Self {
            kind: BannerKind::Neutral,
            message: message.into(),
            action: None,
        }
    }

    pub fn warning(message: impl Into<SharedString>) -> Self {
        Self {
            kind: BannerKind::Warning,
            message: message.into(),
            action: None,
        }
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.action = Some(action.into_any_element());
        self
    }
}

impl RenderOnce for Banner {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let theme = theme();
        let (bg, border, fg) = match self.kind {
            BannerKind::Error => (theme.error.bg, theme.error.border, theme.error.fg),
            BannerKind::Neutral => (theme.base.panel, theme.base.line, theme.base.dim),
            BannerKind::Warning => (
                theme.attention.bg,
                theme.attention.border,
                theme.attention.fg,
            ),
        };
        div()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(10.))
            .py(px(6.))
            .rounded(theme.radius())
            .bg(color(bg))
            .border_1()
            .border_color(color(border))
            .text_color(color(fg))
            .text_size(text::control())
            .child(div().flex_1().min_w_0().child(self.message))
            .children(self.action)
    }
}
