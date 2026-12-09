//! Typed client for the control-plane endpoints the native views read.
//!
//! The types mirror `packages/contracts` (`WorkstreamView`, `Snapshot`,
//! `StoredEvent`, the diff payload) but only carry the fields a native screen
//! renders. Unknown fields are ignored and malformed values fall back to
//! defaults, so a contract addition never breaks the desktop app.

use crate::broker::{BrokerAccountView, BrokerSettingsView};
use crate::chat::{ChatSurface, ChatView};
use crate::de;
use crate::harness_credentials::{
    CredentialCiphertext, HarnessCredentialSummary, RecoveryWrap, RotatedCredential,
    VaultDeviceView, VaultRecipient, VaultRotationView, VaultSettingsView, VaultView,
};
use crate::routing;
pub use autopilot_contracts::project_vault::{
    ProjectVaultFileView, ProjectVaultView, RepositoryLocalSource, RepositoryOwnersForge,
    RepositoryOwnersView,
};
use crate::runtime_identity::RuntimeApprovalState;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{Map, Value};
use crate::read_cache::{Cached, ReadCache};
use std::collections::HashMap;
use std::sync::{Arc, Condvar, Mutex};
use std::time::Duration;

/// One GET in flight; readers of the same path wait for its answer.
type Flight = Arc<(Mutex<Option<ApiResult<Value>>>, Condvar)>;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Project {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::string")]
    pub slug: String,
    #[serde(deserialize_with = "de::flag")]
    pub has_remote: bool,
    #[serde(deserialize_with = "de::opt_string")]
    pub provider: Option<String>,
    /// `None` is the local-only bucket the web labels "Local".
    #[serde(deserialize_with = "de::opt_string")]
    pub organization: Option<String>,
    #[serde(deserialize_with = "de::number")]
    pub sort_order: i64,
    /// Computed by the server: in-flight work or open Conductor workspaces.
    #[serde(deserialize_with = "de::flag")]
    pub active: bool,
    #[serde(deserialize_with = "de::vec")]
    pub repositories: Vec<Repository>,
    /// `concept`, `planning`, `active`, `maintenance`, `paused`, `archived`.
    #[serde(deserialize_with = "de::string")]
    pub stage: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub description: Option<String>,
    #[serde(deserialize_with = "de::opt_number")]
    pub repository_count: Option<i64>,
    /// `conductor` when imported; `None` when created in Autopilot.
    #[serde(deserialize_with = "de::opt_string")]
    pub source: Option<String>,
    #[serde(deserialize_with = "de::number")]
    pub active_workstreams: i64,
    #[serde(deserialize_with = "de::opt_number")]
    pub task_count: Option<i64>,
    /// Free-form project settings; the harness policy lives here.
    #[serde(deserialize_with = "de::object")]
    pub configuration: Map<String, Value>,
    /// `configuration` with harness settings resolved against the global
    /// defaults; `None` from an API that predates them.
    #[serde(default, deserialize_with = "de::opt")]
    pub effective_configuration: Option<Map<String, Value>>,
    /// Automatic model routing and whether a Jev credential is available.
    #[serde(deserialize_with = "de::opt")]
    pub routing: Option<ProjectRouting>,
    #[serde(deserialize_with = "de::vec")]
    pub integrations: Vec<ProjectIntegration>,
    #[serde(deserialize_with = "de::number")]
    pub open_workspaces: i64,
    #[serde(deserialize_with = "de::number")]
    pub total_workspaces: i64,
    #[serde(deserialize_with = "de::opt_string")]
    pub last_active_at: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub created_at: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub updated_at: Option<String>,
}

/// One of a project's applications: project-wide, so the canvas, planning
/// and tickets all refer to it by `id`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProjectApplication {
    pub id: String,
    pub name: String,
    /// The project repository its code lives in; `None` means the project's
    /// only (or first) one.
    pub repo_id: Option<String>,
}

impl Project {
    /// The applications the project contains, from its configuration; none
    /// means one implicit application.
    pub fn applications(&self) -> Vec<ProjectApplication> {
        let Some(Value::Array(rows)) = self.configuration.get("applications") else {
            return Vec::new();
        };
        rows.iter()
            .filter_map(|row| {
                let id = row.get("id")?.as_str()?.trim();
                let name = row.get("name")?.as_str()?.trim();
                let repo_id = row
                    .get("repoId")
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|repo| !repo.is_empty())
                    .map(str::to_owned);
                (!id.is_empty() && !name.is_empty()).then(|| ProjectApplication {
                    id: id.to_owned(),
                    name: name.to_owned(),
                    repo_id,
                })
            })
            .collect()
    }

    /// The name of the repository `application` lives in, when it names one
    /// the project still has.
    pub fn application_repository(&self, application: &ProjectApplication) -> Option<&str> {
        let repo_id = application.repo_id.as_deref()?;
        self.repositories
            .iter()
            .find(|repo| repo.id == repo_id)
            .map(|repo| repo.name.as_str())
    }

    /// The organisation as the web shows and filters it.
    pub fn organization_label(&self) -> &str {
        self.organization.as_deref().unwrap_or("Local")
    }

    /// The server's count, else the repositories it sent.
    pub fn repository_total(&self) -> i64 {
        self.repository_count
            .unwrap_or(self.repositories.len() as i64)
    }

    pub fn integration(&self, provider: &str) -> Option<&ProjectIntegration> {
        self.integrations
            .iter()
            .find(|integration| integration.provider == provider)
    }

    /// The configuration whose harness settings are in effect: resolved
    /// against the global defaults when the API sent them. Every reader of a
    /// project's harness policy uses this, never the stored overrides alone,
    /// or a harness disabled in the defaults would still be offered.
    pub fn harness_configuration(&self) -> &Map<String, Value> {
        self.effective_configuration
            .as_ref()
            .unwrap_or(&self.configuration)
    }

    /// The harness policy in effect for this project.
    pub fn harness_policy(&self) -> crate::harness::HarnessPolicy {
        crate::harness::HarnessPolicy::read(self.harness_configuration())
    }
}

