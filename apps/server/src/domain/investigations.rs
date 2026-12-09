//! Settings › Access: the investigation targets agents asked for, the rules
//! that decide what they may run or read, and each project's mode. Every
//! change is audited. The run brief's section on the tool
//! (`investigatePrompt`) is here too, and deciding an investigation approval
//! (`resolve_approval`). The agent's own tool and the watches a run holds
//! open are `investigate.rs`, since they run commands on a worker through
//! this server's hub.

use std::collections::HashMap;

use autopilot_contracts::investigate::{
    investigation_reach, investigation_target_kind, parse_investigation_rule, project_investigation_mode, InvestigationReach,
    InvestigationMode, InvestigationRuleLevel, InvestigationRuleView, InvestigationTargetView, INVESTIGATION_BEHAVIORS,
    INVESTIGATION_MODES, INVESTIGATION_MODE_KEY, INVESTIGATION_REACHES, INVESTIGATION_RULE_LEVELS,
};
use autopilot_contracts::js;
use autopilot_contracts::schema::js_to_number;
use serde_json::{json, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::db::{iso_opt, stored_object as object};
use crate::domain::ids::new_id;
use crate::domain::settings_audit::{self, AuditInput};

/// A refusal is answered with its message; success with the JSON to send.
pub type Outcome = Result<Value, String>;

/// A trimmed string field cut to `max` UTF-16 units; anything else is empty.
pub(crate) fn text(value: Option<&Value>, max: usize) -> String {
    value.and_then(Value::as_str).map(|text| js::truncate(js::trim(text), max)).unwrap_or_default()
}

pub(crate) async fn names(db: &PgPool, table: &str, ids: Vec<String>) -> sqlx::Result<HashMap<String, String>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(String, Option<String>)> =
        sqlx::query_as(&format!("select id, name from {table} where id = any($1)")).bind(&ids).fetch_all(db).await?;
    Ok(rows.into_iter().map(|(id, name)| (id.clone(), name.unwrap_or(id))).collect())
}

/// Where relative paths resolve: what the agent named, else the first log's folder, else the data folder.
pub(crate) fn target_cwd(cwd: Option<String>, logs: &[String], data_dir: Option<String>) -> Option<String> {
    if cwd.is_some() {
        return cwd;
    }
    if let Some(log) = logs.first() {
        let head = log.find('*').map_or(log.as_str(), |star| &log[..star]);
        if let Some(cut) = head.rfind('/').filter(|cut| *cut > 0) {
            return Some(head[..cut].to_string());
        }
    }
    data_dir
}

fn target(row: &PgRow, projects: &HashMap<String, String>, computers: &HashMap<String, String>) -> sqlx::Result<InvestigationTargetView> {
    let details = object(row.try_get("details")?);
    let filled = |key: &str| details.get(key).and_then(Value::as_str).map(js::trim).filter(|text| !text.is_empty()).map(str::to_string);
    let logs: Vec<String> = details
        .get("logs")
        .and_then(Value::as_array)
        .map(|items| items.iter().filter_map(Value::as_str).filter(|item| !js::trim(item).is_empty()).map(str::to_string).collect())
        .unwrap_or_default();
    let port = js_to_number(details.get("port"));
    let data_dir = filled("dataDir");
    let kind_column: Option<String> = row.try_get("kind")?;
    let kind = investigation_target_kind(kind_column.as_deref().unwrap_or_default());
    let project_id: String = row.try_get("project_id")?;
    let runtime_id: String = row.try_get("runtime_id")?;
    let reach: Option<String> = row.try_get("reach")?;
    Ok(InvestigationTargetView {
        id: row.try_get("id")?,
        project_name: projects.get(&project_id).cloned().unwrap_or_else(|| project_id.clone()),
        project_id,
        name: row.try_get("name")?,
        kind,
        computer: if kind == "control_plane" {
            "Control plane".to_string()
        } else {
            computers.get(&runtime_id).cloned().unwrap_or_else(|| runtime_id.clone())
        },
        runtime_id,
        scope: row.try_get::<Option<String>, _>("scope")?.unwrap_or_default(),
        cwd: target_cwd(filled("cwd"), &logs, data_dir.clone()),
        logs,
        data_dir,
        process: filled("process"),
        port: (port.fract() == 0.0 && port > 0.0 && port < 65536.0).then_some(port as i64),
        grant_id: filled("grantId"),
        environment: filled("environment"),
        env_var: filled("envVar"),
        login: filled("login"),
        reach: investigation_reach(reach.as_deref()),
        state: row.try_get("state")?,
        approved_by: row.try_get("approved_by")?,
        approved_at: iso_opt(row.try_get("approved_at")?),
        last_used_at: iso_opt(row.try_get("last_used_at")?),
        last_used_for: row.try_get("last_used_for")?,
        created_at: iso_opt(row.try_get("created_at")?).unwrap_or_default(),
    })
}

