//! Discovery on a ticket: what the engineering agent inspected before it
//! implemented, the decision the user takes when it recommends a split, and
//! the approach they choose when it offers options.
//!
//! The server owns the state's wording (`TaskDiscovery::label`, each option's
//! card) and the rules; this module only reads it for the board card and the
//! ticket's Now section, and builds the commands the user can send,
//! `projectTask.decideDiscovery` and `projectTask.chooseDiscoveryOption`.
//! Nothing here starts, splits or implements.

use crate::design::{DiscoveryPackage, ProjectTask, TaskDiscovery};
use serde_json::{json, Value};

pub const DECIDE_FAILED: &str = "Could not record the decision.";
pub const CHOOSE_FAILED: &str = "Could not send your choice.";
pub const CHOOSE_NOTHING: &str = "Choose one of the approaches, or write your own.";
pub const SPLIT_NEEDS_TWO: &str =
    "A split needs at least two work packages, each with a title and the risk it removes.";

/// The discovery a ticket carries; design tickets never do.
pub fn discovery_of(task: &ProjectTask) -> Option<&TaskDiscovery> {
    if task.kind == "design" {
        return None;
    }
    task.discovery.as_ref()
}

/// What a board card says about discovery, and whether it needs the user.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiscoveryCue {
    pub label: String,
    /// The run waits on the user (blocked, or a split to decide).
    pub needs_you: bool,
}

/// The cue for a card: the state while the ticket is in progress, and any
/// open decision wherever the ticket sits. A settled state on a ticket that
/// moved on says nothing.
pub fn card_cue(task: &ProjectTask) -> Option<DiscoveryCue> {
    let discovery = discovery_of(task)?;
    (discovery.open || task.status == "in_progress").then(|| DiscoveryCue {
        label: discovery.label.clone(),
        needs_you: discovery.open,
    })
}

/// The state in words for the ticket header, when discovery has one to say.
pub fn headline(task: &ProjectTask) -> Option<String> {
    card_cue(task).map(|cue| cue.label)
}

/// Whether the user can split, adjust or accept: only an open split.
pub fn can_decide(discovery: &TaskDiscovery) -> bool {
    discovery.status == "split_proposed"
}

/// Whether the user can choose an approach: only open options.
pub fn can_choose(discovery: &TaskDiscovery) -> bool {
    discovery.status == "options_proposed" && !discovery.option_cards.is_empty()
}

/// What open options say on the ticket: what discovery found, and that the
/// work waits for the choice wherever discovery ran.
pub fn options_line(discovery: &TaskDiscovery) -> String {
    let summary = discovery.summary.trim();
    let found = if summary.is_empty() {
        "Discovery found materially different ways to solve this ticket."
    } else {
        summary
    };
    format!("{found} Implementation waits for your choice: choose an approach, or write your own.")
}

/// `projectTask.chooseDiscoveryOption`: option `number`, or the user's own
/// approach in `text` when `number` is `None`. A note beside an option rides
/// along; an empty own approach is refused here with the server's words.
pub fn choose_payload(task_id: &str, number: Option<u32>, text: &str) -> Result<Value, &'static str> {
    let text = text.trim();
    let mut payload = json!({ "taskId": task_id });
    match number {
        Some(number) => payload["option"] = json!(number),
        None if text.is_empty() => return Err(CHOOSE_NOTHING),
        None => {}
    }
    if !text.is_empty() {
        payload["text"] = json!(text);
    }
    Ok(payload)
}

/// Whether the user can proceed without a split: discovery needs a person
/// (it asked something, or could not run). Starting the ticket again re-runs it.
pub fn can_proceed_anyway(discovery: &TaskDiscovery) -> bool {
    discovery.status == "needs_human"
}

/// What a discovery that needs a person says on the ticket, and the two ways
/// out the user has: proceed anyway, or start the ticket again.
pub fn needs_person_line(discovery: &TaskDiscovery) -> String {
    let summary = discovery.summary.trim();
    let what = match (discovery.failed, summary.is_empty()) {
        (true, true) => "Discovery could not run on this ticket.".to_owned(),
        (true, false) => format!("Discovery could not run: {summary}"),
        (false, true) => "Discovery could not settle this ticket on its own.".to_owned(),
        (false, false) => summary.to_owned(),
    };
    format!("{what} Nothing is implemented until you proceed anyway, or start the ticket again to re-run discovery.")
}

