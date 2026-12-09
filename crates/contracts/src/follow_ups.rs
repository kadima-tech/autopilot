//! Follow-ups (`follow-ups.ts`): optional recommendations an engineering
//! stream leaves at sign-off. Never blockers.

pub const FOLLOW_UP_MAX_COUNT: usize = 8;
pub const FOLLOW_UP_MAX_LENGTH: usize = 400;

/// The follow-ups in `items`: whitespace collapsed, trimmed, non-empty,
/// unique, capped in count and length (`cleanFollowUps`).
pub fn clean_follow_ups<S: AsRef<str>>(items: &[S]) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for item in items {
        let text: String = item.as_ref().split_whitespace().collect::<Vec<_>>().join(" ").chars().take(FOLLOW_UP_MAX_LENGTH).collect();
        let text = text.trim().to_owned();
        if text.is_empty() || out.contains(&text) {
            continue;
        }
        out.push(text);
        if out.len() >= FOLLOW_UP_MAX_COUNT {
            break;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follow_ups_are_trimmed_unique_and_capped() {
        assert_eq!(clean_follow_ups(&["  Share  counters ", "", "Share counters", "Document 429s"]), ["Share counters", "Document 429s"]);
        let many: Vec<String> = (0..FOLLOW_UP_MAX_COUNT + 3).map(|i| format!("item {i}")).collect();
        assert_eq!(clean_follow_ups(&many).len(), FOLLOW_UP_MAX_COUNT);
        assert_eq!(clean_follow_ups(&["x".repeat(FOLLOW_UP_MAX_LENGTH + 50)])[0].chars().count(), FOLLOW_UP_MAX_LENGTH);
    }
}