pub(crate) async fn targets(db: &PgPool, rows: &[PgRow]) -> sqlx::Result<Vec<InvestigationTargetView>> {
    let mut runtime_ids: Vec<String> = Vec::new();
    let mut project_ids: Vec<String> = Vec::new();
    for row in rows {
        let runtime: String = row.try_get("runtime_id")?;
        let project: String = row.try_get("project_id")?;
        if !runtime_ids.contains(&runtime) {
            runtime_ids.push(runtime);
        }
        if !project_ids.contains(&project) {
            project_ids.push(project);
        }
    }
    let computers = names(db, "runtimes", runtime_ids).await?;
    let projects = names(db, "projects", project_ids).await?;
    rows.iter().map(|row| target(row, &projects, &computers)).collect()
}

async fn rules(db: &PgPool, rows: &[PgRow]) -> sqlx::Result<Vec<InvestigationRuleView>> {
    let ids = |column: &str| -> sqlx::Result<Vec<String>> {
        let mut out: Vec<String> = Vec::new();
        for row in rows {
            if let Some(id) = row.try_get::<Option<String>, _>(column)?.filter(|id| !id.is_empty()) {
                if !out.contains(&id) {
                    out.push(id);
                }
            }
        }
        Ok(out)
    };
    let computers = names(db, "runtimes", ids("runtime_id")?).await?;
    let projects = names(db, "projects", ids("project_id")?).await?;
    rows.iter()
        .map(|row| {
            let project_id: Option<String> = row.try_get("project_id")?;
            let runtime_id: Option<String> = row.try_get("runtime_id")?;
            Ok(InvestigationRuleView {
                id: row.try_get("id")?,
                level: row.try_get("level")?,
                behavior: row.try_get("behavior")?,
                pattern: row.try_get("pattern")?,
                project_name: project_id.as_ref().filter(|id| !id.is_empty()).map(|id| projects.get(id).cloned().unwrap_or_else(|| id.clone())),
                project_id,
                computer: runtime_id.as_ref().filter(|id| !id.is_empty()).map(|id| computers.get(id).cloned().unwrap_or_else(|| id.clone())),
                runtime_id,
                created_by: row.try_get("created_by")?,
                created_at: iso_opt(row.try_get("created_at")?).unwrap_or_default(),
            })
        })
        .collect()
}

/// Every target and rule, the projects' modes and the computers a rule can
/// name, as `owner` sees them: nothing about another profile's projects.
pub async fn overview(db: &PgPool, owner: &str) -> sqlx::Result<Value> {
    let target_rows = sqlx::query("select * from investigation_targets where state <> 'revoked' order by created_at desc").fetch_all(db).await?;
    let rule_rows = sqlx::query("select * from investigation_rules order by created_at asc, id asc").fetch_all(db).await?;
    let projects: Vec<(String, String, Option<Value>)> =
        sqlx::query_as("select id, name, configuration from projects where owner_profile_id = $1 order by name asc").bind(owner).fetch_all(db).await?;
    // The worker hub marks a runtime online while its connection is open.
    let computers: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(
        "select id, name, status from runtimes where approval_state = 'approved' and removed_at is null order by name asc",
    )
    .fetch_all(db)
    .await?;
    Ok(json!({
        "targets": crate::profile_scope::keep_own(db, owner, list(serde_json::to_value(targets(db, &target_rows).await?))).await?,
        "rules": crate::profile_scope::keep_own(db, owner, list(serde_json::to_value(rules(db, &rule_rows).await?))).await?,
        "projects": projects.into_iter().map(|(id, name, configuration)| {
            let configuration = Value::Object(object(configuration));
            json!({ "id": id, "name": name, "mode": project_investigation_mode(&configuration).as_str() })
        }).collect::<Vec<_>>(),
        "computers": computers.into_iter().map(|(id, name, status)| {
            json!({ "runtimeId": id, "name": name.unwrap_or_else(|| id.clone()), "online": status.as_deref() == Some("online") })
        }).collect::<Vec<_>>(),
    }))
}

