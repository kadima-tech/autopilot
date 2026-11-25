//! Settings › External access: every environment grant an agent holds, as one
//! sortable table. Mirrors `AccessInventoryEntry` in
//! `packages/contracts/src/access-grants.ts`; the control plane owns the
//! behaviour, this reads, orders and words it.
//!
//! Read is a retained grant. A write is an event with its approver and time,
//! never a standing permission, so it is listed apart from the grant's state.

use crate::api::ApiClient;
use crate::de;
use crate::present::relative_time;
use serde::Deserialize;

/// What the table shows of a grant's state. The control plane has no "expired"
/// grant, so none is invented: a grant is pending, active, declined or revoked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum GrantStatus {
    Pending,
    Active,
    Declined,
    Revoked,
}

impl GrantStatus {
    pub const ALL: [GrantStatus; 4] = [
        GrantStatus::Pending,
        GrantStatus::Active,
        GrantStatus::Declined,
        GrantStatus::Revoked,
    ];

    pub fn label(self) -> &'static str {
        match self {
            GrantStatus::Pending => "Pending",
            GrantStatus::Active => "Active",
            GrantStatus::Declined => "Declined",
            GrantStatus::Revoked => "Revoked",
        }
    }

    /// The `Pill` status that colours it.
    pub fn pill(self) -> &'static str {
        match self {
            GrantStatus::Pending => "ready_for_review",
            GrantStatus::Active => "running",
            GrantStatus::Declined => "cancelled",
            GrantStatus::Revoked => "failed",
        }
    }

    /// The label of the matching "All states" filter option, by index.
    pub fn filter_options() -> Vec<&'static str> {
        std::iter::once("All states")
            .chain(Self::ALL.iter().map(|status| status.label()))
            .collect()
    }
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AccessWrite {
    #[serde(deserialize_with = "de::string")]
    pub operation: String,
    #[serde(deserialize_with = "de::string")]
    pub target: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub approved_by: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub approved_at: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase", default)]
pub struct AccessEntry {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub project_name: String,
    #[serde(deserialize_with = "de::string")]
    pub environment: String,
    #[serde(deserialize_with = "de::string")]
    pub identity: String,
    /// The control plane's grant state: `awaiting_identity`, `setup_pending`, `ready`, `declined`, `revoked`.
    #[serde(deserialize_with = "de::string")]
    pub state: String,
    #[serde(deserialize_with = "de::string")]
    pub state_label: String,
    #[serde(deserialize_with = "de::string")]
    pub read_scope: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub source: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub approved_by: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub approved_at: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub last_used_at: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub revoked_at: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub pending_approval_id: Option<String>,
    #[serde(deserialize_with = "de::vec")]
    pub writes: Vec<AccessWrite>,
}

impl AccessEntry {
    pub fn status(&self) -> GrantStatus {
        match self.state.as_str() {
            "ready" => GrantStatus::Active,
            "declined" => GrantStatus::Declined,
            "revoked" => GrantStatus::Revoked,
            _ => GrantStatus::Pending,
        }
    }

    /// The heading the scope sits under: what the grant is, by state.
    pub fn scope_label(&self) -> &'static str {
        match self.status() {
            GrantStatus::Pending => "Requested read scope",
            GrantStatus::Active => "Retained read access",
            GrantStatus::Declined | GrantStatus::Revoked => "Previous read scope",
        }
    }

    pub fn approval_line(&self, now: i64) -> String {
        match (&self.approved_by, &self.approved_at) {
            (Some(by), Some(at)) => format!("{by} · {}", relative_time(at, now)),
            (Some(by), None) => by.clone(),
            (None, Some(at)) => relative_time(at, now),
            (None, None) if self.status() == GrantStatus::Pending => "Awaiting approval".to_owned(),
            (None, None) => "Not approved".to_owned(),
        }
    }

    pub fn last_used_line(&self, now: i64) -> String {
        match &self.last_used_at {
            Some(at) => relative_time(at, now),
            None => "Never used".to_owned(),
        }
    }

    /// Why the grant is in a state the user did not choose in this session,
    /// when the control plane says so.
    pub fn note(&self, now: i64) -> Option<String> {
        match self.status() {
            GrantStatus::Revoked => Some(match &self.revoked_at {
                Some(at) => format!("Revoked {}", relative_time(at, now)),
                None => "Revoked".to_owned(),
            }),
            GrantStatus::Pending if self.state == "setup_pending" => Some(
                "Identity approved. Setup is not finished, so no run can read through it yet."
                    .to_owned(),
            ),
            _ => None,
        }
    }

    /// Whether Approve and Decline are offered: only a request waiting on the user.
    pub fn can_review(&self) -> bool {
        self.pending_approval_id.is_some()
    }

    /// Whether Revoke is offered: a grant that still holds access.
    pub fn can_revoke(&self) -> bool {
        matches!(self.status(), GrantStatus::Active) || self.state == "setup_pending"
    }

    /// Whether the issued credential can be stored (or rotated): the identity
    /// is approved and the grant is not revoked.
    pub fn can_store_credential(&self) -> bool {
        matches!(self.state.as_str(), "setup_pending" | "ready")
    }

    /// The text the search matches: project, environment and identity.
    fn haystack(&self) -> String {
        format!(
            "{} {} {}",
            self.project_name, self.environment, self.identity
        )
        .to_lowercase()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SortKey {
    Project,
    Environment,
    State,
    Scope,
    Approval,
    LastUsed,
}

impl SortKey {
    pub const ALL: [SortKey; 6] = [
        SortKey::Project,
        SortKey::Environment,
        SortKey::State,
        SortKey::Scope,
        SortKey::Approval,
        SortKey::LastUsed,
    ];

    pub fn label(self) -> &'static str {
        match self {
            SortKey::Project => "Project",
            SortKey::Environment => "Environment",
            SortKey::State => "State",
            SortKey::Scope => "Read scope",
            SortKey::Approval => "Read approval",
            SortKey::LastUsed => "Last used",
        }
    }
}

/// The rows matching the search and state filter, ordered by `key`. Ties keep
/// the control plane's order; a missing date sorts as the oldest.
pub fn arranged(
    entries: &[AccessEntry],
    query: &str,
    only: Option<GrantStatus>,
    key: SortKey,
    ascending: bool,
) -> Vec<AccessEntry> {
    let query = query.trim().to_lowercase();
    let mut rows: Vec<AccessEntry> = entries
        .iter()
        .filter(|entry| only.map_or(true, |status| entry.status() == status))
        .filter(|entry| query.is_empty() || entry.haystack().contains(&query))
        .cloned()
        .collect();
    rows.sort_by(|a, b| {
        let order = match key {
            SortKey::Project => a
                .project_name
                .to_lowercase()
                .cmp(&b.project_name.to_lowercase()),
            SortKey::Environment => a
                .environment
                .to_lowercase()
                .cmp(&b.environment.to_lowercase()),
            SortKey::State => a.status().cmp(&b.status()),
            SortKey::Scope => a
                .read_scope
                .to_lowercase()
                .cmp(&b.read_scope.to_lowercase()),
            SortKey::Approval => a.approved_at.cmp(&b.approved_at),
            SortKey::LastUsed => a.last_used_at.cmp(&b.last_used_at),
        };
        if ascending {
            order
        } else {
            order.reverse()
        }
    });
    rows
}

/// "3 of 5 grants", or just the total when nothing is filtered out.
pub fn count_line(shown: usize, total: usize) -> String {
    let noun = |n: usize| if n == 1 { "grant" } else { "grants" };
    if shown == total {
        format!("{total} {}", noun(total))
    } else {
        format!("{shown} of {total} {}", noun(total))
    }
}

pub const EMPTY: &str = "No external access has been requested. When an agent asks for access to an environment, the request and its decision appear here.";
pub const NO_MATCH: &str = "No grant matches the search or state filter.";
pub const REVOKE_EFFECT: &str = "Revoking takes effect for the next use. This cannot tell whether a run is using the credential right now, and it does not stop a run that already has it.";
pub const WRITES_NOTE: &str = "A write is never retained. Each one is approved when the agent asks, and appears here afterwards with who approved it.";

pub const STORE_CREDENTIAL_NOTE: &str = "Paste the credential issued to the agent identity, such as a read-only database URL or API token. It is encrypted here with the vault key; the control plane and the agent only ever see ciphertext, and investigation commands get it in their environment on an approved computer.";
pub const NO_VAULT: &str = "This app has no vault key yet. Create the vault in Settings › Accounts by storing a credential there, then store this one.";

/// Encrypt a grant's issued credential under the vault key, as the native app does every vault entry.
pub fn encrypt_grant_credential(
    vault_key: &str,
    pasted: &str,
) -> Result<autopilot_contracts::harness_credentials::CredentialCiphertext, String> {
    let value = pasted.trim();
    if value.is_empty() {
        return Err("Paste the credential first.".to_owned());
    }
    autopilot_contracts::harness_credentials::encrypt_harness_credential(vault_key, value, None)
}

pub fn revoke_title(entry: &AccessEntry) -> String {
    format!(
        "Revoke access to {} · {}?",
        entry.project_name, entry.environment
    )
}

pub fn approve_title(entry: &AccessEntry) -> String {
    format!(
        "Approve access to {} · {}?",
        entry.project_name, entry.environment
    )
}

impl ApiClient {
    /// Every grant across projects, newest first.
    pub fn access_inventory(&self) -> crate::api::ApiResult<Vec<AccessEntry>> {
        #[derive(Deserialize)]
        struct Body {
            #[serde(deserialize_with = "de::vec")]
            grants: Vec<AccessEntry>,
        }
        self.get_json::<Body>("/api/access-inventory")
            .map(|body| body.grants)
    }

    /// Store (or rotate) a grant's issued credential, as ciphertext.
    pub fn store_access_credential(
        &self,
        id: &str,
        ciphertext: &autopilot_contracts::harness_credentials::CredentialCiphertext,
    ) -> crate::api::ApiResult<()> {
        self.send_json(
            "POST",
            &format!("/api/access-grants/{}/credential", crate::api::encode(id)),
            serde_json::json!({ "ciphertext": ciphertext }),
        )
        .map(|_| ())
    }

    pub fn revoke_access_grant(&self, id: &str) -> crate::api::ApiResult<()> {
        self.send_json(
            "POST",
            &format!("/api/access-grants/{}/revoke", crate::api::encode(id)),
            serde_json::json!({}),
        )
        .map(|_| ())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn entry(project: &str, environment: &str, state: &str, last: Option<&str>) -> AccessEntry {
        serde_json::from_value(json!({
            "id": format!("{project}-{environment}"),
            "projectName": project,
            "environment": environment,
            "identity": "agent",
            "state": state,
            "readScope": "Logs",
            "lastUsedAt": last,
        }))
        .unwrap()
    }

    #[test]
    fn grant_states_map_to_what_the_table_shows() {
        assert_eq!(
            entry("a", "e", "awaiting_identity", None).status(),
            GrantStatus::Pending
        );
        assert_eq!(
            entry("a", "e", "setup_pending", None).status(),
            GrantStatus::Pending
        );
        assert_eq!(entry("a", "e", "ready", None).status(), GrantStatus::Active);
        assert_eq!(
            entry("a", "e", "declined", None).status(),
            GrantStatus::Declined
        );
        assert_eq!(
            entry("a", "e", "revoked", None).status(),
            GrantStatus::Revoked
        );
    }

    #[test]
    fn controls_follow_the_state() {
        let mut waiting = entry("a", "e", "awaiting_identity", None);
        assert!(!waiting.can_review() && !waiting.can_revoke());
        waiting.pending_approval_id = Some("ap_1".into());
        assert!(waiting.can_review());
        assert!(entry("a", "e", "ready", None).can_revoke());
        assert!(!entry("a", "e", "revoked", None).can_revoke());
    }

    #[test]
    fn search_state_and_sort_arrange_the_rows() {
        let rows = vec![
            entry(
                "VEED",
                "Preview east",
                "ready",
                Some("2026-01-02T00:00:00Z"),
            ),
            entry("Autopilot", "Preview west", "ready", None),
            entry(
                "Autopilot",
                "Preview east",
                "awaiting_identity",
                Some("2026-01-03T00:00:00Z"),
            ),
        ];
        let names = |rows: Vec<AccessEntry>| {
            rows.into_iter()
                .map(|r| format!("{}/{}", r.project_name, r.environment))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            names(arranged(&rows, "", None, SortKey::Project, true)),
            [
                "Autopilot/Preview west",
                "Autopilot/Preview east",
                "VEED/Preview east"
            ]
        );
        assert_eq!(
            names(arranged(&rows, "veed", None, SortKey::Project, true)),
            ["VEED/Preview east"]
        );
        assert_eq!(
            names(arranged(
                &rows,
                "",
                Some(GrantStatus::Pending),
                SortKey::Project,
                true
            )),
            ["Autopilot/Preview east"]
        );
        assert_eq!(
            names(arranged(&rows, "", None, SortKey::LastUsed, false)),
            [
                "Autopilot/Preview east",
                "VEED/Preview east",
                "Autopilot/Preview west"
            ]
        );
        assert_eq!(
            names(arranged(&rows, "", None, SortKey::State, true))[0],
            "Autopilot/Preview east"
        );
    }

    #[test]
    fn wording_is_honest_about_missing_data() {
        let waiting = entry("a", "e", "awaiting_identity", None);
        assert_eq!(waiting.approval_line(0), "Awaiting approval");
        assert_eq!(waiting.last_used_line(0), "Never used");
        assert_eq!(waiting.scope_label(), "Requested read scope");
        assert_eq!(count_line(1, 3), "1 of 3 grants");
        assert_eq!(count_line(1, 1), "1 grant");
    }

    #[test]
    fn a_credential_is_stored_once_the_identity_is_approved_and_only_as_ciphertext() {
        assert!(entry("A", "Prod", "setup_pending", None).can_store_credential());
        assert!(entry("A", "Prod", "ready", None).can_store_credential());
        assert!(!entry("A", "Prod", "awaiting_identity", None).can_store_credential());
        assert!(!entry("A", "Prod", "revoked", None).can_store_credential());
        let key = autopilot_contracts::harness_credentials::create_vault_key().unwrap();
        let sealed = encrypt_grant_credential(&key, "  postgres://ro@db/app \n").unwrap();
        assert!(!serde_json::to_string(&sealed).unwrap().contains("postgres"));
        assert_eq!(
            autopilot_contracts::harness_credentials::decrypt_harness_credential(&key, &sealed)
                .unwrap(),
            "postgres://ro@db/app"
        );
        assert!(encrypt_grant_credential(&key, "  ").is_err());
    }

    #[test]
    fn a_malformed_row_is_dropped_not_fatal() {
        let value = json!({ "grants": [{ "id": "g", "state": "ready", "writes": "nope" }, 7] });
        #[derive(Deserialize)]
        struct Body {
            #[serde(deserialize_with = "de::vec")]
            grants: Vec<AccessEntry>,
        }
        let body: Body = serde_json::from_value(value).unwrap();
        assert_eq!(body.grants.len(), 1);
        assert!(body.grants[0].writes.is_empty());
    }
}
