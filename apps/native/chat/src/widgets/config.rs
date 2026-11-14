//! `config.request`: one named value the agent needs, with its destination,
//! scope and masked presence. The card opens the protected reply; it never
//! shows or collects a stored value by itself.

use crate::registry::{ChatWidget, WidgetCx};
use autopilot_shared::chat::{ChatEntry, ConfigurationRequestView};
use autopilot_ui::mono;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Button, Tag};
use gpui::{div, prelude::*, px, AnyElement, App, ClickEvent, SharedString, Window};
use std::time::{SystemTime, UNIX_EPOCH};

pub struct ConfigurationRequest;

impl ChatWidget for ConfigurationRequest {
    fn kind(&self) -> &'static str {
        "config.request"
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = entry.widget_data();
        let Some(request) = ConfigurationRequestView::from_data(&data.data) else {
            return super::tone_line(autopilot_shared::present::Tone::Faint)
                .child("Configuration request")
                .into_any_element();
        };
        let theme = theme();
        let base = theme.base;
        let urgent = request.required_now();
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0);
        let begin = ctx.actions.begin_config.clone();
        let target = request.clone();
        let button_id = SharedString::from(format!("config-open:{}", request.id));
        let button = Button::new(button_id, request.action_label())
            .primary()
            .disabled(ctx.write.busy())
            .on_click(move |_: &ClickEvent, window, cx| begin(target.clone(), window, cx));

        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(5.))
            .px(px(10.))
            .py(px(8.))
            .rounded(theme.radius())
            .bg(color(if urgent {
                theme.attention.bg
            } else {
                base.panel_2
            }))
            .border_1()
            .border_color(color(if urgent {
                theme.attention.border
            } else {
                base.line
            }))
            .text_size(text::control())
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .child(Tag::new("configuration"))
                    .when(request.required, |el| el.child(Tag::new("required")))
                    .child(div().flex_1())
                    .child(
                        div()
                            .text_size(text::small())
                            .text_color(color(if urgent { base.amber } else { base.dim }))
                            .child(request.status_text(now)),
                    ),
            )
            .child(
                div()
                    .text_color(color(base.text))
                    .child(if request.name.is_empty() {
                        "Configuration needed".to_owned()
                    } else {
                        request.name.clone()
                    }),
            )
            .when(!request.purpose.is_empty(), |el| {
                el.child(
                    div()
                        .text_size(text::small())
                        .text_color(color(base.dim))
                        .child(request.purpose.clone()),
                )
            })
            .child(
                div()
                    .flex()
                    .flex_wrap()
                    .gap(px(4.))
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .child("Destination:")
                    .child(mono(request.destination_line())),
            )
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(base.faint))
                    .child(format!(
                        "Scope: {} — {}",
                        request.default_scope().label(),
                        request.default_scope().hint()
                    )),
            )
            .child(div().flex().items_center().gap(px(6.)).child(button))
            .into_any_element()
    }
}