fn list(value: serde_json::Result<Value>) -> Vec<Value> {
    match value {
        Ok(Value::Array(items)) => items,
        _ => Vec::new(),
    }
}

/// Appended without failing the change it records, as the TypeScript side did.
pub(crate) async fn audit(db: &PgPool, action: &str, subject_kind: &str, subject_id: &str, label: &str, actor: &str, detail: Value) {
    let _ = settings_audit::record(db, AuditInput { action, subject_kind, subject_id, subject_label: label, actor_id: actor, detail }).await;
}

fn reach_of(value: Option<&Value>) -> Option<&'static str> {
    let given = value.and_then(Value::as_str)?;
    INVESTIGATION_REACHES.iter().map(|reach| reach.as_str()).find(|reach| *reach == given)
}

fn done() -> Value {
    json!({ "ok": true })
}

pub async fn set_target_reach(db: &PgPool, id: &str, reach: Option<&Value>, actor: &str) -> sqlx::Result<Outcome> {
    let Some(reach) = reach_of(reach) else { return Ok(Err("Reach is computer or project".into())) };
    let row: Option<(String, String)> = sqlx::query_as("select name, state from investigation_targets where id = $1").bind(id).fetch_optional(db).await?;
    let Some((name, _)) = row.filter(|(_, state)| state != "revoked") else { return Ok(Err("Unknown target".into())) };
    sqlx::query("update investigation_targets set reach = $2 where id = $1").bind(id).bind(reach).execute(db).await?;
    audit(db, "investigation.target.reach", "investigation_target", id, &name, actor, json!({ "reach": reach })).await;
    Ok(Ok(done()))
}

/// The next read asks for approval again, including in a running run.
pub async fn revoke_target(db: &PgPool, id: &str, actor: &str) -> sqlx::Result<Outcome> {
    let name: Option<String> = sqlx::query_scalar("select name from investigation_targets where id = $1").bind(id).fetch_optional(db).await?;
    let Some(name) = name else { return Ok(Err("Unknown target".into())) };
    sqlx::query("update investigation_targets set state = 'revoked', revoked_at = now() where id = $1").bind(id).execute(db).await?;
    audit(db, "investigation.target.revoke", "investigation_target", id, &name, actor, json!({})).await;
    Ok(Ok(done()))
}

pub async fn add_rule(db: &PgPool, body: &Value, actor: &str) -> sqlx::Result<Outcome> {
    let level = body.get("level").and_then(Value::as_str).and_then(|given| INVESTIGATION_RULE_LEVELS.iter().copied().find(|level| level.as_str() == given));
    let behavior = body.get("behavior").and_then(Value::as_str).and_then(|given| INVESTIGATION_BEHAVIORS.iter().copied().find(|behavior| behavior.as_str() == given));
    let pattern = text(body.get("pattern"), 2000);
    let Some(level) = level else { return Ok(Err("Level is user, project or computer".into())) };
    let Some(behavior) = behavior else { return Ok(Err("Behavior is allow, ask or deny".into())) };
    if parse_investigation_rule(&pattern).is_none() {
        return Ok(Err("A rule is Run(…), Read(…) or Fetch(…), such as Run(git status) or Read(~/Library/Logs/**)".into()));
    }
    let project_id = Some(text(body.get("projectId"), 80)).filter(|id| !id.is_empty());
    let runtime_id = Some(text(body.get("runtimeId"), 80)).filter(|id| !id.is_empty());
    if level == InvestigationRuleLevel::Project && project_id.is_none() {
        return Ok(Err("A project rule names its project".into()));
    }
    if level == InvestigationRuleLevel::Computer && runtime_id.is_none() {
        return Ok(Err("A computer rule names its computer".into()));
    }
    let id = new_id("irl");
    sqlx::query(
        "insert into investigation_rules (id, level, behavior, pattern, project_id, runtime_id, origin_runtime_id, source, created_by)
         values ($1, $2, $3, $4, $5, $6, $6, 'settings', $7)",
    )
    .bind(&id)
    .bind(level.as_str())
    .bind(behavior.as_str())
    .bind(&pattern)
    .bind(&project_id)
    .bind(&runtime_id)
    .bind(actor)
    .execute(db)
    .await?;
    let label = format!("{} {pattern}", behavior.as_str());
    let detail = json!({ "level": level.as_str(), "projectId": project_id, "runtimeId": runtime_id });
    audit(db, "investigation.rule.add", "investigation_rule", &id, &label, actor, detail).await;
    Ok(Ok(json!({ "ok": true, "id": id })))
}

