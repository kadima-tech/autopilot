//! The ticket a workstream's latest run started from: the read model of
//! `GET /api/workstreams/:id/task-snapshot` and the rules the Task tab shows
//! it by. The server owns the capture and the "changed since" verdict; this
//! module never reads the live ticket in place of a missing snapshot.

use crate::api::{encode, ApiClient, ApiResult};
use crate::de;
use crate::images::AttachmentRef;
use serde::Deserialize;

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SnapshotLink {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SnapshotSpec {
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::number")]
    pub version: i64,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct SnapshotAttachment {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::string")]
    pub mime_type: String,
    #[serde(deserialize_with = "de::number")]
    pub size: i64,
}

/// `RunTaskSnapshot`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct TaskSnapshot {
    #[serde(deserialize_with = "de::string")]
    pub task_id: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub description: String,
    /// `feature` or `design`.
    #[serde(deserialize_with = "de::string")]
    pub kind: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub identifier: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub url: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub state: Option<String>,
    #[serde(deserialize_with = "de::opt")]
    pub design_spec: Option<SnapshotSpec>,
    #[serde(deserialize_with = "de::opt")]
    pub design_ticket: Option<SnapshotLink>,
    #[serde(deserialize_with = "de::opt")]
    pub design_for: Option<SnapshotLink>,
    #[serde(deserialize_with = "de::vec")]
    pub attachments: Vec<SnapshotAttachment>,
    #[serde(deserialize_with = "de::string")]
    pub captured_at: String,
}

/// `WorkstreamTaskSnapshot`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WorkstreamTaskSnapshot {
    #[serde(deserialize_with = "de::opt_string")]
    pub run_status: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub task_id: Option<String>,
    #[serde(deserialize_with = "de::opt")]
    pub snapshot: Option<TaskSnapshot>,
    #[serde(deserialize_with = "de::opt")]
    pub current: Option<SnapshotLink>,
    #[serde(deserialize_with = "de::flag")]
    pub changed: bool,
}

/// What the tab says when there is no ticket to show.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Absent {
    /// The workstream was not started from a ticket.
    NoTicket,
    /// The run has not started, so nothing has been captured yet.
    NotStarted,
    /// The run started before snapshots were recorded.
    Missing,
}

impl Absent {
    pub fn message(self) -> &'static str {
        match self {
            Absent::NoTicket => "This workstream is not linked to a ticket.",
            Absent::NotStarted => {
                "The run has not started yet. The ticket is captured when it does."
            }
            Absent::Missing => {
                "No snapshot for this run. It started before ticket snapshots were recorded, so the ticket it began from cannot be shown."
            }
        }
    }
}

/// A run that has not been leased yet has no snapshot by design.
fn not_started(status: Option<&str>) -> bool {
    matches!(status, Some("queued" | "pending_approval"))
}

impl WorkstreamTaskSnapshot {
    /// The snapshot to render, or why there is none.
    pub fn shown(&self) -> Result<&TaskSnapshot, Absent> {
        match &self.snapshot {
            Some(snapshot) => Ok(snapshot),
            None if self.task_id.is_none() => Err(Absent::NoTicket),
            None if not_started(self.run_status.as_deref()) => Err(Absent::NotStarted),
            None => Err(Absent::Missing),
        }
    }

    /// The notice for a ticket edited after the run started, naming what the
    /// link goes to.
    pub fn outdated_notice(&self) -> Option<&'static str> {
        if !self.changed {
            return None;
        }
        Some(match self.current {
            Some(_) => "This is the ticket as the run started. It has changed since.",
            None => "This is the ticket as the run started. The ticket no longer exists.",
        })
    }
}

/// Where a relation row leads.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Target {
    Url(String),
    Task { id: String, design: bool },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Relation {
    pub label: &'static str,
    pub value: String,
    pub target: Option<Target>,
}

impl TaskSnapshot {
    pub fn is_design(&self) -> bool {
        self.kind == "design"
    }

    /// The description as written, without the machine marker a tracker
    /// round trip keeps the pinned design in (`<!-- design-spec:… -->`).
    pub fn visible_description(&self) -> String {
        self.description
            .lines()
            .filter(|line| {
                let line = line.trim();
                !(line.starts_with("<!-- design-spec:") && line.ends_with("-->"))
            })
            .collect::<Vec<_>>()
            .join("\n")
            .trim()
            .to_owned()
    }

