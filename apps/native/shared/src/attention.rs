//! What needs attention across workstreams, for the Dock badge, the menu-bar
//! item and notifications.
//!
//! The control plane derives attention items from the event log and sends
//! them on every workstream. This module flattens them and compares
//! consecutive sets, so "notify only for new items, never on launch" is
//! testable without a window.

use crate::api::Workstream;
use std::collections::{BTreeMap, HashSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Urgent,
    Normal,
    Low,
}

impl Severity {
    fn parse(value: &str) -> Self {
        match value {
            "urgent" => Self::Urgent,
            "low" => Self::Low,
            _ => Self::Normal,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttentionRecord {
    /// Stable across updates: workstream id + the item's dedupe key.
    pub key: String,
    pub workstream_id: String,
    pub workstream_title: String,
    pub kind: String,
    pub severity: Severity,
    pub title: String,
    pub detail: String,
    pub created_at: String,
}

fn text(value: &str, fallback: &str) -> String {
    match value.trim() {
        "" => fallback.to_owned(),
        value => value.to_owned(),
    }
}

/// Urgent first, then oldest first. Archived workstreams do not count.
pub fn collect<'a>(workstreams: impl IntoIterator<Item = &'a Workstream>) -> Vec<AttentionRecord> {
    let mut by_key: BTreeMap<String, AttentionRecord> = BTreeMap::new();
    for workstream in workstreams {
        if workstream.archived {
            continue;
        }
        let workstream_title = text(&workstream.title, "Untitled workstream");
        for item in &workstream.attentions {
            let identity = match (item.dedupe_key.trim(), item.id.trim()) {
                ("", "") => continue,
                ("", id) => id,
                (key, _) => key,
            };
            let key = format!("{}:{identity}", workstream.id);
            by_key.insert(
                key.clone(),
                AttentionRecord {
                    key,
                    workstream_id: workstream.id.clone(),
                    workstream_title: workstream_title.clone(),
                    kind: text(&item.kind, "attention"),
                    severity: Severity::parse(&item.severity),
                    title: text(&item.title, "Needs attention"),
                    detail: item.detail.trim().to_owned(),
                    created_at: item.created_at.clone(),
                },
            );
        }
    }
    let mut records: Vec<AttentionRecord> = by_key.into_values().collect();
    records.sort_by(|a, b| {
        a.severity
            .cmp(&b.severity)
            .then_with(
                || match (a.created_at.is_empty(), b.created_at.is_empty()) {
                    (false, false) => a.created_at.cmp(&b.created_at),
                    _ => std::cmp::Ordering::Equal,
                },
            )
            .then_with(|| a.title.cmp(&b.title))
    });
    records
}

/// The attention set over time. The first update is a baseline: what already
/// needed attention at launch is not news.
#[derive(Debug, Default)]
pub struct Tracker {
    previous: Option<Vec<AttentionRecord>>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Change {
    pub active: Vec<AttentionRecord>,
    pub added: Vec<AttentionRecord>,
    /// The set differs from the previous update (or this is the first).
    pub changed: bool,
}

impl Tracker {
    pub fn update(&mut self, current: Vec<AttentionRecord>) -> Change {
        let Some(previous) = self.previous.replace(current.clone()) else {
            return Change {
                active: current,
                added: Vec::new(),
                changed: true,
            };
        };
        let before: HashSet<&str> = previous.iter().map(|item| item.key.as_str()).collect();
        let added: Vec<AttentionRecord> = current
            .iter()
            .filter(|item| !before.contains(item.key.as_str()))
            .cloned()
            .collect();
        Change {
            changed: previous != current,
            active: current,
            added,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationCopy {
    pub title: String,
    pub subtitle: String,
    pub body: String,
    /// The workstream a click opens.
    pub workstream_id: String,
}

pub fn short(value: &str, max: usize) -> String {
    let clean = value.split_whitespace().collect::<Vec<_>>().join(" ");
    if clean.chars().count() <= max {
        return clean;
    }
    let mut truncated: String = clean.chars().take(max.saturating_sub(1)).collect();
    truncated.push('…');
    truncated
}

fn default_detail(kind: &str) -> &'static str {
    match kind {
        "approval" => "An approval is waiting.",
        "failure" => "A run needs a retry.",
        "clarification" => "The agent needs an answer.",
        "review" => "A change is ready for review.",
        _ => "Open Autopilot to review it.",
    }
}

/// One notification per update, however many items arrived together.
pub fn notification_for(added: &[AttentionRecord]) -> Option<NotificationCopy> {
    let first = added.first()?;
    if let [only] = added {
        let detail = if only.detail.is_empty() {
            default_detail(&only.kind)
        } else {
            &only.detail
        };
        return Some(NotificationCopy {
            title: short(&only.title, 90),
            subtitle: short(&only.workstream_title, 90),
            body: short(detail, 180),
            workstream_id: only.workstream_id.clone(),
        });
    }
    let mut lines: Vec<String> = added
        .iter()
        .take(3)
        .map(|item| {
            format!(
                "• {}: {}",
                short(&item.workstream_title, 38),
                short(&item.title, 54)
            )
        })
        .collect();
    if added.len() > 3 {
        lines.push(format!("and {} more", added.len() - 3));
    }
    Some(NotificationCopy {
        title: format!("{} items need attention", added.len()),
        subtitle: String::new(),
        body: lines.join("\n"),
        workstream_id: first.workstream_id.clone(),
    })
}

pub fn badge_text(active: usize) -> String {
    match active {
        0 => String::new(),
        count if count > 99 => "99+".to_owned(),
        count => count.to_string(),
    }
}

pub fn summary(active: usize) -> String {
    match active {
        0 => "Nothing needs attention".to_owned(),
        1 => "1 needs attention".to_owned(),
        count => format!("{count} need attention"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::api::Attention;

    fn item(key: &str, severity: &str, title: &str, created_at: &str) -> Attention {
        Attention {
            id: format!("att_{key}"),
            dedupe_key: key.into(),
            kind: "approval".into(),
            severity: severity.into(),
            title: title.into(),
            created_at: created_at.into(),
            ..Default::default()
        }
    }

    fn ws(id: &str, title: &str, attentions: Vec<Attention>) -> Workstream {
        Workstream {
            id: id.into(),
            title: title.into(),
            attentions,
            ..Default::default()
        }
    }

    #[test]
    fn collects_urgent_first_and_skips_archived_and_keyless_rows() {
        let mut archived = ws("ws_3", "Old", vec![item("a", "urgent", "Old", "")]);
        archived.archived = true;
        let keyless = Attention::default();
        let records = collect(&[
            ws(
                "ws_1",
                "First",
                vec![item("n", "normal", "Normal", "2026-01-01"), keyless],
            ),
            ws(
                "ws_2",
                "",
                vec![item("u", "urgent", "Urgent", "2026-01-02")],
            ),
            archived,
        ]);
        let keys: Vec<&str> = records.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(keys, ["ws_2:u", "ws_1:n"]);
        assert_eq!(records[0].workstream_title, "Untitled workstream");
    }

    #[test]
    fn duplicates_collapse_and_the_id_stands_in_for_a_missing_dedupe_key() {
        let mut no_key = item("", "normal", "Approve", "");
        no_key.id = "att_9".into();
        let records = collect(&[ws(
            "ws_1",
            "Notes",
            vec![
                item("k", "normal", "A", ""),
                item("k", "normal", "A", ""),
                no_key,
            ],
        )]);
        let keys: Vec<&str> = records.iter().map(|r| r.key.as_str()).collect();
        assert_eq!(keys, ["ws_1:k", "ws_1:att_9"]);
    }

    #[test]
    fn the_first_update_is_a_baseline_then_only_additions_count() {
        let one = collect(&[ws("ws_1", "Notes", vec![item("a", "normal", "A", "")])]);
        let two = collect(&[ws(
            "ws_1",
            "Notes",
            vec![item("a", "normal", "A", ""), item("b", "urgent", "B", "")],
        )]);
        let mut tracker = Tracker::default();
        let first = tracker.update(one.clone());
        assert!(first.changed);
        assert!(first.added.is_empty());

        let same = tracker.update(one.clone());
        assert!(!same.changed);
        assert!(same.added.is_empty());

        let more = tracker.update(two);
        assert!(more.changed);
        assert_eq!(more.added.len(), 1);
        assert_eq!(more.added[0].key, "ws_1:b");

        // Resolved, then back: a fresh occurrence notifies again.
        tracker.update(Vec::new());
        assert_eq!(tracker.update(one).added.len(), 1);
    }

    #[test]
    fn notification_names_one_item_and_summarises_many() {
        let mut approval = item("a", "normal", "Approve execution", "");
        approval.detail = "High risk change".into();
        let single = collect(&[ws("ws_1", "Notes API", vec![approval])]);
        let copy = notification_for(&single).expect("one");
        assert_eq!(copy.title, "Approve execution");
        assert_eq!(copy.subtitle, "Notes API");
        assert_eq!(copy.body, "High risk change");
        assert_eq!(copy.workstream_id, "ws_1");

        let bare = collect(&[ws("ws_1", "Notes", vec![item("a", "", "", "")])]);
        assert_eq!(
            notification_for(&bare).expect("bare").body,
            "An approval is waiting."
        );

        let many = collect(&[ws(
            "ws_1",
            "Notes",
            (0..5)
                .map(|ix| item(&ix.to_string(), "normal", "T", ""))
                .collect(),
        )]);
        let copy = notification_for(&many).expect("many");
        assert_eq!(copy.title, "5 items need attention");
        assert!(copy.body.ends_with("and 2 more"));
        assert!(notification_for(&[]).is_none());
    }

    #[test]
    fn badge_and_summary_wording() {
        assert_eq!(badge_text(0), "");
        assert_eq!(badge_text(7), "7");
        assert_eq!(badge_text(140), "99+");
        assert_eq!(summary(0), "Nothing needs attention");
        assert_eq!(summary(1), "1 needs attention");
        assert_eq!(summary(3), "3 need attention");
        assert_eq!(short("a  long\ntitle", 6), "a lon…");
    }
}