/// Narrow a rule to the computer it was written for, or widen it to every computer of its project.
pub async fn set_rule_reach(db: &PgPool, id: &str, reach: Option<&Value>, actor: &str) -> sqlx::Result<Outcome> {
    let Some(reach) = reach_of(reach) else { return Ok(Err("Reach is computer or project".into())) };
    let Some(row) = sqlx::query("select level, behavior, pattern, runtime_id, origin_runtime_id from investigation_rules where id = $1")
        .bind(id)
        .fetch_optional(db)
        .await?
    else {
        return Ok(Err("Unknown rule".into()));
    };
    let level: String = row.try_get("level")?;
    let behavior: String = row.try_get("behavior")?;
    let pattern: String = row.try_get("pattern")?;
    let runtime_id: Option<String> = row.try_get("runtime_id")?;
    let origin: Option<String> = row.try_get("origin_runtime_id")?;
    let written_for = runtime_id.filter(|id| !id.is_empty()).or(origin.filter(|id| !id.is_empty()));
    if reach == "computer" && written_for.is_none() {
        return Ok(Err("This rule was not written for one computer; add a rule for the computer instead".into()));
    }
    if reach == "project" && level == "computer" {
        return Ok(Err("A computer rule stays on its computer".into()));
    }
    let next = if reach == "computer" { written_for } else { None };
    sqlx::query("update investigation_rules set runtime_id = $2 where id = $1").bind(id).bind(next).execute(db).await?;
    audit(db, "investigation.rule.reach", "investigation_rule", id, &format!("{behavior} {pattern}"), actor, json!({ "reach": reach })).await;
    Ok(Ok(done()))
}

pub async fn revoke_rule(db: &PgPool, id: &str, actor: &str) -> sqlx::Result<Outcome> {
    let row: Option<(String, String, String)> =
        sqlx::query_as("select level, behavior, pattern from investigation_rules where id = $1").bind(id).fetch_optional(db).await?;
    let Some((level, behavior, pattern)) = row else { return Ok(Err("Unknown rule".into())) };
    sqlx::query("delete from investigation_rules where id = $1").bind(id).execute(db).await?;
    audit(db, "investigation.rule.revoke", "investigation_rule", id, &format!("{behavior} {pattern}"), actor, json!({ "level": level })).await;
    Ok(Ok(done()))
}

pub async fn set_mode(db: &PgPool, project_id: &str, mode: Option<&Value>, actor: &str) -> sqlx::Result<Outcome> {
    let mode: Option<InvestigationMode> =
        mode.and_then(Value::as_str).and_then(|given| INVESTIGATION_MODES.iter().copied().find(|mode| mode.as_str() == given));
    let Some(mode) = mode else { return Ok(Err("Mode is ask, acceptReads or bypass".into())) };
    let row: Option<(String, Option<Value>)> =
        sqlx::query_as("select name, configuration from projects where id = $1").bind(project_id).fetch_optional(db).await?;
    let Some((name, configuration)) = row else { return Ok(Err("Unknown project".into())) };
    let mut next = object(configuration);
    next.insert(INVESTIGATION_MODE_KEY.into(), json!(mode.as_str()));
    sqlx::query("update projects set configuration = $2, updated_at = now() where id = $1").bind(project_id).bind(Value::Object(next)).execute(db).await?;
    audit(db, "investigation.mode", "project", project_id, &name, actor, json!({ "mode": mode.as_str() })).await;
    Ok(Ok(done()))
}

