//! The lenient read side of the canvas ticket contract (`autopilot_contracts::canvas`); no GPUI, so all of it is tested.

use crate::design::Tokens;
use crate::model::{Canvas, Frame, Room};
use autopilot_shared::chat::activity::latest_line;
use autopilot_shared::chat::ChatEntry;
use autopilot_shared::de;
use serde::Deserialize;
use serde_json::{json, Value};

/// From `GET /api/canvas/:projectId`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Ticket {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::string")]
    pub feature: String,
    pub view: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub view_name: String,
    #[serde(deserialize_with = "de::flag")]
    pub picked: bool,
    pub rounds: u64,
    pub proposals: u64,
    pub chosen: Option<String>,
    pub approved: Option<String>,
    pub conversation_id: Option<String>,
}

/// `GET /api/canvas/:projectId/tickets/:ticketId`.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct TicketPage {
    pub ticket: Ticket,
    pub canvas: Canvas,
    pub tokens: Tokens,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Round<'a> {
    pub room: &'a Room,
    /// 1 for the first round.
    pub number: usize,
    pub proposals: Vec<Proposal<'a>>,
}

/// A multi-screen proposal is never split.
#[derive(Debug, Clone, PartialEq)]
pub struct Proposal<'a> {
    pub key: &'a str,
    pub frames: Vec<&'a Frame>,
}

pub fn group<'a>(frames: impl Iterator<Item = &'a Frame>) -> Vec<Proposal<'a>> {
    let mut units: Vec<Proposal<'a>> = Vec::new();
    for frame in frames {
        let key = frame.proposal_key();
        match units.iter_mut().find(|unit| unit.key == key) {
            Some(unit) => unit.frames.push(frame),
            None => units.push(Proposal {
                key,
                frames: vec![frame],
            }),
        }
    }
    units
}

/// In the order they were added, as `roundsOf` on the server.
pub fn rounds(canvas: &Canvas) -> Vec<Round<'_>> {
    canvas
        .rooms
        .iter()
        .filter(|room| room.role == "proposal")
        .enumerate()
        .map(|(ix, room)| Round {
            room,
            number: ix + 1,
            proposals: group(canvas.members(&room.id)),
        })
        .collect()
}

pub fn on_view<'a>(tickets: &'a [Ticket], view: &str) -> Vec<&'a Ticket> {
    tickets
        .iter()
        .filter(|ticket| ticket.view.as_deref() == Some(view))
        .collect()
}

fn plural(n: u64, one: &str, many: &str) -> String {
    format!("{n} {}", if n == 1 { one } else { many })
}

pub fn chip(tickets: &[Ticket]) -> Option<String> {
    let mut views: Vec<&str> = tickets
        .iter()
        .filter(|ticket| ticket.proposals > 0)
        .filter_map(|ticket| ticket.view.as_deref())
        .collect();
    views.sort_unstable();
    views.dedup();
    if !views.is_empty() {
        let n = views.len() as u64;
        return Some(format!(
            "{} {} pending proposals",
            plural(n, "view", "views"),
            if n == 1 { "has" } else { "have" }
        ));
    }
    let open = tickets.iter().filter(|ticket| !ticket.picked).count() as u64;
    (open > 0).then(|| {
        format!(
            "{} to pick up",
            plural(open, "design ticket", "design tickets")
        )
    })
}

pub fn view_label(tickets: &[&Ticket]) -> String {
    let proposals: u64 = tickets.iter().map(|ticket| ticket.proposals).sum();
    if proposals > 0 {
        format!(
            "● {} · tap to open",
            plural(proposals, "proposal", "proposals")
        )
    } else {
        "● Design ticket · tap to open".to_owned()
    }
}

pub fn isolated_title(ticket: &Ticket) -> String {
    let subject = if ticket.view_name.is_empty() {
        &ticket.title
    } else {
        &ticket.view_name
    };
    format!("Isolated canvas · {subject}")
}