/// `ProjectView.routing`: the switch and the credential state, never the key.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectRouting {
    #[serde(deserialize_with = "de::flag")]
    pub auto_route_models: bool,
    pub jev: JevRouting,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct JevRouting {
    #[serde(deserialize_with = "de::flag")]
    pub configured: bool,
    /// `project`, `install`, `environment` or absent.
    #[serde(deserialize_with = "de::opt_string")]
    pub source: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub model: String,
    #[serde(deserialize_with = "de::string")]
    pub endpoint: String,
    #[serde(deserialize_with = "de::number")]
    pub timeout_ms: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Repository {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub remote_url: Option<String>,
    #[serde(deserialize_with = "de::flag")]
    pub has_remote: bool,
    /// `github`, `gitlab` or `local`.
    #[serde(deserialize_with = "de::string")]
    pub provider: String,
    #[serde(deserialize_with = "de::string")]
    pub default_branch: String,
    #[serde(deserialize_with = "de::number")]
    pub workstream_count: i64,
    #[serde(deserialize_with = "de::number")]
    pub active_workstreams: i64,
    /// The computers this repository is checked out on.
    pub local_sources: Vec<RepositoryLocalSource>,
}

/// What `forge.repository.create` answers.
#[derive(Debug, Clone, Deserialize)]
pub struct CreatedRepository {
    pub repository: CreatedRepositoryRef,
    /// The forge's git credential, sealed to this device's key; `None` when
    /// the device is not approved or the forge has no credential to hand out.
    #[serde(default)]
    pub access: Option<crate::harness_credentials::SealedBoxEnvelope>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CreatedRepositoryRef {
    pub full_name: String,
    pub name: String,
    pub remote_url: String,
    #[serde(default)]
    pub default_branch: Option<String>,
}

/// A tracker connection on a project (`ProjectIntegrationView`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProjectIntegration {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    /// `linear` or `github`.
    #[serde(deserialize_with = "de::string")]
    pub provider: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::flag")]
    pub enabled: bool,
    #[serde(deserialize_with = "de::flag")]
    pub configured: bool,
    #[serde(deserialize_with = "de::object")]
    pub config: Map<String, Value>,
    pub auth: IntegrationAuth,
    pub status: IntegrationStatus,
    #[serde(deserialize_with = "de::opt_string")]
    pub last_synced_at: Option<String>,
}

impl ProjectIntegration {
    /// A config toggle the web treats as on unless it is explicitly `false`.
    pub fn config_on(&self, key: &str) -> bool {
        self.config.get(key) != Some(&Value::Bool(false))
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct IntegrationAuth {
    /// `connected`, `needs_reauth` or `disconnected`.
    #[serde(deserialize_with = "de::string")]
    pub state: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub message: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct IntegrationStatus {
    /// `idle`, `ok`, `error` or `syncing`.
    #[serde(deserialize_with = "de::string")]
    pub state: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub message: Option<String>,
    /// Counts from the most recent successful pass (`imported`, `pushedToRemote`).
    #[serde(deserialize_with = "de::opt")]
    pub stats: Option<Map<String, Value>>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Run {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::number")]
    pub attempt: i64,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::string")]
    pub adapter: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub model: Option<String>,
    /// The exact base commit this run fetched before the harness started.
    #[serde(deserialize_with = "de::opt_string")]
    pub base_sha: Option<String>,
    /// `None` when the server does not send it; `Some(None)` is the ambient config.
    #[serde(deserialize_with = "de::present_opt_string")]
    pub profile_id: Option<Option<String>>,
    #[serde(deserialize_with = "de::opt_string")]
    pub summary: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub error: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub started_at: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub finished_at: Option<String>,
    /// `None` for a run recorded before usage tracking; a recorded run says
    /// which numbers are missing rather than inventing them.
    #[serde(deserialize_with = "de::opt")]
    pub usage: Option<RunUsage>,
    /// How the run paid, recorded before the harness started. `None` means the
    /// run predates explicit billing; the UI says so instead of guessing.
    #[serde(deserialize_with = "de::opt")]
    pub billing: Option<RunBilling>,
}

/// The billing decision carried by a run.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunBilling {
    /// `subscription` or `credits`.
    pub mode: String,
    pub label: String,
    pub source: String,
}

/// What one run consumed, as the harness or the platform measured it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct RunUsage {
    #[serde(deserialize_with = "de::opt")]
    pub input_tokens: Option<f64>,
    #[serde(deserialize_with = "de::opt")]
    pub output_tokens: Option<f64>,
    #[serde(deserialize_with = "de::opt")]
    pub cost_usd: Option<f64>,
    #[serde(deserialize_with = "de::opt")]
    pub duration_ms: Option<f64>,
    /// `harness`, `platform` or `unavailable`.
    #[serde(deserialize_with = "de::string")]
    pub source: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub detail: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub recorded_at: Option<String>,
}

impl Run {
    /// The base commit as the review header shows it; the full sha stays in the
    /// Changes tab so the exact commit is always available.
    pub fn base_label(&self) -> Option<String> {
        self.base_sha
            .as_deref()
            .filter(|sha| !sha.is_empty())
            .map(|sha| format!("base {}", sha.chars().take(12).collect::<String>()))
    }

    /// The label a run card shows; a legacy run says billing was not recorded.
    pub fn billing_label(&self) -> String {
        match self.billing.as_ref() {
            Some(billing) if !billing.label.is_empty() => billing.label.clone(),
            Some(billing) if billing.mode == "subscription" => "Subscription usage".to_owned(),
            Some(_) => "API credits".to_owned(),
            None => "Billing not recorded".to_owned(),
        }
    }

    pub fn is_active(&self) -> bool {
        matches!(
            self.status.as_str(),
            "pending_approval" | "queued" | "leased" | "running"
        )
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Attention {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub dedupe_key: String,
    #[serde(deserialize_with = "de::string")]
    pub kind: String,
    #[serde(deserialize_with = "de::string")]
    pub severity: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub detail: String,
    #[serde(deserialize_with = "de::string")]
    pub action: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub approval_id: Option<String>,
    /// The approval's action (`tool` for a harness tool call).
    #[serde(deserialize_with = "de::string")]
    pub approval_action: String,
    /// The rule "Always allow" would remember for a tool approval.
    #[serde(deserialize_with = "de::string")]
    pub approval_rule: String,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
}

/// The forge's view of a linked PR/MR (`ChangeRequestStatus` in contracts).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ChangeRequest {
    #[serde(deserialize_with = "de::string")]
    pub provider: String,
    #[serde(deserialize_with = "de::number")]
    pub number: i64,
    #[serde(deserialize_with = "de::string")]
    pub url: String,
    #[serde(deserialize_with = "de::flag")]
    pub merged: bool,
    #[serde(deserialize_with = "de::flag")]
    pub draft: bool,
    #[serde(deserialize_with = "de::opt")]
    pub mergeable: Option<bool>,
    #[serde(deserialize_with = "de::string")]
    pub mergeable_state: String,
    /// The commit the change request points at, as last synced from the forge.
    #[serde(deserialize_with = "de::opt_string")]
    pub head_sha: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ProviderCapabilities {
    #[serde(deserialize_with = "de::flag")]
    pub change_requests: bool,
    #[serde(deserialize_with = "de::flag")]
    pub push: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Provider {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub label: String,
    #[serde(deserialize_with = "de::string")]
    pub detail: String,
    #[serde(deserialize_with = "de::flag")]
    pub available: bool,
    pub capabilities: ProviderCapabilities,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Stats {
    #[serde(deserialize_with = "de::number")]
    pub files_changed: i64,
    #[serde(deserialize_with = "de::number")]
    pub additions: i64,
    #[serde(deserialize_with = "de::number")]
    pub deletions: i64,
    #[serde(deserialize_with = "de::number")]
    pub commits: i64,
    #[serde(deserialize_with = "de::number")]
    pub tests_passed: i64,
    #[serde(deserialize_with = "de::number")]
    pub tests_failed: i64,
    #[serde(deserialize_with = "de::number")]
    pub steps_done: i64,
    #[serde(deserialize_with = "de::number")]
    pub steps_total: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ImportedSession {
    #[serde(deserialize_with = "de::opt_string")]
    pub harness: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub adapter: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub model: Option<String>,
}

/// One end of a hand-off between workstreams (`WorkstreamLink`), read leniently.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WorkstreamLink {
    #[serde(deserialize_with = "de::string")]
    pub workstream_id: String,
    /// `next`, `continue` or `return`.
    #[serde(deserialize_with = "de::string")]
    pub relation: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Workstream {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub project_id: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub objective: String,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::string")]
    pub branch: String,
    #[serde(deserialize_with = "de::string")]
    pub base_branch: String,
    /// The workflow step it is (`WorkstreamKind`'s wire name); absent means `work`. Read it with [`Workstream::kind`].
    #[serde(deserialize_with = "de::opt_string")]
    pub kind: Option<String>,
    /// The workstreams that handed control to this one, oldest first.
    pub previous: Vec<WorkstreamLink>,
    /// The workstreams this one handed control to, oldest first.
    pub next: Vec<WorkstreamLink>,
    #[serde(deserialize_with = "de::opt_string")]
    pub repo_name: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub source: Option<String>,
    #[serde(deserialize_with = "de::opt")]
    pub imported_session: Option<ImportedSession>,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
    #[serde(deserialize_with = "de::string")]
    pub updated_at: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub pr_url: Option<String>,
    #[serde(deserialize_with = "de::opt_number")]
    pub pr_number: Option<i64>,
    #[serde(deserialize_with = "de::flag")]
    pub archived: bool,
    #[serde(deserialize_with = "de::opt")]
    pub latest_run: Option<Run>,
    #[serde(deserialize_with = "de::number")]
    pub run_count: i64,
    #[serde(deserialize_with = "de::vec")]
    pub attentions: Vec<Attention>,
    #[serde(deserialize_with = "de::opt")]
    pub change_request: Option<ChangeRequest>,
    /// The seq of the last event folded into this view; 0 from an older control plane.
    #[serde(deserialize_with = "de::number")]
    pub version: i64,
    /// The branch's CI as the control plane last observed it.
    #[serde(deserialize_with = "de::opt")]
    pub ci: Option<autopilot_contracts::workstream_presentation::CiObservation>,
    /// How to show it, as the control plane decided; see [`crate::branch::presentation`].
    #[serde(deserialize_with = "de::opt")]
    pub presentation: Option<autopilot_contracts::workstream_presentation::WorkstreamPresentation>,
    #[serde(deserialize_with = "de::opt_string")]
    pub pr_provider: Option<String>,
    /// `None` when the server did not send the field (older control planes),
    /// which the web reads as "fall back to the project".
    #[serde(deserialize_with = "de::present_opt_string")]
    pub repo_url: Option<Option<String>>,
    #[serde(deserialize_with = "de::opt_string")]
    pub repo_provider: Option<String>,
    pub stats: Stats,
}

impl Workstream {
    /// Harness/model to show for the workstream, matching the web list.
    pub fn model_label(&self) -> Option<String> {
        let model = self
            .latest_run
            .as_ref()
            .and_then(|run| run.model.clone())
            .or_else(|| {
                self.imported_session
                    .as_ref()
                    .and_then(|session| session.model.clone())
            })?;
        Some(model.split('/').next().unwrap_or(&model).to_owned())
    }

    /// The workflow step it is; anything unknown reads as engineering.
    pub fn kind(&self) -> autopilot_contracts::views::WorkstreamKind {
        autopilot_contracts::views::WorkstreamKind::from_stored(self.kind.as_deref())
    }

    /// A read-only investigation: it has no branch or change request and ends by reporting findings.
    pub fn is_investigation(&self) -> bool {
        self.kind() == autopilot_contracts::views::WorkstreamKind::Investigation
    }

    pub fn run_active(&self) -> bool {
        self.latest_run.as_ref().is_some_and(Run::is_active)
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Snapshot {
    #[serde(deserialize_with = "de::number")]
    pub cursor: i64,
    #[serde(deserialize_with = "de::vec")]
    pub projects: Vec<Project>,
    #[serde(deserialize_with = "de::vec")]
    pub workstreams: Vec<Workstream>,
    #[serde(deserialize_with = "de::vec")]
    pub runtimes: Vec<Runtime>,
    #[serde(deserialize_with = "de::string")]
    pub now: String,
}

/// A sum over runs; a null field means no run in the set reported it.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UsageTotals {
    #[serde(deserialize_with = "de::opt")]
    pub input_tokens: Option<f64>,
    #[serde(deserialize_with = "de::opt")]
    pub output_tokens: Option<f64>,
    #[serde(deserialize_with = "de::opt")]
    pub cost_usd: Option<f64>,
    #[serde(deserialize_with = "de::opt")]
    pub duration_ms: Option<f64>,
    #[serde(deserialize_with = "de::number")]
    pub runs: i64,
    #[serde(deserialize_with = "de::number")]
    pub measured_runs: i64,
    #[serde(deserialize_with = "de::number")]
    pub unavailable_runs: i64,
}

/// One recorded run in the usage report.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UsageRunRow {
    #[serde(deserialize_with = "de::string")]
    pub run_id: String,
    #[serde(deserialize_with = "de::string")]
    pub task_id: String,
    #[serde(deserialize_with = "de::string")]
    pub workstream_id: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub harness: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub model: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::opt")]
    pub input_tokens: Option<f64>,
    #[serde(deserialize_with = "de::opt")]
    pub output_tokens: Option<f64>,
    #[serde(deserialize_with = "de::opt")]
    pub cost_usd: Option<f64>,
    #[serde(deserialize_with = "de::opt")]
    pub duration_ms: Option<f64>,
    #[serde(deserialize_with = "de::string")]
    pub source: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub detail: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub started_at: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub finished_at: Option<String>,
}

/// Usage summed for one task.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UsageTaskRow {
    #[serde(deserialize_with = "de::string")]
    pub task_id: String,
    #[serde(deserialize_with = "de::string")]
    pub workstream_id: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub harness: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub model: Option<String>,
    #[serde(deserialize_with = "de::number")]
    pub runs: i64,
    #[serde(deserialize_with = "de::opt")]
    pub input_tokens: Option<f64>,
    #[serde(deserialize_with = "de::opt")]
    pub output_tokens: Option<f64>,
    #[serde(deserialize_with = "de::opt")]
    pub cost_usd: Option<f64>,
    #[serde(deserialize_with = "de::opt")]
    pub duration_ms: Option<f64>,
    #[serde(deserialize_with = "de::number")]
    pub unavailable_runs: i64,
    #[serde(deserialize_with = "de::opt_string")]
    pub last_run_at: Option<String>,
}

/// Usage summed for one harness/model pair.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UsageHarnessRow {
    #[serde(deserialize_with = "de::string")]
    pub harness: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub model: Option<String>,
    #[serde(deserialize_with = "de::number")]
    pub runs: i64,
    #[serde(deserialize_with = "de::opt")]
    pub input_tokens: Option<f64>,
    #[serde(deserialize_with = "de::opt")]
    pub output_tokens: Option<f64>,
    #[serde(deserialize_with = "de::opt")]
    pub cost_usd: Option<f64>,
    #[serde(deserialize_with = "de::opt")]
    pub duration_ms: Option<f64>,
    #[serde(deserialize_with = "de::number")]
    pub unavailable_runs: i64,
}

/// Recorded consumption for one project (or all projects) over a period.
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UsageReport {
    #[serde(deserialize_with = "de::opt_string")]
    pub project_id: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub since: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub until: String,
    pub totals: UsageTotals,
    #[serde(deserialize_with = "de::vec")]
    pub runs: Vec<UsageRunRow>,
    #[serde(deserialize_with = "de::vec")]
    pub by_task: Vec<UsageTaskRow>,
    #[serde(deserialize_with = "de::vec")]
    pub by_harness: Vec<UsageHarnessRow>,
    #[serde(deserialize_with = "de::opt_string")]
    pub updated_at: Option<String>,
}

/// The header naming the computer a request comes from (its machine id).
pub const MACHINE_HEADER: &str = "x-autopilot-machine";

/// This computer's machine id, read once.
fn this_machine() -> Option<&'static str> {
    static MACHINE: std::sync::OnceLock<Option<String>> = std::sync::OnceLock::new();
    MACHINE.get_or_init(crate::machine::machine_id).as_deref()
}

/// A worker machine (`RuntimeView`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Runtime {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub host: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub os: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub arch: Option<String>,
    /// The machine id the worker reports (`autopilot_platform::machine`), so
    /// the app can tell which runtime is on its own computer.
    #[serde(deserialize_with = "de::opt_string")]
    pub machine_id: Option<String>,
    /// `online` or `offline`.
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub last_seen: Option<String>,
    #[serde(deserialize_with = "de::number")]
    pub active_runs: i64,
    /// How many agents it runs at once; 0 from a control plane that does not say.
    #[serde(deserialize_with = "de::number")]
    pub max_concurrent: i64,
    /// The limit set for it in the app; `None` follows its worker or the default.
    #[serde(deserialize_with = "de::opt_number")]
    pub max_concurrent_setting: Option<i64>,
    /// Free-form in the contract (adapters, models, harnesses, sandbox).
    #[serde(deserialize_with = "de::object")]
    pub capabilities: Map<String, Value>,
    /// Canonical `x25519:` key the vault wraps are sealed to; `None` until the
    /// runtime presents one.
    #[serde(deserialize_with = "de::opt_string")]
    pub public_key: Option<String>,
    /// Derived from the presented public key; `None` until one is presented.
    #[serde(deserialize_with = "de::opt_string")]
    pub fingerprint: Option<String>,
    /// `pending`, `approved`, `rejected` or `removed`.
    #[serde(deserialize_with = "de::string")]
    pub approval_state: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub approved_by: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub approved_at: Option<String>,
    /// Set when a known id returned with a different public key.
    #[serde(deserialize_with = "de::opt_string")]
    pub key_changed_at: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub rejected_at: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub removed_at: Option<String>,
}

impl Runtime {
    pub fn is_online(&self) -> bool {
        self.status == "online"
    }

    /// The display name, falling back to the id when a worker sent none.
    pub fn name_or_id(&self) -> &str {
        if self.name.is_empty() {
            &self.id
        } else {
            &self.name
        }
    }

    /// The approval state, defaulting to pending for an older control plane.
    pub fn approval(&self) -> RuntimeApprovalState {
        RuntimeApprovalState::parse(&self.approval_state).unwrap_or_default()
    }

    pub fn is_pending(&self) -> bool {
        self.approval().needs_decision()
    }

    pub fn key_changed(&self) -> bool {
        self.key_changed_at.is_some()
    }

    /// `capabilities.adapters`: the harness adapters this machine can run.
    pub fn adapters(&self) -> Vec<String> {
        self.capabilities
            .get("adapters")
            .and_then(Value::as_array)
            .map(|items| {
                items
                    .iter()
                    .filter_map(|item| item.as_str().map(str::to_owned))
                    .collect()
            })
            .unwrap_or_default()
    }
}

/// One account (`AccountView` in the contracts): a profile and the credential it runs with.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AccountView {
    pub profile_id: Option<String>,
    pub harness_id: String,
    pub harness_name: String,
    pub name: String,
    pub method_id: Option<String>,
    pub method_label: Option<String>,
    /// `subscription`, `credits`, or `None` for a computer's own login.
    pub billing: Option<String>,
    /// `vault`, `broker` or `local`.
    pub kind: String,
    /// `ready`, `needs_reconnect`, `revoked` or `no_credential`.
    pub status: String,
    pub detail: Option<String>,
    pub plan: Option<String>,
    pub broker_account_id: Option<String>,
    pub source_path: Option<String>,
}

/// A detected harness as the control plane presents it (`HarnessView`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Harness {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::flag")]
    pub installed: bool,
    /// `ready`, `missing` or `broken`.
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub path: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub version: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub adapter: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub detail: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub runtime_id: Option<String>,
    #[serde(deserialize_with = "de::vec")]
    pub others: Vec<String>,
    /// The configured accounts a run can use, with usage where a machine reported it.
    #[serde(deserialize_with = "de::vec")]
    pub instances: Vec<HarnessInstance>,
    /// Sign-ins and config folders found on machines that are not configured
    /// accounts: candidates to set up, never offered for a run.
    #[serde(deserialize_with = "de::vec")]
    pub found: Vec<HarnessInstance>,
    #[serde(deserialize_with = "de::vec")]
    pub profiles: Vec<HarnessProfile>,
    /// `None` when the runtime predates model discovery; the web treats that
    /// as unavailable, never as an empty list.
    #[serde(deserialize_with = "de::opt")]
    pub models: Option<ModelCatalog>,
    /// The harness's declaration, served by the API; `None` from an older API.
    #[serde(default, deserialize_with = "de::opt")]
    pub definition: Option<crate::harness::definition::HarnessDefinition>,
}

/// An imported harness configuration (`HarnessProfile`).
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HarnessProfile {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::number")]
    pub file_count: i64,
    /// Attached headless credentials; metadata only.
    #[serde(deserialize_with = "de::vec")]
    pub credentials: Vec<HarnessCredentialSummary>,
    /// `none`, `ready`, `unreadable` or `unavailable`; None on older servers.
    #[serde(deserialize_with = "de::opt_string")]
    pub credential_status: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub credential_detail: Option<String>,
    /// What kind of account this is and whether it is usable. Absent on a
    /// server from before accounts had to be configured, which then offers none.
    pub account: Option<AccountState>,
}

/// `AccountState`: an account's kind (`vault`, `broker` or `local`) and status.
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct AccountState {
    #[serde(deserialize_with = "de::string")]
    pub kind: String,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
}

impl HarnessProfile {
    /// `isConfiguredAccount`: it has a working credential stored through its
    /// harness, so every approved computer can run on it. Only such an account
    /// is offered for a run; a config found on, or imported from, one computer
    /// is a candidate to set up.
    pub fn is_configured(&self) -> bool {
        self.account
            .as_ref()
            .is_some_and(|account| account.kind != "local" && account.status == "ready")
    }
}

/// One account/config of a harness on one machine.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HarnessInstance {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub harness_id: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub runtime_id: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub account: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub config_path: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub profile_id: Option<String>,
    /// Where this instance's profile credential stands on its runtime.
    #[serde(deserialize_with = "de::opt_string")]
    pub credential_status: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub credential_detail: Option<String>,
    /// The account/credential this allowance belongs to, shared across runtimes.
    #[serde(deserialize_with = "de::opt_string")]
    pub usage_key: Option<String>,
    pub usage: HarnessUsage,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HarnessUsage {
    /// `ok`, `unavailable` or `error`.
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub subscription: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub plan: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub detail: Option<String>,
    #[serde(deserialize_with = "de::flag")]
    pub stale: bool,
    #[serde(deserialize_with = "de::opt_string")]
    pub fetched_at: Option<String>,
    #[serde(deserialize_with = "de::vec")]
    pub windows: Vec<UsageWindow>,
}

/// One meter of a harness's usage (`HarnessUsageWindow`).
#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct UsageWindow {
    #[serde(deserialize_with = "de::string")]
    pub key: String,
    #[serde(deserialize_with = "de::string")]
    pub label: String,
    #[serde(deserialize_with = "de::opt")]
    pub used_percent: Option<f64>,
    #[serde(deserialize_with = "de::opt_string")]
    pub resets_at: Option<String>,
    #[serde(deserialize_with = "de::opt")]
    pub window_seconds: Option<f64>,
    #[serde(deserialize_with = "de::opt")]
    pub remaining: Option<f64>,
    #[serde(deserialize_with = "de::opt")]
    pub limit: Option<f64>,
    #[serde(deserialize_with = "de::opt_string")]
    pub unit: Option<String>,
    #[serde(deserialize_with = "de::flag")]
    pub unlimited: bool,
}

impl HarnessUsage {
    /// Port of the former workbench `needsSignIn`.
    pub fn needs_sign_in(&self) -> bool {
        if self.status == "ok" {
            return false;
        }
        let detail = self.detail.as_deref().unwrap_or("").to_lowercase();
        [
            "signin",
            "sign-in",
            "sign in",
            "login",
            "log-in",
            "log in",
            "credential",
            "oauth",
            "expired",
        ]
        .iter()
        .any(|needle| detail.contains(needle))
    }

    /// The plan badge: the display name, else the raw subscription id.
    pub fn plan_label(&self) -> Option<&str> {
        self.plan.as_deref().or(self.subscription.as_deref())
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ModelCatalog {
    /// `ok`, `unavailable` or `error`.
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::vec")]
    pub models: Vec<HarnessModel>,
    #[serde(deserialize_with = "de::flag")]
    pub stale: bool,
    #[serde(deserialize_with = "de::opt_string")]
    pub checked_at: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct HarnessModel {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub label: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub description: Option<String>,
    #[serde(deserialize_with = "de::flag")]
    pub default: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StoredEvent {
    #[serde(deserialize_with = "de::number")]
    pub seq: i64,
    #[serde(deserialize_with = "de::opt_string")]
    pub workstream_id: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub run_id: Option<String>,
    #[serde(rename = "type", deserialize_with = "de::string")]
    pub kind: String,
    #[serde(deserialize_with = "de::object")]
    pub payload: Map<String, Value>,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
}

impl StoredEvent {
    pub fn text(&self, key: &str) -> String {
        de::text(self.payload.get(key))
    }

    pub fn number(&self, key: &str) -> Option<f64> {
        self.payload.get(key).and_then(Value::as_f64)
    }

    pub fn flag(&self, key: &str) -> bool {
        matches!(self.payload.get(key), Some(Value::Bool(true)))
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EventPage {
    #[serde(deserialize_with = "de::vec")]
    pub events: Vec<StoredEvent>,
    #[serde(deserialize_with = "de::flag")]
    pub has_more: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Commit {
    #[serde(deserialize_with = "de::string")]
    pub sha: String,
    #[serde(deserialize_with = "de::string")]
    pub subject: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NumStat {
    #[serde(deserialize_with = "de::string")]
    pub path: String,
    #[serde(deserialize_with = "de::number")]
    pub additions: i64,
    #[serde(deserialize_with = "de::number")]
    pub deletions: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Diff {
    #[serde(deserialize_with = "de::string")]
    pub patch: String,
    #[serde(deserialize_with = "de::number")]
    pub files: i64,
    #[serde(deserialize_with = "de::number")]
    pub additions: i64,
    #[serde(deserialize_with = "de::number")]
    pub deletions: i64,
    #[serde(deserialize_with = "de::vec")]
    pub commits: Vec<Commit>,
    #[serde(deserialize_with = "de::vec")]
    pub numstat: Vec<NumStat>,
    #[serde(deserialize_with = "de::opt_string")]
    pub base: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub head: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub note: Option<String>,
    /// `changed`, `empty` or `unavailable` from the control plane. Older
    /// control planes send none, which the screen reads from the patch itself.
    #[serde(deserialize_with = "de::opt_string")]
    pub state: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub error: Option<String>,
    /// The forge returned only part of the change; `note` says so and where the rest is.
    #[serde(deserialize_with = "de::flag")]
    pub truncated: bool,
    #[serde(deserialize_with = "de::opt_string")]
    pub compare_url: Option<String>,
}

impl Diff {
    /// What to say above a patch that is not the whole change.
    pub fn partial_note(&self) -> Option<&str> {
        self.note.as_deref().filter(|_| self.truncated)
    }

    /// The control plane could not read the change, so an empty patch is not
    /// evidence that there are no changes.
    pub fn unavailable(&self) -> bool {
        self.state.as_deref() == Some("unavailable")
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    /// Nothing answered: the control plane is down or the URL is wrong.
    Unreachable(String),
    /// 401: the control plane wants a token and none (or the wrong one) was sent.
    Unauthorized {
        token_sent: bool,
    },
    Status {
        status: u16,
        message: String,
    },
    Decode(String),
    /// A local operation before/after the request failed (vault store, crypto).
    Local(String),
    /// A [`ApiClient::cache_only`] read of something the cache does not hold.
    NotCached,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(detail) => write!(f, "control plane unreachable: {detail}"),
            Self::Unauthorized { token_sent: false } => {
                write!(f, "the control plane requires a token; set {API_TOKEN_ENV}")
            }
            Self::Unauthorized { token_sent: true } => {
                write!(f, "the control plane rejected {API_TOKEN_ENV}")
            }
            Self::Status { status, message } => write!(f, "HTTP {status}: {message}"),
            Self::Decode(detail) => write!(f, "unexpected response: {detail}"),
            Self::Local(detail) => write!(f, "{detail}"),
            Self::NotCached => write!(f, "not cached"),
        }
    }
}

/// The shell hands the operator token to a native surface in this environment
/// variable, never on the command line.
pub const API_TOKEN_ENV: &str = "AUTOPILOT_API_TOKEN";

/// The reply of `POST /api/commands`. `result` is command-specific.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(default)]
pub struct CommandResponse {
    pub ok: bool,
    pub result: Option<Value>,
    pub error: Option<String>,
}

/// A command's outcome as a screen shows it: the result when the server
/// accepted it, else the server's refusal, else `fallback`.
pub fn command_outcome(
    reply: ApiResult<CommandResponse>,
    fallback: &str,
) -> Result<Option<Value>, String> {
    match reply {
        Ok(response) if response.ok => Ok(response.result),
        Ok(response) => Err(response.error.unwrap_or_else(|| fallback.to_owned())),
        Err(error) => Err(error.message()),
    }
}

/// `POST /api/commands` read through [`command_outcome`].
/// `AppSettings.jev`; a control plane from before it reports no key.
fn read_install_jev(settings: &Value) -> crate::voice::InstallJevView {
    settings
        .get("jev")
        .and_then(|jev| serde_json::from_value(jev.clone()).ok())
        .unwrap_or(crate::voice::InstallJevView { configured: false, source: None })
}

pub fn run_command(
    client: &ApiClient,
    kind: &str,
    payload: Value,
    fallback: &str,
) -> Result<Option<Value>, String> {
    command_outcome(client.command(kind, payload), fallback)
}

impl ApiError {
    /// A settings panel's sentence for a failed `what` request: the
    /// control plane is down, a bare HTTP failure, or the server's wording.
    pub fn panel_message(&self, what: &str) -> String {
        match self {
            ApiError::Unreachable(_) => "Autopilot's control plane is not responding.".to_owned(),
            ApiError::Status { status, message } if message == "request failed" => {
                format!("The {what} request failed (HTTP {status}).")
            }
            ApiError::Local(message) => message.clone(),
            other => other.message(),
        }
    }

    /// The server's own wording for a refusal; the full description otherwise.
    pub fn message(&self) -> String {
        match self {
            Self::Status { message, .. } => message.clone(),
            other => other.to_string(),
        }
    }
}

impl std::error::Error for ApiError {}

/// The cache's scope: a digest of origin and token, so the token itself is
/// never written anywhere.
fn scope_digest(base: &str, token: Option<&str>) -> String {
    use sha2::{Digest, Sha256};
    let mut hash = Sha256::new();
    hash.update(base.as_bytes());
    hash.update([0]);
    hash.update(token.unwrap_or_default().as_bytes());
    hash.finalize().iter().take(12).map(|b| format!("{b:02x}")).collect()
}

fn chat_view_path(surface: ChatSurface, id: &str, before: Option<i64>, limit: u32) -> String {
    let surface = serde_json::to_value(surface)
        .ok()
        .and_then(|value| value.as_str().map(str::to_owned))
        .unwrap_or_default();
    let mut path = format!("/api/chat/{surface}/{}?limit={limit}", encode(id));
    if let Some(before) = before {
        path.push_str(&format!("&before={before}"));
    }
    path
}

pub type ApiResult<T> = Result<T, ApiError>;

/// Blocking client. Call it from a background thread, never a UI thread.
#[derive(Clone)]
pub struct ApiClient {
    base: String,
    agent: ureq::Agent,
    token: Option<Arc<str>>,
    cache: Arc<ReadCache>,
    /// Reads answer from the cache only and writes are refused: the first
    /// half of [`ApiClient::query`].
    cache_only: bool,
    flights: Arc<Mutex<HashMap<String, Flight>>>,
}

impl ApiClient {
    /// `base` is the API origin (`http://127.0.0.1:3001`) or the product
    /// origin, which proxies `/api`.
    pub fn new(base: impl Into<String>) -> Self {
        Self::with_timeout(base, Duration::from_secs(15))
    }

    pub fn with_timeout(base: impl Into<String>, timeout: Duration) -> Self {
        let base = base.into().trim().trim_end_matches('/').to_owned();
        Self {
            agent: ureq::AgentBuilder::new().timeout(timeout).build(),
            token: None,
            cache: Arc::new(ReadCache::new(scope_digest(&base, None))),
            cache_only: false,
            flights: Arc::default(),
            base,
        }
    }

    /// Send `Authorization: Bearer <token>` on every request, the stream included.
    pub fn with_token(mut self, token: Option<String>) -> Self {
        self.token = token
            .map(|token| token.trim().to_owned())
            .filter(|token| !token.is_empty())
            .map(Arc::from);
        // The cache belongs to one origin and one token: a new token is a
        // new account, so nothing cached for the old one is shown.
        self.cache = Arc::new(ReadCache::new(scope_digest(&self.base, self.token.as_deref())));
        self
    }

    /// The last-known answer for `path`, however old, or `None`. For a first
    /// paint before the request returns; it never touches the network.
    pub fn cached<T: DeserializeOwned>(&self, path: &str) -> Option<(T, Duration)> {
        let Cached { value, age } = self.cache.peek(path)?;
        serde_json::from_value(value).ok().map(|value| (value, age))
    }

    /// This client answering from the cache alone: a read of something not
    /// held is `Err(`[`ApiError::NotCached`]`)`, and a write is refused, so a
    /// request closure can be replayed for its last-known result without
    /// touching the network.
    pub fn cache_only(&self) -> Self {
        Self {
            cache_only: true,
            ..self.clone()
        }
    }

    pub fn is_cache_only(&self) -> bool {
        self.cache_only
    }

    /// Drop everything cached (sign-out, account switch).
    pub fn clear_cache(&self) {
        self.cache.clear();
    }

    /// Write the cache file now, e.g. as the app quits.
    pub fn flush_cache(&self) {
        self.cache.persist(true);
    }

    /// `get_json`, but an answer younger than `max_age` is reused without a
    /// request. Concurrent callers share one request either way.
    pub fn get_json_within<T: DeserializeOwned>(
        &self,
        path: &str,
        max_age: Duration,
    ) -> ApiResult<T> {
        if let Some((value, age)) = self.cached::<T>(path) {
            if age < max_age {
                return Ok(value);
            }
        }
        self.get_json(path)
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    pub fn has_token(&self) -> bool {
        self.token.is_some()
    }

    pub fn authorization(&self) -> Option<String> {
        self.token.as_ref().map(|token| format!("Bearer {token}"))
    }

    /// A request with the auth header on `agent`, for callers (the stream)
    /// that need their own timeouts. It names this computer, so the control
    /// plane knows which computer the user is working from.
    pub fn request_on(&self, agent: &ureq::Agent, method: &str, path: &str) -> ureq::Request {
        let mut request = agent.request(method, &self.url(path));
        if let Some(machine) = this_machine() {
            request = request.set(MACHINE_HEADER, machine);
        }
        match self.authorization() {
            Some(value) => request.set("Authorization", &value),
            None => request,
        }
    }

    /// A live read. Requests for the same path in flight at once are one
    /// request; the answer is kept in the read cache.
    pub fn get_json<T: DeserializeOwned>(&self, path: &str) -> ApiResult<T> {
        let value = self.get_shared(path)?;
        serde_json::from_value(value).map_err(|error| ApiError::Decode(error.to_string()))
    }

    fn get_shared(&self, path: &str) -> ApiResult<Value> {
        if self.cache_only {
            return self
                .cache
                .peek(path)
                .map(|cached| cached.value)
                .ok_or(ApiError::NotCached);
        }
        let (flight, leader) = {
            let mut flights = self.flights.lock().unwrap_or_else(|e| e.into_inner());
            match flights.get(path) {
                Some(flight) => (flight.clone(), false),
                None => {
                    let flight: Flight = Arc::default();
                    flights.insert(path.to_owned(), flight.clone());
                    (flight, true)
                }
            }
        };
        let (slot, ready) = &*flight;
        if !leader {
            let mut slot = slot.lock().unwrap_or_else(|e| e.into_inner());
            while slot.is_none() {
                slot = ready.wait(slot).unwrap_or_else(|e| e.into_inner());
            }
            return slot.clone().unwrap_or_else(|| Err(ApiError::Local("no answer".into())));
        }
        let result: ApiResult<Value> = self.read(self.request_on(&self.agent, "GET", path).call());
        match &result {
            Ok(value) => self.cache.put(path, value),
            // The access is gone: what was kept must not keep showing.
            Err(ApiError::Unauthorized { .. }) => self.cache.clear(),
            Err(ApiError::Status { status: 403 | 404, .. }) => self.cache.forget(path),
            Err(_) => {}
        }
        self.flights
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(path);
        *slot.lock().unwrap_or_else(|e| e.into_inner()) = Some(result.clone());
        ready.notify_all();
        result
    }

    /// `POST /api/commands`, the endpoint every web write goes through. A
    /// command the server refuses with a JSON `error` comes back as `Ok` with
    /// `ok: false`, so callers show the server's wording.
    pub fn command(&self, kind: &str, payload: Value) -> ApiResult<CommandResponse> {
        self.command_on(&self.agent, kind, payload)
    }

    /// `command` on another agent, for a command that may run for minutes.
    pub fn command_on(
        &self,
        agent: &ureq::Agent,
        kind: &str,
        payload: Value,
    ) -> ApiResult<CommandResponse> {
        if self.cache_only {
            return Err(ApiError::NotCached);
        }
        let body = serde_json::json!({ "type": kind, "payload": payload });
        let outcome = self
            .request_on(agent, "POST", "/api/commands")
            .set("x-idempotency-key", &idempotency_key())
            .send_json(body);
        self.cache.mark_stale();
        match outcome {
            Err(ureq::Error::Status(status, response)) if status != 401 => {
                match response.into_json::<CommandResponse>() {
                    Ok(body) if body.error.is_some() => Ok(CommandResponse { ok: false, ..body }),
                    _ => Err(ApiError::Status {
                        status,
                        message: "command failed".to_owned(),
                    }),
                }
            }
            other => self.read(other),
        }
    }

    /// `method` a JSON body to `path` (the planning routes). A refusal comes
    /// back as `ApiError::Status` carrying the server's `error`.
    pub fn send_json(&self, method: &str, path: &str, body: Value) -> ApiResult<Value> {
        if self.cache_only {
            return Err(ApiError::NotCached);
        }
        let outcome = self.request_on(&self.agent, method, path).send_json(body);
        self.cache.mark_stale();
        self.read(outcome)
    }

    /// `GET /api/chat/:surface/:id`: one page of a chat, entries already
    /// projected by the server. `before` pages back from a seq.
    pub fn chat_view(
        &self,
        surface: ChatSurface,
        id: &str,
        before: Option<i64>,
        limit: u32,
    ) -> ApiResult<ChatView> {
        self.get_json(&chat_view_path(surface, id, before, limit))
    }

    /// `POST /api/voice/messages`: a spoken command for the voice agent, or
    /// (`Origin::System`) something the app wants it to raise.
    pub fn voice_send(
        &self,
        text: &str,
        request_key: &str,
        origin: crate::voice::Origin,
        about: Option<&crate::voice::VoiceTarget>,
        view: Option<&crate::voice::VoiceView>,
    ) -> ApiResult<Value> {
        let body = crate::voice::target::message_body(text, request_key, origin, about, view);
        self.send_json("POST", "/api/voice/messages", body)
    }

    /// Whether an install-wide Jev key is available (`GET /api/settings`); never the key.
    pub fn install_jev(&self) -> ApiResult<crate::voice::InstallJevView> {
        let settings: Value = self.get_json("/api/settings")?;
        Ok(read_install_jev(&settings))
    }

    /// Save the install-wide Jev key, or revoke it with `None`. Write-only:
    /// the answer says whether a key now exists.
    pub fn save_install_jev_key(&self, key: Option<&str>) -> Result<crate::voice::InstallJevView, String> {
        let saved = run_command(
            self,
            "app.settings.update",
            serde_json::json!({ "jevApiKey": key }),
            "Could not save the Jev key.",
        )?;
        Ok(read_install_jev(saved.as_ref().and_then(|result| result.get("settings")).unwrap_or(&Value::Null)))
    }

    /// `POST /api/voice/stop`: stop the voice agent's running turn.
    pub fn voice_stop(&self) -> ApiResult<Value> {
        self.send_json("POST", "/api/voice/stop", serde_json::json!({}))
    }

    /// The newest page of a chat as last read, for a first paint.
    pub fn cached_chat_view(
        &self,
        surface: ChatSurface,
        id: &str,
        limit: u32,
    ) -> Option<ChatView> {
        self.cached(&chat_view_path(surface, id, None, limit))
            .map(|(view, _)| view)
    }

    fn read<T: DeserializeOwned>(
        &self,
        outcome: Result<ureq::Response, ureq::Error>,
    ) -> ApiResult<T> {
        let response = match outcome {
            Ok(response) => response,
            Err(error) => {
                let error = self.classify(error);
                if !matches!(error, ApiError::Status { status: 404, .. }) {
                    crate::bug_report::record_error(error.to_string());
                }
                return Err(error);
            }
        };
        response
            .into_json::<T>()
            .map_err(|error| ApiError::Decode(error.to_string()))
    }

    fn classify(&self, error: ureq::Error) -> ApiError {
        match error {
            ureq::Error::Status(401, _) => ApiError::Unauthorized {
                token_sent: self.has_token(),
            },
            ureq::Error::Status(status, response) => {
                let message = response
                    .into_json::<Value>()
                    .ok()
                    .and_then(|body| body.get("error").and_then(Value::as_str).map(str::to_owned))
                    .unwrap_or_else(|| "request failed".to_owned());
                ApiError::Status { status, message }
            }
            error => ApiError::Unreachable(error.to_string()),
        }
    }

    /// Stream `GET path` into `sink` (an app build), with `timeout` for the
    /// whole transfer instead of the client's short one. Returns the bytes
    /// written; a refusal is classified as every other request's is.
    pub fn download(
        &self,
        path: &str,
        timeout: Duration,
        sink: &mut impl std::io::Write,
    ) -> ApiResult<u64> {
        if self.cache_only {
            return Err(ApiError::NotCached);
        }
        let agent = ureq::AgentBuilder::new().timeout(timeout).build();
        let response = self
            .request_on(&agent, "GET", path)
            .call()
            .map_err(|error| self.classify(error))?;
        std::io::copy(&mut response.into_reader(), sink)
            .map_err(|error| ApiError::Unreachable(format!("the download broke off: {error}")))
    }

    pub fn health(&self) -> ApiResult<()> {
        self.get_json::<Value>("/api/health").map(|_| ())
    }

    pub fn snapshot(&self) -> ApiResult<Snapshot> {
        self.get_json("/api/snapshot")
    }

    /// The snapshot as last read and how old it is, for painting before the network answers.
    pub fn cached_snapshot(&self) -> Option<(Snapshot, Duration)> {
        self.cached("/api/snapshot")
    }

    /// The installed plugins and the layout every client opens with.
    pub fn workspace(&self) -> ApiResult<crate::layout::WorkspaceConfig> {
        self.get_json("/api/workspace")
    }

    pub fn workstreams(&self, archived: bool) -> ApiResult<Vec<Workstream>> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            #[serde(deserialize_with = "de::vec")]
            workstreams: Vec<Workstream>,
        }
        let path = if archived {
            "/api/workstreams?archived=1"
        } else {
            "/api/workstreams"
        };
        self.get_json::<Body>(path).map(|body| body.workstreams)
    }

    pub fn workstream(&self, id: &str) -> ApiResult<Workstream> {
        self.get_json(&format!("/api/workstreams/{}", encode(id)))
    }

    /// Newest page of a workstream's events, or the page older than `before`.
    pub fn workstream_events(
        &self,
        id: &str,
        before: Option<i64>,
        limit: u32,
    ) -> ApiResult<EventPage> {
        let mut path = format!("/api/workstreams/{}/events?limit={limit}", encode(id));
        if let Some(before) = before {
            path.push_str(&format!("&before={before}"));
        }
        self.get_json(&path)
    }

    /// A GET that skips the read cache and the shared flights: the answer is
    /// only ever what the server said just now.
    fn read_fresh<T: DeserializeOwned>(&self, path: &str) -> ApiResult<T> {
        if self.cache_only {
            return Err(ApiError::NotCached);
        }
        self.read(self.request_on(&self.agent, "GET", path).call())
    }

    /// The runs of a workstream's own branch and change request, as the
    /// repository's CI provider reports them now. Never served from the read
    /// cache: a stale answer must not pass for a live one.
    pub fn branch_ci(&self, workstream_id: &str) -> ApiResult<crate::ci::BranchCiView> {
        let path = format!("/api/workstreams/{}/ci", encode(workstream_id));
        self.read_fresh(&path)
    }

    /// Save where the repository's CI lives (`None` goes back to the code host's own).
    pub fn assign_ci_source(
        &self,
        workstream_id: &str,
        source: Option<(&str, &str)>,
    ) -> ApiResult<crate::ci::BranchCiView> {
        let body = match source {
            Some((provider, target)) => serde_json::json!({ "provider": provider, "target": target }),
            None => serde_json::json!({ "provider": null, "target": null }),
        };
        let value = self.send_json(
            "PUT",
            &format!("/api/workstreams/{}/ci-source", encode(workstream_id)),
            body,
        )?;
        serde_json::from_value(value).map_err(|error| ApiError::Decode(error.to_string()))
    }

    /// One run's jobs, steps and logs.
    pub fn ci_run(&self, workstream_id: &str, run_id: &str) -> ApiResult<crate::ci::CiRunDetail> {
        self.read_fresh(&format!(
            "/api/workstreams/{}/ci/runs/{}",
            encode(workstream_id),
            encode(run_id)
        ))
    }

    /// The default branch's CI of each repository a project owns.
    pub fn project_ci(&self, project_id: &str) -> ApiResult<crate::ci::ProjectCi> {
        self.read_fresh(&format!("/api/projects/{}/ci", encode(project_id)))
    }

    pub fn workstream_diff(&self, id: &str) -> ApiResult<Diff> {
        self.get_json(&format!("/api/workstreams/{}/diff", encode(id)))
    }

    /// The live forge reading for a workstream's linked PR/MR.
    pub fn change_request(&self, id: &str) -> ApiResult<Option<ChangeRequest>> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            #[serde(deserialize_with = "de::opt")]
            change: Option<ChangeRequest>,
        }
        self.get_json::<Body>(&format!("/api/workstreams/{}/change", encode(id)))
            .map(|body| body.change)
    }

    pub fn runtimes(&self) -> ApiResult<Vec<Runtime>> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            #[serde(deserialize_with = "de::vec")]
            runtimes: Vec<Runtime>,
        }
        self.get_json::<Body>("/api/runtimes")
            .map(|body| body.runtimes)
    }

    /// Approve this runtime's key and, when it is still connected, admit it to
    /// lease dispatch. The server records who and when.
    pub fn approve_runtime(&self, id: &str) -> ApiResult<()> {
        self.runtime_action(id, "approve")
    }

    /// Refuse this runtime's key; the server disconnects it.
    pub fn reject_runtime(&self, id: &str) -> ApiResult<()> {
        self.runtime_action(id, "reject")
    }

    /// Remove an approved runtime; it must be approved again to return.
    pub fn remove_runtime(&self, id: &str) -> ApiResult<()> {
        self.runtime_action(id, "remove")
    }

    /// Set how many agents a computer runs at once; `None` returns it to
    /// its worker's own setting or the default.
    pub fn set_runtime_limit(&self, id: &str, limit: Option<i64>) -> ApiResult<()> {
        self.send_json(
            "POST",
            &format!("/api/runtimes/{}/limit", encode(id)),
            serde_json::json!({ "maxConcurrent": limit }),
        )
        .map(|_| ())
    }

    fn runtime_action(&self, id: &str, action: &str) -> ApiResult<()> {
        self.send_json(
            "POST",
            &format!("/api/runtimes/{}/{action}", encode(id)),
            serde_json::json!({}),
        )
        .map(|_| ())
    }

    pub fn harnesses(&self) -> ApiResult<Vec<Harness>> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            #[serde(deserialize_with = "de::vec")]
            harnesses: Vec<Harness>,
        }
        self.get_json::<Body>("/api/harnesses")
            .map(|body| body.harnesses)
    }

    /// The install's credential vault as ciphertext plus recipient metadata.
    pub fn vault(&self) -> ApiResult<Option<VaultView>> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            #[serde(deserialize_with = "de::opt")]
            vault: Option<VaultView>,
        }
        self.get_json::<Body>("/api/vault").map(|body| body.vault)
    }

    /// Create or replace the vault and its per-runtime wrapped copies.
    pub fn save_vault(
        &self,
        recovery_wrap: &RecoveryWrap,
        recipients: &[VaultRecipient],
    ) -> ApiResult<VaultView> {
        #[derive(Deserialize)]
        struct Body {
            vault: VaultView,
        }
        self.command_json::<Body>(
            "harness.vault.save",
            serde_json::json!({ "recoveryWrap": recovery_wrap, "recipients": recipients }),
        )
        .map(|body| body.vault)
    }

    /// Replace the wrapped copies after a fresh-device recovery.
    pub fn rewrap_vault(&self, recipients: &[VaultRecipient]) -> ApiResult<VaultView> {
        #[derive(Deserialize)]
        struct Body {
            vault: VaultView,
        }
        self.command_json::<Body>(
            "harness.vault.rewrap",
            serde_json::json!({ "recipients": recipients }),
        )
        .map(|body| body.vault)
    }

    /// The Settings read: credential metadata, devices, vault and audit.
    pub fn vault_settings(&self) -> ApiResult<VaultSettingsView> {
        self.get_json("/api/vault/settings")
    }

    /// Ciphertext for the one client action that rotates the vault key.
    pub fn vault_rotation(&self) -> ApiResult<VaultRotationView> {
        self.get_json("/api/vault/rotation")
    }

    /// A project's vault page: stored files (never ciphertext) and known checkouts.
    pub fn project_vault(&self, project_id: &str) -> ApiResult<ProjectVaultView> {
        #[derive(Deserialize)]
        struct Body {
            vault: ProjectVaultView,
        }
        self.get_json::<Body>(&format!("/api/projects/{}/vault", encode(project_id)))
            .map(|body| body.vault)
    }

    /// The forges that can create a repository, and under which owners.
    pub fn repository_owners(&self) -> ApiResult<RepositoryOwnersView> {
        self.get_json("/api/forges/repository-owners")
    }

    /// Create an empty private repository; the answer carries the forge's git
    /// credential sealed to `device_id`'s key when that device is approved.
    pub fn create_forge_repository(
        &self,
        forge: &str,
        owner: Option<&str>,
        name: &str,
        device_id: Option<&str>,
    ) -> Result<CreatedRepository, String> {
        let mut payload = serde_json::json!({ "forge": forge, "name": name });
        if let Some(owner) = owner {
            payload["owner"] = serde_json::json!(owner);
        }
        if let Some(device_id) = device_id {
            payload["deviceId"] = serde_json::json!(device_id);
        }
        let result = run_command(self, "forge.repository.create", payload, "Could not create the repository.")?;
        serde_json::from_value(result.unwrap_or_default())
            .map_err(|_| "The control plane created the repository but answered in a shape this app does not read.".to_owned())
    }

    /// The broker's Settings read: accounts, readiness and public key.
    pub fn broker_settings(&self) -> ApiResult<BrokerSettingsView> {
        self.get_json("/api/broker/settings")
    }

    /// Seal the install vault key to the broker's X25519 public key.
    pub fn seal_broker_vault_key(
        &self,
        envelope: &crate::harness_credentials::SealedBoxEnvelope,
    ) -> ApiResult<()> {
        self.send_json(
            "POST",
            "/api/broker/vault-key",
            serde_json::json!({ "envelope": envelope }),
        )
        .map(|_| ())
    }

    /// Connect one subscription account. The ciphertext is encrypted locally
    /// under the vault key; the refresh token never leaves this process.
    pub fn save_broker_account(
        &self,
        harness_id: &str,
        display_name: &str,
        account_id: &str,
        plan_type: Option<&str>,
        profile_id: Option<&str>,
        ciphertext: &CredentialCiphertext,
    ) -> ApiResult<BrokerAccountView> {
        #[derive(Deserialize)]
        struct Body {
            account: BrokerAccountView,
        }
        self.send_json(
            "POST",
            "/api/broker/accounts",
            serde_json::json!({
                "harnessId": harness_id,
                "displayName": display_name,
                "accountId": account_id,
                "planType": plan_type,
                "profileId": profile_id,
                "ciphertext": ciphertext,
            }),
        )
        .and_then(|value| {
            serde_json::from_value::<Body>(value)
                .map(|body| body.account)
                .map_err(|err| ApiError::Decode(err.to_string()))
        })
    }

    /// Every account across harnesses (`GET /api/accounts`).
    pub fn accounts(&self) -> ApiResult<Vec<AccountView>> {
        #[derive(Deserialize)]
        struct Body {
            #[serde(default)]
            accounts: Vec<AccountView>,
        }
        self.get_json::<Body>("/api/accounts")
            .map(|body| body.accounts)
    }

    /// Create the profile an account is added as; returns its id.
    pub fn create_harness_profile(&self, harness_id: &str, name: &str) -> ApiResult<String> {
        let value: Value = self.command_json(
            "harness.profile.create",
            serde_json::json!({ "harnessId": harness_id, "name": name }),
        )?;
        value
            .pointer("/profile/id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .ok_or_else(|| ApiError::Decode("the created profile has no id".to_owned()))
    }

    pub fn delete_harness_profile(&self, profile_id: &str) -> ApiResult<()> {
        let _: Value = self.command_json(
            "harness.profile.delete",
            serde_json::json!({ "profileId": profile_id }),
        )?;
        Ok(())
    }

    /// Reconnect an existing account after a fresh vendor sign-in.
    pub fn reconnect_broker_account(
        &self,
        id: &str,
        ciphertext: &CredentialCiphertext,
        plan_type: Option<&str>,
    ) -> ApiResult<BrokerAccountView> {
        #[derive(Deserialize)]
        struct Body {
            account: BrokerAccountView,
        }
        self.send_json(
            "POST",
            &format!("/api/broker/accounts/{}/reconnect", encode(id)),
            serde_json::json!({ "ciphertext": ciphertext, "planType": plan_type }),
        )
        .and_then(|value| {
            serde_json::from_value::<Body>(value)
                .map(|body| body.account)
                .map_err(|err| ApiError::Decode(err.to_string()))
        })
    }

    pub fn revoke_broker_account(&self, id: &str) -> ApiResult<()> {
        self.send_json(
            "POST",
            &format!("/api/broker/accounts/{}/revoke", encode(id)),
            serde_json::json!({}),
        )
        .map(|_| ())
    }

    /// Record that a live billing test passed. Until this is called, the
    /// harness stays labelled credit-backed.
    pub fn record_broker_billing_evidence(&self, id: &str) -> ApiResult<()> {
        self.send_json(
            "POST",
            &format!("/api/broker/accounts/{}/billing-evidence", encode(id)),
            serde_json::json!({}),
        )
        .map(|_| ())
    }

    /// Rotate the vault key in one atomic command. Only envelopes travel.
    pub fn rotate_vault(
        &self,
        recovery_wrap: &RecoveryWrap,
        recipients: &[VaultRecipient],
        credentials: &[RotatedCredential],
        broker_accounts: &[RotatedCredential],
        project_files: &[RotatedCredential],
        access_grants: &[RotatedCredential],
    ) -> ApiResult<VaultView> {
        #[derive(Deserialize)]
        struct Body {
            vault: VaultView,
        }
        self.command_json::<Body>(
            "harness.vault.rotate",
            serde_json::json!({
                "recoveryWrap": recovery_wrap,
                "recipients": recipients,
                "credentials": credentials,
                "brokerAccounts": broker_accounts,
                "projectFiles": project_files,
                "accessGrants": access_grants,
            }),
        )
        .map(|body| body.vault)
    }

    /// The harness setup every project inherits (`GET /api/settings`).
    pub fn harness_defaults(&self) -> ApiResult<Map<String, Value>> {
        let settings: Value = self.get_json("/api/settings")?;
        Ok(settings
            .get("harnessDefaults")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default())
    }

    /// Install a harness CLI on one computer's worker. npm may take minutes, so
    /// this waits as long as the control plane does (10 minutes).
    pub fn install_harness(
        &self,
        runtime_id: &str,
        harness_id: &str,
    ) -> ApiResult<CommandResponse> {
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(11 * 60))
            .build();
        self.command_on(
            &agent,
            "harness.install",
            serde_json::json!({ "runtimeId": runtime_id, "harnessId": harness_id }),
        )
    }

    /// Run a playbook operation in a workstream's checkout (`workstream.verify`).
    /// The tests may run for minutes, so this waits as long as the control
    /// plane does (15 minutes).
    pub fn verify_workstream(
        &self,
        workstream_id: &str,
        action: crate::verify::VerifyAction,
        route: Option<&str>,
    ) -> ApiResult<CommandResponse> {
        let agent = ureq::AgentBuilder::new()
            .timeout(Duration::from_secs(16 * 60))
            .build();
        self.command_on(
            &agent,
            "workstream.verify",
            crate::verify::payload(workstream_id, action, route),
        )
    }

    /// `GET /api/workstreams/:id/desktop`: where the kept virtual desktop stands.
    pub fn kept_desktop(&self, workstream_id: &str) -> ApiResult<crate::kept_desktop::KeptView> {
        self.get_fresh(&crate::kept_desktop::state_path(&encode(workstream_id)))
    }

    /// `POST /api/workstreams/:id/desktop/resume` (open it) or `/suspend`. Opening
    /// returns once the screen is up, which a micro VM takes seconds to do.
    pub fn kept_desktop_switch(&self, workstream_id: &str, open: bool) -> ApiResult<crate::kept_desktop::KeptView> {
        if self.cache_only {
            return Err(ApiError::NotCached);
        }
        let id = encode(workstream_id);
        let path = if open { crate::kept_desktop::resume_path(&id) } else { crate::kept_desktop::suspend_path(&id) };
        let agent = ureq::AgentBuilder::new().timeout(Duration::from_secs(4 * 60)).build();
        let value: Value = self.read(self.request_on(&agent, "POST", &path).send_json(serde_json::json!({})))?;
        serde_json::from_value(value).map_err(|error| ApiError::Decode(error.to_string()))
    }

    /// `GET /api/workstreams/:id/desktop/frame`: the open desktop's screen, a PNG.
    pub fn kept_desktop_frame(&self, workstream_id: &str) -> ApiResult<Vec<u8>> {
        let mut png = Vec::new();
        self.download(&crate::kept_desktop::frame_path(&encode(workstream_id)), Duration::from_secs(30), &mut png)?;
        Ok(png)
    }

    /// `POST /api/workstreams/:id/desktop/input`: mouse and keyboard events for the open desktop.
    pub fn kept_desktop_input(&self, workstream_id: &str, events: Vec<Value>) -> ApiResult<()> {
        let path = crate::kept_desktop::input_path(&encode(workstream_id));
        self.send_json("POST", &path, serde_json::json!({ "events": events })).map(|_| ())
    }

    /// `GET /api/workstreams/:id/verify-status`: what a running `workstream.verify` is doing.
    pub fn verify_status(&self, workstream_id: &str) -> ApiResult<crate::verify::VerifyProgress> {
        self.get_fresh(&crate::verify::status_path(&encode(workstream_id)))
    }

    /// `GET /api/workstreams/:id/verify-steps`: the run, build and test steps
    /// of a finished task, read fresh each time.
    pub fn verify_steps(&self, workstream_id: &str) -> ApiResult<crate::verify::StepsReply> {
        self.get_fresh(&format!(
            "/api/workstreams/{}/verify-steps",
            encode(workstream_id)
        ))
    }

    /// Run a step on this machine, in the task's checkout.
    pub fn start_step(
        &self,
        workstream_id: &str,
        step_id: &str,
    ) -> ApiResult<crate::verify::StepRun> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            run: crate::verify::StepRun,
        }
        let value = self.send_json(
            "POST",
            &format!(
                "/api/workstreams/{}/verify-steps/{}/run",
                encode(workstream_id),
                encode(step_id)
            ),
            serde_json::json!({}),
        )?;
        serde_json::from_value::<Body>(value)
            .map(|body| body.run)
            .map_err(|error| ApiError::Decode(error.to_string()))
    }

    /// The output of a local step since `after`.
    pub fn step_output(&self, run_id: &str, after: usize) -> ApiResult<crate::verify::StepOutput> {
        self.get_fresh(&crate::verify::output_path(&encode(run_id), after))
    }

    /// Ask a local step to stop.
    pub fn stop_step(&self, run_id: &str) -> ApiResult<()> {
        self.send_json(
            "DELETE",
            &format!("/api/step-runs/{}", encode(run_id)),
            serde_json::json!({}),
        )
        .map(|_| ())
    }

    /// A read that is never cached: what a running command printed is only
    /// true now.
    fn get_fresh<T: DeserializeOwned>(&self, path: &str) -> ApiResult<T> {
        if self.cache_only {
            return Err(ApiError::NotCached);
        }
        let value: Value = self.read(self.request_on(&self.agent, "GET", path).call())?;
        serde_json::from_value(value).map_err(|error| ApiError::Decode(error.to_string()))
    }

    /// Register this native install as a client device. Idempotent by key.
    pub fn register_client_device(
        &self,
        name: &str,
        host: Option<&str>,
        machine_id: Option<&str>,
        os: &str,
        arch: &str,
        public_key: &str,
    ) -> ApiResult<VaultDeviceView> {
        #[derive(Deserialize)]
        struct Body {
            device: VaultDeviceView,
        }
        // Omit an absent host rather than sending null: the command schema
        // accepts a missing optional string, not a null one.
        let mut payload = serde_json::json!({
            "name": name,
            "os": os,
            "arch": arch,
            "publicKey": public_key,
        });
        if let Some(host) = host {
            payload["host"] = serde_json::json!(host);
        }
        if let Some(machine_id) = machine_id {
            payload["machineId"] = serde_json::json!(machine_id);
        }
        self.command_json::<Body>("device.register", payload)
            .map(|body| body.device)
    }

    pub fn approve_client_device(&self, id: &str) -> ApiResult<()> {
        self.client_device_action(id, "approve")
    }

    pub fn reject_client_device(&self, id: &str) -> ApiResult<()> {
        self.client_device_action(id, "reject")
    }

    /// Revoke a trusted client device and delete its wrapped vault key.
    pub fn remove_client_device(&self, id: &str) -> ApiResult<()> {
        self.client_device_action(id, "remove")
    }

    fn client_device_action(&self, id: &str, action: &str) -> ApiResult<()> {
        self.send_json(
            "POST",
            &format!("/api/client-devices/{}/{action}", encode(id)),
            serde_json::json!({}),
        )
        .map(|_| ())
    }

    /// Attach an encrypted credential to a harness profile.
    pub fn save_harness_credential(
        &self,
        profile_id: &str,
        kind: &str,
        ciphertext: &CredentialCiphertext,
    ) -> ApiResult<HarnessCredentialSummary> {
        #[derive(Deserialize)]
        struct Body {
            credential: HarnessCredentialSummary,
        }
        self.command_json::<Body>(
            "harness.credential.save",
            serde_json::json!({
                "profileId": profile_id,
                "kind": kind,
                "ciphertext": ciphertext,
            }),
        )
        .map(|body| body.credential)
    }

    /// A command whose `result` is a typed JSON object.
    fn command_json<T: DeserializeOwned>(&self, kind: &str, payload: Value) -> ApiResult<T> {
        let response = self.command(kind, payload)?;
        if !response.ok {
            return Err(ApiError::Status {
                status: 200,
                message: response
                    .error
                    .unwrap_or_else(|| "the command was refused".to_owned()),
            });
        }
        serde_json::from_value(response.result.unwrap_or(Value::Null))
            .map_err(|error| ApiError::Decode(error.to_string()))
    }

    /// Recorded run consumption, scoped to a project and/or a time boundary.
    ///
    /// `since_ms` is the app session's start; `period` is the detail view's
    /// rolling window (`week`, `month`, `all`). The server treats `since` as
    /// authoritative and never invents a zero for a run without usage.
    pub fn usage(
        &self,
        project_id: Option<&str>,
        since_ms: Option<i64>,
        period: &str,
    ) -> ApiResult<UsageReport> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            #[serde(deserialize_with = "de::opt")]
            usage: Option<UsageReport>,
        }
        let mut query = vec![format!("period={}", encode(period))];
        if let Some(project_id) = project_id.filter(|id| !id.is_empty()) {
            query.push(format!("projectId={}", encode(project_id)));
        }
        if let Some(since_ms) = since_ms.filter(|ms| *ms > 0) {
            query.push(format!("since={since_ms}"));
        }
        self.get_json::<Body>(&format!("/api/usage?{}", query.join("&")))
            .map(|body| body.usage.unwrap_or_default())
    }

    pub fn providers(&self) -> ApiResult<Vec<Provider>> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            #[serde(deserialize_with = "de::vec")]
            providers: Vec<Provider>,
        }
        self.get_json::<Body>("/api/providers")
            .map(|body| body.providers)
    }

    /* -------------------------------------------------------------- */
    /* Routing authoring                                              */
    /* -------------------------------------------------------------- */

    /// The registered node kinds; the canvas and the form render these, so a
    /// kind registered on the server needs no native change.
    pub fn routing_node_kinds(&self) -> ApiResult<Vec<routing::NodeKind>> {
        #[derive(Deserialize, Default)]
        #[serde(default, rename_all = "camelCase")]
        struct Body {
            #[serde(deserialize_with = "de::vec")]
            node_kinds: Vec<routing::NodeKind>,
        }
        self.get_json::<Body>("/api/routing/node-kinds")
            .map(|body| body.node_kinds)
    }

    /// The live model catalog, flattened for the model pickers.
    pub fn routing_catalog_for(&self, project_id: &str) -> ApiResult<Vec<routing::CatalogEntry>> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            #[serde(deserialize_with = "de::vec")]
            catalog: Vec<routing::CatalogEntry>,
        }
        let path = format!("/api/routing/catalog?projectId={}", encode(project_id));
        self.get_json::<Body>(&path).map(|body| body.catalog)
    }

    pub fn routing_policies(
        &self,
        project_id: &str,
    ) -> ApiResult<(Vec<routing::Policy>, routing::Selection)> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            #[serde(deserialize_with = "de::vec")]
            policies: Vec<routing::Policy>,
            #[serde(deserialize_with = "de::opt")]
            selection: Option<routing::Selection>,
        }
        let path = format!("/api/routing/policies?projectId={}", encode(project_id));
        self.get_json::<Body>(&path).map(|body| {
            (
                body.policies,
                body.selection.unwrap_or_else(routing::Selection::automatic),
            )
        })
    }

    pub fn create_routing_policy(
        &self,
        project_id: &str,
        name: &str,
    ) -> ApiResult<routing::Policy> {
        let body = serde_json::json!({ "projectId": project_id, "policy": { "name": name } });
        let value = self.send_json("POST", "/api/routing/policies", body)?;
        serde_json::from_value(
            value
                .get("policy")
                .cloned()
                .ok_or_else(|| ApiError::Decode("the create response had no policy".to_owned()))?,
        )
        .map_err(|error| ApiError::Decode(error.to_string()))
    }

    pub fn save_routing_policy(&self, policy: &routing::Policy) -> ApiResult<routing::Policy> {
        let body = serde_json::json!({ "policy": routing::PolicyDraft::from(policy) });
        let value = self.send_json(
            "PUT",
            &format!("/api/routing/policies/{}", encode(&policy.id)),
            body,
        )?;
        serde_json::from_value(
            value
                .get("policy")
                .cloned()
                .ok_or_else(|| ApiError::Decode("the save response had no policy".to_owned()))?,
        )
        .map_err(|error| ApiError::Decode(error.to_string()))
    }

    pub fn delete_routing_policy(&self, id: &str) -> ApiResult<()> {
        self.send_json(
            "DELETE",
            &format!("/api/routing/policies/{}", encode(id)),
            serde_json::json!({}),
        )
        .map(|_| ())
    }

    pub fn validate_routing_policy(
        &self,
        project_id: &str,
        policy: &routing::Policy,
    ) -> ApiResult<routing::ValidationReport> {
        let body = serde_json::json!({
            "projectId": project_id,
            "policy": routing::PolicyDraft::from(policy),
        });
        let value = self.send_json("POST", "/api/routing/policies/validate", body)?;
        serde_json::from_value(value).map_err(|error| ApiError::Decode(error.to_string()))
    }

    pub fn dry_run_routing_policy(
        &self,
        project_id: &str,
        policy: &routing::Policy,
        sample: &routing::Sample,
    ) -> ApiResult<routing::DryRunReport> {
        let body = serde_json::json!({
            "projectId": project_id,
            "policy": routing::PolicyDraft::from(policy),
            "sample": sample,
        });
        let value = self.send_json("POST", "/api/routing/policies/dry-run", body)?;
        serde_json::from_value(value).map_err(|error| ApiError::Decode(error.to_string()))
    }

    pub fn save_routing_selection(
        &self,
        project_id: &str,
        selection: &routing::Selection,
    ) -> ApiResult<routing::Selection> {
        let body = serde_json::json!({ "projectId": project_id, "selection": selection });
        let value = self.send_json("PUT", "/api/routing/selection", body)?;
        serde_json::from_value(value.get("selection").cloned().ok_or_else(|| {
            ApiError::Decode("the selection response had no selection".to_owned())
        })?)
        .map_err(|error| ApiError::Decode(error.to_string()))
    }
}

