//! The planning chat's widgets: proposal and outcome cards, refinement
//! sessions, breakout cards and focus links, over the shared chat registry.

use crate::cards::{self, card, decide, hint, row, title};
use autopilot_chat::widgets::images::gallery;
use autopilot_chat::widgets::{detail, tone_line};
use autopilot_chat::{ChatWidget, WidgetCx, WidgetRegistry};
use autopilot_shared::chat::ChatEntry;
use autopilot_shared::de::text_at;
use autopilot_shared::planning::{
    action_kind, action_title, apply_label, outcome_title, pending_proposals, PlanningTarget,
    APPLY, DISMISS, OPEN,
};
use autopilot_shared::pm_report::pm_report;
use autopilot_shared::present::Tone;
use autopilot_ui::theme::{color, theme};
use autopilot_ui::{Pill, Tag};
use gpui::{div, prelude::*, px, AnyElement, App, Window};
use serde_json::Value;
use std::rc::Rc;

pub fn registry() -> Rc<WidgetRegistry> {
    Rc::new(
        crate::widgets::engineering()
            .with(Action)
            .with(Refinement)
            .with(Breakout)
            .with(Focus)
            .with(Memory)
            .with(Report),
    )
}

/// `planning.action`: a proposal with Apply / Dismiss while it is pending,
/// or the one-line record of an outcome.
struct Action;

impl ChatWidget for Action {
    fn kind(&self) -> &'static str {
        "planning.action"
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = entry.widget_data();
        if data.text("kind") != "proposal" {
            let event = entry.event_type.as_deref().unwrap_or("");
            let outcome = outcome_title(event, &data.data["payload"]);
            let failed = event == "action.result"
                && data.data["payload"].get("ok") != Some(&Value::Bool(true));
            return tone_line(if failed { Tone::Red } else { Tone::Faint })
                .child(outcome)
                .into_any_element();
        }
        let action = &data.data["action"];
        let target = PlanningTarget::Action {
            conversation_id: text_at(action, "conversationId"),
            action_id: text_at(action, "id"),
        }
        .key();
        let input = &action["action"];
        let status = text_at(action, "status");
        let error = Some(text_at(&action["result"], "error")).filter(|e| !e.is_empty());
        card()
            .child(
                row()
                    .child(Tag::new(action_kind(action)))
                    .child(div().flex_1())
                    .child(hint(status.clone())),
            )
            .child(title(action_title(action)))
            .when(!text_at(action, "reason").is_empty(), |el| {
                el.child(cards::dim(text_at(action, "reason")))
            })
            .when(!text_at(input, "outcome").is_empty(), |el| {
                el.child(cards::dim(text_at(input, "outcome")))
            })
            .when(text_at(input, "kind") == "refine_note", |el| {
                el.child(hint(
                    "Pending only: no ticket exists until you approve this proposal.",
                ))
            })
            .when(
                text_at(input, "kind") == "update_task"
                    && text_at(input, "status") == "in_progress",
                |el| el.child(hint("This board update does not start a worker.")),
            )
            .when_some(action["actor"].get("name").map(|_| ()), |el, _| {
                el.child(hint(format!(
                    "Requested by {} · external MCP client",
                    text_at(&action["actor"], "name")
                )))
            })
            .when(status == "pending" && ctx.is_open(&target), |el| {
                el.child(cards::buttons(vec![
                    decide(ctx, &target, APPLY, apply_label(action))
                        .primary()
                        .into_any_element(),
                    decide(ctx, &target, DISMISS, "Dismiss").into_any_element(),
                ]))
            })
            .when_some(error, |el, error| {
                el.child(tone_line(Tone::Red).child(error))
            })
            .into_any_element()
    }
}

/// `planning.refinement`: one card per session, a proposal per note, each
/// approvable on its own or all at once.
struct Refinement;

impl ChatWidget for Refinement {
    fn kind(&self) -> &'static str {
        "planning.refinement"
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = entry.widget_data();
        let session = &data.data["session"];
        let session_id = text_at(session, "id");
        let notes = session["notes"].as_array().cloned().unwrap_or_default();
        let completed = text_at(session, "status") == "completed";
        let pending = pending_proposals(session);
        let all = PlanningTarget::Refinement {
            session_id: session_id.clone(),
            action_id: None,
        }
        .key();

