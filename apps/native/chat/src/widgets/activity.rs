//! A folded burst of work: one row that expands into what the agent did.

use crate::registry::{kinds, ChatWidget, WidgetCx};
use autopilot_shared::chat::{ChatEntry, WidgetKind};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::Count;
use gpui::{div, prelude::*, px, AnyElement, App, ClickEvent, ElementId, SharedString, Window};

pub struct Activity;

impl Activity {
    /// A failed tool call or test turns the row amber.
    fn failed(entries: &[ChatEntry]) -> bool {
        entries.iter().any(|entry| {
            entry
                .widget
                .as_ref()
                .is_some_and(|widget| match widget.kind {
                    WidgetKind::ToolCall => {
                        matches!(widget.data.get("ok"), Some(serde_json::Value::Bool(false)))
                    }
                    WidgetKind::TestResult => widget.text("status") == "failed",
                    _ => false,
                })
        })
    }
}

impl ChatWidget for Activity {
    fn kind(&self) -> &'static str {
        kinds::ACTIVITY
    }

    fn render(
        &self,
        entry: &ChatEntry,
        ctx: &WidgetCx,
        window: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let Some(activity) = entry.activity.as_ref() else {
            return div().into_any_element();
        };
        let base = theme().base;
        let open = ctx.is_expanded(&entry.key);
        let tone = if Self::failed(&activity.entries) {
            base.amber
        } else if activity.live {
            base.text
        } else {
            base.faint
        };
        let key = entry.key.clone();
        let toggle = ctx.actions.toggle.clone();
        // The clock entity owns the once-a-second repaint; the row itself is
        // rebuilt only when the chat changes.
        let duration = ctx
            .clocks
            .get(&entry.key)
            .cloned()
            .map(|clock| clock.into_any_element());
        let head = div()
            .id(ElementId::Name(SharedString::from(format!(
                "activity-{key}"
            ))))
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(6.))
            .py(px(2.))
            .rounded(px(4.))
            .cursor_pointer()
            .hover(move |el| el.bg(color(base.panel_2)))
            .text_size(text::control())
            .text_color(color(tone))
            .child(
                div()
                    .flex_none()
                    .w(px(10.))
                    .text_color(color(base.faint))
                    .child(if open { "▾" } else { "▸" }),
            )
            .child(
                div()
                    .min_w_0()
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_ellipsis()
                    .child(activity.label.clone()),
            )
            .child(Count::new(activity.events.max(0) as usize))
            .children(duration)
            .on_click(move |_: &ClickEvent, window, cx| toggle(&key, window, cx));

        let nested = ctx.nested();
        div()
            .flex_1()
            .min_w_0()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(head)
            .when(open, |el| {
                el.child(
                    div()
                        .ml(px(10.))
                        .pl(px(12.))
                        .border_l_1()
                        .border_color(color(base.line))
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .children(
                            activity
                                .entries
                                .iter()
                                .map(|child| nested.render(child, window, cx)),
                        ),
                )
            })
            .into_any_element()
    }
}
