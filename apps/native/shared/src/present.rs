//! Pure presentation helpers for native views.
//!
//! These mirror the former workbench wording (WorkstreamList, DetailPane,
//! DiffView) so a screen reads the same as the implementation it replaced.

use crate::api::{StoredEvent, Workstream};

mod credentials;
mod machines;
mod open_projects;
pub mod palette;
mod projects;
mod settings;
mod sidebar;
pub mod workstreams;

pub use credentials::{
    credential_profiles, runtime_vault_state, vault_ready, vault_summary, wrapped_runtime_count,
    CredentialProfile, RuntimeVaultState,
};
pub use machines::{
    harness_rows, harness_tone, login_command, runtime_approval_detail, runtime_approval_tone,
    runtime_detail, runtime_fingerprint, runtime_key_changed_notice, runtimes_online, shell_quote,
    HarnessRow,
};
pub use open_projects::{close_guard, tab_layout, CloseGuard, OpenProjects, SwitcherItem};
pub use projects::{filter_projects, organizations, project_filter, ProjectFilters, ProjectScope};
pub use settings::{
    audit_action_label, audit_actor, audit_subject, computer_detail, computer_roles_label,
    computer_state_label, computer_work_line, credential_created_line, credential_profiles_line,
    credential_used_line, device_approval_label, device_approval_line, device_detail,
    device_fingerprint, device_kind_label, device_vault_label, profiles_label,
    replace_credential_hint, revoke_warning, rotate_vault_offer, WRITE_ONLY_HINT,
};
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

/// The English plural suffix for `count`: `""` for one, `"s"` otherwise.
pub fn plural<N: PartialEq + From<u8>>(count: N) -> &'static str {
    if count == N::from(1) {
        ""
    } else {
        "s"
    }
}

/// `"1 file"`, `"3 files"`.
pub fn count_noun(count: usize, noun: &str) -> String {
    format!("{count} {noun}{}", plural(count))
}

