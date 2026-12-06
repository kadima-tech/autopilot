//! The material a run was given, recorded once when the control plane
//! leases it: project instructions, prompt, pinned design, attachments,
//! harness and model, advertised tool grants, the commands it could run
//! without asking, credential presence (never a value) and repository reach.
//! Port of `captureRunContextSnapshot` in
//! `apps/plugin-host/src/domain/run-context-snapshot.ts`.

use std::collections::{HashMap, HashSet};
use std::path::Path;

use anyhow::Result;
use autopilot_contracts::js;
use chrono::{DateTime, Local, Utc};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};

use crate::domain::access_inventory::project_access_inventory;
use crate::domain::project_playbook::{playbook_records, project_playbook, LABELS};
use crate::domain::tool_approval_policy::tool_approval_policy;
use crate::domain::tools::ResolvedLeaseTools;

/// The engineering tools a workstream run can expect the shared library to offer.
const EXPECTED_WORKSTREAM_TOOLS: &[(&str, &str)] = &[
    ("pr.open", "Open pull request"),
    ("image.add", "Publish image"),
    ("memory.propose", "Propose memory"),
    ("discovery.record", "Record discovery"),
    ("playbook.record", "Record playbook entry"),
    ("investigate", "Investigate a computer or an app on it"),
];

/// `RunContextRepositoryInput`.
pub struct RunContextRepository<'a> {
    /// The `repos` row, as JSON; `Value::Null` without a repository.
    pub repo: &'a Value,
    pub provider_id: Option<&'a str>,
    pub provider_label: Option<&'a str>,
    pub branch: &'a str,
    pub base_branch: &'a str,
    pub base_sha: Option<&'a str>,
    pub mode: &'a str,
    pub push: bool,
    pub open_change_request: bool,
    pub forge_credential: bool,
}

/// `CaptureRunContextInput`; each JSON piece is the TypeScript object as the lease carries it.
pub struct RunContextInput<'a> {
    pub run_id: &'a str,
    pub project_id: &'a str,
    pub configuration: &'a Value,
    /// The lease's `task`: `title`, `objective`, `risk`.
    pub task: &'a Value,
    pub prompt_parts: &'a Value,
    pub tools: &'a ResolvedLeaseTools,
    /// `RunContextAttachmentInput[]`.
    pub attachments: &'a Value,
    /// A `DesignHandoffReference`, or null.
    pub design: &'a Value,
    pub adapter: &'a str,
    pub model: Option<&'a str>,
    pub profile_id: Option<&'a str>,
    pub runtime_id: Option<&'a str>,
    pub resume_session: bool,
    pub conflict_fix: bool,
    /// `LeaseBilling` or null.
    pub billing: &'a Value,
    /// `LeaseCredential` or null.
    pub credential: &'a Value,
    /// `LeaseBrokerCapability` or null.
    pub broker: &'a Value,
    pub repository: RunContextRepository<'a>,
}

fn text(value: &Value, key: &str) -> Value {
    value.get(key).cloned().unwrap_or(Value::Null)
}

/// `designBody`: the inline body, else the file at an absolute path; null when unreadable.
async fn design_body(file: &str, inline: Option<&Value>) -> Value {
    if let Some(Value::String(body)) = inline {
        return json!(body);
    }
    if !Path::new(file).is_absolute() {
        return Value::Null;
    }
    tokio::fs::read_to_string(file).await.map_or(Value::Null, Value::String)
}

async fn design_snapshot(design: &Value) -> Value {
    if !js::truthy(Some(design)) {
        return Value::Null;
    }
    let path = js::to_string(design.get("path")).unwrap_or_default();
    let mock = design.get("mock").filter(|mock| js::truthy(Some(mock)));
    let asset = match mock {
        Some(mock) => {
            let mock_path = js::to_string(mock.get("path")).unwrap_or_default();
            json!({ "path": text(mock, "path"), "body": design_body(&mock_path, mock.get("body")).await })
        }
        None => Value::Null,
    };
    json!({
        "reviewId": text(design, "reviewId"),
        "versionId": text(design, "versionId"),
        "version": text(design, "version"),
        "title": text(design, "title"),
        "mode": text(design, "mode"),
        "format": text(design, "format"),
        "path": text(design, "path"),
        "relativePath": design.get("relativePath").cloned().unwrap_or(Value::Null),
        "body": design_body(&path, design.get("body")).await,
        "asset": asset,
    })
}

/// `playbookEntries` over `playbookRecords`, and `playbookMissingLabels`.
fn instructions(configuration: &Value) -> (Vec<Value>, Vec<String>) {
    let playbook = project_playbook(configuration);
    let records = playbook_records(configuration);
    let entries = LABELS
        .iter()
        .filter_map(|(key, label)| {
            let value = playbook.get(key)?;
            let record = records.get(*key);
            Some(json!({
                "key": key,
                "label": label,
                "value": value,
                "note": record.and_then(|record| record.get("note")).cloned().unwrap_or(Value::Null),
                "recordedBy": record.and_then(|record| record.get("runId")).cloned().unwrap_or(Value::Null),
            }))
        })
        .collect();
    let labels: HashMap<&str, &str> = LABELS.iter().copied().collect();
    let missing = ["run", "test", "capture"]
        .iter()
        .filter(|field| !playbook.contains_key(*field))
        .map(|field| labels.get(field).copied().unwrap_or(field).to_string())
        .collect();
    (entries, missing)
}

