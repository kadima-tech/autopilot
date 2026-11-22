//! The Breakouts tab: the project's PM threads and breakouts, a search and
//! status chips over them, and New breakout as a dialog.

use super::{Busy, PlanningScreen};
use autopilot_kit::cards::{self, hint, row, title};
use autopilot_kit::screen::{section_head, tab_body};
use autopilot_shared::planning::{
    breakout_filter_count, filter_breakouts, BreakoutFilter, BreakoutState,
};
use autopilot_shared::present::{contains_needle, now_seconds, relative_time};
use autopilot_ui::{hint_text, Banner, Button, Chip, Count, Dialog, Field, Pill, Tag};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, Focusable, KeyDownEvent, SharedString,
    Window,
};

const NEW_BREAKOUT_HINT: &str = "A breakout is a second conversation inside this project, with its own agent and narrower tools. Findings return to this PM thread as notes, a summary or pending ticket proposals; nothing is created or started automatically.";

impl PlanningScreen {
    /// New breakout opens from a PM thread only (no nested breakouts).
    pub(super) fn can_open_breakout(&self) -> bool {
        self.chat
            .as_ref()
            .is_some_and(|(c, _)| !c.is_breakout() && !c.is_external())
    }

    pub(super) fn show_breakout_dialog(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.can_open_breakout() {
            return;
        }
        self.breakout_dialog = true;
        self.write_error = None;
        window.focus(&self.breakout_title.read(cx).focus_handle(cx));
        cx.notify();
    }

    fn close_breakout_dialog(&mut self, cx: &mut Context<Self>) {
        if self.busy == Some(Busy::Breakout) {
            return;
        }
        self.breakout_dialog = false;
        self.write_error = None;
        cx.notify();
    }