pub fn isolated_banner(ticket: &Ticket) -> String {
    format!(
        "Isolated canvas for ticket “{}” · the application canvas is unchanged until a proposal is approved",
        ticket.title
    )
}

pub fn isolated_where(canvas: &Canvas) -> String {
    let rounds = rounds(canvas);
    let proposals: usize = rounds.iter().map(|round| round.proposals.len()).sum();
    format!(
        "Isolated canvas · {} · {}",
        plural(rounds.len() as u64, "round", "rounds"),
        plural(proposals as u64, "proposal", "proposals")
    )
}

pub fn proposal_label(index: usize, round: usize) -> String {
    format!("P{} · r{round}", index + 1)
}

pub fn label_of(canvas: &Canvas, key: &str) -> Option<String> {
    rounds(canvas).iter().find_map(|round| {
        round
            .proposals
            .iter()
            .position(|proposal| proposal.key == key)
            .map(|ix| proposal_label(ix, round.number))
    })
}

#[derive(Debug, Clone, PartialEq)]
pub struct Slot {
    pub key: String,
    pub label: String,
    pub leads: bool,
    pub part: Option<String>,
}

pub fn slot_of(canvas: &Canvas, frame: &str) -> Option<Slot> {
    rounds(canvas).iter().find_map(|round| {
        round.proposals.iter().enumerate().find_map(|(ix, unit)| {
            let at = unit.frames.iter().position(|member| member.id == frame)?;
            let count = unit.frames.len();
            Some(Slot {
                key: unit.key.to_owned(),
                label: proposal_label(ix, round.number),
                leads: at == 0,
                part: (count > 1).then(|| format!("screen {} of {count}", at + 1)),
            })
        })
    })
}

pub fn chosen_note(canvas: &Canvas, ticket: &Ticket) -> String {
    let label = |frame: &Option<String>| frame.as_deref().and_then(|frame| label_of(canvas, frame));
    if let Some(label) = label(&ticket.approved) {
        return format!("Approved {label} · {}", handed_to(ticket));
    }
    match label(&ticket.chosen) {
        Some(label) => format!("Chosen {label} · not approved yet"),
        None => NOTHING_CHOSEN.to_owned(),
    }
}

fn handed_to(ticket: &Ticket) -> String {
    if ticket.feature.is_empty() {
        "pinned for Engineering".to_owned()
    } else {
        format!("pinned to “{}” for Engineering", ticket.feature)
    }
}

