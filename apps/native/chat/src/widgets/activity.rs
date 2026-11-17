//! A folded burst of work: a tray holding one group that opens into what
//! the agent did, each entry a level down.

use super::{meta, summary_text};
use crate::registry::{kinds, ChatWidget, WidgetCx};
use autopilot_shared::chat::{activity_failed, group_title, ChatEntry};
use autopilot_ui::disclosure::nested;
use autopilot_ui::theme::{color, theme};
use autopilot_ui::Disclosure;
use gpui::{div, prelude::*, px, AnyElement, App, ElementId, SharedString, Window};

pub struct Activity;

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
        let tone = if activity_failed(&activity.entries) {
            base.amber
        } else if activity.live {
            base.text
        } else {
            base.dim
        };
        let key = entry.key.clone();
        let toggle = ctx.actions.toggle.clone();
        // The clock entity owns the once-a-second repaint; the row itself is
        // rebuilt only when the chat changes.
        let duration = ctx.clocks.get(&entry.key).cloned().map(meta);
        let summary = div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(10.))
            .child(summary_text(group_title(activity)))
            .children(duration);
        let child_ctx = ctx.nested();
        let group = Disclosure::new(
            ElementId::Name(SharedString::from(format!("activity-{key}"))),
            summary,
        )
        .open(open)
        .tone(tone)
        .on_toggle(move |_, window, cx| toggle(&key, window, cx))
        .children(
            activity
                .entries
                .iter()
                .map(|child| nested(child_ctx.render(child, window, cx))),
        );
        if ctx.nested {
            return div().flex_1().min_w_0().child(group).into_any_element();
        }
        div()
            .flex_1()
            .min_w_0()
            .px(px(10.))
            .py(px(8.))
            .rounded(theme().radius())
            .bg(color(base.panel_2))
            .child(group)
            .into_any_element()
    }
}
