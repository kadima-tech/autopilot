//! Pure presentation helpers for native views.
//!
//! These mirror the wording in `apps/web/src/components` (WorkstreamList,
//! DetailPane, DiffView) so a screen reads the same whichever implementation
//! renders it.

use crate::api::{StoredEvent, Workstream};

mod projects;
mod sidebar;

pub use projects::{filter_projects, organizations, project_filter, ProjectFilters, ProjectScope};
pub use sidebar::{sidebar_groups, GroupKey, SidebarGroup, SidebarRow};

pub fn status_label(status: &str) -> &str {
    match status {
        "backlog" => "Backlog",
        "queued" => "Queued",
        "running" | "in_progress" => "Running",
        "needs_action" => "Needs action",
        "ready_for_review" => "Review",
        "ready_to_merge" => "Ready",
        "done" => "Merged",
        "failed" => "Failed",
        "cancelled" => "Cancelled",
        other => other,
    }
}

/// Seconds since the Unix epoch for an ISO-8601 UTC timestamp as produced by
/// `Date.toISOString()` (`2026-01-01T12:00:00.000Z`). Offsets are honoured.
pub fn parse_iso_seconds(iso: &str) -> Option<i64> {
    let iso = iso.trim();
    if iso.len() < 19 {
        return None;
    }
    let num = |range: std::ops::Range<usize>| iso.get(range)?.parse::<i64>().ok();
    let (year, month, day) = (num(0..4)?, num(5..7)?, num(8..10)?);
    let (hour, minute, second) = (num(11..13)?, num(14..16)?, num(17..19)?);
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) {
        return None;
    }

    // Days from civil (Howard Hinnant's algorithm).
    let y = if month <= 2 { year - 1 } else { year };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (month + 9) % 12;
    let doy = (153 * mp + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    let mut seconds = days * 86_400 + hour * 3600 + minute * 60 + second;

    let rest = &iso[19..];
    let zone = rest.trim_start_matches(|c: char| c == '.' || c.is_ascii_digit());
    if let Some(sign) = zone.chars().next().filter(|c| *c == '+' || *c == '-') {
        let parts: Vec<&str> = zone[1..].split(':').collect();
        let hours: i64 = parts.first()?.get(0..2)?.parse().ok()?;
        let minutes: i64 = parts
            .get(1)
            .copied()
            .or_else(|| parts.first()?.get(2..4))
            .and_then(|value| value.parse().ok())
            .unwrap_or(0);
        let offset = hours * 3600 + minutes * 60;
        seconds += if sign == '+' { -offset } else { offset };
    }
    Some(seconds)
}

pub fn now_seconds() -> i64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_secs() as i64)
        .unwrap_or(0)
}

/// Same buckets as the web `relativeTime`.
pub fn relative_time(iso: &str, now: i64) -> String {
    let Some(then) = parse_iso_seconds(iso) else {
        return String::new();
    };
    let s = (now - then).max(0);
    if s < 5 {
        return "just now".to_owned();
    }
    if s < 60 {
        return format!("{s}s ago");
    }
    let m = (s as f64 / 60.0).round() as i64;
    if m < 60 {
        return format!("{m}m ago");
    }
    let h = (m as f64 / 60.0).round() as i64;
    if h < 24 {
        return format!("{h}h ago");
    }
    format!("{}d ago", (h as f64 / 24.0).round() as i64)
}

/// `HH:MM` in the machine's local time, like the web's `toLocaleTimeString`.
pub fn clock(iso: &str) -> String {
    match parse_iso_seconds(iso) {
        Some(seconds) => clock_at_offset(seconds, local_offset_seconds(seconds)),
        None => String::new(),
    }
}

pub fn clock_at_offset(utc_seconds: i64, offset_seconds: i64) -> String {
    let day = (utc_seconds + offset_seconds).rem_euclid(86_400);
    format!("{:02}:{:02}", day / 3600, (day % 3600) / 60)
}

/// The local UTC offset in effect at `utc_seconds` (so DST is per instant),
/// from the C library's zone database.
#[cfg(unix)]
pub fn local_offset_seconds(utc_seconds: i64) -> i64 {
    let time = utc_seconds as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    let converted = unsafe { libc::localtime_r(&time, &mut tm) };
    if converted.is_null() {
        0
    } else {
        tm.tm_gmtoff as i64
    }
}

