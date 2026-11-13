//! The Planning screen's tabs besides the conversation (History,
//! Breakouts, Notes, Board, Plan) and the active-work panel. Each reads the
//! same endpoint as its web counterpart.

use super::{Busy, PlanningScreen};
use crate::cards::{self, card, hint, row, title};
use crate::screen::{section_head, tab_body, ScreenEvent};
use autopilot_shared::memory::{empty_message, index_label, match_line, MEMORY_FILTERS};
use autopilot_shared::planning::{active_work, history_entry, PlanningTab};
use autopilot_shared::present::{now_seconds, plural, relative_time, status_label};
use autopilot_ui::choice::ChoiceBuilder;
use autopilot_ui::theme::{color, text, theme};
use autopilot_ui::{markdown, Banner, Button, Count, EmptyNote, Panel, Pill, Segmented, Tag};
use gpui::{div, prelude::*, px, AnyElement, ClickEvent, Context, SharedString};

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

    pub(super) fn render_memory(&self, cx: &mut Context<Self>) -> AnyElement {
        let now = now_seconds();
        let base = theme().base;
        let mut body = tab_body("planning-memory")
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(section_head("Project memory", None))
                    .when_some(self.memory.value.as_ref(), |el, response| {
                        el.child(Count::new(response.total.max(0) as usize))
                    })
                    .child(div().flex_1())
                    .child(
                        Button::new("memory-rebuild", "Rebuild index")
                            .pending(self.memory_busy)
                            .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                this.rebuild_memory(cx)
                            })),
                    ),
            )
            .child(hint(
                "Durable, project-scoped claims the PM writes at the end of a session. Search is local and spends no model tokens.",
            ))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(div().flex_1().min_w_0().child(self.memory_query.clone()))
                    .child(
                        Button::new("memory-search", "Search").on_click(cx.listener(
                            |this, _: &ClickEvent, _, cx| this.load_memory(cx),
                        )),
                    )
                    .child(
                        Segmented::new("memory-status")
                            .items(MEMORY_FILTERS.iter().map(|(label, _)| *label))
                            .selected(self.memory_status)
                            .on_select(cx.listener(|this, ix: &usize, _, cx| {
                                this.memory_status = *ix;
                                this.load_memory(cx);
                            })),
                    ),
            );

        if self.memory_stale {
            body =
                body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(hint("Memory changed since this result was read."))
                        .child(Button::new("memory-refresh", "Refresh").on_click(
                            cx.listener(|this, _: &ClickEvent, _, cx| this.load_memory(cx)),
                        )),
                );
        }

        if let Some(error) = &self.memory.error {
            body = body.child(Banner::error(format!(
                "Could not load project memory: {error}"
            )));
        }
        if let Some(error) = &self.memory_error {
            body = body.child(Banner::error(error.clone()));
        }

        let Some(response) = &self.memory.value else {
            return body
                .child(note(match &self.memory.error {
                    Some(error) => format!("Could not load project memory: {error}"),
                    None => "Loading project memory…".to_owned(),
                }))
                .into_any_element();
        };

        body = body.child(
            div()
                .flex()
                .flex_wrap()
                .items_center()
                .gap(px(8.))
                .child(hint(index_label(&response.index)))
                .when(response.index.embedding.status != "ready", |el| {
                    el.child(hint(format!(
                        "Semantic search unavailable: {}. Keyword results are shown.",
                        response.index.embedding.reason
                    )))
                })
                .when(response.index.status == "unavailable", |el| {
                    el.child(Button::new("memory-retry-index", "Retry index").on_click(
                        cx.listener(|this, _: &ClickEvent, _, cx| this.rebuild_memory(cx)),
                    ))
                }),
        );

        if response.items.is_empty() {
            body = body.child(note(empty_message(&response.state, &response.query)));
        } else {
            body = body.children(response.items.iter().map(|memory| {
                let id = memory.id.clone();
                let correct_id = id.clone();
                let can_correct = memory.owner_project_id == memory.project_id;
                card()
                    .flex_none()
                    .child(
                        row()
                            .child(title(memory.heading()))
                            .child(Pill::new(
                                memory.status.clone(),
                                match memory.status.as_str() {
                                    "superseded" => "Superseded",
                                    "retired" => "Retired",
                                    _ => "Active",
                                },
                            ))
                            .child(Tag::new(format!("v{}", memory.revision)))
                            .when(memory.shared, |el| el.child(Tag::new("Shared")))
                            .child(div().flex_1())
                            .child(hint(memory.citation.clone())),
                    )
                    .child(cards::dim(memory.statement.clone()))
                    .child(hint(match_line(memory)))
                    .when(!memory.tags.is_empty(), |el| {
                        el.child(
                            row().children(memory.tags.iter().map(|tag| Tag::new(tag.clone()))),
                        )
                    })
                    .when(memory.shared, |el| {
                        el.child(hint(format!(
                            "Shared from {} by explicit action; corrections stay with the owner.",
                            memory
                                .shared_from_project_id
                                .as_deref()
                                .unwrap_or("another project")
                        )))
                    })
                    .when_some(memory.supersedes_id.clone(), |el, supersedes| {
                        el.child(hint(format!(
                            "Supersedes {supersedes}; both versions stay in history."
                        )))
                    })
                    .child(
                        div()
                            .flex()
                            .gap(px(6.))
                            .child(
                                Button::new(
                                    SharedString::from(format!("memory-history-{id}")),
                                    "History",
                                )
                                .on_click(cx.listener(
                                    move |this, _: &ClickEvent, _, cx| {
                                        this.open_memory(id.clone(), cx)
                                    },
                                )),
                            )
                            .when(can_correct, |el| {
                                el.child(
                                    Button::new(
                                        SharedString::from(format!("memory-correct-{correct_id}")),
                                        "Correct",
                                    )
                                    .on_click(cx.listener(
                                        move |this, _: &ClickEvent, _, cx| {
                                            this.open_memory(correct_id.clone(), cx)
                                        },
                                    )),
                                )
                            }),
                    )
                    .into_any_element()
            }));
        }

        if let Some(detail) = &self.memory_detail.value {
            let versions: Vec<AnyElement> = detail
                .versions
                .iter()
                .map(|version| {
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(2.))
                        .py(px(4.))
                        .border_b_1()
                        .border_color(color(base.line_soft))
                        .child(
                            row()
                                .child(title(format!("v{}", version.revision)))
                                .child(Tag::new(version.status.clone()))
                                .child(hint(format!(
                                    "{} · {}",
                                    version.corrected_by,
                                    relative_time(&version.created_at, now)
                                ))),
                        )
                        .child(cards::dim(version.statement.clone()))
                        .when(!version.correction_reason.is_empty(), |el| {
                            el.child(hint(format!("Reason: {}", version.correction_reason)))
                        })
                        .into_any_element()
                })
                .collect();
            let shares: Vec<AnyElement> = detail
                .shares
                .iter()
                .map(|share| {
                    hint(format!(
                        "Shared to {} by {} · {}",
                        share.to_project_id,
                        share.shared_by,
                        relative_time(&share.created_at, now)
                    ))
                    .into_any_element()
                })
                .collect();
            let can_correct = detail.memory.owner_project_id == detail.memory.project_id;
            body = body.child(
                card()
                    .flex_none()
                    .child(
                        row()
                            .child(section_head(
                                format!("Memory history · {}", detail.memory.id),
                                None,
                            ))
                            .child(div().flex_1())
                            .child(hint(detail.memory.provenance())),
                    )
                    .child(cards::dim(detail.memory.statement.clone()))
                    .children(versions)
                    .when(can_correct, |el| {
                        el.child(hint(
                            "A correction creates a new version and keeps the old one. Retiring removes it from recall without deleting history.",
                        ))
                        .child(self.memory_correction.clone())
                        .child(self.memory_reason.clone())
                        .child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .child(
                                    Button::new("memory-save", "Save correction")
                                        .primary()
                                        .pending(self.memory_busy)
                                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                            this.correct_memory(false, cx)
                                        })),
                                )
                                .child(
                                    Button::new("memory-retire", "Retire")
                                        .pending(self.memory_busy)
                                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                            this.correct_memory(true, cx)
                                        })),
                                ),
                        )
                    })
                    .when(can_correct && detail.memory.status != "retired", |el| {
                        el.child(hint(
                            "Share beyond this project is explicit. The other project can read and cite it; only the owner can correct it.",
                        ))
                        .child(
                            div()
                                .flex()
                                .gap(px(6.))
                                .child(div().flex_1().min_w_0().child(self.memory_share.clone()))
                                .child(
                                    Button::new("memory-share", "Share")
                                        .pending(self.memory_busy)
                                        .on_click(cx.listener(|this, _: &ClickEvent, _, cx| {
                                            this.share_memory(cx)
                                        })),
                                ),
                        )
                    })
                    .children(shares),
            );
        } else if self.memory_detail.loading {
            body = body.child(hint("Loading memory history…"));
        } else if let Some(error) = &self.memory_detail.error {
            body = body.child(Banner::error(format!(
                "Could not load memory history: {error}"
            )));
        }

        body = body.child(section_head(
            "Worker starting context",
            Some("Captured at run start; immutable"),
        ));
        if self.memory_contexts.is_empty() {
            body = body.child(hint(
                "No worker starting-context snapshot yet. Start a worker on this project to record one.",
            ));
        } else {
            body = body.children(self.memory_contexts.iter().map(|context| {
                let items: Vec<AnyElement> = context
                    .selection
                    .items
                    .iter()
                    .map(|memory| {
                        div()
                            .flex()
                            .flex_col()
                            .gap(px(2.))
                            .child(hint(memory.citation.clone()))
                            .child(cards::dim(memory.statement.clone()))
                            .into_any_element()
                    })
                    .collect();
                card()
                    .flex_none()
                    .child(
                        row()
                            .child(title(format!(
                                "Run {}",
                                context.run_id.chars().take(12).collect::<String>()
                            )))
                            .child(div().flex_1())
                            .child(hint(relative_time(&context.created_at, now))),
                    )
                    .when(items.is_empty(), |el| {
                        el.child(hint("No project memory was selected for this run."))
                    })
                    .children(items)
                    .child(hint(
                        "This snapshot is the exact cited set the worker started with; later corrections do not rewrite it.",
                    ))
                    .into_any_element()
            }));
        }

        body.into_any_element()
    }

    pub(super) fn render_notes(&self, _cx: &mut Context<Self>) -> AnyElement {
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
            .child(div().flex_1());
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
