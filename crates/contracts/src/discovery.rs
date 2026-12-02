//! Discovery: the parts of `packages/contracts/src/discovery.ts` Rust reads.

use crate::view;

/// The approval a blocked discovery opens: the agent's request for the access
/// it named. Its run holds until the user answers it, and the answer goes
/// back to the agent.
pub const DISCOVERY_ACCESS_ACTION: &str = "discovery_access";

/// The approval an options record opens: the approaches discovery found,
/// shown inline in the workstream. The run holds until the user chooses one
/// (or writes their own), and the choice goes back to the agent.
pub const DISCOVERY_CHOICE_ACTION: &str = "discovery_choice";

/// The most approaches one discovery offers to choose from.
pub const DISCOVERY_OPTIONS_MAX: i64 = 6;

/// The longest text an option field, or the user's own approach, may be.
pub const DISCOVERY_OPTION_TEXT_MAX: i64 = 2000;

/// What the workstream asks of the user while discovery waits on them
/// (`discoveryAttention`): `(title, detail)`, or `None` when nothing waits.
pub fn discovery_attention(status: &str) -> Option<(&'static str, &'static str)> {
    match status {
        "blocked" => Some((
            "Discovery blocked · Missing access",
            "The agent could not inspect what it needs. Supply the access, then start the ticket again.",
        )),
        "split_proposed" => Some((
            "Discovery needs a decision",
            "Discovery recommends splitting this ticket. Split it, adjust the split or accept the risk from the ticket.",
        )),
        "options_proposed" => Some((
            "Discovery needs your choice",
            "Discovery found materially different approaches. Choose one in this workstream, or write your own.",
        )),
        "needs_human" => Some((
            "Discovery needs a person",
            "Discovery could not settle this ticket on its own. Proceed anyway from the ticket, or start it again to re-run discovery.",
        )),
        _ => None,
    }
}

/// States in which nothing may be implemented: the run waits on the user.
pub const DISCOVERY_OPEN_STATUSES: &[&str] = &["blocked", "split_proposed", "needs_human", "options_proposed"];

/// How a failure was observed.
pub const REPRODUCTION_HOWS: &[&str] = &["investigate", "tool", "test"];

/// A rough size, as an option states it.
pub const DISCOVERY_OPTION_SIZES: &[&str] = &["small", "medium", "large"];

/// The words the ticket, the board and the conversation share for a state;
/// `None` for a status discovery does not know.
pub fn discovery_state_label(status: &str) -> Option<&'static str> {
    Some(match status {
        "discovering" => "Discovering",
        "blocked" => "Needs you · Missing access",
        "proceed" => "Implementing",
        "split_proposed" => "Needs you · Decide how to proceed",
        "risk_accepted" => "Implementing · Risk accepted",
        "split_recorded" => "Split recorded",
        "needs_human" => "Needs you · A person decides",
        "options_proposed" => "Needs you · Choose an approach",
        "option_chosen" => "Implementing · Approach chosen",
        _ => return None,
    })
}

/// One materially different approach discovery found.
#[view]
pub struct DiscoveryOption {
    pub title: String,
    pub changes: String,
    pub manual_steps: Vec<String>,
    pub repositories: Vec<String>,
    /// One of [`DISCOVERY_OPTION_SIZES`].
    pub size: String,
    pub risk: String,
    pub violates: Vec<String>,
}

/// One option in words, as the workstream's choice card shows it.
#[view]
pub struct DiscoveryOptionCard {
    pub number: i64,
    pub title: String,
    pub size: String,
    pub changes: String,
    pub manual: String,
    pub has_manual_steps: bool,
    pub repositories: String,
    pub risk: Option<String>,
    pub breaks: Option<String>,
}

fn option_size_label(size: &str) -> &'static str {
    match size {
        "small" => "Small",
        "large" => "Large",
        _ => "Medium",
    }
}

/// What an option leaves for a person, in one line, either way.
pub fn discovery_option_manual_line(option: &DiscoveryOption) -> String {
    if option.manual_steps.is_empty() {
        "No manual steps: nothing is left for a person to do by hand.".to_string()
    } else {
        format!("You would still do by hand: {}", option.manual_steps.join("; "))
    }
}

/// The constraints an option breaks, in one line, or `None` when it breaks none.
pub fn discovery_option_violation_line(option: &DiscoveryOption) -> Option<String> {
    (!option.violates.is_empty())
        .then(|| format!("Breaks your constraint: {}", option.violates.iter().map(|c| format!("\"{c}\"")).collect::<Vec<_>>().join("; ")))
}

pub fn discovery_option_card(option: &DiscoveryOption, index: usize) -> DiscoveryOptionCard {
    DiscoveryOptionCard {
        number: index as i64 + 1,
        title: option.title.clone(),
        size: option_size_label(&option.size).to_string(),
        changes: format!("Changes: {}", option.changes),
        manual: discovery_option_manual_line(option),
        has_manual_steps: !option.manual_steps.is_empty(),
        repositories: format!(
            "Repositories: {}",
            if option.repositories.is_empty() { "this repository only".to_string() } else { option.repositories.join(", ") }
        ),
        risk: (!option.risk.is_empty()).then(|| format!("Risk: {}", option.risk)),
        breaks: discovery_option_violation_line(option),
    }
}

/// The choice in one line: a numbered option, or the user's own approach.
/// `option` is the chosen number as JavaScript writes it.
pub fn discovery_choice_line(option: Option<&str>, title: &str, text: &str) -> String {
    let Some(option) = option else { return format!("Your own approach: {text}") };
    let head = format!("{option}. {title}");
    if text.is_empty() {
        head
    } else {
        format!("{head} — {text}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn option_cards_and_choices_read_as_the_typescript_wording() {
        let option = DiscoveryOption {
            title: "Resolve mode".into(),
            changes: "the runner".into(),
            manual_steps: vec![],
            repositories: vec!["api".into(), "web".into()],
            size: "bogus".into(),
            risk: String::new(),
            violates: vec!["no downtime".into()],
        };
        let card = discovery_option_card(&option, 1);
        assert_eq!(card.number, 2);
        assert_eq!(card.size, "Medium");
        assert_eq!(card.manual, "No manual steps: nothing is left for a person to do by hand.");
        assert_eq!(card.repositories, "Repositories: api, web");
        assert_eq!(card.risk, None);
        assert_eq!(card.breaks.as_deref(), Some("Breaks your constraint: \"no downtime\""));
        assert_eq!(discovery_choice_line(Some("2"), "Resolve mode", "and test"), "2. Resolve mode — and test");
        assert_eq!(discovery_choice_line(None, "", "mine"), "Your own approach: mine");
        assert_eq!(discovery_state_label("options_proposed"), Some("Needs you · Choose an approach"));
        assert_eq!(discovery_state_label("nope"), None);
    }

    #[test]
    fn attention_matches_the_typescript_wording() {
        let vectors = crate::workstream_attention::tests::vectors();
        for case in vectors["discovery"].as_array().unwrap() {
            let got = discovery_attention(case["status"].as_str().unwrap()).map(|(title, detail)| serde_json::json!({ "title": title, "detail": detail }));
            assert_eq!(got.unwrap_or(serde_json::Value::Null), case["attention"], "{case}");
        }
    }
}
