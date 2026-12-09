//! Pure presentation helpers for native views.
//!
//! These mirror the former workbench wording (WorkstreamList, DetailPane,
//! DiffView) so a screen reads the same as the implementation it replaced.

use crate::api::{NumStat, Workstream};
use std::ops::Range;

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
    harness_tone, login_command, runtime_approval_detail, runtime_approval_tone,
    runtime_fingerprint, runtime_key_changed_notice, runtimes_online, shell_quote,
};
pub use open_projects::{close_guard, CloseGuard, OpenProjects, SwitcherItem};
pub use projects::{filter_projects, organizations, project_filter, ProjectFilters, ProjectScope};
pub use settings::{
    audit_action_label, audit_actor, audit_subject, computer_detail, computer_roles_label,
    computer_state_label, computer_unavailable_heading, computer_work_line, worker_version_line, COMPUTER_SIGN_IN_HEADING, credential_created_line, credential_profiles_line,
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

/// The work is ready to review or waiting in the merge queue: the sidebar's
/// Review & Merge group, and when the verification panel opens by itself.
pub fn awaiting_review(status: &str) -> bool {
    matches!(status, "ready_for_review" | "ready_to_merge")
}

/// A search box's query as [`contains_needle`] compares it: trimmed, lower case.
pub fn search_needle(query: &str) -> String {
    query.trim().to_lowercase()
}

/// Whether any of `fields` contains `needle`, ignoring case. An empty
/// needle matches everything; the caller passes it trimmed and lowercased.
pub fn contains_needle(fields: &[&str], needle: &str) -> bool {
    needle.is_empty() || fields.iter().any(|field| field.to_lowercase().contains(needle))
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

/// Up to two capitals standing for a name: an assignee's avatar, a project's
/// tile in the rail. "Ada Lovelace" is "AL", "ada" is "AD", blank is "?".
pub fn initials(name: &str) -> String {
    let parts: Vec<&str> = name.split_whitespace().collect();
    match parts.as_slice() {
        [] => "?".to_owned(),
        [one] => one.chars().take(2).collect::<String>().to_uppercase(),
        [first, .., last] => first
            .chars()
            .take(1)
            .chain(last.chars().take(1))
            .collect::<String>()
            .to_uppercase(),
    }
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

/// The calendar date of a day count since the Unix epoch (Howard Hinnant's civil-from-days).
pub fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(month <= 2), month, day)
}

const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];

/// "Nov 20 · 02:19" in the machine's local time: when something ran.
pub fn day_clock(iso: &str) -> String {
    match parse_iso_seconds(iso) {
        Some(seconds) => day_clock_at_offset(seconds, local_offset_seconds(seconds)),
        None => String::new(),
    }
}

pub fn day_clock_at_offset(utc_seconds: i64, offset_seconds: i64) -> String {
    let local = utc_seconds + offset_seconds;
    let (_, month, day) = civil_from_days(local.div_euclid(86_400));
    format!("{} {day} · {}", MONTHS[(month - 1) as usize], clock_at_offset(utc_seconds, offset_seconds))
}

/// "02:19:02" in the machine's local time: a log line's timestamp.
pub fn clock_seconds(iso: &str) -> String {
    match parse_iso_seconds(iso) {
        Some(seconds) => {
            let day = (seconds + local_offset_seconds(seconds)).rem_euclid(86_400);
            format!("{:02}:{:02}:{:02}", day / 3600, (day % 3600) / 60, day % 60)
        }
        None => String::new(),
    }
}

/// How old something read at `iso` is, in words: "43 minutes", "2 hours".
pub fn age_words(iso: &str, now: i64) -> String {
    let Some(then) = parse_iso_seconds(iso) else {
        return String::new();
    };
    age_in_words(now - then)
}

/// An age of `seconds` in words: "1 minute", "43 minutes", "2 hours", "3 days".
pub fn age_in_words(seconds: i64) -> String {
    let minutes = (seconds.max(0) as f64 / 60.0).round() as i64;
    match minutes {
        0..=1 => "1 minute".to_owned(),
        2..=59 => format!("{minutes} minutes"),
        _ => {
            let hours = (minutes as f64 / 60.0).round() as i64;
            if hours < 48 {
                format!("{hours} hour{}", plural(hours))
            } else {
                format!("{} days", (hours as f64 / 24.0).round() as i64)
            }
        }
    }
}

/// A state at a glance: a glyph whose shape carries the state without its
/// colour, a short label, and the tone it is coloured in. The workstream
/// header and the selector say work and CI state in this one vocabulary.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StateMark {
    pub glyph: &'static str,
    pub label: String,
    pub tone: Tone,
}