/// The web's `statusTone`: the dot or chip colour for a workstream status.
pub fn workstream_tone(status: &str) -> Tone {
    match status {
        "done" | "running" => Tone::Green,
        "needs_action" | "failed" => Tone::Red,
        "ready_for_review" | "ready_to_merge" => Tone::Accent,
        "in_progress" | "queued" => Tone::Amber,
        _ => Tone::Faint,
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

/// The chat's duration buckets between two ISO-8601 timestamps. Empty when
/// either side is unreadable or the span is not positive.
pub fn format_duration(from: &str, to: &str) -> String {
    let (Some(start), Some(end)) = (parse_iso_seconds(from), parse_iso_seconds(to)) else {
        return String::new();
    };
    format_elapsed(start, end)
}

/// The chat's duration buckets for a span that is still running. Clients tick
/// this once a second while an activity burst is live.
pub fn format_elapsed(start: i64, end: i64) -> String {
    if end <= start {
        return String::new();
    }
    let seconds = (end - start).max(1);
    if seconds < 60 {
        return format!("{seconds}s");
    }
    let (minutes, rest) = (seconds / 60, seconds % 60);
    if minutes < 60 {
        return if rest > 0 {
            format!("{minutes}m {rest}s")
        } else {
            format!("{minutes}m")
        };
    }
    format!("{}h {}m", minutes / 60, minutes % 60)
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
                Block::Table { header, rows, .. } => {
                    out.extend(header.iter().map(|cell| plain(cell)));
                    out.extend(rows.iter().flatten().map(|cell| plain(cell)));
                }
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
    short(&line, 300)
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

/// `text` on one line (whitespace runs collapsed), at most `max` characters:
/// a longer one keeps `max - 1` and ends in "…".
/// The text as one paragraph: every run of whitespace, line breaks
/// included, becomes a single space.
pub fn one_paragraph(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

pub fn short(text: &str, max: usize) -> String {
    let clean = one_paragraph(text);
    if clean.chars().count() <= max {
        return clean;
    }
    let mut cut: String = clean.chars().take(max.saturating_sub(1)).collect();
    cut.push('…');
    cut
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

    #[test]
    fn one_paragraph_joins_lines_and_collapses_whitespace() {
        assert_eq!(
            one_paragraph("First line\n\n  second\tline \n"),
            "First line second line"
        );
        assert_eq!(one_paragraph("   "), "");
    }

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
    fn plural_adds_s_except_for_one() {
        assert_eq!(plural(1usize), "");
        assert_eq!(plural(0usize), "s");
        assert_eq!(plural(2i64), "s");
        assert_eq!(plural(1u32), "");
        assert_eq!(count_noun(1, "file"), "1 file");
        assert_eq!(count_noun(3, "file"), "3 files");
    }

    #[test]
    fn workstream_tone_follows_status_tone() {
        assert_eq!(workstream_tone("running"), Tone::Green);
        assert_eq!(workstream_tone("failed"), Tone::Red);
        assert_eq!(workstream_tone("ready_to_merge"), Tone::Accent);
        assert_eq!(workstream_tone("queued"), Tone::Amber);
        assert_eq!(workstream_tone("backlog"), Tone::Faint);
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
    fn durations_use_the_contract_buckets_and_advance_with_now() {
        let at = |s: &str| format!("2026-01-01T00:{s}Z");
        assert_eq!(format_duration(&at("00:00"), &at("00:00")), "");
        assert_eq!(format_duration(&at("00:00"), &at("00:42")), "42s");
        assert_eq!(format_duration(&at("00:00"), &at("03:00")), "3m");
        assert_eq!(format_duration(&at("00:00"), &at("03:05")), "3m 5s");
        assert_eq!(
            format_duration("2026-01-01T00:00:00Z", "2026-01-01T02:07:00Z"),
            "2h 7m"
        );

        // A live tick measures from the stored start to each new "now"; it
        // never goes backwards when the next event is late.
        assert_eq!(format_elapsed(0, 5), "5s");
        assert_eq!(format_elapsed(0, 65), "1m 5s");
        assert_eq!(format_elapsed(0, 3600), "1h 0m");
        assert_eq!(format_elapsed(10, 10), "");
        assert_eq!(format_elapsed(10, 9), "");
    }

    #[test]
    fn summary_line_flattens_markdown() {
        assert_eq!(
            summary_line(
                "Add a helper.\n\n## Acceptance\n\n- trims **padded**\n\n```js\nx()\n```\n\nSee [docs](https://x).\n\n| Item | State |\n| --- | --- |\n| helper | ready |"
            ),
            "Add a helper. · Acceptance · trims padded · See docs. · Item · State · helper · ready"
        );
    }

    #[test]
    fn short_collapses_whitespace_and_stays_within_max() {
        assert_eq!(short("a  long\ntitle", 6), "a lon…");
        assert_eq!(short("  fits  ", 4), "fits");
        assert_eq!(short("exactly", 7), "exactly");
        assert_eq!(short("éééé", 3), "éé…");
    }

    #[cfg(unix)]
    #[test]
    fn local_offset_is_a_real_zone_offset() {
        let offset = local_offset_seconds(0);
        assert!(offset.abs() <= 14 * 3600, "{offset}");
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

/// Standard tab-strip keyboard navigation. The UI supplies focus handles.
pub fn tab_key_index(current: usize, count: usize, key: &str) -> Option<usize> {
    if count == 0 {
        return None;
    }
    match key {
        "left" => Some((current + count - 1) % count),
        "right" => Some((current + 1) % count),
        "home" => Some(0),
        "end" => Some(count - 1),
        _ => None,
    }
}
#[cfg(test)]
mod tab_navigation_tests {
    use super::tab_key_index;
    #[test]
    fn tab_keys_wrap_and_support_home_end() {
        assert_eq!(tab_key_index(0, 3, "left"), Some(2));
        assert_eq!(tab_key_index(2, 3, "right"), Some(0));
        assert_eq!(tab_key_index(1, 3, "home"), Some(0));
        assert_eq!(tab_key_index(1, 3, "end"), Some(2));
        assert_eq!(tab_key_index(0, 0, "end"), None);
        assert_eq!(tab_key_index(0, 3, "a"), None);
    }
}
