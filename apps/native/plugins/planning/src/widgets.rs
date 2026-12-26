use autopilot_chat::widgets::{builtins, detail, tone_line};
use autopilot_chat::{ChatWidget, WidgetCx, WidgetRegistry};
use autopilot_kit::cards::{self, card, decide, hint, row, title};
use autopilot_shared::chat::ChatEntry;
use autopilot_shared::de::text_at;
use autopilot_shared::live_work;
use autopilot_shared::planning::{
    action_kind, action_title, apply_label, dismiss_label, discovery_action_line, discovery_action_packages,
    playbook_action_lines,
    draft_parts, outcome_title, pending_proposals, refinement_pill, revision_line, BreakoutState,
    PlanningTarget, APPLY, DISMISS, OPEN,
};
use autopilot_shared::present::Tone;
use autopilot_ui::markdown;
use autopilot_ui::theme::{color, theme};
use autopilot_ui::{Pill, StatusDot, Tag};
use gpui::{div, prelude::*, px, AnyElement, App, SharedString, Window};
use serde_json::Value;

pub fn set() -> WidgetRegistry {
    builtins()
        .with(Action)
        .with(Refinement)
        .with(Breakout)
        .with(Focus)
        .with(Memory)
        .with(autopilot_kit::evidence::Evidence)
        .with(autopilot_kit::pm_report::Report)
}

struct Action;

impl ChatWidget for Action {
    fn kind(&self) -> &'static str {
        "planning.action"
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = entry.widget_data();
        if let Some(work) = autopilot_kit::evidence::started_work(entry) {
            let task = ctx.links.task(&text_at(&data.data["payload"]["action"], "taskId"));
            return started_card(entry, live_work::started(&work, task.as_ref().map(|task| task.identifier.as_deref().unwrap_or(task.label()))), ctx);
        }
        if data.text("kind") != "proposal" {
            let event = entry.event_type.as_deref().unwrap_or("");
            let outcome = ctx
                .links
                .reference_labels(&outcome_title(event, &data.data["payload"]));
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
        let task_id = text_at(input, "taskId");
        let known_task = ctx.links.task(&task_id);
        let task_title = known_task.as_ref().map(|task| task.label().to_owned());
        let recorded_task = text_at(input, "taskTitle");
        let heading = if text_at(input, "title").is_empty() && !task_id.is_empty() {
            ctx.links
                .task_text(&task_id)
                .or_else(|| task_title.clone())
                .or_else(|| (!recorded_task.is_empty()).then_some(recorded_task))
                .unwrap_or_else(|| task_id.clone())
        } else {
            action_title(action)
        };
        let error = Some(text_at(&action["result"], "error")).filter(|e| !e.is_empty());
        let asks_to_start = status == "pending" && text_at(input, "kind") == "delegate";
        card()
            .when(asks_to_start, |el| el.child(title(live_work::START_AGENT)))
            .child(
                row()
                    .child(Tag::new(action_kind(action)))
                    .child(div().flex_1())
                    .child(hint(status.clone())),
            )
            .child(
                if !task_id.is_empty() && task_title.is_some() && ctx.links.can_open_task() {
                    let links = ctx.links.clone();
                    let id = task_id.clone();
                    markdown::link(
                        SharedString::from(format!("action-task-{}", entry.key)),
                        heading,
                        move |_, cx| links.open_task(&id, cx),
                    )
                } else {
                    title(heading).into_any_element()
                },
            )
            .when(!text_at(action, "reason").is_empty(), |el| {
                el.child(cards::dim(text_at(action, "reason")))
            })
            .when(!text_at(input, "outcome").is_empty(), |el| {
                el.child(cards::dim(text_at(input, "outcome")))
            })
            .when(text_at(input, "kind") == "message_workstream", |el| {
                el.child(div().flex().flex_col().gap(px(6.)).children(markdown::render(
                    &text_at(input, "text"),
                    &format!("action-reply-{}", entry.key),
                    ctx.links,
                )))
            })
            .when(text_at(input, "kind") == "decide_discovery", |el| {
                el.child(hint(discovery_action_line(input))).child(
                    div()
                        .flex()
                        .flex_col()
                        .gap(px(4.))
                        .children(discovery_action_packages(input).into_iter().map(
                            |package| {
                                div()
                                    .flex()
                                    .flex_col()
                                    .gap(px(2.))
                                    .child(title(package.title))
                                    .child(cards::dim(package.risk))
                            },
                        )),
                )
            })
            .when(text_at(input, "kind") == "save_playbook", |el| {
                el.children(playbook_action_lines(input).into_iter().map(cards::dim))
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
                    decide(ctx, &target, DISMISS, dismiss_label(action)).into_any_element(),
                ]))
            })
            .when_some(error, |el, error| {
                el.child(tone_line(Tone::Red).child(error))
            })
            .into_any_element()
    }
}

