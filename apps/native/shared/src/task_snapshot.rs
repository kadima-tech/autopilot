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
    /// False when the bytes could not be read at run start. Absent on older captures.
    pub readable: Option<bool>,
    #[serde(deserialize_with = "de::opt_string")]
    pub reason: Option<String>,
}

impl SnapshotAttachment {
    /// A ticket snapshot only recorded an attachment once its bytes were read;
    /// a run-context snapshot records the verdict. Absent means readable.
    pub fn is_readable(&self) -> bool {
        self.readable.unwrap_or(true)
    }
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

/// `RunContextPrompt`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunContextPrompt {
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub risk: String,
    #[serde(deserialize_with = "de::string")]
    pub objective: String,
    #[serde(deserialize_with = "de::vec")]
    pub parts: Vec<String>,
    #[serde(deserialize_with = "de::vec")]
    pub plugin_instructions: Vec<String>,
    #[serde(deserialize_with = "de::vec")]
    pub plugin_tools: Vec<RunContextPluginTool>,
}

/// One plugin tool the prompt advertised.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunContextPluginTool {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub usage: String,
}

/// One project instruction as it reached the run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunContextPlaybookEntry {
    #[serde(deserialize_with = "de::string")]
    pub key: String,
    #[serde(deserialize_with = "de::string")]
    pub label: String,
    #[serde(deserialize_with = "de::string")]
    pub value: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub note: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub recorded_by: Option<String>,
}

/// `RunContextSnapshot.projectInstructions`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunContextInstructions {
    #[serde(deserialize_with = "de::vec")]
    pub entries: Vec<RunContextPlaybookEntry>,
    #[serde(deserialize_with = "de::flag")]
    pub record_offered: bool,
    #[serde(deserialize_with = "de::vec")]
    pub missing: Vec<String>,
}

/// `RunContextSnapshot.harness`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunContextHarness {
    #[serde(deserialize_with = "de::string")]
    pub adapter: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub model: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub profile_id: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub profile_name: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub runtime_id: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub runtime_name: Option<String>,
    #[serde(deserialize_with = "de::flag")]
    pub resume_session: bool,
    #[serde(deserialize_with = "de::flag")]
    pub conflict_fix: bool,
}

/// One tool the lease advertised.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunContextToolGrant {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::string")]
    pub permission: String,
    #[serde(deserialize_with = "de::number")]
    pub version: i64,
    /// `role` or `project`.
    #[serde(deserialize_with = "de::string")]
    pub scope: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub usage: Option<String>,
}

/// A tool the run did not get, and why.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunContextWithheldTool {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::string")]
    pub reason: String,
}

/// One command or tool the run could use without asking.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunContextApprovalRule {
    /// `bash:<words>` or `tool:<Name>`.
    #[serde(deserialize_with = "de::string")]
    pub rule: String,
    /// `default`, `playbook` or `project`.
    #[serde(deserialize_with = "de::string")]
    pub source: String,
}

/// `RunContextSnapshot.tools.approvals`: what ran without a per-call approval.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunContextApprovals {
    #[serde(deserialize_with = "de::flag")]
    pub auto_approve: bool,
    #[serde(deserialize_with = "de::vec")]
    pub rules: Vec<RunContextApprovalRule>,
}

/// One granted rule as the inspector lists it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalRow {
    /// The command or tool, as the "Always allow" button names it.
    pub label: String,
    /// Where the grant came from, in the user's words.
    pub source: &'static str,
}

/// The approval policy a run started with, ready to render.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApprovalSummary {
    pub auto_approve: bool,
    /// The playbook and "always allow" grants; built-in rules are only counted.
    pub listed: Vec<ApprovalRow>,
    pub built_in: usize,
    pub meta: String,
    pub hint: &'static str,
}

impl RunContextApprovals {
    pub fn summary(&self) -> ApprovalSummary {
        let listed: Vec<ApprovalRow> = self
            .rules
            .iter()
            .filter_map(|entry| {
                let source = match entry.source.as_str() {
                    "playbook" => "Playbook command",
                    "project" => "Always allow",
                    _ => return None,
                };
                Some(ApprovalRow {
                    label: autopilot_contracts::tool_approval::tool_approval_rule_label(
                        &entry.rule,
                    ),
                    source,
                })
            })
            .collect();
        let built_in = self.rules.len() - listed.len();
        let meta = if self.auto_approve {
            "Auto-approve on · every tool call ran without asking".to_owned()
        } else {
            format!("{} granted · {} built in", listed.len(), built_in)
        };
        ApprovalSummary {
            auto_approve: self.auto_approve,
            listed,
            built_in,
            meta,
            hint: "Commands and tools this run could use without asking. Anything else waited for a tool approval; \"Always allow\" on one adds it here for the next run.",
        }
    }
}

