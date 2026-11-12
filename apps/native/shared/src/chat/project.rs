//! The surface-neutral projection core, a port of `chatEntriesFromEvents` in
//! `packages/contracts/src/chat.ts`: ordering, folding activity bursts into
//! one entry, and the activity wording every surface shares.

use super::{value_text, ChatActivity, ChatEntry, ChatEntryKind, ChatRole, ChatWidgetData};
use crate::api::StoredEvent;
use serde_json::{Map, Value};

/// A stored chat event row, as every surface records it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ChatEventRow {
    pub seq: i64,
    pub kind: String,
    pub payload: Map<String, Value>,
    pub created_at: String,
    pub turn_id: Option<String>,
}

impl ChatEventRow {
    pub fn text(&self, key: &str) -> String {
        value_text(self.payload.get(key))
    }
}

impl From<&StoredEvent> for ChatEventRow {
    /// Workstream events keep their run id as the turn id.
    fn from(event: &StoredEvent) -> Self {
        Self {
            seq: event.seq,
            kind: event.kind.clone(),
            payload: event.payload.clone(),
            created_at: event.created_at.clone(),
            turn_id: event.run_id.clone(),
        }
    }
}

/// The surface-specific part of a projection.
pub trait ProjectionStrategy {
    type State;
    /// Event types folded into one rolling activity line.
    fn is_activity(&self, kind: &str) -> bool;
    fn prepare(&self, rows: &[ChatEventRow]) -> Self::State;
    fn entries(&self, row: &ChatEventRow, state: &Self::State) -> Vec<ChatEntry>;
}

/// Rows in seq order, with every run of activity rows folded into one entry.
/// `live` marks the trailing burst as still happening.
pub fn project<S: ProjectionStrategy>(
    strategy: &S,
    rows: &[ChatEventRow],
    live: bool,
) -> Vec<ChatEntry> {
    let mut owned = rows.to_vec();
    owned.sort_by_key(|row| row.seq);
    let state = strategy.prepare(&owned);
    let mut entries = Vec::new();
    let mut burst: Vec<&ChatEventRow> = Vec::new();
    let project_row = |row: &ChatEventRow| strategy.entries(row, &state);

    for row in &owned {
        if strategy.is_activity(&row.kind) {
            burst.push(row);
            continue;
        }
        if !burst.is_empty() {
            entries.push(activity_entry(&burst, false, Some(row), &project_row));
            burst.clear();
        }
        entries.extend(project_row(row));
    }
    if !burst.is_empty() {
        entries.push(activity_entry(&burst, live, None, &project_row));
    }
    entries
}

fn activity_entry(
    rows: &[&ChatEventRow],
    live: bool,
    ended_by: Option<&ChatEventRow>,
    project: &dyn Fn(&ChatEventRow) -> Vec<ChatEntry>,
) -> ChatEntry {
    let first = rows[0];
    let last = rows[rows.len() - 1];
    let latest = latest_activity(last);
    let summary = summarize_activity(rows);
    // A burst lasts from its first action until the event that ended it in
    // the same turn. An unrelated later row (a new prompt, another run) does
    // not stretch it, and a late end can never shorten the folded span.
    let end = if live {
        last.created_at.as_str()
    } else {
        ended_by
            .filter(|row| first.turn_id.is_some() && row.turn_id == first.turn_id)
            .and_then(|row| {
                let last_secs = crate::present::parse_iso_seconds(&last.created_at)?;
                let end_secs = crate::present::parse_iso_seconds(&row.created_at)?;
                (end_secs > last_secs).then_some(row.created_at.as_str())
            })
            .unwrap_or(last.created_at.as_str())
    };
    ChatEntry {
        // Pinned to the first event so an expanded burst stays expanded as it grows.
        key: format!(
            "activity:{}:{}",
            first.turn_id.as_deref().unwrap_or("none"),
            first.seq
        ),
        seq: Some(first.seq),
        turn_id: first.turn_id.clone(),
        created_at: first.created_at.clone(),
        role: ChatRole::Agent,
        kind: ChatEntryKind::Activity,
        activity: Some(Box::new(ChatActivity {
            label: if live {
                latest.clone()
            } else {
                summary.clone()
            },
            events: activity_count(rows) as i64,
            latest,
            summary,
            live,
            duration: crate::present::format_duration(&first.created_at, end),
            entries: rows.iter().flat_map(|row| project(row)).collect(),
        })),
        ..Default::default()
    }
}

