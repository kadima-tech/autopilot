//! The Planning screen's tabs besides the conversation (History,
//! Breakouts, Notes, Board, Plan) and the active-work panel. Each reads the
//! same endpoint as its web counterpart.

use super::{Busy, PlanningScreen};
use crate::cards::{self, card, hint, row, title};
use crate::screen::{section_head, tab_body, ScreenEvent};
use autopilot_shared::design::{board_columns, workstream_tone};
use autopilot_shared::planning::{active_work, history_entry, PlanningTab};
use autopilot_shared::present::{now_seconds, relative_time, status_label, Tone};
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{markdown, Button, Count, DotTone, EmptyNote, Panel, Pill, StatusDot, Tag};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, SharedString};

fn dot(tone: Tone) -> DotTone {
    match tone {
        Tone::Green => DotTone::Live,
        Tone::Red => DotTone::Error,
        Tone::Amber => DotTone::Warning,
        Tone::Accent => DotTone::Accent,
        _ => DotTone::Idle,
    }
}

fn note(text_: impl Into<SharedString>) -> AnyElement {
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

    pub(super) fn render_breakouts(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let open = self.chat.as_ref().map(|(c, _)| c.clone());
        let in_breakout = open.as_ref().is_some_and(|c| c.is_breakout());
        let breakouts = self
            .overview
            .as_ref()
            .map(|o| o.breakouts.clone())
            .unwrap_or_default();
        let mut body = tab_body("planning-breakouts").child(
            div()
                .flex()
                .flex_col()
                .gap(px(2.))
                .child(section_head("Breakouts", None))
                .child(hint(
                    "Focused conversations in this project. Each breakout links back to the PM thread that opened it.",
                )),
        );

        let parent = in_breakout
            .then(|| {
                breakouts
                    .iter()
                    .find(|b| Some(&b.conversation_id) == open.as_ref().map(|c| &c.id))
                    .map(|b| b.parent_conversation_id.clone())
            })
            .flatten();
        if let Some(parent) = parent {
            body = body.child(div().flex().child(
                Button::new("breakouts-back", "Back to PM thread").on_click(cx.listener(
                    move |this, _: &ClickEvent, _, cx| this.open_conversation(parent.clone(), cx),
                )),
            ));
        } else if open
            .as_ref()
            .is_some_and(|c| !c.is_breakout() && !c.is_external())
        {
            let pending = self.busy == Some(Busy::Breakout);
            body = body.child(
                card().flex_none()
                    .child(title("New breakout"))
                    .child(hint(
                        "A breakout is a second conversation inside this project. It has its own agent with narrower tools, and it links back to this PM thread.",
                    ))
                    .child(div().text_color(color(base.dim)).child("Title"))
                    .child(self.breakout_title.clone())
                    .child(div().text_color(color(base.dim)).child("Problem to focus on"))
                    .child(self.breakout_problem.clone())
                    .child(hint(
                        "One breakout per problem. Findings return as notes, a summary or pending ticket proposals; nothing is created or started automatically.",
                    ))
                    .child(
                        div().flex().child(
                            Button::new("breakout-open", "Open breakout")
                                .primary()
                                .pending(pending)
                                .pending_label("Opening…")
                                .disabled(self.busy.is_some() && !pending)
                                .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                    this.open_breakout(cx)
                                })),
                        ),
                    ),
            );
        }

        let threads: Vec<_> = self
            .conversations()
            .iter()
            .filter(|c| !c.is_breakout())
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

        if breakouts.is_empty() {
            body = body.child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(4.))
                    .pt(px(6.))
                    .child(cards::dim("No breakouts yet."))
                    .child(hint(
                        "Open one from a PM conversation when a problem needs focused work without derailing the overview.",
                    )),
            );
        } else {
            body = body.children(breakouts.into_iter().map(|b| {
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
                    b.status == "returned",
                    b.summary.as_deref().unwrap_or(""),
                    &b.parent_conversation_title,
                    Some(button.into_any_element()),
                ))
            }));
        }
        body.into_any_element()
    }

    pub(super) fn render_notes(&self, cx: &mut Context<Self>) -> AnyElement {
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
            .child(
                Button::new("notes-web", "Write and refine in web").on_click(
                    cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(ScreenEvent::OpenInWeb)),
                ),
            );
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
                        .child(hint(relative_time(&n.updated_at, now))),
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
                "{closed} archived or dismissed note{} are listed in web.",
                if closed == 1 { "" } else { "s" }
            )))
        })
        .into_any_element()
    }

    pub(super) fn render_board(&self, cx: &mut Context<Self>) -> AnyElement {
        let base = theme().base;
        let Some(project) = self.project.as_deref() else {
            return note("Choose a project to see its board.");
        };
        let Some(tasks) = &self.tasks.value else {
            return tab_body("planning-board")
                .child(note(match &self.tasks.error {
                    Some(error) => format!("Could not load the board: {error}"),
                    None => "Loading the board…".to_owned(),
                }))
                .into_any_element();
        };
        let columns = board_columns(tasks, project);
        let total: usize = columns.iter().map(|(_, list)| list.len()).sum();
        let head =
            div()
                .flex_none()
                .flex()
                .items_center()
                .gap(px(8.))
                .px(px(20.))
                .pt(px(12.))
                .pb(px(8.))
                .child(section_head(
                    format!("{total} planning task{}", if total == 1 { "" } else { "s" }),
                    None,
                ))
                .child(hint(
                    "Moving cards, new tasks and spawning workers stay in web.",
                ))
                .child(div().flex_1())
                .child(Button::new("board-web", "Edit board in web").on_click(
                    cx.listener(|_, _: &ClickEvent, _, cx| cx.emit(ScreenEvent::OpenInWeb)),
                ));
        let columns = columns.into_iter().map(|(column, list)| {
            let count = list.len();
            Panel::new()
                .surface(autopilot_ui::Surface::Panel)
                .w(px(250.))
                .flex_none()
                .h_full()
                .border_1()
                .rounded(theme().radius())
                .child(
                    div()
                        .flex_none()
                        .flex()
                        .items_center()
                        .gap(px(6.))
                        .px(px(10.))
                        .py(px(8.))
                        .border_b_1()
                        .border_color(color(base.line_soft))
                        .child(
                            div()
                                .font_weight(gpui::FontWeight::SEMIBOLD)
                                .text_size(text::control())
                                .child(column.label),
                        )
                        .child(Count::new(count)),
                )
                .child(
                    div()
                        .id(SharedString::from(format!("board-body-{}", column.status)))
                        .flex_1()
                        .min_h_0()
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .gap(px(6.))
                        .p(px(8.))
                        .when(list.is_empty(), |el| el.child(hint(column.empty)))
                        .children(list.into_iter().map(|task| self.board_card(task))),
                )
        });
        div()
            .flex_1()
            .min_h_0()
            .w_full()
            .min_w_0()
            .flex()
            .flex_col()
            .child(head)
            .child(
                div()
                    .id("planning-board-columns")
                    .flex_1()
                    .min_h_0()
                    .w_full()
                    .min_w_0()
                    .overflow_x_scroll()
                    .flex()
                    .gap(px(8.))
                    .px(px(20.))
                    .pb(px(12.))
                    .children(columns),
            )
            .into_any_element()
    }

    fn board_card(&self, task: &autopilot_shared::design::ProjectTask) -> AnyElement {
        let base = theme().base;
        let chips = task.workstreams.iter().take(3).map(|ws| {
            div()
                .flex()
                .items_center()
                .gap(px(4.))
                .px(px(6.))
                .rounded(px(10.))
                .bg(color(base.panel_2))
                .text_size(text::badge())
                .text_color(color(base.dim))
                .child(StatusDot::new(dot(workstream_tone(&ws.status))))
                .child(ws.status.replace('_', " "))
        });
        let more = task.workstreams.len().saturating_sub(3);
        card()
            .flex_none()
            .bg(color(base.panel_2))
            .child(title(task.title.clone()))
            .child(
                row()
                    .text_size(text::small())
                    .when(task.kind == "design", |el| el.child(Tag::new("Design")))
                    .child(Tag::new(task.source_label()))
                    .when_some(task.assignee.as_ref(), |el, a| {
                        el.child(div().text_color(color(base.dim)).child(a.name.clone()))
                    })
                    .child(
                        div()
                            .text_color(color(base.faint))
                            .child(task.progress_label()),
                    ),
            )
            .when(task.progress.total > 0, |el| {
                el.child(
                    row()
                        .children(chips)
                        .when(more > 0, |el| el.child(hint(format!("+{more}")))),
                )
            })
            .child(
                div()
                    .text_size(text::small())
                    .text_color(color(
                        if task.progress.needs_action > 0 && task.stats.files_changed == 0 {
                            base.amber
                        } else {
                            base.faint
                        },
                    ))
                    .child(task.stats_label()),
            )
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
