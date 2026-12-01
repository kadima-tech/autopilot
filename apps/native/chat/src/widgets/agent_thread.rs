//! `agent.thread`: an agent-to-agent exchange as a main conversation shows
//! it. Closed, it is one line naming the two agents and where the exchange
//! stands; opened, the thread between them under a header that says it is
//! agent-to-agent, each message under the name of the agent that wrote it.

use super::{meta, summary_text};
use crate::registry::{ChatWidget, WidgetCx};
use autopilot_shared::agent_thread::{
    self, messages, parties, speaker, state, state_tone, thread_view, AgentThreadRole, AGENT_THREAD_HEADER, AGENT_THREAD_NOTE,
};
use autopilot_shared::chat::ChatEntry;
use autopilot_ui::markdown;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{role_label, Disclosure, Tag};
use gpui::{div, prelude::*, px, AnyElement, App, ElementId, FontWeight, SharedString, Window};

pub struct AgentThread;

impl ChatWidget for AgentThread {
    fn kind(&self) -> &'static str {
        "agent.thread"
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let Some(view) = thread_view(entry) else {
            return div().into_any_element();
        };
        let base = theme().base;
        let open = ctx.is_expanded(&entry.key);
        let key = entry.key.clone();
        let toggle = ctx.actions.toggle.clone();
        let summary = div()
            .min_w_0()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(Tag::new("Agent-to-agent"))
            .child(summary_text(agent_thread::line(&view)))
            .child(
                meta(state(view.status))
                    .text_color(color(theme().tone(state_tone(view.status)))),
            );
        let mut thread = Disclosure::new(
            ElementId::Name(SharedString::from(format!("agent-thread-{key}"))),
            summary,
        )
        .open(open)
        .on_toggle(move |_, window, cx| toggle(&key, window, cx));
        if open {
            let header = div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .pb(px(8.))
                .border_b_1()
                .border_color(color(base.line))
                .child(
                    div()
                        .text_size(text::control())
                        .font_weight(FontWeight::SEMIBOLD)
                        .text_color(color(base.text))
                        .child(AGENT_THREAD_HEADER),
                )
                .child(div().text_size(text::control()).text_color(color(base.dim)).child(parties(&view)))
                .child(div().text_size(text::small()).text_color(color(base.faint)).child(AGENT_THREAD_NOTE));
            let mut body = div().flex().flex_col().gap(px(10.)).pt(px(8.)).child(header);
            for (ix, (message, current)) in messages(&view).enumerate() {
                let id = format!("{}-thread-{ix}", entry.key);
                let reply = message.role == AgentThreadRole::Reply;
                let panel = div()
                    .w_full()
                    .min_w_0()
                    .px(px(12.))
                    .py(px(8.))
                    .rounded(theme().radius())
                    .bg(color(if reply { base.panel_3 } else { base.panel_2 }))
                    .border_1()
                    .border_color(color(if message.failed { base.amber } else if current { base.accent_dim } else { base.line }))
                    .flex()
                    .flex_col()
                    .gap(px(6.))
                    .line_height(px(19.))
                    .children(markdown::render_message(&message.text, &id, &entry.key, ctx.links, None));
                body = body.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .opacity(if current { 1. } else { 0.7 })
                        .child(role_label(speaker(message)))
                        .child(panel),
                );
            }
            thread = thread.child(body);
        }
        div()
            .flex_1()
            .min_w_0()
            .px(px(10.))
            .py(px(6.))
            .rounded(theme().radius())
            .border_1()
            .border_color(color(base.line))
            .child(thread)
            .into_any_element()
    }
}