/// A streamed reasoning chain is one thing the model did, so it counts once.
fn activity_count(rows: &[&ChatEventRow]) -> usize {
    let thinking = rows.iter().any(|row| row.kind == "agent.thinking");
    rows.iter()
        .filter(|row| row.kind != "agent.thinking")
        .count()
        + usize::from(thinking)
}

fn plural(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", if count == 1 { "" } else { "s" })
}

fn summarize_activity(rows: &[&ChatEventRow]) -> String {
    // A file reported when written and again when committed counts once.
    let mut files: Vec<String> = Vec::new();
    let (mut commits, mut tests, mut failed) = (0, 0, 0);
    for row in rows {
        match row.kind.as_str() {
            "file.changed" => {
                let file = row.text("path").trim().to_owned();
                if !file.is_empty() && !files.contains(&file) {
                    files.push(file);
                }
            }
            "git.commit" => commits += 1,
            "test.result" => {
                tests += 1;
                if row.text("status") == "failed" {
                    failed += 1;
                }
            }
            _ => {}
        }
    }
    let mut parts = vec![plural(activity_count(rows), "action")];
    if !files.is_empty() {
        parts.push(plural(files.len(), "file"));
    }
    if commits > 0 {
        parts.push(plural(commits, "commit"));
    }
    if tests > 0 {
        parts.push(if failed > 0 {
            format!("{}, {failed} failed", plural(tests, "test"))
        } else {
            format!("{} passed", plural(tests, "test"))
        });
    }
    parts.join(" · ")
}

fn latest_activity(row: &ChatEventRow) -> String {
    match row.kind.as_str() {
        "tool.call" => {
            let output = row.text("output");
            let lines = if output.is_empty() {
                0
            } else {
                output.split('\n').count()
            };
            let failed = matches!(row.payload.get("ok"), Some(Value::Bool(false)));
            let name = match row.text("name") {
                name if name.is_empty() => "tool".to_owned(),
                name => name,
            };
            format!(
                "{}{name}{}",
                if failed { "Failed " } else { "" },
                if lines > 0 {
                    format!(" · {lines} lines")
                } else {
                    String::new()
                }
            )
        }
        "run.progress" => match row.text("message") {
            message if message.is_empty() => "Working".to_owned(),
            message => message,
        },
        "agent.thinking" => latest_thinking_line(&row.text("text")),
        "file.changed" => format!(
            "{} +{} −{}",
            or(row.text("path"), "file"),
            or(row.text("additions"), "0"),
            or(row.text("deletions"), "0")
        ),
        "git.commit" => format!(
            "Committed {} · {}",
            row.text("sha").chars().take(7).collect::<String>(),
            row.text("subject")
        ),
        "test.result" => format!("{} {}", or(row.text("name"), "tests"), row.text("status")),
        other => other.to_owned(),
    }
}

fn or(value: String, fallback: &str) -> String {
    if value.is_empty() {
        fallback.to_owned()
    } else {
        value
    }
}

/// The one line a collapsed reasoning block shows: its latest line, without
/// Markdown decoration.
pub fn latest_thinking_line(text: &str) -> String {
    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
    let line = normalized
        .split('\n')
        .map(|line| strip_ansi(line).trim().to_owned())
        .rfind(|line| !line.is_empty())
        .unwrap_or_default();
    let line = strip_prefix_marker(&line);
    let line = strip_links(&line);
    let line: String = line
        .chars()
        .filter(|c| !matches!(c, '*' | '_' | '~' | '`'))
        .collect();
    line.split_whitespace().collect::<Vec<_>>().join(" ")
}

fn strip_ansi(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut chars = line.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\u{1b}' && chars.peek() == Some(&'[') {
            chars.next();
            for next in chars.by_ref() {
                if ('@'..='~').contains(&next) {
                    break;
                }
            }
            continue;
        }
        out.push(c);
    }
    out
}

/// Heading hashes, a quote marker or one list bullet/number.
fn strip_prefix_marker(line: &str) -> String {
    let hashes = line.chars().take_while(|c| *c == '#').count();
    let mut rest = line;
    if (1..=6).contains(&hashes) && line[hashes..].starts_with(char::is_whitespace) {
        rest = line[hashes..].trim_start();
    }
    if let Some(quoted) = rest.strip_prefix('>') {
        rest = quoted.trim_start();
    }
    if let Some(item) = rest
        .strip_prefix(['-', '*', '+'])
        .filter(|item| item.starts_with(char::is_whitespace))
    {
        return item.trim_start().to_owned();
    }
    let digits = rest.chars().take_while(char::is_ascii_digit).count();
    if digits > 0 {
        let after = &rest[digits..];
        if let Some(item) = after
            .strip_prefix(['.', ')'])
            .filter(|item| item.starts_with(char::is_whitespace))
        {
            return item.trim_start().to_owned();
        }
    }
    rest.to_owned()
}

