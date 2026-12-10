//! The card an item that needs the user takes: an approval, a question, a
//! failed run. One look for every chat and feature.

use autopilot_ui::theme::{color, text, theme};
use gpui::{div, prelude::*, px, AnyElement, App, SharedString, Window};

#[derive(IntoElement)]
pub struct AttentionCard {
    label: SharedString,
    title: SharedString,
    detail: Option<SharedString>,
    /// Every line of the detail, instead of two clamped lines.
    full_detail: bool,
    urgent: bool,
    actions: Vec<AnyElement>,
}

impl AttentionCard {
    /// `label` names the kind of item (`approval`, `clarification`…).
    pub fn new(label: impl Into<SharedString>, title: impl Into<SharedString>) -> Self {
        Self {
            label: label.into(),
            title: title.into(),
            detail: None,
            full_detail: false,
            urgent: false,
            actions: Vec::new(),
        }
    }

    pub fn detail(mut self, detail: impl Into<SharedString>) -> Self {
        let detail = detail.into();
        self.detail = (!detail.trim().is_empty()).then_some(detail);
        self
    }

    /// Show the detail line by line and in full: for a decision whose every
    /// line matters, such as which credential goes into which file.
    pub fn full_detail(mut self, full: bool) -> Self {
        self.full_detail = full;
        self
    }

    pub fn urgent(mut self, urgent: bool) -> Self {
        self.urgent = urgent;
        self
    }

    pub fn action(mut self, action: impl IntoElement) -> Self {
        self.actions.push(action.into_any_element());
        self
    }
}

impl RenderOnce for AttentionCard {
    fn render(self, _window: &mut Window, _cx: &mut App) -> impl IntoElement {
        let theme = theme();
        let base = theme.base;
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(10.))
            .py(px(7.))
            .rounded(theme.radius())
            .bg(color(theme.attention.bg))
            .border_1()
            .border_color(color(if self.urgent {
                theme.urgent_border
            } else {
                theme.attention.border
            }))
            .text_size(text::control())
            .child(
                div()
                    .flex_none()
                    .text_color(color(if self.urgent { base.red } else { base.amber }))
                    .child(self.label),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .flex()
                    .flex_col()
                    .child(self.title)
                    .when_some(self.detail, |el, detail| {
                        if self.full_detail {
                            let lines = detail.split('\n').map(|line| div().min_h(px(6.)).child(line.to_owned())).collect::<Vec<_>>();
                            el.child(div().flex().flex_col().text_color(color(base.dim)).children(lines))
                        } else {
                            el.child(autopilot_ui::clamped(&detail, 2).text_color(color(base.dim)))
                        }
                    }),
            )
            .when(!self.actions.is_empty(), |el| {
                el.child(div().flex_none().flex().gap(px(6.)).children(self.actions))
            })
    }
}
