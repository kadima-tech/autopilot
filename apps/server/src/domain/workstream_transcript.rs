//! A workstream's conversation as plain text: what the person asked and what
//! the agent said, oldest first. A node that follows a workstream (one linked
//! to `pr.merged`, say) reads it to see what the agent did and decided, not
//! only the code it left. Tool and activity events are left out.

use sqlx::PgPool;

/// The default bound on a transcript, in characters.
pub const TRANSCRIPT_CHARS: usize = 24_000;

/// `workstreamTranscript`: the dialogue, clipped to `max_chars` (at least 1000) keeping its start and end.
pub async fn workstream_transcript(db: &PgPool, workstream_id: &str, max_chars: usize) -> sqlx::Result<String> {
    let rows: Vec<(String, Option<String>)> = sqlx::query_as(
        "select type, payload->>'text' as text from events
          where chat_surface = 'workstream' and chat_id = $1 and type in ('user.message', 'agent.message')
          order by seq asc",
    )
    .bind(workstream_id)
    .fetch_all(db)
    .await?;
    let lines: Vec<String> = rows
        .into_iter()
        .filter_map(|(kind, text)| {
            let text = text.unwrap_or_default();
            let text = text.trim();
            (!text.is_empty()).then(|| format!("{}: {text}", if kind == "user.message" { "User" } else { "Agent" }))
        })
        .collect();
    Ok(clip_middle(&lines.join("\n\n"), max_chars.max(1_000)))
}

/// `text`, or its first and last halves with a marker where the middle was cut (lengths in UTF-16 units, as in JavaScript).
pub fn clip_middle(text: &str, max_chars: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().collect();
    if units.len() <= max_chars {
        return text.to_string();
    }
    let half = max_chars.saturating_sub(40) / 2;
    let head = String::from_utf16_lossy(&units[..half]);
    let tail = String::from_utf16_lossy(&units[units.len() - half..]);
    format!("{head}\n\n[… {} characters cut …]\n\n{tail}", units.len() - half * 2)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_text_keeps_its_start_and_end() {
        assert_eq!(clip_middle("short", 100), "short");
        let text = "a".repeat(100) + &"b".repeat(100);
        let clipped = clip_middle(&text, 140);
        assert!(clipped.starts_with(&"a".repeat(50)) && clipped.ends_with(&"b".repeat(50)));
        assert!(clipped.contains("[… 100 characters cut …]"));
    }
}