/// `investigatePrompt`: the brief section that tells an engineering run how to
/// look where the user's problem happens, offered only when the run holds the tool.
pub fn investigate_prompt() -> String {
    use autopilot_contracts::investigate::{investigation_logins, CONTROL_PLANE_TARGET_NAME, CONTROL_PLANE_VIEWS, INVESTIGATION_CREDENTIAL_ENV, PROPOSE_ACCESS_COMMAND};
    format!(
        r#"

## Investigate where it happens

When the problem shows up on the user's computer or in their running app, look there instead of guessing. `autopilot investigate` runs through the worker on that computer, outside any checkout:

    autopilot investigate targets
    autopilot investigate request --target "<app or computer>" --computer <id or name> --scope "<what and why>" [--log <path>]... [--data-dir <path>] [--process <name>] [--port <n>]
    autopilot investigate read --target "<target>" <file, folder or http://localhost URL>
    autopilot investigate run --target "<target>" -- <command>
    autopilot investigate watch --target "<target>" --log <path> --label "<what you watch>"
    autopilot investigate output <watchId>   ·   autopilot investigate stop <watchId>

"The user's computer" or "my computer" is the computer the user is working from: `targets` marks it `user: true` (and names it in `userComputer`), and a request that names no `--computer` goes there. The computer this run is on (`current: true`) is usually a different machine; use it only when the user means that one.

Find out where the app logs, keeps its data and listens before you request a target; the user approves it once. Reads inside an approved target never ask. Any other command asks the user beside it in this conversation unless a rule allows it, and a deny rule always wins: when you are told no, follow the user's instructions instead. To catch a failure as it happens, start a watch, ask the user to reproduce it now, then read the output.

Live systems. A database, an API or a deployment is a target through an approved environment grant: `autopilot investigate request --kind system --target "<name>" --grant <grant id or environment> [--env DATABASE_URL] --scope "<what and why>"`. The grant's credential is put in that variable (default `{a0}`) for each command, e.g. `autopilot investigate run --target "<name>" -- psql "$DATABASE_URL" -c "select …"`. Read-only queries (`select`, `show`, `explain`, a GET) run without asking; anything else is a write, which the user approves each time. Commands that use the user's own logins on a computer ({a1}) ask the first time each login is used there; afterwards reads through it don't ask and writes always do. The Autopilot control plane is a target too: `autopilot investigate request --kind control-plane --scope "<why>"`, then `autopilot investigate read --target "{a2}" <{a3}>` lists the computers with their capabilities and worker version, where this project's repositories are checked out, and recent failed tool calls.

When no grant covers the environment yet, propose an agent identity for it; the user approves it and finishes the setup, and the grant is kept for later runs. The user's own login is never used for a grant:

    {a4}

### When you lack access, ask for it

Whenever something you need is out of reach (a computer or a file on it, a network address, an app's logs or data, a database, a cloud environment, a login, Autopilot's own runs), request it with the commands above instead of working around it. Do not substitute synthetic data, a guess or a different system for the real thing, and do not bypass authentication. Ask even when the computer is offline now: the request waits for the user. While an answer is pending, keep working on what does not depend on it, and say in your summary what you asked for and what still waits on it. Work without it only once the user declines or no request can reach it, and then say so."#,
        a0 = INVESTIGATION_CREDENTIAL_ENV,
        a1 = investigation_logins().join(", "),
        a2 = CONTROL_PLANE_TARGET_NAME,
        a3 = CONTROL_PLANE_VIEWS.join("|"),
        a4 = PROPOSE_ACCESS_COMMAND,
    )
}