pub fn approved_banner(canvas: &Canvas, ticket: &Ticket) -> Option<String> {
    let label = label_of(canvas, ticket.approved.as_deref()?)?;
    Some(format!(
        "Approved {label}: it is the design {}; Engineering builds from it. The design ticket is done.",
        handed_to(ticket)
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChoiceStep {
    Choose,
    Approve,
    Closed,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Choice {
    pub label: &'static str,
    pub primary: bool,
    pub step: ChoiceStep,
}

pub fn choice(ticket: &Ticket, frame: &str) -> Choice {
    match (ticket.approved.as_deref(), ticket.chosen.as_deref()) {
        (Some(approved), _) => Choice {
            label: if approved == frame {
                APPROVED
            } else {
                USE_THIS
            },
            primary: approved == frame,
            step: ChoiceStep::Closed,
        },
        (None, Some(chosen)) if chosen == frame => Choice {
            label: APPROVE,
            primary: true,
            step: ChoiceStep::Approve,
        },
        _ => Choice {
            label: USE_THIS,
            primary: false,
            step: ChoiceStep::Choose,
        },
    }
}

/// Every mode spawns new proposals in a new round; none edits a proposal in place.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IterationMode {
    Change,
    Reference,
    Combine,
    Sketch,
    Edit,
    Area,
}

impl IterationMode {
    pub const ALL: [IterationMode; 6] = [
        Self::Change,
        Self::Reference,
        Self::Combine,
        Self::Sketch,
        Self::Edit,
        Self::Area,
    ];

    /// The word the agent's instructions know the mode by.
    pub fn key(self) -> &'static str {
        match self {
            Self::Change => "change",
            Self::Reference => "reference",
            Self::Combine => "combine",
            Self::Sketch => "sketch",
            Self::Edit => "edit",
            Self::Area => "area",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Change => "Change",
            Self::Reference => "Reference",
            Self::Combine => "Combine",
            Self::Sketch => "Sketch",
            Self::Edit => "Save edits",
            Self::Area => "Area",
        }
    }

    /// `proposal` is its label, such as "P1 · r1".
    pub fn draft(self, proposal: &str) -> String {
        let ask = match self {
            Self::Change => format!("Change {proposal} as a new proposal: "),
            Self::Reference => format!("Using the app screens as a reference (name them), spawn new proposals like {proposal}: "),
            Self::Combine => format!("Combine {proposal} with elements from other proposals (name them) into one new proposal: "),
            Self::Sketch => format!("Using the attached sketch, spawn a new proposal that builds on {proposal}: "),
            Self::Edit => format!("I edited {proposal} directly. Save the current result as a new proposal in a new round, keeping the original. "),
            Self::Area => format!("In {proposal}, discuss and change only this area (name it): "),
        };
        format!("[{}] {ask}", self.key())
    }
}

pub fn approve_failed(error: &str) -> String {
    format!("The proposal was not approved: {error} Your choice is kept, so you can approve again.")
}

pub fn pickup_label(ticket: &Ticket, selected_view: Option<&str>) -> String {
    match selected_view {
        _ if ticket.picked => "Open".to_owned(),
        Some(view) => format!("Pick up for {view}"),
        None => "Pick up".to_owned(),
    }
}

pub fn ticket_line(ticket: &Ticket) -> String {
    let place = if ticket.view_name.is_empty() {
        "No view on the canvas yet".to_owned()
    } else {
        format!("For {}", ticket.view_name)
    };
    let work = if ticket.picked {
        format!(
            "{} in {}",
            plural(ticket.proposals, "proposal", "proposals"),
            plural(ticket.rounds, "round", "rounds")
        )
    } else {
        "Not picked up".to_owned()
    };
    format!("{place} · {work}")
}

pub fn pickup_body(view: Option<&str>) -> Value {
    match view {
        Some(view) => json!({ "view": view }),
        None => json!({}),
    }
}

/// The canvas read returns the affected app screens as the sub-agent's grounding.
pub fn start_request(ticket: &Ticket) -> String {
    let subject = if ticket.view_name.is_empty() {
        String::new()
    } else {
        format!(" for the {} view", ticket.view_name)
    };
    format!(
        "Draft round 1 of proposals{subject} for the design ticket “{}”: first read the application canvas screens the ticket affects (the canvas read returns them as app.screens, and any other app screen on request), then propose two to four distinct directions built on those screens, from the brief.",
        ticket.title
    )
}

pub fn reset_question(canvas: &Canvas) -> String {
    let rounds = rounds(canvas);
    let proposals: usize = rounds.iter().map(|round| round.proposals.len()).sum();
    format!(
        "Reset to zero? This discards {} in {} and the design agent's conversation, then the agent drafts a fresh round 1 from the brief. The brief and the application canvas stay.",
        plural(proposals as u64, "proposal", "proposals"),
        plural(rounds.len() as u64, "round", "rounds")
    )
}

#[derive(Debug, Clone, PartialEq)]
pub struct Progress {
    pub running: bool,
    pub label: &'static str,
    pub line: Option<String>,
}

pub fn progress(running: bool, status: Option<&str>, entries: &[ChatEntry]) -> Progress {
    if !running {
        return Progress {
            running,
            label: PAIRED,
            line: None,
        };
    }
    let line = latest_line(entries)
        .or_else(|| {
            status
                .map(str::to_owned)
                .filter(|status| !status.is_empty())
        })
        .unwrap_or_else(|| WORKING.to_owned());
    Progress {
        running,
        label: AGENT_WORKING,
        line: Some(line),
    }
}

pub const TICKETS_HEADING: &str = "Design tickets";
pub const NO_TICKETS: &str =
    "No open design tickets. A ticket that needs design appears here to pick up.";
pub const TICKETS_HINT: &str = "Highlighted views have proposals waiting. Click one to open it on an isolated canvas paired with the design agent.";
pub const BACK: &str = "← Application canvas";
pub const PAIRED: &str = "Design agent · paired with this view";
pub const AGENT_WORKING: &str = "Design agent · working";
pub const OPENING_AGENT: &str = "Opening the design agent…";
pub const FEEDBACK_PLACEHOLDER: &str = "Feedback for the next round…";
pub const NEWEST: &str = "Newest ▸";
pub const USE_THIS: &str = "Use this";
pub const APPROVE: &str = "Approve this design";
pub const APPROVING: &str = "Approving…";
pub const APPROVED: &str = "Approved";
pub const TRY_AGAIN: &str = "Try again";
pub const NOTHING_CHOSEN: &str = "Nothing chosen yet.";
pub const NO_ROUNDS: &str = "No proposals yet. The design agent drafts round 1 from the brief; your feedback starts the next round.";
pub const OPENING_CANVAS: &str = "Opening the ticket's canvas…";
pub const WORKING: &str = "Design agent is working…";
pub const RESET: &str = "Reset…";
pub const RESET_HINT: &str =
    "Discard every proposal and have the design agent start over from the brief.";
pub const RESET_CONFIRM: &str = "Reset and start over";
pub const RESETTING: &str = "Resetting…";
pub const RESET_KEEP: &str = "Keep proposals";

#[cfg(test)]
mod tests {
    use super::*;

    fn canvas() -> Canvas {
        serde_json::from_value(json!({
            "rooms": [
                { "id": "round_1", "title": "Round 1", "role": "proposal" },
                { "id": "round_2", "title": "Round 2", "role": "proposal" }
            ],
            "frames": [
                { "id": "a", "room": "round_1", "name": "Split" },
                { "id": "b", "room": "round_1", "name": "Tabs" },
                { "id": "c", "room": "round_2", "name": "Split, calmer" }
            ]
        }))
        .unwrap()
    }

    fn ticket(view: Option<&str>, proposals: u64, picked: bool) -> Ticket {
        Ticket {
            id: "task_d".into(),
            title: "Redesign ticket detail".into(),
            view: view.map(str::to_owned),
            view_name: view.map(|_| "Ticket detail".to_owned()).unwrap_or_default(),
            picked,
            proposals,
            rounds: u64::from(proposals > 0),
            ..Default::default()
        }
    }

    #[test]
    fn rounds_hold_their_proposals_in_order() {
        let canvas = canvas();
        let rounds = rounds(&canvas);
        let shape: Vec<(usize, Vec<&str>)> = rounds
            .iter()
            .map(|round| {
                (
                    round.number,
                    round.proposals.iter().map(|f| f.key).collect(),
                )
            })
            .collect();
        assert_eq!(shape, vec![(1, vec!["a", "b"]), (2, vec!["c"])]);
        assert_eq!(label_of(&canvas, "b").as_deref(), Some("P2 · r1"));
        assert_eq!(label_of(&canvas, "c").as_deref(), Some("P1 · r2"));
        assert_eq!(
            isolated_where(&canvas),
            "Isolated canvas · 2 rounds · 3 proposals"
        );
        assert_eq!(
            isolated_where(&Canvas::default()),
            "Isolated canvas · 0 rounds · 0 proposals"
        );
    }

    #[test]
    fn the_chip_counts_views_with_proposals_else_tickets_to_pick_up() {
        let one = [
            ticket(Some("detail"), 2, true),
            ticket(Some("detail"), 1, true),
        ];
        assert_eq!(chip(&one).as_deref(), Some("1 view has pending proposals"));
        let two = [
            ticket(Some("detail"), 2, true),
            ticket(Some("inbox"), 1, true),
        ];
        assert_eq!(
            chip(&two).as_deref(),
            Some("2 views have pending proposals")
        );
        let waiting = [ticket(None, 0, false)];
        assert_eq!(
            chip(&waiting).as_deref(),
            Some("1 design ticket to pick up")
        );
        assert_eq!(chip(&[]), None);
    }

    #[test]
    fn a_highlighted_view_says_what_waits_and_that_a_click_opens_it() {
        let tickets = [
            ticket(Some("detail"), 2, true),
            ticket(Some("inbox"), 1, true),
        ];
        let here = on_view(&tickets, "detail");
        assert_eq!(view_label(&here), "● 2 proposals · tap to open");
        let fresh = ticket(Some("detail"), 0, false);
        assert_eq!(view_label(&[&fresh]), "● Design ticket · tap to open");
    }

    #[test]
    fn the_isolated_canvas_names_its_ticket_and_keeps_the_app_unchanged() {
        let t = ticket(Some("detail"), 2, true);
        assert_eq!(isolated_title(&t), "Isolated canvas · Ticket detail");
        assert_eq!(
            isolated_banner(&t),
            "Isolated canvas for ticket “Redesign ticket detail” · the application canvas is unchanged until a proposal is approved"
        );
        assert_eq!(
            isolated_title(&ticket(None, 0, false)),
            "Isolated canvas · Redesign ticket detail"
        );
    }

    #[test]
    fn a_chosen_proposal_is_approved_next_and_then_says_where_it_went() {
        let canvas = canvas();
        let mut t = ticket(Some("detail"), 3, true);
        assert_eq!(chosen_note(&canvas, &t), NOTHING_CHOSEN);
        assert_eq!(choice(&t, "b").step, ChoiceStep::Choose);
        t.chosen = Some("b".into());
        assert_eq!(
            chosen_note(&canvas, &t),
            "Chosen P2 · r1 · not approved yet"
        );
        assert_eq!(
            choice(&t, "b"),
            Choice {
                label: APPROVE,
                primary: true,
                step: ChoiceStep::Approve
            }
        );
        assert_eq!(
            choice(&t, "a"),
            Choice {
                label: USE_THIS,
                primary: false,
                step: ChoiceStep::Choose
            }
        );
        assert_eq!(approved_banner(&canvas, &t), None);

        t.approved = Some("b".into());
        t.feature = "Ticket detail v2".into();
        assert_eq!(
            chosen_note(&canvas, &t),
            "Approved P2 · r1 · pinned to “Ticket detail v2” for Engineering"
        );
        assert_eq!(
            approved_banner(&canvas, &t).as_deref(),
            Some("Approved P2 · r1: it is the design pinned to “Ticket detail v2” for Engineering; Engineering builds from it. The design ticket is done.")
        );
        assert_eq!(
            choice(&t, "b"),
            Choice {
                label: APPROVED,
                primary: true,
                step: ChoiceStep::Closed
            }
        );
        assert_eq!(
            choice(&t, "a").step,
            ChoiceStep::Closed,
            "nothing else can be chosen once approved"
        );

        t.chosen = Some("gone".into());
        t.approved = None;
        assert_eq!(chosen_note(&canvas, &t), NOTHING_CHOSEN);
    }

    #[test]
    fn a_failed_approval_says_why_and_that_it_can_be_retried() {
        let said = approve_failed(
            "The Canvas node in this project's workflow is not connected to Engineering.",
        );
        assert!(said.starts_with("The proposal was not approved: The Canvas node"));
        assert!(said.ends_with("Your choice is kept, so you can approve again."));
    }

    #[test]
    fn a_ticket_is_picked_up_for_the_selected_view_or_opened() {
        let fresh = ticket(None, 0, false);
        assert_eq!(pickup_label(&fresh, Some("Inbox")), "Pick up for Inbox");
        assert_eq!(pickup_label(&fresh, None), "Pick up");
        assert_eq!(
            pickup_label(&ticket(Some("detail"), 0, true), Some("Inbox")),
            "Open"
        );
        assert_eq!(pickup_body(Some("detail")), json!({ "view": "detail" }));
        assert_eq!(pickup_body(None), json!({}));
        assert_eq!(
            ticket_line(&fresh),
            "No view on the canvas yet · Not picked up"
        );
        assert_eq!(
            ticket_line(&ticket(Some("detail"), 2, true)),
            "For Ticket detail · 2 proposals in 1 round"
        );
        let start = start_request(&ticket(Some("detail"), 0, false));
        assert!(start.contains("for the Ticket detail view"));
        assert!(start.contains("application canvas screens the ticket affects"));
    }

    #[test]
    fn the_reset_question_says_what_goes_and_what_stays() {
        let question = reset_question(&canvas());
        assert!(question.starts_with("Reset to zero? This discards 3 proposals in 2 rounds"));
        assert!(question.contains("fresh round 1 from the brief"));
        assert!(question.contains("The brief and the application canvas stay."));
        assert!(reset_question(&Canvas::default()).contains("0 proposals in 0 rounds"));
    }

    #[test]
    fn the_sub_agent_shows_whether_it_works_and_what_it_did_last() {
        let idle = progress(false, None, &[]);
        assert_eq!((idle.running, idle.label, idle.line), (false, PAIRED, None));
        let entries: Vec<ChatEntry> = serde_json::from_value(json!([
            { "key": "u", "role": "user", "kind": "text", "text": "Draft round 1" },
            { "key": "a", "role": "agent", "kind": "text", "text": "Reading the brief." }
        ]))
        .unwrap();
        let working = progress(true, Some("Design agent is working…"), &entries);
        assert_eq!(working.label, AGENT_WORKING);
        assert_eq!(working.line.as_deref(), Some("Reading the brief."));
        let queued = progress(true, Some("Waiting for a computer"), &entries[..1]);
        assert_eq!(queued.line.as_deref(), Some("Waiting for a computer"));
        assert_eq!(progress(true, None, &[]).line.as_deref(), Some(WORKING));
    }

    #[test]
    fn a_page_reads_leniently() {
        let page: TicketPage = serde_json::from_value(json!({
            "ticket": { "id": "task_d", "title": "T", "view": null, "chosen": "a", "approved": null, "picked": true },
            "canvas": { "rooms": [], "frames": [] }
        }))
        .unwrap();
        assert_eq!(page.ticket.chosen.as_deref(), Some("a"));
        assert!(page.ticket.picked);
    }

    #[test]
    fn frames_sharing_a_proposal_are_one_unit_chosen_together() {
        let canvas: Canvas = serde_json::from_value(json!({
            "rooms": [{ "id": "round_1", "title": "Round 1", "role": "proposal" }],
            "frames": [
                { "id": "a1", "room": "round_1", "name": "List", "proposal": "a" },
                { "id": "b", "room": "round_1", "name": "Solo" },
                { "id": "a2", "room": "round_1", "name": "Detail", "proposal": "a" }
            ]
        }))
        .unwrap();
        let round = &rounds(&canvas)[0];
        assert_eq!(round.proposals.len(), 2);
        assert_eq!(round.proposals[0].frames.len(), 2);
        assert_eq!(label_of(&canvas, "a").as_deref(), Some("P1 · r1"));
        assert_eq!(label_of(&canvas, "b").as_deref(), Some("P2 · r1"));
        let first = slot_of(&canvas, "a1").unwrap();
        let second = slot_of(&canvas, "a2").unwrap();
        assert_eq!((first.key.as_str(), first.leads), ("a", true));
        assert_eq!((second.key.as_str(), second.leads), ("a", false));
        assert_eq!(second.part.as_deref(), Some("screen 2 of 2"));
        assert_eq!(slot_of(&canvas, "b").unwrap().part, None);
    }

    #[test]
    fn every_iteration_mode_names_the_proposal_and_spawns_a_new_one() {
        for mode in IterationMode::ALL {
            let draft = mode.draft("P2 · r1");
            assert!(draft.starts_with(&format!("[{}]", mode.key())));
            assert!(draft.contains("P2 · r1"));
        }
        assert_eq!(IterationMode::ALL.len(), 6);
    }
}
