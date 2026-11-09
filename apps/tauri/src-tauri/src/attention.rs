//! Pure attention math shared by the tray, badges and notifications.
//!
//! The control plane already derives attention items from the event log. This
//! module only flattens a snapshot and compares consecutive polls. Keeping the
//! comparison pure is what lets notifications be tested without a window, a
//! notification daemon or a running server.

use serde::{Deserialize, Deserializer, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Severity {
    Urgent,
    Normal,
    Low,
}

impl Severity {
    fn parse(value: Option<&str>) -> Self {
        match value {
            Some("urgent") => Self::Urgent,
            Some("low") => Self::Low,
            _ => Self::Normal,
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Urgent => "urgent",
            Self::Normal => "normal",
            Self::Low => "low",
        }
    }
}

/// A flattened, snapshot-independent attention row.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttentionRecord {
    /// Stable identity across snapshots: workstream + the item's dedupe key.
    pub key: String,
    pub id: String,
    pub workstream_id: String,
    pub workstream_title: String,
    pub kind: String,
    pub severity: Severity,
    pub title: String,
    pub detail: String,
    pub action: String,
    pub created_at: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Snapshot {
    /// Kept as raw JSON so one malformed row cannot fail the whole snapshot.
    #[serde(default)]
    pub workstreams: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub struct Workstream {
    #[serde(default, deserialize_with = "lenient_string")]
    pub id: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub title: Option<String>,
    #[serde(default)]
    pub attentions: Vec<serde_json::Value>,
}

#[derive(Debug, Clone, Default, Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AttentionItem {
    #[serde(default, deserialize_with = "lenient_string")]
    pub id: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub dedupe_key: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub kind: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub severity: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub title: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub detail: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub action: Option<String>,
    #[serde(default, deserialize_with = "lenient_string")]
    pub created_at: Option<String>,
}

/// Read a string leniently: numbers become their decimal form, everything else
/// is absent. The snapshot is local, but a single malformed row must not blank
/// the badge for every workstream.
fn lenient_string<'de, D>(deserializer: D) -> Result<Option<String>, D::Error>
where
    D: Deserializer<'de>,
{
    let value = Option::<serde_json::Value>::deserialize(deserializer)?;
    Ok(match value {
        Some(serde_json::Value::String(text)) => Some(text),
        Some(serde_json::Value::Number(number)) => Some(number.to_string()),
        _ => None,
    })
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AttentionChange {
    /// True once a baseline snapshot has been observed. Before that, `added` is
    /// empty so a launch does not replay every existing blocker as new.
    pub initialized: bool,
    pub active: Vec<AttentionRecord>,
    pub added: Vec<AttentionRecord>,
    pub removed: Vec<AttentionRecord>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Urgency {
    Normal,
    Critical,
}

impl Urgency {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::Critical => "critical",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotificationCopy {
    pub title: String,
    pub subtitle: String,
    pub body: String,
    pub urgency: Urgency,
}

fn text(value: Option<&str>, fallback: &str) -> String {
    value
        .map(str::trim)
        .filter(|value| !value.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| fallback.to_owned())
}

/// Flatten the snapshot's per-workstream attention arrays.
///
/// The key includes the workstream id because a dedupe key is only unique
/// within one workstream's event stream. Duplicate rows are collapsed, and the
/// result is ordered the way a person scans it: urgent first, then oldest
/// first.
pub fn collect_attentions(snapshot: &Snapshot) -> Vec<AttentionRecord> {
    let mut by_key: BTreeMap<String, AttentionRecord> = BTreeMap::new();

    for raw_workstream in &snapshot.workstreams {
        let Ok(workstream) = serde_json::from_value::<Workstream>(raw_workstream.clone()) else {
            continue;
        };
        let workstream_id = text(workstream.id.as_deref(), "");
        let workstream_title = text(workstream.title.as_deref(), "Untitled workstream");

        for raw_item in &workstream.attentions {
            let Ok(item) = serde_json::from_value::<AttentionItem>(raw_item.clone()) else {
                continue;
            };
            let reported_id = text(item.id.as_deref(), "");
            let dedupe_key = text(item.dedupe_key.as_deref(), "");
            // The displayed id prefers the provider id, but the stable dedupe
            // key prefers the workstream-scoped key. This matches the existing
            // Electron store so tray identity survives the port.
            let id = if reported_id.is_empty() {
                dedupe_key.clone()
            } else {
                reported_id
            };
            let key_identity = if dedupe_key.is_empty() {
                id.clone()
            } else {
                dedupe_key
            };
            if key_identity.is_empty() {
                continue;
            }
            let key = format!("{workstream_id}:{key_identity}");
            by_key.insert(
                key.clone(),
                AttentionRecord {
                    key,
                    id,
                    workstream_id: workstream_id.clone(),
                    workstream_title: workstream_title.clone(),
                    kind: text(item.kind.as_deref(), "attention"),
                    severity: Severity::parse(item.severity.as_deref()),
                    title: text(item.title.as_deref(), "Needs attention"),
                    detail: text(item.detail.as_deref(), ""),
                    action: text(item.action.as_deref(), "inspect"),
                    created_at: text(item.created_at.as_deref(), ""),
                },
            );
        }
    }

    let mut records: Vec<AttentionRecord> = by_key.into_values().collect();
    records.sort_by(|left, right| {
        left.severity
            .cmp(&right.severity)
            .then_with(
                || match (left.created_at.is_empty(), right.created_at.is_empty()) {
                    (false, false) => left.created_at.cmp(&right.created_at),
                    _ => std::cmp::Ordering::Equal,
                },
            )
            .then_with(|| left.title.cmp(&right.title))
    });
    records
}

/// Compare the current attention set with the last one.
///
/// `None` means "this is the first successful snapshot". Existing attention is
/// not new work, so it establishes the baseline without a burst of
/// notifications on launch. Resolution removes a key, which means a genuinely
/// new occurrence of the same blocker can notify again later.
pub fn diff_attention(
    previous: Option<&[AttentionRecord]>,
    current: Vec<AttentionRecord>,
) -> AttentionChange {
    let Some(previous) = previous else {
        return AttentionChange {
            initialized: false,
            active: current,
            added: Vec::new(),
            removed: Vec::new(),
        };
    };

    let previous_keys: std::collections::HashSet<&str> =
        previous.iter().map(|item| item.key.as_str()).collect();
    let current_keys: std::collections::HashSet<&str> =
        current.iter().map(|item| item.key.as_str()).collect();

    let added = current
        .iter()
        .filter(|item| !previous_keys.contains(item.key.as_str()))
        .cloned()
        .collect();
    let removed = previous
        .iter()
        .filter(|item| !current_keys.contains(item.key.as_str()))
        .cloned()
        .collect();

    AttentionChange {
        initialized: true,
        active: current,
        added,
        removed,
    }
}

fn short(value: &str, max: usize) -> String {
    let clean = value.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = clean.chars().count();
    if count <= max {
        clean
    } else {
        let mut truncated: String = clean.chars().take(max.saturating_sub(1)).collect();
        truncated.push('…');
        truncated
    }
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

/// One notification per poll, even when several items arrive together.
pub fn notification_for(added: &[AttentionRecord]) -> Option<NotificationCopy> {
    let first = added.first()?;
    let urgent = added.iter().any(|item| item.severity == Severity::Urgent);

    if added.len() == 1 {
        let detail = if first.detail.is_empty() {
            default_detail(&first.kind).to_owned()
        } else {
            first.detail.clone()
        };
        return Some(NotificationCopy {
            title: short(&first.title, 90),
            subtitle: short(&first.workstream_title, 90),
            body: short(&detail, 180),
            urgency: if urgent {
                Urgency::Critical
            } else {
                Urgency::Normal
            },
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
        subtitle: "Autopilot".to_owned(),
        body: lines.join("\n"),
        urgency: if urgent {
            Urgency::Critical
        } else {
            Urgency::Normal
        },
    })
}

pub fn window_title(active: usize) -> String {
    match active {
        0 => "Autopilot".to_owned(),
        1 => "Autopilot — 1 needs attention".to_owned(),
        count => format!("Autopilot — {count} need attention"),
    }
}

pub fn badge_text(active: usize) -> String {
    match active {
        0 => String::new(),
        count if count > 99 => "99+".to_owned(),
        count => count.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn snapshot(extra: bool) -> Snapshot {
        let mut attentions = vec![json!({
            "id": "att_approval",
            "workstreamId": "ws_1",
            "dedupeKey": "approval:ap_1",
            "kind": "approval",
            "severity": "normal",
            "title": "Approve execution",
            "detail": "High risk change",
            "action": "approve",
            "createdAt": "2026-01-01T00:00:00.000Z"
        })];
        if extra {
            attentions.push(json!({
                "id": "att_failure",
                "workstreamId": "ws_1",
                "dedupeKey": "run-failed:run_1",
                "kind": "failure",
                "severity": "urgent",
                "title": "Run failed",
                "detail": "node --test failed",
                "action": "retry",
                "createdAt": "2026-01-01T00:01:00.000Z"
            }));
        }
        serde_json::from_value(json!({
            "workstreams": [{
                "id": "ws_1",
                "title": "Notes API",
                "attentions": attentions
            }]
        }))
        .expect("snapshot")
    }

    #[test]
    fn collects_across_workstreams_and_sorts_urgent_first() {
        let snapshot: Snapshot = serde_json::from_value(json!({
            "workstreams": [
                {
                    "id": "ws_1",
                    "title": "First",
                    "attentions": [{
                        "id": "a",
                        "dedupeKey": "normal",
                        "kind": "failure",
                        "severity": "normal",
                        "title": "Normal",
                        "detail": "",
                        "action": "retry"
                    }]
                },
                {
                    "id": "ws_2",
                    "title": "Second",
                    "attentions": [{
                        "id": "b",
                        "dedupeKey": "urgent",
                        "kind": "approval",
                        "severity": "urgent",
                        "title": "Urgent",
                        "detail": "",
                        "action": "approve"
                    }]
                }
            ]
        }))
        .expect("snapshot");

        let items = collect_attentions(&snapshot);
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].title, "Urgent");
        assert_eq!(items[0].workstream_title, "Second");
        assert_eq!(items[0].key, "ws_2:urgent");
    }

    #[test]
    fn first_snapshot_establishes_a_baseline_without_notifications() {
        let current = collect_attentions(&snapshot(false));
        let change = diff_attention(None, current.clone());
        assert!(!change.initialized);
        assert!(change.added.is_empty());
        assert!(change.removed.is_empty());
        assert_eq!(change.active, current);
    }

    #[test]
    fn only_genuinely_new_attention_is_added() {
        let previous = collect_attentions(&snapshot(false));
        let current = collect_attentions(&snapshot(true));
        let change = diff_attention(Some(&previous), current);
        assert!(change.initialized);
        assert_eq!(
            change
                .added
                .iter()
                .map(|item| item.key.as_str())
                .collect::<Vec<_>>(),
            vec!["ws_1:run-failed:run_1"]
        );
        assert!(change.removed.is_empty());
    }

    #[test]
    fn resolved_attention_can_notify_again_if_it_reappears() {
        let baseline = collect_attentions(&snapshot(false));
        let resolved = diff_attention(Some(&baseline), Vec::new());
        assert_eq!(
            resolved
                .removed
                .iter()
                .map(|item| item.key.as_str())
                .collect::<Vec<_>>(),
            vec!["ws_1:approval:ap_1"]
        );

        let reappeared = diff_attention(Some(&[]), baseline);
        assert_eq!(
            reappeared
                .added
                .iter()
                .map(|item| item.key.as_str())
                .collect::<Vec<_>>(),
            vec!["ws_1:approval:ap_1"]
        );
    }

    #[test]
    fn duplicate_rows_are_collapsed() {
        let base = snapshot(false);
        let item = base.workstreams[0]["attentions"][0].clone();
        let snapshot: Snapshot = serde_json::from_value(json!({
            "workstreams": [{
                "id": "ws_1",
                "title": "Notes API",
                "attentions": [item, item]
            }]
        }))
        .expect("snapshot");
        assert_eq!(collect_attentions(&snapshot).len(), 1);
    }

    #[test]
    fn notification_copy_names_one_item_and_summarises_many() {
        let one = collect_attentions(&snapshot(false));
        let single = notification_for(&one).expect("single notification");
        assert_eq!(single.title, "Approve execution");
        assert_eq!(single.subtitle, "Notes API");
        assert!(single.body.contains("High risk"));

        let many =
            notification_for(&collect_attentions(&snapshot(true))).expect("many notification");
        assert_eq!(many.title, "2 items need attention");
        assert_eq!(many.urgency, Urgency::Critical);
        assert!(many.body.contains("Notes API"));
    }

    #[test]
    fn empty_change_has_no_notification() {
        assert!(notification_for(&[]).is_none());
    }

    #[test]
    fn window_title_and_badge_text_are_readable_and_bounded() {
        assert_eq!(window_title(0), "Autopilot");
        assert_eq!(window_title(1), "Autopilot — 1 needs attention");
        assert_eq!(window_title(3), "Autopilot — 3 need attention");
        assert_eq!(badge_text(0), "");
        assert_eq!(badge_text(7), "7");
        assert_eq!(badge_text(140), "99+");
    }

    #[test]
    fn malformed_rows_do_not_throw() {
        let snapshot: Snapshot = serde_json::from_value(json!({
            "workstreams": [
                {
                    "id": "ws_1",
                    "title": "Notes",
                    "attentions": [
                        {
                            "id": "",
                            "workstreamId": "ws_1",
                            "dedupeKey": "only-key",
                            "kind": "failure",
                            "severity": "normal",
                            "title": "",
                            "detail": "",
                            "action": "inspect"
                        },
                        42
                    ]
                },
                null
            ]
        }))
        .expect("snapshot");
        let items = collect_attentions(&snapshot);
        assert_eq!(items.len(), 1);
        assert_eq!(items[0].title, "Needs attention");
    }
}
