//! A repeat report's investigation: the parts of
//! `packages/contracts/src/repeat-report.ts` Rust reads.

pub const INVESTIGATION_STATUSES: &[&str] = &["investigating", "recorded", "blocked"];

/// The words the ticket, the board and the conversation share for a state.
pub fn investigation_state_label(status: &str) -> Option<&'static str> {
    Some(match status {
        "investigating" => "Investigating · Why the earlier fixes didn't hold",
        "recorded" => "Investigated · Earlier fixes explained",
        "blocked" => "Needs you · Missing access to investigate",
        _ => return None,
    })
}

pub fn investigation_is_open(status: &str) -> bool {
    status != "recorded"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_status_has_a_label() {
        for status in INVESTIGATION_STATUSES {
            assert!(investigation_state_label(status).is_some(), "{status}");
        }
        assert!(!investigation_is_open("recorded") && investigation_is_open("blocked"));
    }
}