#[cfg(not(unix))]
pub fn local_offset_seconds(_utc_seconds: i64) -> i64 {
    0
}

/// Markdown as one line of plain prose for a header: code blocks and rules
/// dropped, list items and headings run together.
pub fn summary_line(markdown: &str) -> String {
    use crate::markdown::{parse, plain, Block};
    fn collect(blocks: &[Block], out: &mut Vec<String>) {
        for block in blocks {
            match block {
                Block::Heading { spans, .. } | Block::Paragraph(spans) => out.push(plain(spans)),
                Block::Quote(inner) => collect(inner, out),
                Block::List { items, .. } => items.iter().for_each(|item| collect(item, out)),
                Block::Code { .. } | Block::Rule => {}
            }
        }
    }
    let mut parts = Vec::new();
    collect(&parse(markdown), &mut parts);
    let line = parts
        .iter()
        .map(|part| part.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|part| !part.is_empty())
        .collect::<Vec<_>>()
        .join(" · ");
    first_line(&line, 300)
}

/// The detail header's "sessionAdapter / model" line.
pub fn session_label(workstream: &Workstream) -> Option<String> {
    if let Some(run) = &workstream.latest_run {
        let model = run
            .model
            .clone()
            .unwrap_or_else(|| "default model".to_owned());
        return Some(format!("{} / {model}", run.adapter));
    }
    let session = workstream.imported_session.as_ref()?;
    let harness = session.harness.clone()?;
    Some(format!(
        "{harness} / {} · from Conductor",
        session
            .model
            .clone()
            .unwrap_or_else(|| "default model".to_owned())
    ))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tone {
    Normal,
    Faint,
    Green,
    Red,
    Amber,
    Accent,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RowKind {
    /// The user's prompt or a follow-up message.
    Prompt,
    /// Agent prose (Markdown in the web view; plain text here).
    Answer,
    /// A collapsed burst of tool calls / thinking / progress.
    Activity,
    Line,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TimelineRow {
    pub seq: i64,
    pub clock: String,
    pub kind: RowKind,
    pub tone: Tone,
    pub text: String,
    pub detail: Option<String>,
    pub mono: bool,
}

fn row(event: &StoredEvent, kind: RowKind, tone: Tone, text: impl Into<String>) -> TimelineRow {
    TimelineRow {
        seq: event.seq,
        clock: clock(&event.created_at),
        kind,
        tone,
        text: text.into(),
        detail: None,
        mono: false,
    }
}

fn is_activity(kind: &str) -> bool {
    matches!(
        kind,
        "tool.call" | "agent.thinking" | "run.progress" | "file.changed" | "test.result"
    )
}

fn activity_summary(burst: &[&StoredEvent]) -> (String, Option<String>) {
    let tools = burst
        .iter()
        .filter(|event| event.kind == "tool.call")
        .count();
    let failed = burst
        .iter()
        .filter(|event| event.kind == "tool.call" && !event.flag("ok"))
        .count();
    let files = burst
        .iter()
        .filter(|event| event.kind == "file.changed")
        .count();
    let thoughts = burst
        .iter()
        .filter(|event| event.kind == "agent.thinking")
        .count();
    let mut parts = Vec::new();
    if tools > 0 {
        parts.push(plural(tools, "tool call"));
    }
    if failed > 0 {
        parts.push(format!("{failed} failed"));
    }
    if files > 0 {
        parts.push(plural(files, "file change"));
    }
    if thoughts > 0 {
        parts.push(plural(thoughts, "thought"));
    }
    if parts.is_empty() {
        parts.push(plural(burst.len(), "update"));
    }
    let last = burst.last().map(|event| latest_activity(event));
    (parts.join(" · "), last.filter(|text| !text.is_empty()))
}

fn plural(count: usize, noun: &str) -> String {
    if count == 1 {
        format!("1 {noun}")
    } else {
        format!("{count} {noun}s")
    }
}

fn latest_activity(event: &StoredEvent) -> String {
    match event.kind.as_str() {
        "tool.call" => event.text("name"),
        "run.progress" => event.text("message"),
        "agent.thinking" => first_line(&event.text("text"), 140),
        "file.changed" => event.text("path"),
        "test.result" => format!("{} {}", event.text("status"), event.text("name")),
        _ => String::new(),
    }
}

fn first_line(text: &str, max: usize) -> String {
    let line = text
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .trim();
    if line.chars().count() <= max {
        line.to_owned()
    } else {
        let mut cut: String = line.chars().take(max.saturating_sub(1)).collect();
        cut.push('…');
        cut
    }
}

fn change_noun(event: &StoredEvent) -> &'static str {
    if event.text("provider") == "gitlab" {
        "merge request"
    } else {
        "pull request"
    }
}

/// Turn one event into a timeline row, matching `renderEvent` in DetailPane.
/// `first_prompt` marks the opening `task.created`, which reads as the prompt.
pub fn event_row(event: &StoredEvent, first_prompt: bool) -> Option<TimelineRow> {
    let e = event;
    let r = match e.kind.as_str() {
        "workstream.created" => {
            let mut r = row(e, RowKind::Line, Tone::Normal, "Workstream created on ");
            r.detail = Some(e.text("branch"));
            r
        }
        "workstream.imported" => row(
            e,
            RowKind::Line,
            Tone::Normal,
            format!("Imported from {} on {}", e.text("source"), e.text("branch")),
        ),
        "task.created" => {
            let objective = e.text("objective");
            let prompt = if objective.trim().is_empty() {
                e.text("title")
            } else {
                objective
            };
            if first_prompt && !prompt.trim().is_empty() {
                row(e, RowKind::Prompt, Tone::Normal, prompt.trim())
            } else {
                row(
                    e,
                    RowKind::Line,
                    Tone::Normal,
                    format!("Task created · {} risk", e.text("risk")),
                )
            }
        }
        "routing.decided" => row(
            e,
            RowKind::Line,
            Tone::Normal,
            format!("Routed to {} / {}", e.text("adapter"), e.text("model")),
        ),
        "run.queued" => row(
            e,
            RowKind::Line,
            Tone::Faint,
            format!("Run queued (attempt {})", e.text("attempt")),
        ),
        "run.leased" => row(
            e,
            RowKind::Line,
            Tone::Faint,
            format!("Leased to {}", e.text("runtimeId")),
        ),
        "run.started" => row(e, RowKind::Line, Tone::Normal, "Run started"),
        "agent.message" => row(e, RowKind::Answer, Tone::Normal, e.text("text")),
        "user.message" => row(e, RowKind::Prompt, Tone::Normal, e.text("text")),
        "agent.image" => row(
            e,
            RowKind::Line,
            Tone::Faint,
            "Published an image (open in web to view)",
        ),
        "git.commit" => {
            let sha = e.text("sha");
            let mut r = row(e, RowKind::Line, Tone::Normal, e.text("subject"));
            r.detail = Some(sha.chars().take(7).collect());
            r
        }
        "run.completed" => {
            let summary = e.text("summary");
            let mut r = row(e, RowKind::Line, Tone::Green, "Run completed");
            if !summary.trim().is_empty() {
                r.detail = Some(first_line(&summary, 400));
            }
            r
        }
        "run.failed" => row(e, RowKind::Line, Tone::Red, e.text("error")),
        "run.stalled" => row(
            e,
            RowKind::Line,
            Tone::Amber,
            format!("Stalled: {}", e.text("reason")),
        ),
        "run.cancelled" => {
            let reason = e.text("reason");
            let text = if reason.is_empty() {
                "Cancelled".to_owned()
            } else {
                format!("Cancelled · {reason}")
            };
            row(e, RowKind::Line, Tone::Faint, text)
        }
        "approval.requested" => row(e, RowKind::Line, Tone::Amber, e.text("title")),
        "approval.resolved" => row(
            e,
            RowKind::Line,
            Tone::Normal,
            format!("Approval {}", e.text("decision")),
        ),
        "attention.resolved" => row(
            e,
            RowKind::Line,
            Tone::Faint,
            format!("Attention resolved · {}", e.text("dedupeKey")),
        ),
        "change.requested" => {
            let draft = if e.flag("draft") { " · draft" } else { "" };
            row(
                e,
                RowKind::Line,
                Tone::Faint,
                format!("Pull request requested {}{draft}", e.text("title")),
            )
        }
        "change.opened" => {
            let mut r = row(
                e,
                RowKind::Line,
                Tone::Accent,
                format!("Opened {} #{}", change_noun(e), e.text("number")),
            );
            r.detail = Some(format!("{} → {}", e.text("head"), e.text("base")));
            r
        }
        "change.ready" => row(
            e,
            RowKind::Line,
            Tone::Accent,
            format!(
                "Marked {} #{} ready for review",
                change_noun(e),
                e.text("number")
            ),
        ),
        "change.failed" => {
            let lead = if e.flag("automatic") {
                "Could not open the pull request"
            } else {
                "Could not update the pull request"
            };
            row(
                e,
                RowKind::Line,
                Tone::Amber,
                format!("{lead}: {}", e.text("error")),
            )
        }
        "workstream.integrated" => row(
            e,
            RowKind::Line,
            Tone::Green,
            format!("Merged into {}", e.text("branch")),
        ),
        "workstream.archived" => row(
            e,
            RowKind::Line,
            Tone::Faint,
            "Archived · hidden from the lists (branch kept)",
        ),
        "workstream.unarchived" => row(e, RowKind::Line, Tone::Normal, "Restored to the lists"),
        other => {
            let mut r = row(e, RowKind::Line, Tone::Faint, other);
            r.mono = true;
            r
        }
    };
    Some(r)
}

/// Build the activity timeline: one row per meaningful event, with runs of
/// tool calls / thinking / progress collapsed into a single summary row.
pub fn timeline(events: &[StoredEvent]) -> Vec<TimelineRow> {
    let first_task = events
        .iter()
        .find(|event| event.kind == "task.created")
        .map(|event| event.seq);
    let mut rows = Vec::new();
    let mut burst: Vec<&StoredEvent> = Vec::new();

    let flush = |burst: &mut Vec<&StoredEvent>, rows: &mut Vec<TimelineRow>| {
        let Some(first) = burst.first() else { return };
        let (text, detail) = activity_summary(burst);
        let failed = burst.iter().any(|event| {
            (event.kind == "tool.call" && !event.flag("ok"))
                || (event.kind == "test.result" && event.text("status") == "failed")
        });
        rows.push(TimelineRow {
            seq: first.seq,
            clock: clock(&first.created_at),
            kind: RowKind::Activity,
            tone: if failed { Tone::Amber } else { Tone::Faint },
            text,
            detail,
            mono: false,
        });
        burst.clear();
    };

    for event in events {
        if is_activity(&event.kind) {
            burst.push(event);
            continue;
        }
        flush(&mut burst, &mut rows);
        if let Some(r) = event_row(event, Some(event.seq) == first_task) {
            rows.push(r);
        }
    }
    flush(&mut burst, &mut rows);
    rows
}

/// Merge fetched history with live events for one workstream: newest copy per
/// seq wins, ordered by seq (same rule as the web `mergeWorkstreamEvents`).
pub fn merge_events(
    current: &mut Vec<StoredEvent>,
    incoming: impl IntoIterator<Item = StoredEvent>,
) {
    let mut by_seq: std::collections::BTreeMap<i64, StoredEvent> =
        current.drain(..).map(|event| (event.seq, event)).collect();
    for event in incoming {
        by_seq.insert(event.seq, event);
    }
    current.extend(by_seq.into_values());
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffLineKind {
    FileHeader,
    Hunk,
    Add,
    Remove,
    Context,
    Meta,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffLine {
    pub kind: DiffLineKind,
    pub old: Option<u32>,
    pub new: Option<u32>,
    pub text: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffFile {
    pub path: String,
    pub additions: u32,
    pub deletions: u32,
    /// Index of the file's header row in the flattened line list.
    pub first_line: usize,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ParsedDiff {
    pub files: Vec<DiffFile>,
    pub lines: Vec<DiffLine>,
}

fn hunk_starts(header: &str) -> (u32, u32) {
    // @@ -12,7 +12,9 @@ optional section
    let mut old = 0;
    let mut new = 0;
    for part in header.split_whitespace().skip(1).take(2) {
        let number = part[1..]
            .split(',')
            .next()
            .and_then(|n| n.parse().ok())
            .unwrap_or(0);
        if part.starts_with('-') {
            old = number;
        } else if part.starts_with('+') {
            new = number;
        }
    }
    (old, new)
}

/// Parse a unified `git diff` patch into a flat, render-ready line list.
pub fn parse_patch(patch: &str) -> ParsedDiff {
    let mut parsed = ParsedDiff::default();
    let (mut old, mut new) = (0u32, 0u32);
    let mut in_hunk = false;

    for raw in patch.lines() {
        if let Some(rest) = raw.strip_prefix("diff --git ") {
            let path = rest
                .split(" b/")
                .nth(1)
                .map(str::to_owned)
                .unwrap_or_else(|| rest.trim_start_matches("a/").to_owned());
            parsed.files.push(DiffFile {
                path: path.clone(),
                additions: 0,
                deletions: 0,
                first_line: parsed.lines.len(),
            });
            parsed.lines.push(DiffLine {
                kind: DiffLineKind::FileHeader,
                old: None,
                new: None,
                text: path,
            });
            in_hunk = false;
            continue;
        }
        if raw.starts_with("@@") {
            (old, new) = hunk_starts(raw);
            in_hunk = true;
            parsed.lines.push(DiffLine {
                kind: DiffLineKind::Hunk,
                old: None,
                new: None,
                text: raw.to_owned(),
            });
            continue;
        }
        if !in_hunk {
            // index/---/+++/mode/rename/binary lines between header and hunk.
            if raw.starts_with("Binary files")
                || raw.starts_with("rename ")
                || raw.starts_with("new file")
                || raw.starts_with("deleted file")
            {
                parsed.lines.push(DiffLine {
                    kind: DiffLineKind::Meta,
                    old: None,
                    new: None,
                    text: raw.to_owned(),
                });
            }
            continue;
        }
        let file = parsed.files.last_mut();
        if let Some(text) = raw.strip_prefix('+') {
            if let Some(file) = file {
                file.additions += 1;
            }
            parsed.lines.push(DiffLine {
                kind: DiffLineKind::Add,
                old: None,
                new: Some(new),
                text: text.to_owned(),
            });
            new += 1;
        } else if let Some(text) = raw.strip_prefix('-') {
            if let Some(file) = file {
                file.deletions += 1;
            }
            parsed.lines.push(DiffLine {
                kind: DiffLineKind::Remove,
                old: Some(old),
                new: None,
                text: text.to_owned(),
            });
            old += 1;
        } else if raw.starts_with('\\') {
            parsed.lines.push(DiffLine {
                kind: DiffLineKind::Meta,
                old: None,
                new: None,
                text: raw.to_owned(),
            });
        } else {
            let text = raw.strip_prefix(' ').unwrap_or(raw);
            parsed.lines.push(DiffLine {
                kind: DiffLineKind::Context,
                old: Some(old),
                new: Some(new),
                text: text.to_owned(),
            });
            old += 1;
            new += 1;
        }
    }
    parsed
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn event(seq: i64, kind: &str, payload: serde_json::Value) -> StoredEvent {
        serde_json::from_value(json!({
            "seq": seq, "workstreamId": "ws", "type": kind, "payload": payload,
            "createdAt": "2026-03-04T09:05:00.000Z"
        }))
        .expect("event")
    }

    #[test]
    fn parses_iso_timestamps() {
        assert_eq!(parse_iso_seconds("1970-01-01T00:00:00.000Z"), Some(0));
        assert_eq!(
            parse_iso_seconds("2026-01-01T00:00:00Z"),
            Some(1_767_225_600)
        );
        assert_eq!(
            parse_iso_seconds("2026-01-01T02:00:00+02:00"),
            Some(1_767_225_600)
        );
        assert_eq!(parse_iso_seconds("garbage"), None);
    }

    #[test]
    fn relative_time_uses_the_web_buckets() {
        let base = parse_iso_seconds("2026-01-01T00:00:00Z").unwrap();
        let iso = "2026-01-01T00:00:00Z";
        assert_eq!(relative_time(iso, base + 2), "just now");
        assert_eq!(relative_time(iso, base + 30), "30s ago");
        assert_eq!(relative_time(iso, base + 600), "10m ago");
        assert_eq!(relative_time(iso, base + 3 * 3600), "3h ago");
        assert_eq!(relative_time(iso, base + 3 * 86_400), "3d ago");
        assert_eq!(clock_at_offset(base, 0), "00:00");
        assert_eq!(clock_at_offset(base, 3600), "01:00");
        assert_eq!(clock_at_offset(base, -5 * 3600 - 1800), "18:30");
        assert_eq!(
            clock(iso),
            clock_at_offset(base, local_offset_seconds(base))
        );
    }

    #[test]
    fn summary_line_flattens_markdown() {
        assert_eq!(
            summary_line("Add a helper.\n\n## Acceptance\n\n- trims **padded**\n\n```js\nx()\n```\n\nSee [docs](https://x)."),
            "Add a helper. · Acceptance · trims padded · See docs."
        );
    }

    #[cfg(unix)]
    #[test]
    fn local_offset_is_a_real_zone_offset() {
        let offset = local_offset_seconds(0);
        assert!(offset.abs() <= 14 * 3600, "{offset}");
    }

    #[test]
    fn timeline_collapses_activity_and_reads_the_first_task_as_the_prompt() {
        let events = vec![
            event(
                1,
                "task.created",
                json!({ "objective": "Add search", "risk": "low" }),
            ),
            event(2, "run.started", json!({})),
            event(3, "tool.call", json!({ "name": "bash", "ok": true })),
            event(4, "tool.call", json!({ "name": "edit", "ok": false })),
            event(
                5,
                "file.changed",
                json!({ "path": "src/a.rs", "additions": 3, "deletions": 1 }),
            ),
            event(6, "agent.message", json!({ "text": "Done." })),
            event(
                7,
                "task.created",
                json!({ "objective": "Follow-up", "risk": "low" }),
            ),
        ];
        let rows = timeline(&events);
        assert_eq!(rows.len(), 5);
        assert_eq!(rows[0].kind, RowKind::Prompt);
        assert_eq!(rows[0].text, "Add search");
        assert_eq!(rows[2].kind, RowKind::Activity);
        assert_eq!(rows[2].text, "2 tool calls · 1 failed · 1 file change");
        assert_eq!(rows[2].detail.as_deref(), Some("src/a.rs"));
        assert_eq!(rows[2].tone, Tone::Amber);
        assert_eq!(rows[3].kind, RowKind::Answer);
        assert_eq!(rows[4].text, "Task created · low risk");
        let at = parse_iso_seconds("2026-03-04T09:05:00.000Z").unwrap();
        assert_eq!(rows[0].clock, clock_at_offset(at, local_offset_seconds(at)));
    }

    #[test]
    fn merging_keeps_one_copy_per_seq_in_order() {
        let mut current = vec![
            event(3, "run.started", json!({})),
            event(1, "run.queued", json!({})),
        ];
        merge_events(
            &mut current,
            vec![
                event(2, "run.leased", json!({})),
                event(3, "run.failed", json!({})),
            ],
        );
        let seqs: Vec<_> = current
            .iter()
            .map(|event| (event.seq, event.kind.as_str()))
            .collect();
        assert_eq!(
            seqs,
            vec![(1, "run.queued"), (2, "run.leased"), (3, "run.failed")]
        );
    }

    #[test]
    fn parses_a_unified_patch() {
        let patch = "diff --git a/src/a.rs b/src/a.rs\nindex 1..2 100644\n--- a/src/a.rs\n+++ b/src/a.rs\n@@ -10,3 +10,4 @@ fn main\n keep\n-old\n+new\n+added\n tail\n\\ No newline at end of file\ndiff --git a/b.bin b/b.bin\nBinary files a/b.bin and b/b.bin differ\n";
        let parsed = parse_patch(patch);
        assert_eq!(parsed.files.len(), 2);
        assert_eq!(parsed.files[0].path, "src/a.rs");
        assert_eq!(
            (parsed.files[0].additions, parsed.files[0].deletions),
            (2, 1)
        );
        let kinds: Vec<_> = parsed.lines.iter().map(|line| line.kind).collect();
        use DiffLineKind::*;
        assert_eq!(
            kinds,
            vec![FileHeader, Hunk, Context, Remove, Add, Add, Context, Meta, FileHeader, Meta]
        );
        assert_eq!(parsed.lines[2].old, Some(10));
        assert_eq!(parsed.lines[4].new, Some(11));
        assert_eq!(parsed.lines[6].new, Some(13));
        assert_eq!(parsed.files[1].first_line, 8);
    }
}