/// One package as the adjust form edits it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PackageDraft {
    pub title: String,
    pub risk: String,
}

/// The proposed split as editable drafts.
pub fn drafts(discovery: &TaskDiscovery) -> Vec<PackageDraft> {
    discovery
        .packages
        .iter()
        .map(|package| PackageDraft {
            title: package.title.clone(),
            risk: package.risk.clone(),
        })
        .collect()
}

/// `projectTask.decideDiscovery` for a split, as suggested or adjusted. Blank
/// packages are refused here with the server's rule so nothing is sent that
/// the server would refuse.
pub fn split_payload(task_id: &str, drafts: &[PackageDraft]) -> Result<Value, &'static str> {
    let packages: Vec<Value> = drafts
        .iter()
        .map(|draft| (draft.title.trim(), draft.risk.trim()))
        .map(|(title, risk)| json!({ "title": title, "risk": risk }))
        .collect();
    let blank = drafts
        .iter()
        .any(|draft| draft.title.trim().is_empty() || draft.risk.trim().is_empty());
    if packages.len() < 2 || blank {
        return Err(SPLIT_NEEDS_TWO);
    }
    Ok(json!({ "taskId": task_id, "decision": "split", "packages": packages }))
}

/// `projectTask.decideDiscovery` for accepting the risk and continuing.
pub fn accept_payload(task_id: &str) -> Value {
    json!({ "taskId": task_id, "decision": "accept_risk" })
}

/// The risks the user would be accepting, in one sentence for the confirm step.
pub fn accept_summary(discovery: &TaskDiscovery) -> String {
    let risks = accepted_risks(discovery);
    if risks.is_empty() && can_proceed_anyway(discovery) {
        "Continue this ticket without waiting for discovery to settle it.".to_owned()
    } else if risks.is_empty() {
        "Continue this ticket without splitting it.".to_owned()
    } else {
        format!(
            "Continue this ticket with {} as known risks.",
            risks.join("; ")
        )
    }
}

/// The risks discovery found plus the ones each proposed package would remove.
fn accepted_risks(discovery: &TaskDiscovery) -> Vec<String> {
    let mut risks: Vec<String> = Vec::new();
    for risk in discovery
        .risks
        .iter()
        .chain(discovery.packages.iter().map(|package: &DiscoveryPackage| &package.risk))
    {
        if !risks.contains(risk) {
            risks.push(risk.clone());
        }
    }
    risks
}

/// What was inspected and what could not be, as labelled lines.
pub fn evidence(discovery: &TaskDiscovery) -> Vec<(&'static str, String)> {
    let join = |items: &[String], none: &str| {
        if items.is_empty() {
            none.to_owned()
        } else {
            items.join(" · ")
        }
    };
    let mut lines = vec![
        ("Inspected", join(&discovery.inspected, "Nothing recorded")),
        (
            "Could not inspect",
            join(&discovery.could_not_inspect, "None required for this assessment."),
        ),
    ];
    if !discovery.risks.is_empty() {
        lines.push(("Risks found", discovery.risks.join(" · ")));
    }
    lines
}