/// `String(date).slice(0, 10)`: the weekday, month and day of a timestamp in local time, as `Date#toString` starts.
fn date_string_prefix(at: DateTime<Utc>) -> String {
    at.with_timezone(&Local).format("%a %b %d").to_string()
}

/// `withheldTools`: what the library held but this run did not get, each with a reason.
async fn withheld_tools(db: &PgPool, input: &RunContextInput<'_>) -> Result<Vec<Value>> {
    let advertised: HashSet<&str> = input.tools.grants.iter().map(|grant| grant.id.as_str()).collect();
    let mut out: HashMap<String, Value> = HashMap::new();
    let has_remote = js::truthy(input.repository.repo.get("remote_url"));
    for grant in &input.tools.effective {
        if advertised.contains(grant.key.as_str()) {
            continue;
        }
        let reason = if grant.key == "pr.open" && !has_remote {
            "This run has no review remote, so it could not open a change request."
        } else if grant.handler.is_some() {
            "This run has no endpoint for this tool."
        } else {
            "This tool has no runtime handler."
        };
        out.insert(grant.key.clone(), json!({ "id": grant.key, "name": grant.name, "reason": reason }));
    }

    let revoked = sqlx::query(
        "select g.revoked_at, d.key, d.name
           from tool_grants g
           join tool_definitions d on d.id = g.tool_id
          where g.revoked_at is not null
            and ((g.scope_kind = 'role' and g.scope_id = $1) or (g.scope_kind = 'project' and g.scope_id = $2))
          order by d.key asc, g.revoked_at desc",
    )
    .bind("engineering")
    .bind(input.project_id)
    .fetch_all(db)
    .await?;
    for row in &revoked {
        let key: String = row.try_get("key")?;
        if advertised.contains(key.as_str()) {
            continue;
        }
        let name = row.try_get::<Option<String>, _>("name")?.unwrap_or_else(|| key.clone());
        let on = row.try_get::<Option<DateTime<Utc>>, _>("revoked_at")?.map(|at| format!(" on {}", date_string_prefix(at))).unwrap_or_default();
        out.insert(key.clone(), json!({ "id": key, "name": name, "reason": format!("Access was revoked{on} before this run started.") }));
    }

    let ids: Vec<&str> = EXPECTED_WORKSTREAM_TOOLS.iter().map(|(id, _)| *id).collect();
    let names: HashMap<String, String> =
        sqlx::query_as::<_, (String, String)>("select key, name from tool_definitions where key = any($1)").bind(&ids).fetch_all(db).await?.into_iter().collect();
    for (id, fallback) in EXPECTED_WORKSTREAM_TOOLS {
        if advertised.contains(id) || out.contains_key(*id) {
            continue;
        }
        let name = names.get(*id).cloned().unwrap_or_else(|| fallback.to_string());
        out.insert(id.to_string(), json!({ "id": id, "name": name, "reason": "Not granted to the engineering role for this project." }));
    }
    let mut withheld: Vec<(String, Value)> = out.into_iter().collect();
    withheld.sort_by(|(a, _), (b, _)| js::locale_compare(a, b));
    Ok(withheld.into_iter().map(|(_, value)| value).collect())
}

/// `grantedTools`: each advertised grant with its definition.
fn granted_tools(tools: &ResolvedLeaseTools) -> Vec<Value> {
    tools
        .grants
        .iter()
        .filter_map(|grant| {
            let def = tools.effective.iter().find(|def| def.key == grant.id)?;
            Some(json!({
                "id": grant.id,
                "name": def.name,
                "permission": def.permission,
                "version": grant.version.unwrap_or(def.version),
                "scope": def.scope_kind,
                "usage": grant.usage,
            }))
        })
        .collect()
}

async fn access_grants(db: &PgPool, project_id: &str) -> Result<Vec<Value>> {
    Ok(project_access_inventory(db, project_id)
        .await?
        .into_iter()
        .map(|entry| {
            json!({
                "id": entry.grant.id,
                "environment": entry.grant.environment,
                "identity": entry.grant.identity,
                "kind": entry.grant.kind,
                "scope": entry.read_scope,
                "state": entry.grant.state,
                "stateLabel": entry.grant.state_label,
                "revokedAt": entry.grant.revoked_at,
                "lastUsedAt": entry.grant.last_used_at,
            })
        })
        .collect())
}

async fn name_of(db: &PgPool, sql: &str, id: Option<&str>) -> Result<Option<Option<String>>> {
    let Some(id) = id.filter(|id| !id.is_empty()) else { return Ok(None) };
    let name: Option<Option<String>> = sqlx::query_scalar(sql).bind(id).fetch_optional(db).await?;
    Ok(name.map(|name| name.filter(|name| !name.is_empty())))
}