    /// New breakout, rendered last in the screen so it covers it.
    pub(super) fn render_breakout_dialog(&self, cx: &mut Context<Self>) -> Option<AnyElement> {
        if !self.breakout_dialog {
            return None;
        }
        let pending = self.busy == Some(Busy::Breakout);
        let mut dialog = Dialog::new("planning-new-breakout", "New breakout")
            .child(hint_text(NEW_BREAKOUT_HINT))
            .child(Field::new("Title", self.breakout_title.clone()))
            .child(Field::new(
                "Problem to focus on",
                self.breakout_problem.clone(),
            ))
            .children(self.write_error.clone().map(Banner::error));
        if !pending {
            dialog = dialog.on_close(
                cx.listener(|this, _: &ClickEvent, _, cx| this.close_breakout_dialog(cx)),
            );
        }
        let dialog = dialog
            .footer(
                Button::new("breakout-cancel", "Cancel")
                    .disabled(pending)
                    .on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.close_breakout_dialog(cx)),
                    ),
            )
            .footer(
                Button::new("breakout-open", "Open breakout")
                    .primary()
                    .pending(pending)
                    .pending_label("Opening…")
                    .disabled(self.busy.is_some() && !pending)
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.open_breakout(cx))),
            );
        Some(
            div()
                .on_key_down(cx.listener(|this, event: &KeyDownEvent, _, cx| {
                    if event.keystroke.key == "escape" {
                        cx.stop_propagation();
                        this.close_breakout_dialog(cx);
                    }
                }))
                .child(dialog)
                .into_any_element(),
        )
    }

    pub(super) fn render_breakouts(&self, cx: &mut Context<Self>) -> AnyElement {
        let open = self.chat.as_ref().map(|(c, _)| c.clone());
        let breakouts = self
            .overview
            .as_ref()
            .map(|o| o.breakouts.clone())
            .unwrap_or_default();
        let query = self.breakout_search.read(cx).text().to_owned();
        let needle = query.trim().to_lowercase();
        let filter = self.breakout_filter;

        let parent = open
            .as_ref()
            .filter(|c| c.is_breakout())
            .and_then(|c| breakouts.iter().find(|b| b.conversation_id == c.id))
            .map(|b| b.parent_conversation_id.clone());
        let action = match parent {
            Some(parent) => Some(
                Button::new("breakouts-back", "Back to PM thread")
                    .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                        this.open_conversation(parent.clone(), cx)
                    }))
                    .into_any_element(),
            ),
            None if self.can_open_breakout() => Some(
                Button::new("breakouts-new", "+ New breakout")
                    .primary()
                    .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                        this.show_breakout_dialog(window, cx)
                    }))
                    .into_any_element(),
            ),
            None => None,
        };
        let head = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .child(section_head("Conversations and breakouts", None))
                    .child(hint(
                        "Every PM thread and focused breakout in this project. Each breakout links back to the PM thread that opened it.",
                    )),
            )
            .child(div().flex_1())
            .child(div().w(px(260.)).flex_none().child(self.breakout_search.clone()))
            .children(action);
        let chips = div().flex().items_center().gap(px(6.)).children(
            BreakoutFilter::CHIPS.into_iter().map(|chip| {
                Chip::new(chip.label())
                    .count(breakout_filter_count(&breakouts, &query, chip))
                    .active(chip == filter)
                    .on_click(
                        SharedString::from(format!("breakouts-filter-{}", chip.key())),
                        cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.breakout_filter = chip;
                            cx.notify();
                        }),
                    )
            }),
        );
        let mut body = tab_body("planning-breakouts").child(head);

        // The search covers the PM threads too; the status chips are the
        // breakouts' own.
        let threads: Vec<_> = self
            .conversations()
            .iter()
            .filter(|c| !c.is_breakout() && contains_needle(&[&c.title], &needle))
            .cloned()
            .collect();
        let now = now_seconds();
        body = body
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .pt(px(6.))
                    .child(section_head("Conversations", None))
                    .child(Count::new(threads.len()))
                    .child(div().flex_1())
                    .child(
                        Button::new("planning-new-thread", "+ New conversation")
                            .pending(self.creating)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| this.create(cx))),
                    ),
            )
            .children(threads.into_iter().map(|thread| {
                let selected = open.as_ref().is_some_and(|c| c.id == thread.id);
                let id = thread.id.clone();
                row()
                    .py(px(4.))
                    .child(Tag::new(if thread.is_external() {
                        "External agents"
                    } else {
                        "Project manager"
                    }))
                    .child(title(thread.title.clone()))
                    .child(hint(relative_time(&thread.updated_at, now)))
                    .child(div().flex_1())
                    .child(if selected {
                        Pill::new("running", "Open").into_any_element()
                    } else {
                        Button::new(SharedString::from(format!("thread-{id}")), "Open")
                            .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                this.open_conversation(id.clone(), cx)
                            }))
                            .into_any_element()
                    })
            }));

        let shown = filter_breakouts(&breakouts, &query, filter);
        body = body.child(
            div()
                .flex()
                .items_center()
                .gap(px(8.))
                .pt(px(6.))
                .child(section_head("Breakouts", None))
                .child(Count::new(shown.len()))
                .child(div().flex_1())
                .child(chips),
        );
        if breakouts.is_empty() {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(cards::dim("No breakouts yet."))
                    .child(hint(
                        "Open one from a PM conversation when a problem needs focused work without derailing the overview.",
                    )),
            );
        } else if shown.is_empty() {
            let state = match filter {
                BreakoutFilter::All => String::new(),
                chip => format!("{} ", chip.label().to_lowercase()),
            };
            let search = if needle.is_empty() {
                String::new()
            } else {
                format!(" “{}”", query.trim())
            };
            body = body.child(cards::dim(format!("No {state}breakouts match{search}.")));
        } else {
            body = body.children(shown.into_iter().map(|b| {
                let id = b.conversation_id.clone();
                let current = open.as_ref().is_some_and(|c| c.id == id);
                let button = Button::new(
                    SharedString::from(format!("breakout-{id}")),
                    if current { "Showing" } else { "Open breakout" },
                )
                .disabled(current)
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open_conversation(id.clone(), cx)
                }));
                div().flex().child(super::breakout_card(
                    &b.title,
                    &b.problem,
                    BreakoutState::parse(&b.status),
                    b.summary.as_deref().unwrap_or(""),
                    &b.parent_conversation_title,
                    Some(button.into_any_element()),
                ))
            }));
        }
        body.into_any_element()
    }
}