fn started_card(entry: &ChatEntry, started: live_work::Started, ctx: &WidgetCx) -> AnyElement {
    let stop = PlanningTarget::Work { workstream_id: started.workstream_id.clone() }.key();
    let link = if ctx.links.can_open_workstream() {
        let (links, id) = (ctx.links.clone(), started.workstream_id.clone());
        markdown::link(SharedString::from(format!("started-{}", entry.key)), format!("{} →", started.link), move |_, cx| links.open_workstream(&id, cx))
    } else {
        cards::dim(started.link).into_any_element()
    };
    card()
        .child(
            row()
                .child(StatusDot::new(started.tone.into()))
                .child(title(started.heading))
                .child(div().flex_1())
                .when(started.can_stop, |el| el.child(decide(ctx, &stop, live_work::STOP, "Stop"))),
        )
        .child(div().text_color(color(theme().tone(started.tone))).child(started.line))
        .child(link)
        .into_any_element()
}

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
        let actions = data.data["actions"].as_array().cloned().unwrap_or_default();
        let completed = text_at(session, "status") == "completed";
        let working = data.data["workingSession"].as_bool().unwrap_or(false);
        let pending = pending_proposals(session);
        let all = PlanningTarget::Refinement {
            session_id: session_id.clone(),
            action_id: None,
        }
        .key();
        if working {
            return row()
                .py(px(2.))
                .child(title("Refinement session"))
                .child({
                    let (tint, label) = refinement_pill(completed);
                    Pill::new(tint, label)
                })
                .child(hint(format!(
                    "{} note{} · {} pending draft{} · shown beside the conversation",
                    notes.len(),
                    if notes.len() == 1 { "" } else { "s" },
                    pending.len(),
                    if pending.len() == 1 { "" } else { "s" },
                )))
                .into_any_element();
        }
        let working_target = PlanningTarget::WorkingSession {
            session_id: session_id.clone(),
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
                .children(note["producedTickets"].as_array().into_iter().flatten().map(|ticket| {
                    let id = text_at(ticket, "id");
                    let resolved = ctx.links.task(&id);
                    let label = match text_at(ticket, "title") {
                        title if !title.is_empty() => title,
                        _ => resolved
                            .as_ref()
                            .map(|task| task.label().to_owned())
                            .unwrap_or_else(|| id.clone()),
                    };
                    let links = ctx.links.clone();
                    let target = id.clone();
                    let ticket = if !id.is_empty() && ctx.links.can_open_task() {
                        markdown::link(
                            SharedString::from(format!("produced-{}-{id}", entry.key)),
                            label,
                            move |_, cx| links.open_task(&target, cx),
                        )
                    } else {
                        hint(label).into_any_element()
                    };
                    row().child(hint("Produced ticket")).child(ticket)
                }))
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
                    let draft = actions
                        .iter()
                        .find(|action| text_at(action, "id") == action_id)
                        .map(draft_parts)
                        .unwrap_or_default();
                    let revisions = proposal["revisions"].as_array().cloned().unwrap_or_default();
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
                        .when(status == "pending", |el| {
                            el.children(draft.iter().map(|(label, body)| {
                                div()
                                    .flex()
                                    .flex_col()
                                    .child(hint(*label))
                                    .child(cards::dim(body.clone()))
                            }))
                        })
                        .children(revisions.iter().map(|revision| hint(revision_line(revision))))
                        .children(proposal_task_link(entry, proposal, ctx))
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
                    .child({
                        let (tint, label) = refinement_pill(completed);
                        Pill::new(tint, label)
                    })
                    .child(div().flex_1())
                    .child(hint(format!(
                        "{} {}",
                        notes.len(),
                        if notes.len() == 1 { "note" } else { "notes" }
                    )))
                    .when(!working, |el| {
                        el.child(
                            decide(ctx, &working_target, OPEN, "Open working session")
                                .primary(),
                        )
                    }),
            )
            .child(hint(
                "One draft per ticket. Discuss, revise, split or merge it in the conversation; nothing is created until you approve it.",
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
        let state = match text_at(linked, "status") {
            status
                if status.is_empty()
                    && entry.event_type.as_deref() == Some("breakout.returned") =>
            {
                BreakoutState::Returned
            }
            status => BreakoutState::parse(&status),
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
        let updated = entry.event_type.as_deref() == Some("breakout.updated");
        let summary = if updated {
            text_at(payload, "summary")
        } else {
            pick("summary")
        };
        breakout_card(
            &pick("title"),
            &pick("problem"),
            state,
            &summary,
            updated,
            &pick("parentConversationTitle"),
            open,
        )
        .into_any_element()
    }
}

pub fn breakout_card(
    title_: &str,
    problem: &str,
    state: BreakoutState,
    summary: &str,
    updated: bool,
    parent: &str,
    open: Option<AnyElement>,
) -> gpui::Div {
    let findings = |heading: &str| {
        div()
            .flex()
            .flex_col()
            .gap(px(4.))
            .child(title(heading.to_owned()))
            .when(!summary.is_empty(), |el| {
                el.child(cards::dim(summary.to_owned()))
            })
    };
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
                .child({
                    let (tint, label) = state.pill();
                    Pill::new(tint, label)
                })
                .child(div().flex_1())
                .children(open),
        )
        .when(!problem.is_empty(), |el| {
            el.child(cards::dim(problem.to_owned()))
        })
        .child(if updated {
            findings("Findings so far")
        } else if state == BreakoutState::Returned {
            findings("Returned findings")
                .child(hint("Nothing was created or started by returning."))
        } else {
            hint(state.note())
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

struct Focus;

impl ChatWidget for Focus {
    fn kind(&self) -> &'static str {
        "planning.focus"
    }

    fn render(&self, entry: &ChatEntry, ctx: &WidgetCx, _: &mut Window, _: &mut App) -> AnyElement {
        let data = entry.widget_data();
        let focus = &data.data["focus"];
        let reason = text_at(focus, "reason");
        let reason = if reason.is_empty() {
            "Highlighted context".to_owned()
        } else {
            reason
        };
        let panel = text_at(focus, "panel");
        let task_id = text_at(focus, "taskId");
        let workstream_id = text_at(focus, "workstreamId");
        let (place, target) = match panel.as_str() {
            "board" if ctx.links.can_open_board() => {
                let links = ctx.links.clone();
                (
                    focus_place(&panel),
                    Some((
                        markdown::link(
                            SharedString::from(format!("focus-board-{}", entry.key)),
                            reason.clone(),
                            move |_, cx| links.open_board(cx),
                        ),
                        String::new(),
                    )),
                )
            }
            "task" if !task_id.is_empty() => {
                let task = ctx.links.task(&task_id);
                match task {
                    Some(task) if ctx.links.can_open_task() => {
                        let links = ctx.links.clone();
                        let label = task.label().to_owned();
                        let id = task_id.clone();
                        (
                            focus_place(&panel),
                            Some((
                                markdown::link(
                                    SharedString::from(format!("focus-task-{}", entry.key)),
                                    reason.clone(),
                                    move |_, cx| links.open_task(&id, cx),
                                ),
                                label,
                            )),
                        )
                    }
                    _ => (focus_place(&panel), None),
                }
            }
            "workers" if !workstream_id.is_empty() && ctx.links.can_open_workstream() => {
                let links = ctx.links.clone();
                let id = workstream_id.clone();
                (
                    focus_place(&panel),
                    Some((
                        markdown::link(
                            SharedString::from(format!("focus-workers-{}", entry.key)),
                            reason.clone(),
                            move |_, cx| links.open_workstream(&id, cx),
                        ),
                        String::new(),
                    )),
                )
            }
            _ => (focus_place(&panel), None),
        };
        let row = match target {
            Some((link, task_title)) => {
                let mut row = tone_line(Tone::Accent).child("↗").child(link);
                if !task_title.is_empty() {
                    row = row.child(detail(task_title));
                }
                row.child(detail(place))
            }
            None => tone_line(Tone::Normal).child(reason).child(detail(place)),
        };
        row.into_any_element()
    }
}

fn proposal_task_link(entry: &ChatEntry, proposal: &Value, ctx: &WidgetCx) -> Option<AnyElement> {
    let task_id = text_at(proposal, "taskId");
    if task_id.is_empty() || !ctx.links.can_open_task() {
        return None;
    }
    let task = ctx.links.task(&task_id)?;
    let links = ctx.links.clone();
    let id = task_id.clone();
    Some(
        row()
            .child(hint("Ticket"))
            .child(markdown::link(
                SharedString::from(format!("proposal-task-{}-{task_id}", entry.key)),
                task.label().to_owned(),
                move |_, cx| links.open_task(&id, cx),
            ))
            .into_any_element(),
    )
}

fn focus_place(panel: &str) -> &'static str {
    match panel {
        "decision" => "approval card in this conversation",
        "board" => "Board tab",
        "task" => "ticket on the Board tab",
        "workers" => "Active work panel",
        _ => "project plan",
    }
}

#[cfg(test)]
mod tests {
    use super::focus_place;

    #[test]
    fn focus_links_name_places_the_app_has() {
        assert_eq!(
            focus_place("decision"),
            "approval card in this conversation"
        );
        assert_eq!(focus_place("task"), "ticket on the Board tab");
        for panel in ["plan", "board", "workers", "task", "decision"] {
            let place = focus_place(panel);
            assert!(
                !place.contains("Decisions tab") && !place.contains("web"),
                "{panel}: {place}"
            );
        }
    }
}
