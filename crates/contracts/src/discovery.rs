//! Discovery: the parts of `packages/contracts/src/discovery.ts` Rust reads.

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn attention_matches_the_typescript_wording() {
        let vectors = crate::workstream_attention::tests::vectors();
        for case in vectors["discovery"].as_array().unwrap() {
            let got = discovery_attention(case["status"].as_str().unwrap()).map(|(title, detail)| serde_json::json!({ "title": title, "detail": detail }));
            assert_eq!(got.unwrap_or(serde_json::Value::Null), case["attention"], "{case}");
        }
    }
}
