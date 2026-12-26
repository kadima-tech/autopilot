use super::{Busy, PlanningScreen};
use autopilot_kit::cards::{self, hint};
use autopilot_kit::update_pm::{UpdatePm, UpdatePmEvent};
use autopilot_kit::screen::{self, filter_row, section_head, tab_body};
use autopilot_shared::planning::{
    breakout_filter_count, filter_breakouts, BreakoutFilter, BreakoutState,
};
use autopilot_ui::{
    hint_text, Banner, Button, ChoiceBuilder, Count, Dialog, Field, Segmented, Tag,
};
use gpui::{
    div, prelude::*, px, AnyElement, ClickEvent, Context, Focusable, SharedString,
    Window,
};

const NEW_BREAKOUT_HINT: &str = "A breakout is a second conversation inside this project, with its own agent and narrower tools. Findings return to this PM thread as notes, a summary or pending ticket proposals; nothing is created or started automatically.";

const UPDATE_HINT: &str = "The project manager gets this in its conversation and acts on it. The breakout stays open unless you close it.";
const UPDATE_AND_CLOSE: &str = "Update and close";

impl PlanningScreen {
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
        Some(dialog.into_any_element())
    }

    pub(super) fn show_update_pm(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let dialog = cx.new(|cx| UpdatePm::new(UPDATE_HINT, Some(UPDATE_AND_CLOSE), window, cx));
        let events = cx.subscribe(&dialog, |this, _, event: &UpdatePmEvent, cx| match event {
            UpdatePmEvent::Send { text, request_key, close } => this.send_breakout_update(text.clone(), request_key.clone(), *close, cx),
            UpdatePmEvent::Cancel => {
                this.update_pm = None;
                cx.notify();
            }
        });
        self.update_pm = Some((dialog, events));
        cx.notify();
    }

    fn send_breakout_update(&mut self, summary: String, request_key: String, close: bool, cx: &mut Context<Self>) {
        let Some(id) = self.open_breakout_record().map(|breakout| breakout.id) else { return };
        screen::fetch(
            &self.client,
            cx,
            move |client| client.planning_breakout_update(&id, &summary, close, &request_key),
            |this, result, cx| match result {
                Ok(_) => {
                    this.update_pm = None;
                    this.load(cx);
                }
                Err(error) => {
                    if let Some((dialog, _)) = &this.update_pm {
                        dialog.update(cx, |dialog, cx| dialog.failed(error.message(), cx));
                    }
                }
            },
        );
    }

    pub(super) fn render_breakouts(&self, cx: &mut Context<Self>) -> AnyElement {
        let breakouts = self
            .overview
            .as_ref()
            .map(|o| o.breakouts.clone())
            .unwrap_or_default();
        let query = self.breakout_search.read(cx).text().to_owned();
        let needle = query.trim().to_lowercase();
        let filter = self.breakout_filter;
        let shown = filter_breakouts(&breakouts, &query, filter);

        let action = self.can_open_breakout().then(|| {
            Button::new("breakouts-new", "+ New breakout")
                .on_click(cx.listener(|this, _: &ClickEvent, window, cx| {
                    this.show_breakout_dialog(window, cx)
                }))
                .into_any_element()
        });
        let head = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(section_head("Breakouts", None))
            .child(Tag::new("Focused work"))
            .child(Count::new(breakout_filter_count(
                &breakouts,
                "",
                BreakoutFilter::Only(BreakoutState::Open),
            )))
            .child(hint(
                "Work one problem away from the PM thread, then return the findings.",
            ))
            .child(div().flex_1())
            .children(action);
        let chips = BreakoutFilter::CHIPS;
        let status = Segmented::new("breakouts-filter")
            .items(chips.iter().map(|chip| {
                format!(
                    "{} {}",
                    chip.label(),
                    breakout_filter_count(&breakouts, &query, *chip)
                )
            }))
            .selected(chips.iter().position(|chip| *chip == filter).unwrap_or(0))
            .on_select(cx.listener(move |this, ix: &usize, _, cx| {
                if let Some(chip) = chips.get(*ix) {
                    this.breakout_filter = *chip;
                    cx.notify();
                }
            }));
        let mut body = tab_body("planning-breakouts")
            .child(head)
            .child(filter_row(self.breakout_search.clone(), status));
        if breakouts.is_empty() {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .child(cards::dim("No breakouts yet."))
                    .child(hint(
                        "Open one when a problem needs focused work without derailing the PM thread.",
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
                format!(" match “{}”", query.trim())
            };
            body = body.child(cards::dim(format!("No {state}breakouts{search}.")));
        } else {
            body = body.children(shown.into_iter().map(|b| {
                let id = b.conversation_id.clone();
                let button = Button::new(
                    SharedString::from(format!("breakout-{id}")),
                    "Open breakout",
                )
                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                    this.open_conversation(id.clone(), cx)
                }));
                div().flex().child(super::breakout_card(
                    &b.title,
                    &b.problem,
                    BreakoutState::parse(&b.status),
                    b.summary.as_deref().unwrap_or(""),
                    false,
                    &b.parent_conversation_title,
                    Some(button.into_any_element()),
                ))
            }));
        }
        body.into_any_element()
    }
}
