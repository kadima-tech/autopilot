//! The Planning screen's tabs besides the conversation (History,
//! Breakouts, Notes, Board, Plan) and the active-work panel. Each reads the
//! same endpoint as its web counterpart.

use super::{Busy, PlanningScreen};
use autopilot_kit::cards::{self, card, hint, row, title};
use autopilot_kit::screen::{section_head, tab_body, ScreenEvent};
use autopilot_shared::planning::{active_work, history_entry, PlanningTab};
use autopilot_shared::present::{now_seconds, plural, relative_time, status_label};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{markdown, Button, Count, EmptyNote, Panel, Pill, Tag};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, SharedString};

pub(super) fn note(text_: impl Into<SharedString>) -> AnyElement {
    EmptyNote::new(text_).into_any_element()
}

impl PlanningScreen {
    pub(super) fn render_history(&self, cx: &mut Context<Self>) -> AnyElement {
        let mut body = tab_body("planning-history");
        if self.chat.is_none() {
            return body
                .child(note("Open a conversation to see its history."))
                .into_any_element();
        }
        let now = now_seconds();
        let tasks: Vec<(String, String)> = self
            .tasks
            .value
            .iter()
            .flatten()
            .map(|task| (task.id.clone(), task.title.clone()))
            .collect();
        let mut controls = Vec::new();
        if self.history_before.is_some() {
            controls.push(
                Button::new("history-latest", "Back to latest")
                    .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                        this.history_before = None;
                        this.load_history(cx);
                    }))
                    .into_any_element(),
            );
        }
        if let Some(detail) = &self.history.value {
            if detail.has_more_events {
                let first = detail.events.first().map(|e| e.seq);
                controls.push(
                    Button::new("history-earlier", "Earlier history")
                        .pending(self.history.loading)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.history_before = first;
                            this.load_history(cx);
                        }))
                        .into_any_element(),
                );
            }
        }
        if !controls.is_empty() {
            body = body.child(div().flex().gap(px(6.)).children(controls));
        }
        let Some(detail) = &self.history.value else {
            return body
                .child(note(match &self.history.error {
                    Some(error) => format!("Could not load the history: {error}"),
                    None => "Loading history…".to_owned(),
                }))
                .into_any_element();
        };
        let entries: Vec<AnyElement> = detail
            .events
            .iter()
            .filter_map(|event| {
                let entry = history_entry(event, &detail.actions, &tasks)?;
                Some(
                    div()
                        .flex()
                        .gap(px(12.))
                        .py(px(6.))
                        .border_b_1()
                        .border_color(color(theme().base.line_soft))
                        .child(
                            div()
                                .flex_1()
                                .min_w_0()
                                .flex()
                                .flex_col()
                                .gap(px(2.))
                                .child(title(entry.title))
                                .when(!entry.description.is_empty(), |el| {
                                    el.child(cards::dim(entry.description))
                                }),
                        )
                        .child(hint(relative_time(&event.created_at, now)))
                        .into_any_element(),
                )
            })
            .collect();
        if entries.is_empty() {
            body = body.child(note(
                "The PM’s decisions, plan updates and project changes will appear here.",
            ));
        }
        body.children(entries)
            .when_some(self.history.error.clone(), |el, error| {
                el.child(hint(format!("Could not refresh the history: {error}")))
            })
            .into_any_element()
    }

    pub(super) fn render_notes(&self, cx: &mut Context<Self>) -> AnyElement {
        if !self.note_open.key.is_empty() {
            return self.render_note_editor(cx);
        }
        let refining = self.busy == Some(Busy::Refinement);
        let refinable: Vec<String> = self
            .notes
            .value
            .iter()
            .flatten()
            .filter(|n| matches!(n.status.as_str(), "raw" | "shaping"))
            .map(|n| n.id.clone())
            .collect();
        let head = div()
            .flex()
            .items_center()
            .gap(px(8.))
            .child(section_head("Notes", None))
            .child(Tag::new("Rough notes"))
            .when_some(self.notes.value.as_ref(), |el, notes| {
                el.child(Count::new(notes.iter().filter(|n| n.is_open()).count()))
            })
            .child(hint("Capture an idea before it becomes a ticket."))
            .child(div().flex_1())
            .when(refinable.len() > 1, |el| {
                let ids = refinable.clone();
                el.child(
                    Button::new("notes-refine-all", format!("Refine all {}", ids.len()))
                        .pending(refining)
                        .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                            this.start_refinement(ids.clone(), cx)
                        })),
                )
            });
        let body = tab_body("planning-notes").child(head);
        let Some(notes) = &self.notes.value else {
            return body
                .child(note(match &self.notes.error {
                    Some(error) => format!("Could not load notes: {error}"),
                    None => "Loading notes…".to_owned(),
                }))
                .into_any_element();
        };
        let open: Vec<_> = notes.iter().filter(|n| n.is_open()).collect();
        let closed = notes.len() - open.len();
        let now = now_seconds();
        body.when(open.is_empty(), |el| {
            el.child(note(
                "No notes yet. Capture rough ideas here before they become tickets.",
            ))
        })
        .children(open.into_iter().map(|n| {
            let id = n.id.clone();
            let open_id = n.id.clone();
            card()
                .flex_none()
                .child(
                    row()
                        .child(title(n.heading()))
                        .child(Tag::new(match n.status.as_str() {
                            "raw" => "Raw".to_owned(),
                            "shaping" => "Shaping".to_owned(),
                            "promoted" => "Ticketed".to_owned(),
                            other => other.to_owned(),
                        }))
                        .child(div().flex_1())
                        .child(hint(relative_time(&n.updated_at, now)))
                        .child(
                            Button::new(SharedString::from(format!("open-{open_id}")), "Open")
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.open_note(open_id.clone(), cx)
                                })),
                        )
                        .child(
                            Button::new(SharedString::from(format!("refine-{id}")), "Refine")
                                .pending(refining)
                                .on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
                                    this.start_refinement(vec![id.clone()], cx)
                                })),
                        ),
                )
                .when(!n.excerpt.trim().is_empty(), |el| {
                    el.child(cards::dim(n.excerpt.trim().to_owned()))
                })
                .children(n.produced_tickets.iter().map(|ticket| {
                    hint(format!(
                        "→ {} · {}",
                        ticket.title,
                        ticket.status.replace('_', " ")
                    ))
                }))
        }))
        .when(closed > 0, |el| {
            el.child(hint(format!(
                "{closed} archived or dismissed note{} are not listed in the native app.",
                plural(closed)
            )))
        })
        .into_any_element()
    }

    pub(super) fn render_plan(&self, cx: &mut Context<Self>) -> AnyElement {
        let plan = self.overview.as_ref().and_then(|o| o.plan.clone());
        let now = now_seconds();
        tab_body("planning-plan")
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(section_head("Current plan", None))
                    .child(div().flex_1())
                    .when_some(plan.as_ref(), |el, plan| {
                        el.child(hint(format!(
                            "Updated {}",
                            relative_time(&plan.updated_at, now)
                        )))
                    }),
            )
            .child(match plan.filter(|p| !p.body.trim().is_empty()) {
                Some(plan) => div()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .line_height(px(19.))
                    .text_size(text::body())
                    .children(markdown::render(&plan.body, "planning-plan", &self.links))
                    .into_any_element(),
                None => cards::dim(
                    "Discuss the project’s goals and priorities with the PM to build a shared plan. It will stay up to date here as you decide what comes next.",
                )
                .into_any_element(),
            })
            .when(self.chat.is_some(), |el| {
                el.child(
                    div().flex().pt(px(4.)).child(
                        Button::new("plan-discuss", "Discuss in Conversation").on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.set_tab(PlanningTab::Conversation, cx)
                            }),
                        ),
                    ),
                )
            })
            .into_any_element()
    }

    /// The right-hand panel: the project's work in progress or waiting for a
    /// review or merge, each with a way into Engineering.
    pub(super) fn render_active_work(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let list = self
            .project
            .as_deref()
            .map(|project| active_work(&self.workstreams, project))
            .unwrap_or_default();
        let count = list.len();
        let rows: Vec<AnyElement> = list
            .into_iter()
            .map(|ws| {
                let id = ws.id.clone();
                card()
                    .flex_none()
                    .child(div().flex().child(Pill::new(
                        ws.status.clone(),
                        status_label(&ws.status).to_owned(),
                    )))
                    .child(title(ws.title.clone()))
                    .children(ws.attentions.iter().map(|attention| {
                        div()
                            .text_size(text::small())
                            .text_color(color(base.amber))
                            .child(attention.title.clone())
                    }))
                    .child(
                        div().flex().child(
                            Button::new(
                                SharedString::from(format!("open-eng-{id}")),
                                "Open Engineering ›",
                            )
                            .on_click(cx.listener(
                                move |_, _: &ClickEvent, _, cx| {
                                    cx.emit(ScreenEvent::OpenWorkstream(id.clone()))
                                },
                            )),
                        ),
                    )
                    .into_any_element()
            })
            .collect();
        Panel::new()
            .w(px(300.))
            .flex_none()
            .h_full()
            .border_l_1()
            .child(
                div()
                    .flex_none()
                    .flex()
                    .flex_col()
                    .gap(px(2.))
                    .px(px(14.))
                    .py(px(12.))
                    .border_b_1()
                    .border_color(color(base.line))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap(px(8.))
                            .child(section_head("Active work", None))
                            .child(Count::new(count)),
                    )
                    .child(hint("Running, or ready for review or merge.")),
            )
            .child(
                div()
                    .id("planning-active-work")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(8.))
                    .p(px(12.))
                    .when(rows.is_empty(), |el| {
                        el.child(hint(
                            "Nothing is in progress or waiting for review. Completed work is on the Board.",
                        ))
                    })
                    .children(rows),
            )
            .into_any_element()
    }
}
