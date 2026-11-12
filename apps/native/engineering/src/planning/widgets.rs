//! The planning chat's widgets: proposal and outcome cards, refinement
//! sessions, breakout cards and focus links, over the shared chat registry.

use crate::cards::{self, card, decide, hint, row, title};
use autopilot_chat::widgets::{detail, tone_line};
use autopilot_chat::{ChatWidget, WidgetCx, WidgetRegistry};
use autopilot_shared::chat::{ChatEntry, ChatWidgetData};
use autopilot_shared::planning::{
    action_kind, action_title, apply_label, outcome_title, pending_proposals, PlanningTarget,
    APPLY, DISMISS, OPEN,
};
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
            .with(Memory),
    )
}

fn data(entry: &ChatEntry) -> ChatWidgetData {
    entry.widget.clone().unwrap_or_default()
}

fn text(value: &Value, key: &str) -> String {
    match value.get(key) {
        Some(Value::String(text)) => text.clone(),
        Some(Value::Number(number)) => number.to_string(),
        _ => String::new(),
    }
}

/// `planning.action`: a proposal with Apply / Dismiss while it is pending,
/// or the one-line record of an outcome.
struct Action;

impl ChatWidget for Action {
    fn kind(&self) -> &'static str {
        "planning.action"
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = data(entry);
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
            conversation_id: text(action, "conversationId"),
            action_id: text(action, "id"),
        }
        .key();
        let input = &action["action"];
        let status = text(action, "status");
        let error = Some(text(&action["result"], "error")).filter(|e| !e.is_empty());
        card()
            .child(
                row()
                    .child(Tag::new(action_kind(action)))
                    .child(div().flex_1())
                    .child(hint(status.clone())),
            )
            .child(title(action_title(action)))
            .when(!text(action, "reason").is_empty(), |el| {
                el.child(cards::dim(text(action, "reason")))
            })
            .when(!text(input, "outcome").is_empty(), |el| {
                el.child(cards::dim(text(input, "outcome")))
            })
            .when(text(input, "kind") == "refine_note", |el| {
                el.child(hint(
                    "Pending only: no ticket exists until you approve this proposal.",
                ))
            })
            .when(
                text(input, "kind") == "update_task" && text(input, "status") == "in_progress",
                |el| el.child(hint("This board update does not start a worker.")),
            )
            .when_some(action["actor"].get("name").map(|_| ()), |el, _| {
                el.child(hint(format!(
                    "Requested by {} · external MCP client",
                    text(&action["actor"], "name")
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
        let data = data(entry);
        let session = &data.data["session"];
        let session_id = text(session, "id");
        let notes = session["notes"].as_array().cloned().unwrap_or_default();
        let completed = text(session, "status") == "completed";
        let pending = pending_proposals(session);
        let all = PlanningTarget::Refinement {
            session_id: session_id.clone(),
            action_id: None,
        }
        .key();

        let note_cards = notes.iter().map(|note| {
            let state = text(note, "state");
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
                        .child(title(match text(note, "title") {
                            t if t.is_empty() => "Untitled note".to_owned(),
                            t => t,
                        }))
                        .child(Tag::new(state.clone())),
                )
                .when(state == "dismissed", |el| {
                    el.child(hint(format!(
                        "Dismissed from this session: {}. No ticket was created; the note is recoverable in Notes.",
                        match text(note, "reason") {
                            r if r.is_empty() => "no reason recorded".to_owned(),
                            r => r,
                        }
                    )))
                })
                .when(proposals.is_empty(), |el| {
                    el.child(hint("No proposal yet for this note."))
                })
                .children(proposals.iter().map(|proposal| {
                    let action_id = text(proposal, "actionId");
                    let target = PlanningTarget::Refinement {
                        session_id: session_id.clone(),
                        action_id: Some(action_id.clone()),
                    }
                    .key();
                    let status = text(proposal, "status");
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .child(
                            row()
                                .child(text(proposal, "title"))
                                .child(Tag::new(if text(proposal, "intent") == "update" {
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
        let data = data(entry);
        let linked = &data.data["breakout"];
        let payload = &data.data["payload"];
        let pick = |key: &str| match text(linked, key) {
            value if value.is_empty() => text(payload, key),
            value => value,
        };
        let returned = match text(linked, "status") {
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
        let data = data(entry);
        let memory = &data.data["memory"];
        let kind = text(&data.data, "kind");
        let status = text(memory, "status");
        let correction = matches!(kind.as_str(), "created" | "corrected");
        let target = PlanningTarget::Memory {
            memory_id: text(memory, "id"),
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
                    .child(hint(text(memory, "citation"))),
            )
            .when(!text(memory, "title").is_empty(), |el| {
                el.child(title(text(memory, "title")))
            })
            .child(cards::dim(text(memory, "statement")))
            .when(!text(&data.data, "previousStatement").is_empty(), |el| {
                el.child(hint(format!(
                    "Previous statement: {}",
                    text(&data.data, "previousStatement")
                )))
            })
            .when(!text(&data.data, "reason").is_empty(), |el| {
                el.child(hint(format!("Reason: {}", text(&data.data, "reason"))))
            })
            .when(!text(memory, "supersedesId").is_empty(), |el| {
                el.child(hint(format!(
                    "Supersedes {}; the earlier claim is kept as history.",
                    text(memory, "supersedesId")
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

/// `planning.focus`: the PM pointed at context the web shows beside the chat.
struct Focus;

impl ChatWidget for Focus {
    fn kind(&self) -> &'static str {
        "planning.focus"
    }

    fn render(&self, entry: &ChatEntry, _: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = data(entry);
        let reason = text(&data.data["focus"], "reason");
        tone_line(Tone::Accent)
            .child(format!(
                "↗ {}",
                if reason.is_empty() {
                    "Highlighted context".to_owned()
                } else {
                    reason
                }
            ))
            .child(detail(match text(&data.data["focus"], "panel").as_str() {
                "plan" => "Plan tab",
                "board" => "Board tab",
                "workers" => "active work panel",
                "decision" => "Decisions tab",
                _ => "task detail in web",
            }))
            .into_any_element()
    }
}