impl StateMark {
    pub fn new(glyph: &'static str, label: impl Into<String>, tone: Tone) -> Self {
        Self { glyph, label: label.into(), tone }
    }
}

/// The glyphs of [`StateMark`]: each state family has its own shape.
pub mod glyph {
    /// Done well: passed, merged.
    pub const DONE: &str = "●";
    /// Went wrong: failed, needs the user.
    pub const PROBLEM: &str = "◆";
    /// Under way or waiting its turn.
    pub const ACTIVE: &str = "◷";
    /// Waiting on a person: review, merge.
    pub const REVIEW: &str = "◉";
    /// Stopped or refused: cancelled, no permission, no connection.
    pub const BLOCKED: &str = "⊘";
    /// Nothing to say: none configured, nothing ran, not known.
    pub const NONE: &str = "○";
}

/// Where a branch's change request lives, for how it is named.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Forge {
    GitHub,
    GitLab,
    /// A local mirror, or a forge Autopilot has no name for.
    Other,
}

impl Forge {
    /// The forge of a provider id (`github`, `gitlab`, `local`, …).
    pub fn of(provider: Option<&str>) -> Self {
        match provider.unwrap_or_default() {
            "github" => Self::GitHub,
            "gitlab" => Self::GitLab,
            _ => Self::Other,
        }
    }

    /// "PR #412" / "MR !77": how the forge names a change request.
    pub fn change_ref(self, number: i64) -> String {
        match self {
            Self::GitLab => format!("MR !{number}"),
            Self::GitHub => format!("PR #{number}"),
            Self::Other => format!("Change #{number}"),
        }
    }
}