/// `RunContextSnapshot.tools`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunContextTools {
    #[serde(deserialize_with = "de::vec")]
    pub granted: Vec<RunContextToolGrant>,
    #[serde(deserialize_with = "de::vec")]
    pub withheld: Vec<RunContextWithheldTool>,
    /// Absent on runs captured before the approval policy was recorded.
    #[serde(deserialize_with = "de::opt")]
    pub approvals: Option<RunContextApprovals>,
}

/// How the run was billed; no account token or key is part of it.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunContextBilling {
    #[serde(deserialize_with = "de::string")]
    pub mode: String,
    #[serde(deserialize_with = "de::string")]
    pub label: String,
    #[serde(deserialize_with = "de::string")]
    pub source: String,
}

/// The vault credential the lease carried, by presence and scope only.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunContextHarnessCredential {
    #[serde(deserialize_with = "de::flag")]
    pub present: bool,
    #[serde(deserialize_with = "de::opt_string")]
    pub kind: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub env_var: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub profile_id: Option<String>,
}

/// A subscription broker capability, by presence only; never its token.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunContextBroker {
    #[serde(deserialize_with = "de::flag")]
    pub present: bool,
    #[serde(deserialize_with = "de::opt_string")]
    pub account_id: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub harness_id: Option<String>,
}

/// One retained environment grant as it stood when the run started.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunContextAccessGrant {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub environment: String,
    #[serde(deserialize_with = "de::string")]
    pub identity: String,
    #[serde(deserialize_with = "de::string")]
    pub kind: String,
    #[serde(deserialize_with = "de::string")]
    pub scope: String,
    #[serde(deserialize_with = "de::string")]
    pub state: String,
    #[serde(deserialize_with = "de::string")]
    pub state_label: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub revoked_at: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub last_used_at: Option<String>,
}

/// `RunContextSnapshot.credentials`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunContextCredentials {
    #[serde(deserialize_with = "de::opt")]
    pub billing: Option<RunContextBilling>,
    #[serde(deserialize_with = "de::opt")]
    pub harness: Option<RunContextHarnessCredential>,
    #[serde(deserialize_with = "de::opt")]
    pub broker: Option<RunContextBroker>,
    #[serde(deserialize_with = "de::vec")]
    pub access: Vec<RunContextAccessGrant>,
}

/// `RunContextSnapshot.repository`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunContextRepository {
    #[serde(deserialize_with = "de::opt_string")]
    pub id: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub name: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub remote: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub provider: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub provider_label: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub branch: String,
    #[serde(deserialize_with = "de::string")]
    pub base_branch: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub base_sha: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub mode: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub push_branch: Option<String>,
    #[serde(deserialize_with = "de::flag")]
    pub read: bool,
    #[serde(deserialize_with = "de::flag")]
    pub push: bool,
    #[serde(deserialize_with = "de::flag")]
    pub open_change_request: bool,
    #[serde(deserialize_with = "de::flag")]
    pub forge_credential: bool,
}

/// One materialised design file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunContextDesignAsset {
    #[serde(deserialize_with = "de::string")]
    pub path: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub body: Option<String>,
}

/// The approved, pinned design the run received, captured as it was.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunContextDesign {
    #[serde(deserialize_with = "de::string")]
    pub review_id: String,
    #[serde(deserialize_with = "de::string")]
    pub version_id: String,
    #[serde(deserialize_with = "de::number")]
    pub version: i64,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub mode: String,
    #[serde(deserialize_with = "de::string")]
    pub format: String,
    #[serde(deserialize_with = "de::string")]
    pub path: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub relative_path: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub body: Option<String>,
    #[serde(deserialize_with = "de::opt")]
    pub asset: Option<RunContextDesignAsset>,
}

/// `RunContextSnapshot`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunContextSnapshot {
    #[serde(deserialize_with = "de::string")]
    pub captured_at: String,
    pub prompt: RunContextPrompt,
    pub project_instructions: RunContextInstructions,
    pub harness: RunContextHarness,
    pub tools: RunContextTools,
    pub credentials: RunContextCredentials,
    pub repository: RunContextRepository,
    #[serde(deserialize_with = "de::opt")]
    pub design: Option<RunContextDesign>,
    #[serde(deserialize_with = "de::vec")]
    pub attachments: Vec<SnapshotAttachment>,
}