/// Unique per call; the server dedupes a retried command by it.
pub fn idempotency_key() -> String {
    use std::sync::atomic::{AtomicU64, Ordering};
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|elapsed| elapsed.as_nanos())
        .unwrap_or(0);
    format!(
        "native-{}-{nanos:x}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    )
}

/// Percent-encode a path segment. Ids are opaque strings from the API.
pub fn encode(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_run_names_the_base_commit_it_started_from() {
        let run: Run = serde_json::from_value(json!({
            "id": "run_1", "adapter": "scripted", "baseSha": "a".repeat(40)
        }))
        .expect("run");
        assert_eq!(run.base_label().as_deref(), Some("base aaaaaaaaaaaa"));

        let legacy: Run = serde_json::from_value(json!({ "id": "run_2", "adapter": "scripted" })).expect("run");
        assert_eq!(legacy.base_label(), None, "a legacy run invents no base");
    }

    #[test]
    fn a_diff_says_when_the_forge_returned_only_part_of_it() {
        let partial: Diff = serde_json::from_value(json!({
            "patch": "diff --git a/a b/a", "files": 300, "truncated": true,
            "compareUrl": "https://forge.example/compare", "note": "Only part of this change."
        }))
        .expect("diff");
        assert_eq!(partial.partial_note(), Some("Only part of this change."));
        assert_eq!(partial.compare_url.as_deref(), Some("https://forge.example/compare"));

        let whole: Diff = serde_json::from_value(json!({ "patch": "", "note": "No changes yet." })).expect("diff");
        assert_eq!(whole.partial_note(), None);
    }

    #[test]
    fn a_diff_distinguishes_empty_from_unavailable() {
        let empty: Diff = serde_json::from_value(json!({ "patch": "", "state": "empty" })).expect("diff");
        assert!(!empty.unavailable());
        let unavailable: Diff = serde_json::from_value(json!({
            "patch": "", "state": "unavailable", "note": "The branch is not available locally yet."
        }))
        .expect("diff");
        assert!(unavailable.unavailable());
        assert_eq!(unavailable.note.as_deref(), Some("The branch is not available locally yet."));
        let legacy: Diff = serde_json::from_value(json!({ "patch": "" })).expect("diff");
        assert!(!legacy.unavailable(), "an older control plane is not called unavailable");
    }

    #[test]
    fn snapshots_carry_runtimes_and_project_filter_fields() {
        let snapshot: Snapshot = serde_json::from_value(json!({
            "cursor": 1,
            "projects": [{
                "id": "p1", "name": "Notes", "slug": "notes", "organization": null,
                "sortOrder": 2, "active": true,
                "repositories": [{ "id": "r1", "name": "notes-api" }, "bad"]
            }],
            "workstreams": [],
            "runtimes": [
                {
                    "id": "rt_local", "name": "laptop", "status": "online", "activeRuns": 1,
                    "capabilities": { "adapters": ["scripted", "claude", 3] }
                },
                { "id": "rt_ci", "status": "offline", "capabilities": null },
                "not a runtime"
            ]
        }))
        .expect("snapshot");
        let project = &snapshot.projects[0];
        assert_eq!(project.organization_label(), "Local");
        assert_eq!((project.sort_order, project.active), (2, true));
        assert_eq!(project.repositories.len(), 1);
        assert_eq!(snapshot.runtimes.len(), 2);
        assert!(snapshot.runtimes[0].is_online());
        assert_eq!(snapshot.runtimes[0].adapters(), ["scripted", "claude"]);
        assert!(!snapshot.runtimes[1].is_online());
        assert!(snapshot.runtimes[1].capabilities.is_empty());
    }

    #[test]
    fn harnesses_parse_instances_usage_and_models() {
        let harness: Harness = serde_json::from_value(json!({
            "id": "claude", "name": "Claude Code", "installed": true, "status": "ready",
            "version": "2.1.0", "runtimeId": "rt_local",
            "instances": [{
                "id": "i1", "harnessId": "claude", "name": "Work", "account": "a@b.c",
                "usage": { "status": "error", "plan": null, "subscription": "max",
                           "detail": "OAuth token expired", "windows": [] }
            }],
            "models": { "status": "ok", "models": [{ "id": "opus", "label": "Opus", "default": true }] },
            "settingsFields": [{ "ignored": true }]
        }))
        .expect("harness");
        let usage = &harness.instances[0].usage;
        assert!(usage.needs_sign_in());
        assert_eq!(usage.plan_label(), Some("max"));
        assert!(harness.models.as_ref().is_some_and(|m| m.models[0].default));

        let missing: Harness = serde_json::from_value(json!({ "id": "codex" })).expect("lenient");
        assert!(missing.models.is_none() && missing.instances.is_empty());
    }

    #[test]
    fn sign_in_is_only_needed_for_a_failed_reading_that_says_so() {
        let usage = |status: &str, detail: &str| HarnessUsage {
            status: status.into(),
            detail: Some(detail.into()),
            ..Default::default()
        };
        assert!(!usage("ok", "login expired").needs_sign_in());
        assert!(usage("error", "Please log in again").needs_sign_in());
        assert!(usage("unavailable", "Not signed in: run claude login").needs_sign_in());
        assert!(!usage("unavailable", "No usage source for this harness yet.").needs_sign_in());
    }

    #[test]
    fn workstreams_parse_leniently_and_drop_malformed_rows() {
        let snapshot: Snapshot = serde_json::from_value(json!({
            "cursor": 42,
            "projects": [{ "id": "p1", "name": "Notes" }],
            "workstreams": [
                {
                    "id": "ws_1",
                    "projectId": "p1",
                    "title": "Add search",
                    "objective": null,
                    "status": "running",
                    "branch": "ap/search",
                    "prNumber": 12,
                    "latestRun": { "id": "run_1", "status": "running", "model": "anthropic/claude", "attempt": 1 },
                    "attentions": [{ "id": "a", "kind": "approval", "title": "Approve" }, 7],
                    "stats": { "filesChanged": 3, "additions": 10, "deletions": "2" },
                    "futureField": { "ignored": true }
                },
                "not a workstream"
            ]
        }))
        .expect("snapshot");
        assert_eq!(snapshot.cursor, 42);
        assert_eq!(snapshot.workstreams.len(), 1);
        let ws = &snapshot.workstreams[0];
        assert_eq!(ws.objective, "");
        assert_eq!(ws.pr_number, Some(12));
        assert_eq!(ws.attentions.len(), 1);
        assert_eq!(ws.stats.deletions, 2);
        assert_eq!(ws.model_label().as_deref(), Some("anthropic"));
        assert!(ws.run_active());
    }

    #[test]
    fn usage_reports_keep_missing_numbers_null() {
        let report: UsageReport = serde_json::from_value(json!({
            "projectId": "p1",
            "since": "2026-01-01T00:00:00.000Z",
            "until": "2026-01-01T12:00:00.000Z",
            "totals": {
                "inputTokens": 1200, "outputTokens": null, "costUsd": null,
                "durationMs": 64000, "runs": 2, "measuredRuns": 1, "unavailableRuns": 1
            },
            "runs": [{
                "runId": "r1", "taskId": "t1", "workstreamId": "w1", "title": "Fix",
                "harness": "claude", "model": null, "status": "completed",
                "inputTokens": 1200, "outputTokens": null, "costUsd": null,
                "durationMs": 64000, "source": "harness", "detail": "no cost",
                "startedAt": "2026-01-01T10:00:00.000Z", "finishedAt": null
            }],
            "byTask": [], "byHarness": [], "updatedAt": null
        }))
        .expect("usage report");
        assert_eq!(report.totals.input_tokens, Some(1200.0));
        assert_eq!(report.totals.output_tokens, None);
        assert_eq!(report.totals.cost_usd, None);
        assert_eq!(report.runs[0].output_tokens, None);
        assert_eq!(report.runs[0].detail.as_deref(), Some("no cost"));

        let run: Workstream = serde_json::from_value(json!({
            "id": "w1",
            "latestRun": {
                "id": "r1", "adapter": "claude", "status": "completed",
                "usage": { "inputTokens": 10, "outputTokens": 4, "costUsd": 0.25,
                           "durationMs": 1000, "source": "harness", "detail": null,
                           "recordedAt": "2026-01-01T10:00:00.000Z" }
            }
        }))
        .expect("workstream");
        let usage = run.latest_run.expect("run").usage.expect("usage");
        assert_eq!(
            (usage.input_tokens, usage.output_tokens),
            (Some(10.0), Some(4.0))
        );
        assert_eq!(usage.cost_usd, Some(0.25));

        let legacy: Workstream = serde_json::from_value(json!({
            "id": "w2", "latestRun": { "id": "r2", "adapter": "claude", "status": "completed" }
        }))
        .expect("legacy");
        assert!(legacy.latest_run.expect("run").usage.is_none());
    }

    #[test]
    fn events_keep_their_type_and_payload() {
        let page: EventPage = serde_json::from_value(json!({
            "events": [{
                "seq": 7, "workstreamId": "ws_1", "runId": null, "type": "tool.call",
                "payload": { "name": "bash", "ok": true }, "actorId": "agent", "createdAt": "2026-01-01T00:00:00.000Z"
            }],
            "hasMore": true
        }))
        .expect("page");
        assert!(page.has_more);
        assert_eq!(page.events[0].kind, "tool.call");
        assert_eq!(page.events[0].text("name"), "bash");
        assert!(page.events[0].flag("ok"));
    }

    #[test]
    fn path_segments_are_encoded() {
        assert_eq!(encode("ws_1"), "ws_1");
        assert_eq!(encode("a/b c"), "a%2Fb%20c");
    }

    #[test]
    fn base_url_is_normalised() {
        let client = ApiClient::new("http://127.0.0.1:3001/ ");
        assert_eq!(
            client.url("/api/health"),
            "http://127.0.0.1:3001/api/health"
        );
    }

    #[test]
    fn an_unreachable_server_is_reported_as_such() {
        let client = ApiClient::with_timeout("http://127.0.0.1:9", Duration::from_millis(300));
        assert!(matches!(client.health(), Err(ApiError::Unreachable(_))));
    }

    #[test]
    fn https_is_supported() {
        let client = ApiClient::with_timeout("https://127.0.0.1:9", Duration::from_millis(300));
        match client.health() {
            Err(ApiError::Unreachable(detail)) => {
                assert!(!detail.to_lowercase().contains("scheme"), "{detail}")
            }
            other => panic!("expected a connection error, got {other:?}"),
        }
    }

    /// Serves one canned response per connection and hands back each raw request.
    pub(crate) fn serve(responses: Vec<&'static str>) -> (String, std::sync::mpsc::Receiver<String>) {
        use std::io::{BufRead, BufReader, Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").expect("bind");
        let base = format!("http://{}", listener.local_addr().expect("addr"));
        let (sender, receiver) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            for response in responses {
                let Ok((mut stream, _)) = listener.accept() else {
                    return;
                };
                let mut reader = BufReader::new(stream.try_clone().expect("clone"));
                let mut request = String::new();
                let mut length = 0;
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).unwrap_or(0) == 0 || line == "\r\n" {
                        break;
                    }
                    if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                        length = value.trim().parse().unwrap_or(0);
                    }
                    request.push_str(&line);
                }
                let mut body = vec![0; length];
                let _ = reader.read_exact(&mut body);
                request.push_str(&String::from_utf8_lossy(&body));
                let _ = sender.send(request);
                let (status, body) = response.split_once('|').expect("status|body");
                let _ = write!(
                    stream,
                    "HTTP/1.1 {status}\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        (base, receiver)
    }

    #[test]
    fn every_request_carries_the_bearer_token() {
        let (base, requests) = serve(vec!["200 OK|{\"ok\":true}"]);
        let client = ApiClient::new(base).with_token(Some(" secret-token ".to_owned()));
        client.health().expect("health");
        let request = requests.recv().expect("request");
        assert!(
            request.contains("Authorization: Bearer secret-token\r\n"),
            "{request}"
        );
    }

    #[test]
    fn a_blank_token_sends_no_header() {
        let (base, requests) = serve(vec!["200 OK|{}"]);
        ApiClient::new(base)
            .with_token(Some("  ".to_owned()))
            .health()
            .expect("health");
        assert!(!requests.recv().expect("request").contains("Authorization"));
    }

    #[test]
    fn a_401_names_the_token() {
        let (base, _requests) = serve(vec![
            "401 Unauthorized|{\"error\":\"authentication required\"}",
            "401 Unauthorized|{\"error\":\"authentication required\"}",
        ]);
        let anonymous = ApiClient::new(base.clone());
        assert_eq!(
            anonymous.snapshot().unwrap_err(),
            ApiError::Unauthorized { token_sent: false }
        );
        let wrong = ApiClient::new(base).with_token(Some("nope".to_owned()));
        let error = wrong.snapshot().unwrap_err();
        assert_eq!(error, ApiError::Unauthorized { token_sent: true });
        assert!(error.to_string().contains(API_TOKEN_ENV));
    }

    #[test]
    fn a_read_is_kept_and_reused_within_its_window() {
        let (base, requests) = serve(vec!["200 OK|{\"workstreams\":[]}"]);
        let client = ApiClient::new(base);
        assert!(client.cached::<Value>("/api/workstreams").is_none());
        client.get_json::<Value>("/api/workstreams").expect("read");
        requests.recv().expect("one request");
        // Within the window no second request is made (the server has no
        // second answer to give).
        let again: Value = client
            .get_json_within("/api/workstreams", Duration::from_secs(60))
            .expect("cached");
        assert_eq!(again, json!({ "workstreams": [] }));
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn a_failed_refresh_keeps_the_last_answer_and_a_401_drops_it() {
        let (base, _requests) = serve(vec![
            "200 OK|{\"workstreams\":[]}",
            "500 Internal Server Error|{\"error\":\"boom\"}",
            "401 Unauthorized|{\"error\":\"no\"}",
        ]);
        let client = ApiClient::new(base);
        client.get_json::<Value>("/api/workstreams").expect("read");
        assert!(client.get_json::<Value>("/api/workstreams").is_err());
        assert!(client.cached::<Value>("/api/workstreams").is_some());
        assert!(client.get_json::<Value>("/api/workstreams").is_err());
        assert!(client.cached::<Value>("/api/workstreams").is_none());
    }

    #[test]
    fn a_cache_only_client_replays_reads_and_refuses_writes() {
        let (base, requests) = serve(vec!["200 OK|{\"tasks\":[]}"]);
        let client = ApiClient::new(base);
        let replay = client.cache_only();
        assert_eq!(
            replay.get_json::<Value>("/api/project-tasks").unwrap_err(),
            ApiError::NotCached
        );
        client.get_json::<Value>("/api/project-tasks").expect("read");
        requests.recv().expect("one request");
        assert!(replay.get_json::<Value>("/api/project-tasks").is_ok());
        assert_eq!(
            replay.command("x", json!({})).unwrap_err(),
            ApiError::NotCached
        );
        assert!(requests.try_recv().is_err());
    }

    #[test]
    fn a_new_token_does_not_see_the_old_one_cache() {
        let (base, _requests) = serve(vec!["200 OK|{\"workstreams\":[]}"]);
        let client = ApiClient::new(base.clone()).with_token(Some("a".to_owned()));
        client.get_json::<Value>("/api/workstreams").expect("read");
        let other = client.clone().with_token(Some("b".to_owned()));
        assert!(other.cached::<Value>("/api/workstreams").is_none());
    }

    #[test]
    fn commands_post_type_and_payload_with_an_idempotency_key() {
        let (base, requests) = serve(vec!["200 OK|{\"ok\":true,\"result\":{\"queued\":true}}"]);
        let client = ApiClient::new(base).with_token(Some("t".to_owned()));
        let response = client
            .command(
                "workstream.message",
                json!({ "workstreamId": "ws_1", "text": "hi" }),
            )
            .expect("command");
        assert!(response.ok);
        assert_eq!(response.result, Some(json!({ "queued": true })));
        let request = requests.recv().expect("request");
        assert!(request.starts_with("POST /api/commands "), "{request}");
        assert!(request.contains("x-idempotency-key: native-"), "{request}");
        assert!(request.contains("Authorization: Bearer t\r\n"));
        let body: Value =
            serde_json::from_str(request.rsplit("\r\n").next().unwrap()).expect("json body");
        assert_eq!(
            body,
            json!({ "type": "workstream.message", "payload": { "workstreamId": "ws_1", "text": "hi" } })
        );
    }

    #[test]
    fn a_refused_command_keeps_the_server_wording() {
        let (base, _requests) = serve(vec![
            "400 Bad Request|{\"ok\":false,\"error\":\"run is not active\"}",
            "500 Internal Server Error|not json",
        ]);
        let client = ApiClient::new(base);
        let refused = client
            .command("run.cancel", json!({ "runId": "run_1" }))
            .expect("refusal is a response");
        assert!(!refused.ok);
        assert_eq!(refused.error.as_deref(), Some("run is not active"));
        assert!(matches!(
            client.command("run.cancel", json!({ "runId": "run_1" })),
            Err(ApiError::Status { status: 500, .. })
        ));
    }

    #[test]
    fn panel_message_names_the_request() {
        let bare = ApiError::Status {
            status: 502,
            message: "request failed".into(),
        };
        assert_eq!(
            bare.panel_message("tool"),
            "The tool request failed (HTTP 502)."
        );
        assert_eq!(
            ApiError::Unreachable("refused".into()).panel_message("tool"),
            "Autopilot's control plane is not responding."
        );
        let worded = ApiError::Status {
            status: 409,
            message: "Name taken".into(),
        };
        assert_eq!(worded.panel_message("tool"), "Name taken");
    }

    #[test]
    fn command_outcome_prefers_the_server_wording() {
        let accepted = CommandResponse {
            ok: true,
            result: Some(json!({ "id": "x" })),
            error: None,
        };
        assert_eq!(
            command_outcome(Ok(accepted), "fallback"),
            Ok(Some(json!({ "id": "x" })))
        );
        let refused = |error: Option<&str>| CommandResponse {
            ok: false,
            result: None,
            error: error.map(str::to_owned),
        };
        assert_eq!(
            command_outcome(Ok(refused(Some("no"))), "fallback"),
            Err("no".to_owned())
        );
        assert_eq!(
            command_outcome(Ok(refused(None)), "fallback"),
            Err("fallback".to_owned())
        );
        let failed = ApiError::Status {
            status: 502,
            message: "bad gateway".into(),
        };
        assert_eq!(
            command_outcome(Err(failed), "fallback"),
            Err("bad gateway".to_owned())
        );
    }

    #[test]
    fn change_requests_and_repo_fields_parse() {
        let ws: Workstream = serde_json::from_value(json!({
            "id": "ws", "repoUrl": null, "prProvider": "gitlab",
            "changeRequest": { "provider": "gitlab", "number": 4, "url": "u", "state": "opened",
                "merged": false, "draft": true, "mergeable": null, "mergeableState": "draft" },
            "attentions": [{ "id": "a", "kind": "approval", "approvalId": "ap_1" }]
        }))
        .expect("workstream");
        assert_eq!(ws.repo_url, Some(None));
        assert_eq!(ws.attentions[0].approval_id.as_deref(), Some("ap_1"));
        let change = ws.change_request.expect("change");
        assert!(change.draft);
        assert_eq!(change.mergeable, None);
        let missing: Workstream = serde_json::from_value(json!({ "id": "ws" })).expect("ws");
        assert_eq!(missing.repo_url, None);
    }

    #[test]
    fn a_run_states_its_billing_or_says_it_was_not_recorded() {
        let recorded: Run = serde_json::from_value(json!({
            "id": "run_1", "status": "failed",
            "billing": { "mode": "subscription", "label": "Subscription usage (unverified)", "source": "project" }
        }))
        .expect("run");
        assert_eq!(recorded.billing_label(), "Subscription usage (unverified)");
        let legacy: Run =
            serde_json::from_value(json!({ "id": "run_2", "status": "done" })).expect("run");
        assert_eq!(legacy.billing.as_ref().map(|b| b.mode.as_str()), None);
        assert_eq!(legacy.billing_label(), "Billing not recorded");
    }
}
