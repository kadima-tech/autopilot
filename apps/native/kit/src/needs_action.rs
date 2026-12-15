use autopilot_shared::needs_action::{self, NeedsAction};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::Button;
use gpui::{div, prelude::*, px, AnyElement, FontWeight};

/// The shared needs-action record, drawn once; `open` is the button that opens the workstream that asked.
pub fn strip(item: &NeedsAction, open: Option<Button>) -> AnyElement {
    let base = theme().base;
    let tone = color(theme().tone(needs_action::tone(item.variant)));
    div()
        .flex()
        .items_center()
        .gap(px(12.))
        .px(px(14.))
        .py(px(10.))
        .rounded(px(8.))
        .border_1()
        .border_color(tone)
        .child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .min_w_0()
                .flex_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(div().font_weight(FontWeight::SEMIBOLD).text_color(tone).child(item.variant.label()))
                        .child(div().font_weight(FontWeight::SEMIBOLD).text_color(color(base.text)).child(item.headline.clone())),
                )
                .child(div().text_size(text::small()).text_color(color(base.dim)).child(item.needed.clone())),
        )
        .children(open)
        .into_any_element()
}

pub fn open_button(id: &str) -> Button {
    Button::new(gpui::SharedString::from(format!("needs-action-open-{id}")), "Open in Activity →").primary()
}