/// The forge a workstream's change request lives on: its own provider, else its repository's.
pub fn workstream_forge(ws: &Workstream) -> Forge {
    Forge::of(ws.pr_provider.as_deref().or(ws.repo_provider.as_deref()))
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

/// A status word and its reason on one line: `Resumed · from the last
/// checkpoint`. A reason that already opens with the word (`Paused on the
/// 5-hour limit…`) is the whole line, so the word is never said twice.
pub fn lead_with_reason(lead: &str, reason: &str) -> String {
    let reason = reason.trim();
    if reason.is_empty() {
        lead.to_owned()
    } else if reason.split_whitespace().next() == Some(lead) {
        reason.to_owned()
    } else {
        format!("{lead} · {reason}")
    }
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

impl ParsedDiff {
    /// The rows of one file: its header through the line before the next file.
    /// None when the patch carries no hunks for it (a binary or left-out file).
    pub fn file_lines(&self, path: &str) -> Option<Range<usize>> {
        let index = self.files.iter().position(|file| file.path == path)?;
        let start = self.files[index].first_line;
        let end = self.files.get(index + 1).map(|file| file.first_line).unwrap_or(self.lines.len());
        Some(start..end)
    }
}

/// One file in the Changes tab's list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DiffFileEntry {
    pub path: String,
    pub additions: i64,
    pub deletions: i64,
    /// The patch carries rows for this file, so it can be shown; a binary or
    /// left-out file is still listed but has no textual diff.
    pub has_patch: bool,
}

/// The files to list. `numstat` includes binary files the patch has no hunks
/// for, so it is preferred; a response without it falls back to the patch's
/// own headers.
pub fn diff_file_entries(numstat: &[NumStat], parsed: &ParsedDiff) -> Vec<DiffFileEntry> {
    // A file header alone is not a textual diff: binary and rename-only files
    // have one, and the forge may have left every hunk out.
    let has_patch = |path: &str| {
        parsed
            .file_lines(path)
            .is_some_and(|range| parsed.lines[range].iter().any(|line| line.kind == DiffLineKind::Hunk))
    };
    if numstat.is_empty() {
        return parsed
            .files
            .iter()
            .map(|file| DiffFileEntry {
                path: file.path.clone(),
                additions: i64::from(file.additions),
                deletions: i64::from(file.deletions),
                has_patch: has_patch(&file.path),
            })
            .collect();
    }
    let mut entries: Vec<DiffFileEntry> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    for file in numstat {
        // `git --numstat` spells a rename `old => new`; the patch header and
        // the per-file rows already name the new path, so the parse below is
        // the entry to keep.
        if file.path.contains(" => ") {
            continue;
        }
        seen.insert(file.path.clone());
        entries.push(DiffFileEntry {
            path: file.path.clone(),
            additions: file.additions,
            deletions: file.deletions,
            has_patch: has_patch(&file.path),
        });
    }
    // Files the patch names but the numstat does not (a parser-only response,
    // or a rename) still get a row and their parsed counts.
    for file in &parsed.files {
        if seen.insert(file.path.clone()) {
            entries.push(DiffFileEntry {
                path: file.path.clone(),
                additions: i64::from(file.additions),
                deletions: i64::from(file.deletions),
                has_patch: has_patch(&file.path),
            });
        }
    }
    entries
}

/// The file to show after a refresh: the one that was open while it still
/// exists, otherwise the first. A refresh never moves the reader elsewhere.
pub fn keep_diff_file(current: Option<&str>, files: &[DiffFileEntry]) -> Option<String> {
    current
        .and_then(|path| files.iter().find(|file| file.path == path))
        .or_else(|| files.first())
        .map(|file| file.path.clone())
}

#[cfg(test)]
mod tests {
    #[test]
    fn a_reason_that_opens_with_its_status_word_is_not_prefixed_again() {
        use super::lead_with_reason;
        assert_eq!(lead_with_reason("Paused", ""), "Paused");
        assert_eq!(lead_with_reason("Paused", "Paused on the 5-hour limit."), "Paused on the 5-hour limit.");
        assert_eq!(lead_with_reason("Resumed", "from the last checkpoint"), "Resumed · from the last checkpoint");
        assert_eq!(lead_with_reason("Paused", "Pausedness"), "Paused · Pausedness");
    }


    #[test]
    fn one_paragraph_joins_lines_and_collapses_whitespace() {
        assert_eq!(
            one_paragraph("First line\n\n  second\tline \n"),
            "First line second line"
        );
        assert_eq!(one_paragraph("   "), "");
    }

    use super::*;

    #[test]
    fn initials_stand_for_a_name() {
        assert_eq!(initials("Ada Lovelace"), "AL");
        assert_eq!(initials("  ada  "), "AD");
        assert_eq!(initials("Grace Brewster Hopper"), "GH");
        assert_eq!(initials(" "), "?");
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
        assert_eq!(parsed.file_lines("src/a.rs"), Some(0..8));
        assert_eq!(parsed.file_lines("b.bin"), Some(8..10));
        assert_eq!(parsed.file_lines("missing"), None);
    }

    #[test]
    fn diff_files_keep_binary_files_and_the_open_file() {
        let parsed = parse_patch(
            "diff --git a/src/a.rs b/src/a.rs\n@@ -1 +1 @@\n-a\n+b\ndiff --git a/logo.png b/logo.png\nBinary files a/logo.png and b/logo.png differ\n",
        );
        let numstat = vec![
            NumStat { path: "src/a.rs".to_owned(), additions: 1, deletions: 1 },
            NumStat { path: "logo.png".to_owned(), additions: 0, deletions: 0 },
        ];
        let files = diff_file_entries(&numstat, &parsed);
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].path, "src/a.rs");
        assert!(files[0].has_patch);
        assert_eq!(files[1].path, "logo.png");
        assert!(!files[1].has_patch, "a binary file is listed without a patch");
        assert_eq!(keep_diff_file(Some("logo.png"), &files).as_deref(), Some("logo.png"));
        assert_eq!(keep_diff_file(Some("gone.rs"), &files).as_deref(), Some("src/a.rs"));
        assert_eq!(keep_diff_file(None, &files).as_deref(), Some("src/a.rs"));
    }

    #[test]
    fn a_renamed_file_is_listed_once_under_its_new_path() {
        let parsed = parse_patch(
            "diff --git a/old.rs b/new.rs\nsimilarity index 100%\nrename from old.rs\nrename to new.rs\n",
        );
        let numstat = vec![NumStat {
            path: "old.rs => new.rs".to_owned(),
            additions: 0,
            deletions: 0,
        }];
        let files = diff_file_entries(&numstat, &parsed);
        assert_eq!(files.len(), 1);
        assert_eq!(files[0].path, "new.rs");
        assert!(!files[0].has_patch, "a pure rename has no textual diff");
    }

    #[test]
    fn a_patch_without_numstat_still_lists_its_files() {
        let parsed = parse_patch("diff --git a/one b/one\n@@ -1 +1 @@\n-a\n+b\n");
        let files = diff_file_entries(&[], &parsed);
        assert_eq!(files.len(), 1);
        assert_eq!((files[0].additions, files[0].deletions), (1, 1));
        assert!(files[0].has_patch);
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