/// `captureRunContextSnapshot`: persist the run's starting context once; a
/// re-lease of the same run keeps the first capture.
pub async fn capture_run_context_snapshot(db: &PgPool, input: &RunContextInput<'_>) -> Result<()> {
    let profile = name_of(db, "select name from harness_profiles where id = $1", input.profile_id).await?;
    let runtime = name_of(db, "select name from runtimes where id = $1", input.runtime_id).await?;
    let (entries, missing) = instructions(input.configuration);
    let design = design_snapshot(input.design).await;
    let repo = input.repository.repo;
    let has_repo = js::truthy(Some(repo));
    let credential = input.credential;
    let harness_credential = if js::truthy(Some(credential)) {
        json!({ "present": true, "kind": text(credential, "kind"), "envVar": text(credential, "envVar"), "profileId": text(credential, "profileId") })
    } else if let Some(profile_id) = input.profile_id {
        json!({ "present": false, "kind": null, "envVar": null, "profileId": profile_id })
    } else {
        Value::Null
    };
    let billing = input.billing;
    let broker = input.broker;
    let snapshot = json!({
        "capturedAt": js::now_iso(),
        "prompt": {
            "title": text(input.task, "title"),
            "risk": text(input.task, "risk"),
            "objective": text(input.task, "objective"),
            "parts": input.prompt_parts,
            "pluginInstructions": input.tools.instructions,
            "pluginTools": input.tools.grants.iter().filter_map(|grant| {
                grant.usage.as_deref().filter(|usage| !usage.is_empty()).map(|usage| json!({ "id": grant.id, "usage": usage }))
            }).collect::<Vec<_>>(),
        },
        "projectInstructions": {
            "entries": entries,
            "recordOffered": input.tools.grants.iter().any(|grant| grant.id == "playbook.record"),
            "missing": missing,
        },
        "harness": {
            "adapter": input.adapter,
            "model": input.model,
            "profileId": input.profile_id,
            "profileName": profile.flatten(),
            "runtimeId": input.runtime_id,
            "runtimeName": runtime.flatten(),
            "resumeSession": input.resume_session,
            "conflictFix": input.conflict_fix,
        },
        "tools": {
            "granted": granted_tools(input.tools),
            "withheld": withheld_tools(db, input).await?,
            "approvals": tool_approval_policy(db, input.project_id, input.configuration).await?.to_value(),
        },
        "credentials": {
            "billing": if js::truthy(Some(billing)) {
                json!({ "mode": text(billing, "mode"), "label": text(billing, "label"), "source": text(billing, "source") })
            } else { Value::Null },
            "harness": harness_credential,
            "broker": if js::truthy(Some(broker)) {
                json!({ "present": true, "accountId": text(broker, "accountId"), "harnessId": text(broker, "harnessId") })
            } else { Value::Null },
            "access": access_grants(db, input.project_id).await?,
        },
        "repository": {
            "id": if has_repo { json!(js::to_string(repo.get("id")).unwrap_or_default()) } else { Value::Null },
            "name": if has_repo { js::to_string(repo.get("name")).filter(|name| !name.is_empty()).map_or(Value::Null, Value::String) } else { Value::Null },
            "remote": repo.get("remote_url").filter(|remote| remote.is_string()).cloned().unwrap_or(Value::Null),
            "provider": input.repository.provider_id,
            "providerLabel": input.repository.provider_label,
            "branch": input.repository.branch,
            "baseBranch": input.repository.base_branch,
            "baseSha": input.repository.base_sha,
            "mode": input.repository.mode,
            "pushBranch": if has_repo { json!(input.repository.branch) } else { Value::Null },
            "read": has_repo,
            "push": has_repo && input.repository.push,
            "openChangeRequest": input.repository.open_change_request,
            "forgeCredential": input.repository.forge_credential,
        },
        "design": design,
        "attachments": input.attachments,
    });
    sqlx::query("update runs set context_snapshot = $2::jsonb where id = $1 and context_snapshot is null")
        .bind(input.run_id)
        .bind(snapshot)
        .execute(db)
        .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn missing_labels_name_the_run_test_and_capture_entries() {
        let (entries, missing) = instructions(&json!({ "playbook": { "test": "cargo test", "rules": "Be nice" } }));
        assert_eq!(missing, ["Run the application", "Take a screenshot"]);
        let keys: Vec<&str> = entries.iter().filter_map(|entry| entry["key"].as_str()).collect();
        assert_eq!(keys, ["test", "rules"]);
        assert_eq!(entries[0]["recordedBy"], Value::Null);
    }

    #[test]
    fn a_revocation_date_reads_as_date_to_string_starts() {
        let at = DateTime::parse_from_rfc3339("2026-03-04T12:00:00Z").unwrap().with_timezone(&Utc);
        assert_eq!(date_string_prefix(at).len(), 10);
    }
}