        let note_cards = notes.iter().map(|note| {
            let state = text_at(note, "state");
            let proposals = note["proposals"].as_array().cloned().unwrap_or_default();
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .pl(px(10.))
                .border_l_2()
                .border_color(color(theme().base.line))
                .child(
                    row()
                        .child(title(match text_at(note, "title") {
                            t if t.is_empty() => "Untitled note".to_owned(),
                            t => t,
                        }))
                        .child(Tag::new(state.clone())),
                )
                .when(state == "dismissed", |el| {
                    el.child(hint(format!(
                        "Dismissed from this session: {}. No ticket was created; the note is recoverable in Notes.",
                        match text_at(note, "reason") {
                            r if r.is_empty() => "no reason recorded".to_owned(),
                            r => r,
                        }
                    )))
                })
                .when(proposals.is_empty(), |el| {
                    el.child(hint("No proposal yet for this note."))
                })
                .children(proposals.iter().map(|proposal| {
                    let action_id = text_at(proposal, "actionId");
                    let target = PlanningTarget::Refinement {
                        session_id: session_id.clone(),
                        action_id: Some(action_id.clone()),
                    }
                    .key();
                    let status = text_at(proposal, "status");
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            row()
                                .child(text_at(proposal, "title"))
                                .child(Tag::new(if text_at(proposal, "intent") == "update" {
                                    "Update linked ticket"
                                } else {
                                    "New ticket"
                                }))
                                .child(div().flex_1())
                                .child(hint(status.clone())),
                        )
                        .when(status == "pending" && ctx.is_open(&target), |el| {
                            el.child(cards::buttons(vec![
                                decide(ctx, &target, APPLY, "Approve proposal")
                                    .primary()
                                    .into_any_element(),
                                decide(ctx, &target, DISMISS, "Reject").into_any_element(),
                            ]))
                        })
                }))
        });

        card()
            .child(
                row()
                    .child(title("Refinement session"))
                    .child(Pill::new(
                        if completed { "done" } else { "running" },
                        if completed {
                            "Completed"
                        } else {
                            "In refinement"
                        },
                    ))
                    .child(div().flex_1())
                    .child(hint(format!(
                        "{} {}",
                        notes.len(),
                        if notes.len() == 1 { "note" } else { "notes" }
                    ))),
            )
            .child(hint(
                "One proposal per high-level ticket. Nothing is created until you approve it.",
            ))
            .children(note_cards)
            .when(!pending.is_empty() && ctx.is_open(&all), |el| {
                el.child(
                    row()
                        .child(hint(format!("{} pending", pending.len())))
                        .child(div().flex_1())
                        .child(decide(ctx, &all, APPLY, "Approve all").primary())
                        .child(decide(ctx, &all, DISMISS, "Reject all")),
                )
            })
            .into_any_element()
    }
}

/// `planning.breakout`: the linked breakout, opened in this screen.
struct Breakout;

impl ChatWidget for Breakout {
    fn kind(&self) -> &'static str {
        "planning.breakout"
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = entry.widget_data();
        let linked = &data.data["breakout"];
        let payload = &data.data["payload"];
        let pick = |key: &str| match text_at(linked, key) {
            value if value.is_empty() => text_at(payload, key),
            value => value,
        };
        let returned = match text_at(linked, "status") {
            status if status.is_empty() => entry.event_type.as_deref() == Some("breakout.returned"),
            status => status == "returned",
        };
        let conversation = pick("conversationId");
        let open = (!conversation.is_empty()).then(|| {
            decide(
                ctx,
                &PlanningTarget::Breakout {
                    conversation_id: conversation.clone(),
                }
                .key(),
                OPEN,
                "Open breakout",
            )
            .into_any_element()
        });
        breakout_card(
            &pick("title"),
            &pick("problem"),
            returned,
            &pick("summary"),
            &pick("parentConversationTitle"),
            open,
        )
        .into_any_element()
    }
}

/// A breakout as the transcript and the Breakouts tab show it; `open` is the
/// control that switches to it.
pub fn breakout_card(
    title_: &str,
    problem: &str,
    returned: bool,
    summary: &str,
    parent: &str,
    open: Option<AnyElement>,
) -> gpui::Div {
    card()
        .child(
            row()
                .child(Tag::new("Breakout"))
                .child(title(if title_.is_empty() {
                    "Breakout"
                } else {
                    title_
                }
                .to_owned()))
                .child(Pill::new(
                    if returned { "done" } else { "running" },
                    if returned { "Returned to PM" } else { "Open" },
                ))
                .child(div().flex_1())
                .children(open),
        )
        .when(!problem.is_empty(), |el| {
            el.child(cards::dim(problem.to_owned()))
        })
        .child(if returned {
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .child(title("Returned findings"))
                .when(!summary.is_empty(), |el| {
                    el.child(cards::dim(summary.to_owned()))
                })
                .child(hint("Nothing was created or started by returning."))
        } else {
            hint(
                "Focused conversation still open. Findings have not returned to this PM thread yet.",
            )
        })
        .child(hint(format!(
            "Linked from {}",
            if parent.is_empty() {
                "the PM thread"
            } else {
                parent
            }
        )))
}

/// `planning.memory`: the versioned notice for a memory the PM stored, or a
/// correction to one. The statement is inline and the correction action opens
/// the plain Memory page at that memory.
struct Memory;

