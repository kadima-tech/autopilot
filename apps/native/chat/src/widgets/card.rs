use autopilot_ui::theme::{color, text, theme};
use gpui::{div, prelude::*, px, AnyElement, App, SharedString, Window};

/// The text keeps this many points; buttons that do not fit beside it go below.
const TEXT_MIN: f32 = 240.;
const CARD_TEXT: &str = "attention-card-text";
const CARD_ACTIONS: &str = "attention-card-actions";

#[derive(IntoElement)]
pub struct AttentionCard {
    label: SharedString,
    title: SharedString,
    detail: Option<SharedString>,
    full_detail: bool,
    urgent: bool,
    actions: Vec<AnyElement>,
}

impl AttentionCard {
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
            .flex_wrap()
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
                    .min_w(px(TEXT_MIN))
                    .debug_selector(|| CARD_TEXT.to_owned())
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
                el.child(div().debug_selector(|| CARD_ACTIONS.to_owned()).max_w_full().flex().flex_wrap().gap(px(6.)).children(self.actions))
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use autopilot_ui::Button;
    use gpui::{Bounds, Context, Pixels, TestAppContext};

    struct Card(f32);

    impl Render for Card {
        fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
            let labels = ["Approve", "Always allow git push", "Auto-approve all", "Request changes"];
            let card = AttentionCard::new("Approval needed", "Run git push and open the pull request");
            let card = labels.into_iter().fold(card, |card, label| card.action(Button::new(label, label)));
            div().w(px(self.0)).flex().child(card)
        }
    }

    fn laid_out(width: f32, cx: &mut TestAppContext) -> (Bounds<Pixels>, Bounds<Pixels>) {
        let (_, cx) = cx.add_window_view(|_, _| Card(width));
        cx.run_until_parked();
        let mut bounds = |name| cx.debug_bounds(name).expect("it was laid out");
        (bounds(CARD_TEXT), bounds(CARD_ACTIONS))
    }

    #[gpui::test]
    fn the_buttons_go_below_the_text_when_the_card_is_narrow(cx: &mut TestAppContext) {
        for width in [330., 460., 560.] {
            let (text, actions) = laid_out(width, cx);
            assert!(text.size.width >= px(TEXT_MIN), "{width}: {text:?}");
            assert!(actions.top() >= text.bottom(), "{width}: {text:?} {actions:?}");
            assert!(actions.right() <= px(width), "{width}: {actions:?}");
        }
        let (text, actions) = laid_out(1100., cx);
        assert!(actions.top() < text.bottom() && actions.left() >= text.right(), "{text:?} {actions:?}");
    }
}