/// `![alt](url)` and `[text](url)` keep only their text.
fn strip_links(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut rest = line;
    while let Some(open) = rest.find('[') {
        let image = open > 0 && rest[..open].ends_with('!');
        let Some(close) = rest[open..].find("](").map(|ix| open + ix) else {
            break;
        };
        let Some(end) = rest[close + 2..].find(')').map(|ix| close + 2 + ix) else {
            break;
        };
        out.push_str(&rest[..if image { open - 1 } else { open }]);
        out.push_str(&rest[open + 1..close]);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out
}

pub(super) fn base(row: &ChatEventRow, role: ChatRole, kind: ChatEntryKind) -> ChatEntry {
    ChatEntry {
        key: format!("event-{}", row.seq),
        seq: Some(row.seq),
        turn_id: row.turn_id.clone(),
        created_at: row.created_at.clone(),
        role,
        kind,
        event_type: Some(row.kind.clone()),
        ..Default::default()
    }
}

pub(super) fn text_entry(
    row: &ChatEventRow,
    role: ChatRole,
    text: String,
    attachments: Option<&Value>,
) -> ChatEntry {
    ChatEntry {
        text: Some(text),
        attachments: match attachments {
            Some(Value::Array(items)) => items.clone(),
            _ => Vec::new(),
        },
        ..base(row, role, ChatEntryKind::Text)
    }
}

pub(super) fn widget_entry(
    row: &ChatEventRow,
    role: ChatRole,
    kind: super::WidgetKind,
    data: Value,
) -> ChatEntry {
    ChatEntry {
        widget: Some(ChatWidgetData { kind, data }),
        ..base(row, role, ChatEntryKind::Widget)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn thinking_lines_lose_their_markdown() {
        assert_eq!(
            latest_thinking_line("First idea\n\n## **Checking** the [docs](https://x)  \n"),
            "Checking the docs"
        );
        assert_eq!(
            latest_thinking_line("- `rg` for callers\r\n"),
            "rg for callers"
        );
        assert_eq!(latest_thinking_line("2) see ![shot](a.png)"), "see shot");
        assert_eq!(latest_thinking_line("\u{1b}[31mred\u{1b}[0m"), "red");
        assert_eq!(latest_thinking_line(""), "");
    }

    struct Bursts;

    impl ProjectionStrategy for Bursts {
        type State = ();

        fn is_activity(&self, kind: &str) -> bool {
            kind.starts_with("activity.")
        }

        fn prepare(&self, _: &[ChatEventRow]) {}

        fn entries(&self, row: &ChatEventRow, _: &()) -> Vec<ChatEntry> {
            vec![base(row, ChatRole::System, ChatEntryKind::Text)]
        }
    }

    fn row(seq: i64, kind: &str, turn: Option<&str>, at: &str) -> ChatEventRow {
        ChatEventRow {
            seq,
            kind: kind.to_owned(),
            payload: Default::default(),
            created_at: format!("2026-01-01T00:00:{at}Z"),
            turn_id: turn.map(str::to_owned),
        }
    }

    #[test]
    fn a_burst_ends_at_the_event_that_ended_it_in_the_same_turn() {
        let rows = vec![
            row(1, "activity.tool", Some("r1"), "00"),
            row(2, "activity.thinking", Some("r1"), "05"),
            row(3, "agent.message", Some("r1"), "20"),
            row(4, "activity.tool", Some("r2"), "25"),
            row(5, "user.message", None, "50"),
        ];
        let entries = project(&Bursts, &rows, false);
        assert_eq!(entries[0].activity.as_ref().unwrap().duration, "20s");
        // A later prompt did not end r2, so its span stops at the action.
        assert_eq!(entries[2].activity.as_ref().unwrap().duration, "");
    }

    #[test]
    fn a_live_burst_keeps_its_last_action_span_until_the_client_ticks() {
        let rows = vec![
            row(1, "activity.tool", Some("r1"), "00"),
            row(2, "activity.thinking", Some("r1"), "05"),
        ];
        let entries = project(&Bursts, &rows, true);
        let activity = entries[0].activity.as_ref().unwrap();
        assert!(activity.live);
        assert_eq!(activity.duration, "5s");
    }
}