/// One explicit absence in the run's material.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WithheldItem {
    pub item: String,
    pub reason: String,
}

/// `WorkstreamTaskSnapshot`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WorkstreamTaskSnapshot {
    #[serde(deserialize_with = "de::opt_string")]
    pub run_id: Option<String>,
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
    /// What the run was given; absent for a run that predates context capture.
    #[serde(deserialize_with = "de::opt")]
    pub context: Option<RunContextSnapshot>,
    /// `captured`, `pending`, `missing` or `none`, from the server.
    #[serde(deserialize_with = "de::string")]
    pub context_state: String,
    /// Why the run was stopped before it started: its ticket is design-gated
    /// and the design was missing, unpinned or unreadable.
    #[serde(deserialize_with = "de::opt_string")]
    pub design_missing: Option<String>,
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

/// What the inspector says when the run context is not there.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextAbsent {
    /// No run exists for this workstream.
    NoRun,
    /// The run has not been leased yet, so nothing has been captured.
    Pending,
    /// The run started before context snapshots were recorded.
    Missing,
    /// The run was stopped before it started because its design was missing.
    DesignMissing,
}

impl ContextAbsent {
    pub fn message(self) -> &'static str {
        match self {
            ContextAbsent::NoRun => "No run has started for this workstream.",
            ContextAbsent::Pending => {
                "The run has not started yet. Its context is captured when it does."
            }
            ContextAbsent::Missing => {
                "No run-context snapshot for this run. It started before run-context snapshots were recorded, so the material it received cannot be shown."
            }
            ContextAbsent::DesignMissing => {
                "The run was stopped before a worker started, so it was given nothing to build from the ticket text alone."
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

    /// What the run was given, or why it cannot be shown. Never the live
    /// project, ticket or settings.
    pub fn context_shown(&self) -> Result<&RunContextSnapshot, ContextAbsent> {
        if let Some(context) = &self.context {
            return Ok(context);
        }
        if self.design_missing.is_some() {
            return Err(ContextAbsent::DesignMissing);
        }
        match self.context_state.as_str() {
            "pending" => Err(ContextAbsent::Pending),
            "missing" => Err(ContextAbsent::Missing),
            "none" => Err(ContextAbsent::NoRun),
            _ if self.run_status.is_none() => Err(ContextAbsent::NoRun),
            _ if not_started(self.run_status.as_deref()) => Err(ContextAbsent::Pending),
            _ => Err(ContextAbsent::Missing),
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
            .filter(|a| a.is_readable())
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

impl RunContextSnapshot {
    /// Images the run actually received; an unreadable reference is listed
    /// separately instead of opening a broken viewer.
    pub fn images(&self) -> Vec<AttachmentRef> {
        self.attachments
            .iter()
            .filter(|a| a.is_readable() && a.mime_type.starts_with("image/"))
            .map(|a| AttachmentRef {
                id: a.id.clone(),
                name: a.name.clone(),
                mime_type: a.mime_type.clone(),
                size: u64::try_from(a.size).unwrap_or(0),
                caption: String::new(),
            })
            .collect()
    }

    /// Everything material this run did not get, with the reason. Sections
    /// show the same facts in place; this is the one explicit list a reader
    /// can scan, so nothing is silently absent.
    pub fn withheld(&self) -> Vec<WithheldItem> {
        let mut out = Vec::new();
        match &self.design {
            None => out.push(WithheldItem {
                item: "Pinned design".to_owned(),
                reason: "No approved design was pinned to this ticket.".to_owned(),
            }),
            Some(design) if design.body.is_none() => out.push(WithheldItem {
                item: "Pinned design body".to_owned(),
                reason: format!(
                    "The artifact body could not be read when this snapshot was taken; the run received {}.",
                    design.path
                ),
            }),
            Some(_) => {}
        }
        if let Some(asset) = self
            .design
            .as_ref()
            .and_then(|design| design.asset.as_ref())
        {
            if asset.body.is_none() {
                out.push(WithheldItem {
                    item: "Pinned design visual".to_owned(),
                    reason: format!(
                        "The chosen visual could not be read when this snapshot was taken; the run received {}.",
                        asset.path
                    ),
                });
            }
        }
        for attachment in self.attachments.iter().filter(|a| !a.is_readable()) {
            out.push(WithheldItem {
                item: format!("Attachment · {}", attachment.name),
                reason: attachment.reason.clone().unwrap_or_else(|| {
                    "The stored bytes could not be read at run start.".to_owned()
                }),
            });
        }
        for tool in &self.tools.withheld {
            out.push(WithheldItem {
                item: format!("Tool · {}", tool.name),
                reason: tool.reason.clone(),
            });
        }
        if self.project_instructions.record_offered && !self.project_instructions.missing.is_empty()
        {
            out.push(WithheldItem {
                item: "Project instructions".to_owned(),
                reason: format!(
                    "Not recorded for this project: {}. The run was told to work them out.",
                    self.project_instructions.missing.join(", ")
                ),
            });
        }
        if self.repository.id.is_none() {
            out.push(WithheldItem {
                item: "Repository".to_owned(),
                reason: "No repository was linked to this workstream; the run had no repository or forge access.".to_owned(),
            });
        } else if self.repository.remote.is_some() && !self.repository.forge_credential {
            out.push(WithheldItem {
                item: "Forge credential".to_owned(),
                reason: "No forge credential was available to this run; a public fetch could still work, but a push to the forge could not.".to_owned(),
            });
        }
        if self.credentials.access.is_empty() {
            out.push(WithheldItem {
                item: "External access".to_owned(),
                reason: "No environment access grant was retained for this project.".to_owned(),
            });
        }
        for grant in self
            .credentials
            .access
            .iter()
            .filter(|grant| grant.state == "revoked" || grant.state == "declined")
        {
            out.push(WithheldItem {
                item: format!("External access · {}", grant.environment),
                reason: match &grant.revoked_at {
                    Some(at) => format!(
                        "{} · {}",
                        grant.state_label,
                        at.chars().take(10).collect::<String>()
                    ),
                    None => grant.state_label.clone(),
                },
            });
        }
        let broker_present = self
            .credentials
            .broker
            .as_ref()
            .is_some_and(|broker| broker.present);
        if let Some(harness) = &self.credentials.harness {
            if !harness.present && harness.profile_id.is_some() && !broker_present {
                out.push(WithheldItem {
                    item: "Harness credential".to_owned(),
                    reason: "No control-plane credential is attached to this harness profile; the harness used its own sign-in.".to_owned(),
                });
            }
        }
        out
    }
}

impl ApiClient {
    pub fn workstream_task_snapshot(
        &self,
        workstream_id: &str,
    ) -> ApiResult<WorkstreamTaskSnapshot> {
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
        assert!(older
            .shown()
            .unwrap_err()
            .message()
            .contains("No snapshot for this run"));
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
    fn a_run_context_is_shown_only_where_it_was_captured() {
        let missing = read(json!({
            "runStatus": "completed", "contextState": "missing",
            "current": { "id": "t1", "title": "Live title" }
        }));
        assert_eq!(missing.context_shown().unwrap_err(), ContextAbsent::Missing);
        assert!(missing
            .context_shown()
            .unwrap_err()
            .message()
            .contains("No run-context snapshot"));
        assert!(missing.context.is_none());

        let pending = read(json!({ "runStatus": "queued", "contextState": "pending" }));
        assert_eq!(pending.context_shown().unwrap_err(), ContextAbsent::Pending);
        // An older control plane has no contextState; the run status still
        // distinguishes a run that has not captured yet from one that predates capture.
        let legacy = read(json!({ "runStatus": "queued" }));
        assert_eq!(legacy.context_shown().unwrap_err(), ContextAbsent::Pending);
        let none = read(json!({ "contextState": "none" }));
        assert_eq!(none.context_shown().unwrap_err(), ContextAbsent::NoRun);
    }

    #[test]
    fn a_run_stopped_for_its_design_says_so_instead_of_predating_capture() {
        let stopped = read(json!({
            "runStatus": "failed", "contextState": "missing",
            "designMissing": "Missing design: this ticket is marked Needs design, but no design exists for it."
        }));
        assert_eq!(
            stopped.context_shown().unwrap_err(),
            ContextAbsent::DesignMissing
        );
        assert!(stopped
            .design_missing
            .as_deref()
            .unwrap()
            .starts_with("Missing design:"));
        let older = read(json!({ "runStatus": "failed", "contextState": "missing" }));
        assert_eq!(older.design_missing, None);
        assert_eq!(older.context_shown().unwrap_err(), ContextAbsent::Missing);
    }

    #[test]
    fn withheld_lists_every_absence_instead_of_dropping_it() {
        let snapshot = read(json!({
            "runStatus": "completed", "contextState": "captured",
            "context": {
                "capturedAt": "2026-01-01T00:00:00.000Z",
                "prompt": { "title": "Fix", "objective": "do it", "parts": ["rules.worktree"], "pluginInstructions": ["rule"] },
                "projectInstructions": {
                    "entries": [{ "key": "run", "label": "Run the application", "value": "pnpm dev" }],
                    "recordOffered": true, "missing": ["Take a screenshot"]
                },
                "harness": { "adapter": "claude", "model": "opus", "resumeSession": true },
                "tools": {
                    "granted": [{ "id": "image.add", "name": "Publish image", "permission": "run:write", "version": 1, "scope": "role" }],
                    "withheld": [{ "id": "pr.open", "name": "Open pull request", "reason": "Access was revoked before this run started." }]
                },
                "credentials": {
                    "billing": { "mode": "credits", "label": "API credits", "source": "profile" },
                    "harness": { "present": false, "profileId": "prof_1" },
                    "access": [{ "id": "ag_1", "environment": "Production", "identity": "agent-prod", "kind": "cloud project", "scope": "read", "state": "revoked", "stateLabel": "Revoked", "revokedAt": "2026-01-01T00:00:00.000Z" }]
                },
                "repository": { "branch": "agent/fix", "baseBranch": "main" },
                "design": null,
                "attachments": [
                    { "id": "a1", "name": "ok.png", "mimeType": "image/png", "size": 1, "readable": true },
                    { "id": "a2", "name": "lost.png", "mimeType": "image/png", "size": 1, "readable": false, "reason": "The stored bytes could not be read when this run started." }
                ]
            }
        }));
        let context = snapshot.context_shown().unwrap();
        let images: Vec<_> = context.images().into_iter().map(|image| image.id).collect();
        assert_eq!(images, ["a1"]);
        let withheld = context.withheld();
        let items: Vec<_> = withheld.iter().map(|row| row.item.as_str()).collect();
        assert_eq!(
            items,
            [
                "Pinned design",
                "Attachment · lost.png",
                "Tool · Open pull request",
                "Project instructions",
                "Repository",
                "External access · Production",
                "Harness credential",
            ]
        );
        assert!(withheld[1].reason.contains("stored bytes"));
        assert!(withheld[5].reason.contains("Revoked"));
    }

    #[test]
    fn the_approval_policy_lists_the_declared_and_remembered_grants() {
        let tools: RunContextTools = serde_json::from_value(json!({
            "granted": [],
            "withheld": [],
            "approvals": {
                "autoApprove": false,
                "rules": [
                    { "rule": "bash:pnpm test", "source": "default" },
                    { "rule": "bash:autopilot", "source": "default" },
                    { "rule": "bash:pnpm native", "source": "playbook" },
                    { "rule": "tool:WebFetch", "source": "project" }
                ]
            }
        }))
        .unwrap();
        let summary = tools.approvals.unwrap().summary();
        assert_eq!(
            summary.listed,
            vec![
                ApprovalRow {
                    label: "pnpm native".into(),
                    source: "Playbook command"
                },
                ApprovalRow {
                    label: "WebFetch".into(),
                    source: "Always allow"
                },
            ]
        );
        assert_eq!(summary.meta, "2 granted · 2 built in");

        let auto: RunContextApprovals =
            serde_json::from_value(json!({ "autoApprove": true, "rules": [] })).unwrap();
        assert!(auto.summary().meta.starts_with("Auto-approve on"));
        // A run captured before the policy was recorded has none, not an empty one.
        let older: RunContextTools =
            serde_json::from_value(json!({ "granted": [], "withheld": [] })).unwrap();
        assert_eq!(older.approvals, None);
    }

    #[test]
    fn an_older_ticket_capture_keeps_readable_images_only() {
        let snapshot: TaskSnapshot = serde_json::from_value(json!({
            "attachments": [
                { "id": "old", "name": "old.png", "mimeType": "image/png", "size": 1 },
                { "id": "gone", "name": "gone.png", "mimeType": "image/png", "size": 1, "readable": false }
            ]
        }))
        .unwrap();
        assert_eq!(snapshot.images().len(), 1);
        assert_eq!(snapshot.images()[0].id, "old");
        assert!(snapshot.attachments[0].is_readable());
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
            Some(Target::Task {
                id: "d1".into(),
                design: true
            })
        );
        assert_eq!(relations[2].target, None);
        assert_eq!(snapshot.images()[0].id, "a1");
        assert!(TaskSnapshot::default().relations().is_empty());
    }
}
