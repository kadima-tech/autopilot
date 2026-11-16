//! The Planning screen's header: the project and conversation pickers, the
//! autonomy policy and the tabs, and the note when there is no conversation.

use super::{Busy, PlanningScreen};
use autopilot_kit::screen::header;
use autopilot_shared::planning::{PlanningTab, AUTONOMY};
use autopilot_ui::prelude::*;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{Button, EmptyNote, Segmented, Tabs, Tag};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, Focusable};

impl PlanningScreen {
    pub(super) fn render_header(&self, cx: &mut Context<Self>) -> AnyElement {
        let conversation = self.chat.as_ref().map(|(c, _)| c);
        let breakout = conversation.and_then(|conversation| {
            self.overview
                .iter()
                .flat_map(|o| &o.breakouts)
                .find(|b| b.conversation_id == conversation.id)
                .cloned()
        });
        let kind = match conversation.map(|c| c.kind.as_str()) {
            Some("breakout") => "Breakout",
            Some("mcp") => "External agents",
            _ => "Project manager",
        };
        let is_pm = conversation.is_none_or(|c| !c.is_breakout() && !c.is_external());

        let mut actions = Vec::new();
        if let Some(parent) = breakout.as_ref().map(|b| b.parent_conversation_id.clone()) {
            actions.push(
                Button::new("planning-back", "← PM thread")
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.open_conversation(parent.clone(), cx)
                    }))
                    .into_any_element(),
            );
        } else if conversation.is_some() && is_pm {
            actions.push(
                Button::new("planning-breakout", "+ Breakout")
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.set_tab(PlanningTab::Breakouts, cx);
                        window.focus(&this.breakout_title.read(cx).focus_handle(cx));
                    }))
                    .into_any_element(),
            );
        }
        actions.push(
            Button::new(
                "planning-context",
                if self.context_hidden {
                    "Show context"
                } else {
                    "Hide context"
                },
            )
            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.toggle_context(cx)))
            .into_any_element(),
        );
        let autonomy = self.overview.as_ref().and_then(|o| o.autonomy());
        let saving = self.busy == Some(Busy::Autonomy);
        let sub = div()
            .child(Tag::new(kind))
            .child(self.project_name())
            .when(is_pm && self.overview.is_some(), |el| {
                let selected = AUTONOMY.iter().position(|(key, _)| Some(*key) == autonomy);
                let mut policy = Segmented::new("planning-autonomy")
                    .items(AUTONOMY.iter().map(|(_, label)| *label))
                    .on_select(cx.listener(|this, ix: &usize, _, cx| {
                        if let Some((key, _)) = AUTONOMY.get(*ix) {
                            this.set_autonomy(key, cx);
                        }
                    }));
                if let Some(ix) = selected {
                    policy = policy.selected(ix);
                }
                el.child(policy).when(saving, |el| el.child("Saving…"))
            })
            .when_some(breakout.as_ref(), |el, b| {
                el.child(format!(
                    "Linked from {}",
                    if b.parent_conversation_title.is_empty() {
                        "the PM thread"
                    } else {
                        &b.parent_conversation_title
                    }
                ))
            });

        let tabs = Tabs::new("planning-tabs")
            .scrollable(self.tabs_scroll.clone())
            .items(
                self.tabs
                    .iter()
                    .map(|tab| tab.label().to_owned())
                    .chain(self.others.titles()),
            )
            .keyboard_focus(self.tab_focus.clone())
            .selected(match self.others.selected() {
                Some(ix) => self.tabs.len() + ix,
                None => self.tabs.iter().position(|tab| *tab == self.tab).unwrap_or(0),
            })
            .on_select(cx.listener(|this, ix: &usize, window, cx| {
                match this.tabs.get(*ix).copied() {
                    Some(tab) => this.set_tab(tab, cx),
                    None => {
                        this.others.open(*ix - this.tabs.len(), window, cx);
                        cx.notify();
                    }
                }
            }));
        let below = div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .when_some(breakout.as_ref(), |el, b| {
                el.child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .text_size(text::control())
                        .text_color(color(theme().base.dim))
                        .child(format!("Problem: {}", b.problem))
                        .when(b.status == "returned", |el| {
                            el.child(
                                div()
                                    .text_color(color(theme().base.green))
                                    .child("Findings returned to the PM thread"),
                            )
                        }),
                )
            })
            .child(div().mb(px(-12.)).child(tabs))
            .into_any_element();
        let title = conversation
            .map(|c| c.title.clone())
            .unwrap_or_else(|| "Project manager".to_owned());
        header(title, sub, actions, Some(below)).into_any_element()
    }

    /// The Conversation tab with no conversation yet.
    pub(super) fn render_no_conversation(&self, cx: &mut Context<Self>) -> AnyElement {
        let text = if self.loading || self.overview.is_none() {
            match &self.error {
                Some(error) => format!("Could not load conversations: {error}"),
                None => "Loading conversations…".to_owned(),
            }
        } else {
            "No PM conversation in this project yet.".to_owned()
        };
        div()
            .flex_1()
            .flex()
            .flex_col()
            .items_center()
            .justify_center()
            .gap(px(10.))
            .child(EmptyNote::new(text))
            .when(self.overview.is_some(), |el| {
                el.child(
                    Button::new("planning-new", "Start a PM conversation")
                        .primary()
                        .pending(self.creating)
                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.create(cx))),
                )
            })
            .into_any_element()
    }
}