    /// The relations the model has: tracker identity, the design ticket or
    /// feature it is linked to, and the pinned design spec's identity.
    pub fn relations(&self) -> Vec<Relation> {
        let mut out = Vec::new();
        if let Some(identifier) = &self.identifier {
            out.push(Relation {
                label: "Tracker",
                value: match &self.state {
                    Some(state) => format!("{identifier} · {state}"),
                    None => identifier.clone(),
                },
                target: self.url.clone().map(Target::Url),
            });
        } else if let Some(url) = &self.url {
            out.push(Relation {
                label: "Tracker",
                value: url.clone(),
                target: Some(Target::Url(url.clone())),
            });
        }
        if let Some(link) = &self.design_ticket {
            out.push(Relation {
                label: "Design ticket",
                value: link.title.clone(),
                target: Some(Target::Task {
                    id: link.id.clone(),
                    design: true,
                }),
            });
        }
        if let Some(link) = &self.design_for {
            out.push(Relation {
                label: "Design for",
                value: link.title.clone(),
                target: Some(Target::Task {
                    id: link.id.clone(),
                    design: false,
                }),
            });
        }
        if let Some(spec) = &self.design_spec {
            out.push(Relation {
                label: "Pinned design",
                value: format!("{} · v{}", spec.title, spec.version),
                target: None,
            });
        }
        out
    }

    /// The images the run was given, as the viewer takes them.
    pub fn images(&self) -> Vec<AttachmentRef> {
        self.attachments
            .iter()
            .map(|a| AttachmentRef {
                id: a.id.clone(),
                name: a.name.clone(),
                mime_type: a.mime_type.clone(),
                size: u64::try_from(a.size).unwrap_or(0),
                caption: String::new(),
            })
            .collect()
    }
}

impl ApiClient {
    pub fn workstream_task_snapshot(&self, workstream_id: &str) -> ApiResult<WorkstreamTaskSnapshot> {
        self.get_json(&format!(
            "/api/workstreams/{}/task-snapshot",
            encode(workstream_id)
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn read(value: serde_json::Value) -> WorkstreamTaskSnapshot {
        serde_json::from_value(value).expect("lenient read")
    }

    #[test]
    fn a_snapshot_is_shown_whole_and_only_a_changed_one_is_flagged() {
        let description = "line\n".repeat(400);
        let same = read(json!({
            "taskId": "t1", "changed": false,
            "snapshot": { "taskId": "t1", "title": "Fix", "description": description },
            "current": { "id": "t1", "title": "Fix" }
        }));
        assert_eq!(same.shown().unwrap().description, description);
        assert_eq!(same.outdated_notice(), None);

        let edited = read(json!({
            "taskId": "t1", "changed": true,
            "snapshot": { "taskId": "t1", "title": "Fix" },
            "current": { "id": "t1", "title": "Fix 2" }
        }));
        assert!(edited.outdated_notice().unwrap().contains("changed"));
        let gone = read(json!({
            "taskId": "t1", "changed": true, "snapshot": { "taskId": "t1" }
        }));
        assert!(gone.outdated_notice().unwrap().contains("no longer exists"));
    }

    #[test]
    fn a_missing_snapshot_is_never_filled_from_the_live_ticket() {
        let older = read(json!({
            "taskId": "t1", "runStatus": "completed",
            "current": { "id": "t1", "title": "Live title" }
        }));
        assert_eq!(older.shown().unwrap_err(), Absent::Missing);
        assert!(older.shown().unwrap_err().message().contains("No snapshot for this run"));
        assert_eq!(older.outdated_notice(), None);

        let queued = read(json!({ "taskId": "t1", "runStatus": "queued" }));
        assert_eq!(queued.shown().unwrap_err(), Absent::NotStarted);
        assert_eq!(read(json!({})).shown().unwrap_err(), Absent::NoTicket);
    }

    #[test]
    fn the_design_marker_is_not_part_of_the_description() {
        let snapshot = TaskSnapshot {
            description: "Build it.\n\n<!-- design-spec:r_1:v_2 -->\nMore.".into(),
            ..Default::default()
        };
        assert_eq!(snapshot.visible_description(), "Build it.\n\nMore.");
    }

    #[test]
    fn relations_list_only_what_the_model_has() {
        let snapshot: TaskSnapshot = serde_json::from_value(json!({
            "identifier": "ENG-7", "state": "Todo", "url": "https://t.example/ENG-7",
            "designTicket": { "id": "d1", "title": "Design it" },
            "designSpec": { "title": "Spec", "version": 2 },
            "attachments": [{ "id": "a1", "name": "s.png", "mimeType": "image/png", "size": 9 }]
        }))
        .unwrap();
        let relations = snapshot.relations();
        let labels: Vec<_> = relations.iter().map(|r| r.label).collect();
        assert_eq!(labels, ["Tracker", "Design ticket", "Pinned design"]);
        assert_eq!(relations[0].value, "ENG-7 · Todo");
        assert_eq!(
            relations[1].target,
            Some(Target::Task { id: "d1".into(), design: true })
        );
        assert_eq!(relations[2].target, None);
        assert_eq!(snapshot.images()[0].id, "a1");
        assert!(TaskSnapshot::default().relations().is_empty());
    }
}