/// `Investigations.resolveApproval`: a target's approval records its reach;
/// a command approved with "don't ask again" becomes the user's rule at that
/// reach. Answers the rule it stored.
pub async fn resolve_approval(
    db: &PgPool,
    approval: &serde_json::Map<String, Value>,
    approved: bool,
    actor: &str,
    reach: Option<&str>,
    remember: bool,
) -> sqlx::Result<Result<Option<String>, String>> {
    let scope = object(approval.get("scope").cloned());
    let reach = investigation_reach(reach);
    let field = |key: &str| scope.get(key).filter(|value| !value.is_null()).and_then(|value| js::to_string(Some(value))).unwrap_or_default();
    if approval.get("action").and_then(Value::as_str) == Some("investigate_target") {
        let target_id = field("targetId");
        let target: Option<(String, String)> = sqlx::query_as("select kind, name from investigation_targets where id = $1").bind(&target_id).fetch_optional(db).await?;
        let Some((kind, name)) = target else { return Ok(Err("The target no longer exists".into())) };
        // The control plane runs on no computer: its approval covers the project.
        let target_reach = if kind == "control_plane" || kind == "system" { "project" } else { reach.as_str() };
        if approved {
            sqlx::query("update investigation_targets set state = 'approved', reach = $2, approved_by = $3, approved_at = now(), revoked_at = null where id = $1")
                .bind(&target_id)
                .bind(target_reach)
                .bind(actor)
                .execute(db)
                .await?;
        } else {
            sqlx::query("update investigation_targets set state = 'declined' where id = $1").bind(&target_id).execute(db).await?;
        }
        let action = if approved { "investigation.target.approve" } else { "investigation.target.decline" };
        audit(db, action, "investigation_target", &target_id, &name, actor, json!({ "reach": target_reach })).await;
        return Ok(Ok(None));
    }
    if !remember || !approved {
        return Ok(Ok(None));
    }
    if scope.get("write") == Some(&Value::Bool(true)) {
        return Ok(Err("A write to a live system is approved once and never remembered".into()));
    }
    let prefix = scope.get("prefix").and_then(Value::as_str).unwrap_or_default().to_string();
    if prefix.is_empty() || parse_investigation_rule(&prefix).is_none() {
        return Ok(Err("This approval cannot be remembered".into()));
    }
    let workstream_id = approval.get("workstream_id").and_then(Value::as_str).unwrap_or_default();
    let project: Option<Option<String>> = sqlx::query_scalar("select project_id from workstreams where id = $1").bind(workstream_id).fetch_optional(db).await?;
    let Some(project_id) = project.flatten().filter(|id| !id.is_empty()) else { return Ok(Err("Unknown workstream".into())) };
    let runtime_id = Some(field("computerId")).filter(|id| !id.is_empty());
    let approval_id = approval.get("id").and_then(Value::as_str).unwrap_or_default();
    let id = new_id("irl");
    sqlx::query(
        "insert into investigation_rules (id, level, behavior, pattern, project_id, runtime_id, origin_runtime_id, source, created_by)
         values ($1, 'user', 'allow', $2, $3, $4, $5, $6, $7)",
    )
    .bind(&id)
    .bind(&prefix)
    .bind(&project_id)
    .bind(if reach == InvestigationReach::Computer { runtime_id.clone() } else { None })
    .bind(&runtime_id)
    .bind(approval_id)
    .bind(actor)
    .execute(db)
    .await?;
    audit(db, "investigation.rule.add", "investigation_rule", &id, &format!("allow {prefix}"), actor, json!({ "reach": reach.as_str(), "from": approval_id })).await;
    Ok(Ok(Some(prefix)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_paths_resolve_where_the_target_points() {
        let logs = vec!["/var/log/app/*.log".to_string()];
        assert_eq!(target_cwd(Some("/srv".into()), &logs, None), Some("/srv".into()));
        assert_eq!(target_cwd(None, &logs, Some("/data".into())), Some("/var/log/app".into()));
        assert_eq!(target_cwd(None, &["app.log".to_string()], Some("/data".into())), Some("/data".into()));
        assert_eq!(target_cwd(None, &[], None), None);
    }

    #[test]
    fn behavior_and_level_names_are_the_stored_ones() {
        assert_eq!(autopilot_contracts::investigate::InvestigationBehavior::Allow.as_str(), "allow");
        assert_eq!(InvestigationRuleLevel::Computer.as_str(), "computer");
    }
}