impl ChatWidget for Memory {
    fn kind(&self) -> &'static str {
        "planning.memory"
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = entry.widget_data();
        let memory = &data.data["memory"];
        let kind = text_at(&data.data, "kind");
        let status = text_at(memory, "status");
        let correction = matches!(kind.as_str(), "created" | "corrected");
        let target = PlanningTarget::Memory {
            memory_id: text_at(memory, "id"),
        }
        .key();
        card()
            .child(
                row()
                    .child(Tag::new(if kind == "corrected" {
                        "Memory corrected"
                    } else {
                        "Memory created"
                    }))
                    .child(Pill::new(
                        if status.is_empty() { "active".to_owned() } else { status.clone() },
                        if status == "superseded" {
                            "Superseded"
                        } else if status == "retired" {
                            "Retired"
                        } else {
                            "Active"
                        },
                    ))
                    .child(div().flex_1())
                    .child(hint(text_at(memory, "citation"))),
            )
            .when(!text_at(memory, "title").is_empty(), |el| {
                el.child(title(text_at(memory, "title")))
            })
            .child(cards::dim(text_at(memory, "statement")))
            .when(!text_at(&data.data, "previousStatement").is_empty(), |el| {
                el.child(hint(format!(
                    "Previous statement: {}",
                    text_at(&data.data, "previousStatement")
                )))
            })
            .when(!text_at(&data.data, "reason").is_empty(), |el| {
                el.child(hint(format!("Reason: {}", text_at(&data.data, "reason"))))
            })
            .when(!text_at(memory, "supersedesId").is_empty(), |el| {
                el.child(hint(format!(
                    "Supersedes {}; the earlier claim is kept as history.",
                    text_at(memory, "supersedesId")
                )))
            })
            .when(correction && status == "active", |el| {
                el.child(hint(
                    "Memory is project-scoped and attributable. Correcting it creates a new version; nothing is deleted.",
                ))
                .child(
                    div().flex().child(
                        decide(ctx, &target, OPEN, "Correct in Memory").into_any_element(),
                    ),
                )
            })
            .into_any_element()
    }
}

/// `pm.report`: what a worker's completion, failure, block or decision request
/// means, and who has to act. A terse report stays one quiet line.
struct Report;

impl ChatWidget for Report {
    fn kind(&self) -> &'static str {
        "pm.report"
    }

    fn render(
        &self,
        entry: &ChatEntry,
        ctx: &WidgetCx,
        _: &mut Window,
        cx: &mut App,
    ) -> AnyElement {
        let data = entry.widget_data();
        let report = pm_report(&data.data);
        let project_id = data.text("supervisorProjectId");
        let project_name = data.text("supervisorProjectName");
        let reply = data.data["supervisorSourceSeq"]
            .as_i64()
            .filter(|seq| *seq > 0 && !project_id.is_empty())
            .map(|seq| autopilot_shared::supervisor::reply_target(&project_id, seq));
        if report.terse && !report.decision_required {
            return tone_line(Tone::Faint)
                .child(report.line())
                .into_any_element();
        }
        card()
            .child(
                row()
                    .child(Tag::new("PM report"))
                    .child(Pill::new(report.pill_status(), report.pill_label()))
                    .child(div().flex_1())
                    .when(!report.workstream_title.is_empty(), |el| {
                        el.child(hint(report.workstream_title.clone()))
                    }),
            )
            .when(!project_name.is_empty(), |el| {
                el.child(title(format!("{project_name} · Project manager")))
            })
            .child(title(report.happened.clone()))
            .when(!report.means.is_empty(), |el| {
                el.child(cards::dim(report.means.clone()))
            })
            // The run's screenshots, at the transcript's full gallery size;
            // each opens the chat's viewer.
            .when(!report.visuals.images.is_empty(), |el| {
                el.child(gallery(&entry.key, &report.visuals.images, false, ctx, cx))
            })
            .when_some(report.visuals.evidence.clone(), |el, evidence| {
                // A block, not a `tone_line` row: the sentence must wrap.
                el.child(
                    div()
                        .text_color(color(theme().tone(evidence.tone())))
                        .child(evidence.text),
                )
            })
            .when(!report.user_action.is_empty(), |el| {
                el.child(title(report.user_action.clone()))
            })
            .when(!report.pm_handles.is_empty(), |el| {
                el.child(hint(report.pm_handles.clone()))
            })
            .when(!report.escalated.is_empty(), |el| {
                el.child(hint(report.escalated.clone()))
            })
            .when_some(reply, |el, target| {
                el.child(decide(ctx, &target, "reply", "Reply to PM"))
            })
            .into_any_element()
    }
}

/// `planning.focus`: the PM pointed at context the web shows beside the chat.
struct Focus;

impl ChatWidget for Focus {
    fn kind(&self) -> &'static str {
        "planning.focus"
    }

    fn render(&self, entry: &ChatEntry, _: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = entry.widget_data();
        let reason = text_at(&data.data["focus"], "reason");
        tone_line(Tone::Accent)
            .child(format!(
                "↗ {}",
                if reason.is_empty() {
                    "Highlighted context".to_owned()
                } else {
                    reason
                }
            ))
            .child(detail(
                match text_at(&data.data["focus"], "panel").as_str() {
                    "plan" => "Plan tab",
                    "board" => "Board tab",
                    "workers" => "active work panel",
                    "decision" => "Decisions tab",
                    _ => "task detail in web",
                },
            ))
            .into_any_element()
    }
}