/// The recorded decision as one line that stays on the ticket: who, when and what.
pub fn receipt(discovery: &TaskDiscovery) -> Option<String> {
    let decision = discovery.decision.as_ref()?;
    let day = decision
        .decided_at
        .get(..10)
        .unwrap_or(&decision.decided_at);
    let what = if decision.kind == "split" {
        let titles: Vec<&str> = decision.packages.iter().map(|p| p.title.as_str()).collect();
        format!("Created {}.", titles.join(" and "))
    } else if decision.accepted.is_empty() {
        "Accepted the risk.".to_owned()
    } else {
        format!("Accepted {}.", decision.accepted.join("; "))
    };
    let by = if decision.decided_by.is_empty() {
        String::new()
    } else {
        format!("{} · ", decision.decided_by)
    };
    Some(format!("{by}{day} · {what}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::design::DiscoveryDecision;

    fn package(title: &str, risk: &str) -> DiscoveryPackage {
        DiscoveryPackage {
            title: title.into(),
            risk: risk.into(),
        }
    }

    fn split() -> TaskDiscovery {
        TaskDiscovery {
            status: "split_proposed".into(),
            label: "Needs you · Decide how to proceed".into(),
            open: true,
            inspected: vec!["Webhook dispatcher".into(), "Retry tests".into()],
            risks: vec!["Duplicate webhooks".into()],
            packages: vec![
                package("Make delivery idempotent", "Prevents duplicates."),
                package("Route through the queue", "Gives a rollback path."),
            ],
            ..Default::default()
        }
    }

    #[test]
    fn discovery_that_needs_a_person_offers_both_ways_out() {
        let failed = TaskDiscovery {
            status: "needs_human".into(),
            open: true,
            failed: true,
            summary: "Claude Code is not assigned to this project.".into(),
            ..Default::default()
        };
        assert!(can_proceed_anyway(&failed));
        assert!(!can_decide(&failed));
        let line = needs_person_line(&failed);
        assert!(line.starts_with("Discovery could not run: Claude Code is not assigned"));
        assert!(line.contains("proceed anyway") && line.contains("start the ticket again"));
        let question = TaskDiscovery {
            failed: false,
            summary: "Which repository should this target?".into(),
            ..failed
        };
        assert!(needs_person_line(&question).starts_with("Which repository should this target?"));
        assert!(!can_proceed_anyway(&split()));
    }

    fn task(discovery: Option<TaskDiscovery>, status: &str) -> ProjectTask {
        ProjectTask {
            id: "t1".into(),
            kind: "feature".into(),
            status: status.into(),
            discovery,
            ..Default::default()
        }
    }

    #[test]
    fn the_card_says_the_state_while_in_progress_and_any_open_decision() {
        assert!(card_cue(&task(None, "in_progress")).is_none());
        let cue = card_cue(&task(Some(split()), "in_progress")).unwrap();
        assert_eq!(cue.label, "Needs you · Decide how to proceed");
        assert!(cue.needs_you);
        // Moved elsewhere, an open decision still needs the user.
        assert!(card_cue(&task(Some(split()), "backlog")).unwrap().needs_you);
        let settled = TaskDiscovery {
            status: "proceed".into(),
            label: "Implementing".into(),
            ..Default::default()
        };
        assert_eq!(
            card_cue(&task(Some(settled.clone()), "in_progress")),
            Some(DiscoveryCue {
                label: "Implementing".into(),
                needs_you: false
            })
        );
        assert!(card_cue(&task(Some(settled), "done")).is_none());
    }

    #[test]
    fn a_design_ticket_has_no_discovery() {
        let mut t = task(Some(split()), "in_progress");
        t.kind = "design".into();
        assert!(discovery_of(&t).is_none());
        assert!(card_cue(&t).is_none());
    }

    #[test]
    fn only_an_open_split_can_be_decided() {
        assert!(can_decide(&split()));
        let blocked = TaskDiscovery {
            status: "blocked".into(),
            open: true,
            ..Default::default()
        };
        assert!(!can_decide(&blocked));
    }

    #[test]
    fn a_split_sends_the_packages_as_suggested_or_adjusted() {
        let suggested = drafts(&split());
        assert_eq!(
            split_payload("t1", &suggested).unwrap(),
            json!({
                "taskId": "t1",
                "decision": "split",
                "packages": [
                    { "title": "Make delivery idempotent", "risk": "Prevents duplicates." },
                    { "title": "Route through the queue", "risk": "Gives a rollback path." },
                ]
            })
        );
        let mut adjusted = suggested.clone();
        adjusted[0].title = "  Idempotent first  ".into();
        assert_eq!(
            split_payload("t1", &adjusted).unwrap()["packages"][0]["title"],
            "Idempotent first"
        );
        adjusted[1].risk = "   ".into();
        assert_eq!(split_payload("t1", &adjusted), Err(SPLIT_NEEDS_TWO));
        assert_eq!(split_payload("t1", &suggested[..1]), Err(SPLIT_NEEDS_TWO));
    }

    #[test]
    fn accepting_the_risk_names_what_is_accepted() {
        assert_eq!(
            accept_payload("t1"),
            json!({ "taskId": "t1", "decision": "accept_risk" })
        );
        assert_eq!(
            accept_summary(&split()),
            "Continue this ticket with Duplicate webhooks; Prevents duplicates.; Gives a rollback path. as known risks."
        );
    }

    #[test]
    fn evidence_says_what_could_not_be_inspected() {
        let lines = evidence(&split());
        assert_eq!(lines[0], ("Inspected", "Webhook dispatcher · Retry tests".to_owned()));
        assert_eq!(
            lines[1],
            ("Could not inspect", "None required for this assessment.".to_owned())
        );
        let blocked = TaskDiscovery {
            could_not_inspect: vec!["Staging queue".into()],
            ..Default::default()
        };
        let lines = evidence(&blocked);
        assert_eq!(lines[0].1, "Nothing recorded");
        assert_eq!(lines[1].1, "Staging queue");
    }

    #[test]
    fn the_decision_stays_on_the_ticket_with_who_and_when() {
        let mut d = split();
        assert!(receipt(&d).is_none());
        d.decision = Some(DiscoveryDecision {
            kind: "accept_risk".into(),
            decided_by: "Sjaak Meulen".into(),
            decided_at: "2026-11-18T12:54:00.000Z".into(),
            accepted: vec!["Duplicate webhooks".into()],
            ..Default::default()
        });
        assert_eq!(
            receipt(&d).unwrap(),
            "Sjaak Meulen · 2026-11-18 · Accepted Duplicate webhooks."
        );
        d.decision = Some(DiscoveryDecision {
            kind: "split".into(),
            decided_by: "Ada".into(),
            decided_at: "2026-11-18T12:54:00.000Z".into(),
            packages: d.packages.clone(),
            ..Default::default()
        });
        assert_eq!(
            receipt(&d).unwrap(),
            "Ada · 2026-11-18 · Created Make delivery idempotent and Route through the queue."
        );
    }

    fn options() -> TaskDiscovery {
        serde_json::from_value(serde_json::json!({
            "status": "options_proposed",
            "summary": "P3009 blocks deploys.",
            "label": "Needs you · Choose an approach",
            "open": true,
            "constraints": ["No database operations by hand"],
            "optionCards": [
                { "number": 1, "title": "Runbook", "size": "Small", "changes": "Changes: Marks it applied.",
                  "manual": "You would still do by hand: Run migrate resolve", "hasManualSteps": true,
                  "repositories": "Repositories: this repository only", "risk": null,
                  "breaks": "Breaks your constraint: \"No database operations by hand\"" },
                { "number": 2, "title": "Resolve mode", "size": "Medium", "changes": "Changes: Adds a resolve mode.",
                  "manual": "No manual steps: nothing is left for a person to do by hand.", "hasManualSteps": false,
                  "repositories": "Repositories: iam-service", "risk": "Risk: Shared runner.", "breaks": null }
            ],
            "choiceLine": null
        }))
        .expect("a discovery view")
    }

    #[test]
    fn open_options_are_read_in_the_servers_words_and_can_be_chosen() {
        let d = options();
        assert!(can_choose(&d));
        assert!(!can_decide(&d));
        assert_eq!(d.option_cards.len(), 2);
        assert_eq!(d.option_cards[0].tags(), vec![("needs_action", "Manual steps"), ("failed", "Breaks a constraint")]);
        assert_eq!(
            options_line(&d),
            "P3009 blocks deploys. Implementation waits for your choice: choose an approach, or write your own."
        );
        let chosen = TaskDiscovery { status: "option_chosen".into(), choice_line: Some("2. Resolve mode".into()), ..d };
        assert!(!can_choose(&chosen));
    }

    #[test]
    fn a_choice_sends_an_option_by_number_or_the_users_own_approach() {
        assert_eq!(choose_payload("ptask_1", Some(2), "  ").unwrap(), serde_json::json!({ "taskId": "ptask_1", "option": 2 }));
        assert_eq!(
            choose_payload("ptask_1", Some(1), " Staging first. ").unwrap(),
            serde_json::json!({ "taskId": "ptask_1", "option": 1, "text": "Staging first." })
        );
        assert_eq!(
            choose_payload("ptask_1", None, "Flag it in the deploy job.").unwrap(),
            serde_json::json!({ "taskId": "ptask_1", "text": "Flag it in the deploy job." })
        );
        assert_eq!(choose_payload("ptask_1", None, " "), Err(CHOOSE_NOTHING));
    }
}
