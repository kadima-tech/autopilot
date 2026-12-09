//! A project's environment ledger, read and written through the plugin host.
//! Port of `EnvironmentService` (`environments.ts`) and
//! `RepositoryEnvironments` (`environment-repository.ts`): the inventory a
//! first read seeds, detection from each repository's forge, the state read
//! through each release flow (deployment records, a workflow's runs, the
//! newest tag, a branch head) as `forge.call`s, the production candidate and
//! its blockers, `environment.declare`, `detect` and `release`.
//!
//! When each repository was last detected and each environment's last reading
//! are this process's memory, as they were the TypeScript service's: a tab
//! refresh is not a forge read.
//!
//! A confirmed release that nothing blocks is carried out by the release
//! agent (`releases`), following the project's release runbook; without a
//! runbook the attempt is recorded as failed and nothing is sent.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use autopilot_contracts::commands::{CommandInput, EnvironmentDeclare, EnvironmentRelease};
use autopilot_contracts::environments::{
    environment_is_stale, release_confirmation_issue, short_commit, sort_releases, EnvironmentBlocker, EnvironmentBlockerKind, EnvironmentCandidateFeature,
    EnvironmentCheck, EnvironmentCheckState, EnvironmentConfidence, EnvironmentDetection, EnvironmentFlag, EnvironmentHealth, EnvironmentKind, EnvironmentLedger,
    EnvironmentReadFrom, EnvironmentReleaseFlow, EnvironmentRequirement, EnvironmentStateSource, EnvironmentStateView, EnvironmentView, ReleaseCandidateSource,
    ReleaseCandidateView, ReleaseConfirmationInput, ReleaseStatus, ReleaseView, ENVIRONMENT_STALE_AFTER_MS,
};
use autopilot_contracts::js;
use autopilot_contracts::stream::StreamHintKind;
use chrono::SubsecRound;
use serde::de::DeserializeOwned;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::db::{iso, node_row};
use crate::domain::commands::{done, refused};
use crate::domain::hosted_commands::Reach;
use crate::domain::releases;
use crate::domain::environment_detection::{detect_environments, tag_matches, DeploymentSignals, DetectedEnvironment};
use crate::domain::ids::new_id;
use crate::domain::project_tasks::list_project_task_views;
use crate::domain::providers::parse_repo_slug;
use crate::plugin_host::{Forge, PluginHost, Provider};

type Row = Map<String, Value>;
/// When an environment was read, and what it said.
type Reading = (Instant, Option<Row>);

pub const COMMANDS: &[&str] = &["environment.declare", "environment.detect", "environment.release"];

/// The provider that reads state through a repository's forge.
const REPOSITORY_PROVIDER: &str = "repository";
/// How long detection waits before it reads a repository's forge again.
const DETECTION_INTERVAL: Duration = Duration::from_secs(10 * 60);
/// A reading is reused this long, so opening the tab twice does not read the forge twice.
const READ_TTL: Duration = Duration::from_secs(60);
/// A forge that does not answer in this long leaves the last reading in place.
const READ_TIMEOUT: Duration = Duration::from_secs(12);
const EPOCH: &str = "1970-01-01T00:00:00.000Z";

/// When each repository was last read for environments.
static DETECTED_AT: LazyLock<Mutex<HashMap<String, Instant>>> = LazyLock::new(Default::default);
/// Each environment's last reading, by environment and flow.
static READINGS: LazyLock<Mutex<HashMap<String, Reading>>> = LazyLock::new(Default::default);

fn lock<T>(mutex: &'static Mutex<T>) -> std::sync::MutexGuard<'static, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// Now as JavaScript holds it: milliseconds.
fn now() -> chrono::DateTime<chrono::Utc> {
    chrono::Utc::now().trunc_subsecs(3)
}

/* ------------------------------------------------------------------ */
/* Reading stored and reported values as the TypeScript service did    */
/* ------------------------------------------------------------------ */

/// `String(value)`, or `fallback` for null and undefined.
fn text(value: Option<&Value>, fallback: &str) -> String {
    match value {
        None | Some(Value::Null) => fallback.to_string(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => js::to_string(Some(other)).unwrap_or_default(),
    }
}

/// `optionalText`: the trimmed text, or `None` when there is none.
fn optional_text(value: Option<&Value>) -> Option<String> {
    if value.is_none_or(Value::is_null) {
        return None;
    }
    let text = text(value, "");
    Some(js::trim(&text).to_string()).filter(|text| !text.is_empty())
}

/// `toIso`: a falsy value is none; a timestamp column already reads as ISO text.
fn to_iso(value: Option<&Value>) -> Option<String> {
    js::truthy(value).then(|| text(value, ""))
}

/// `parseJson`: JSON text parsed (an object when it is not JSON), anything else as it is.
fn parse_json(value: Option<&Value>) -> Value {
    match value {
        None | Some(Value::Null) => json!({}),
        Some(Value::String(text)) => serde_json::from_str(text).unwrap_or_else(|_| json!({})),
        Some(other) => other.clone(),
    }
}

fn enum_of<T: DeserializeOwned>(text: &str) -> Option<T> {
    serde_json::from_value(Value::String(text.to_string())).ok()
}

fn as_text<T: serde::Serialize>(value: &T) -> String {
    serde_json::to_value(value).ok().and_then(|value| value.as_str().map(str::to_string)).unwrap_or_default()
}

fn kind_of(value: Option<&Value>) -> EnvironmentKind {
    enum_of(&text(value, "custom")).unwrap_or(EnvironmentKind::Custom)
}

fn health_of(value: Option<&Value>) -> EnvironmentHealth {
    enum_of(&text(value, "unknown")).unwrap_or(EnvironmentHealth::Unknown)
}

fn check_state_of(value: Option<&Value>) -> EnvironmentCheckState {
    enum_of(&text(value, "unknown")).unwrap_or(EnvironmentCheckState::Unknown)
}

fn release_status_of(value: Option<&Value>) -> ReleaseStatus {
    enum_of(&text(value, "blocked")).unwrap_or(ReleaseStatus::Blocked)
}

/// `releaseFlowOf`: a stored or submitted release flow, or `None` when it names no way to read state.
fn release_flow_of(value: Option<&Value>) -> Option<EnvironmentReleaseFlow> {
    let data = match value {
        Some(Value::String(_)) => parse_json(value),
        Some(other) => other.clone(),
        None => Value::Null,
    };
    let row = data.as_object()?;
    let read_from: EnvironmentReadFrom = enum_of(&text(row.get("readFrom"), ""))?;
    Some(EnvironmentReleaseFlow {
        read_from,
        branch: optional_text(row.get("branch")),
        tag: optional_text(row.get("tag")),
        workflow: optional_text(row.get("workflow")),
        deployment: optional_text(row.get("deployment")),
    })
}

/// `releaseFlowIssue`: why a release flow cannot be read, if it cannot.
fn release_flow_issue(flow: &EnvironmentReleaseFlow) -> Option<&'static str> {
    match flow.read_from {
        EnvironmentReadFrom::Deployment if flow.deployment.is_none() => Some("Name the deployment environment to read deployed state from."),
        EnvironmentReadFrom::Workflow if flow.workflow.is_none() => Some("Name the CI workflow that deploys."),
        EnvironmentReadFrom::Tag if flow.tag.is_none() => Some("Give the tag or tag pattern that marks a release, for example v*."),
        EnvironmentReadFrom::Branch if flow.branch.is_none() => Some("Name the branch whose head is deployed."),
        _ => None,
    }
}

fn flow_json(flow: &EnvironmentReleaseFlow) -> Value {
    json!({ "branch": flow.branch, "tag": flow.tag, "workflow": flow.workflow, "deployment": flow.deployment, "readFrom": flow.read_from })
}

fn detection_of(value: Option<&Value>) -> Option<EnvironmentDetection> {
    let data = match value {
        Some(Value::String(_)) => parse_json(value),
        Some(other) => other.clone(),
        None => Value::Null,
    };
    let row = data.as_object()?;
    let confidence: EnvironmentConfidence = enum_of(&text(row.get("confidence"), ""))?;
    let evidence = match row.get("evidence") {
        Some(Value::Array(items)) => items.iter().map(|item| text(Some(item), "")).filter(|item| !item.is_empty()).collect(),
        _ => Vec::new(),
    };
    Some(EnvironmentDetection {
        confidence,
        source: text(row.get("source"), ""),
        evidence,
        detected_at: to_iso(row.get("detectedAt")).unwrap_or_else(|| EPOCH.into()),
    })
}

/// The rows of a JSON list, as `Array.isArray(value) ? value : parseJson(value)` reads them.
fn list(value: Option<&Value>) -> Vec<Value> {
    match value {
        Some(Value::Array(items)) => items.clone(),
        other => match parse_json(other) {
            Value::Array(items) => items,
            _ => Vec::new(),
        },
    }
}

/// `requirements`: each key once, with a label.
fn requirements(value: Option<&Value>) -> Vec<EnvironmentRequirement> {
    let mut seen = std::collections::HashSet::new();
    let mut out = Vec::new();
    for row in list(value) {
        let (Some(key), Some(label)) = (optional_text(row.get("key")), optional_text(row.get("label"))) else { continue };
        if seen.insert(key.clone()) {
            out.push(EnvironmentRequirement { key, label });
        }
    }
    out
}

fn checks(value: Option<&Value>) -> Vec<EnvironmentCheck> {
    list(value)
        .iter()
        .filter_map(|row| {
            Some(EnvironmentCheck {
                key: optional_text(row.get("key"))?,
                label: optional_text(row.get("label"))?,
                state: check_state_of(row.get("state")),
                detail: optional_text(row.get("detail")),
            })
        })
        .collect()
}

fn flags(value: Option<&Value>) -> Vec<EnvironmentFlag> {
    list(value)
        .iter()
        .filter_map(|row| {
            Some(EnvironmentFlag {
                key: optional_text(row.get("key"))?,
                label: optional_text(row.get("label"))?,
                enabled: row.get("enabled") == Some(&Value::Bool(true)),
            })
        })
        .collect()
}

#[derive(Debug, Clone)]
struct EnvironmentRecord {
    id: String,
    project_id: String,
    name: String,
    kind: EnvironmentKind,
    url: Option<String>,
    provider: String,
    protected: bool,
    derived: bool,
    repository_id: Option<String>,
    repository_name: Option<String>,
    release_flow: Option<EnvironmentReleaseFlow>,
    detection: Option<EnvironmentDetection>,
    sort_order: i64,
    required_checks: Vec<EnvironmentRequirement>,
    required_flags: Vec<EnvironmentRequirement>,
    created_at: String,
    updated_at: String,
}

fn record(row: &Row) -> EnvironmentRecord {
    let provider = text(row.get("provider"), "none");
    EnvironmentRecord {
        id: text(row.get("id"), ""),
        project_id: text(row.get("project_id"), ""),
        name: text(row.get("name"), ""),
        kind: kind_of(row.get("kind")),
        url: optional_text(row.get("url")),
        provider: if provider.is_empty() { "none".into() } else { provider },
        protected: row.get("protected") == Some(&Value::Bool(true)),
        derived: row.get("derived") == Some(&Value::Bool(true)),
        repository_id: optional_text(row.get("repository_id")),
        repository_name: optional_text(row.get("repository_name")),
        release_flow: release_flow_of(row.get("release_flow")),
        detection: detection_of(row.get("detection")),
        sort_order: js::to_number(row.get("sort_order").filter(|value| !value.is_null()).or(Some(&json!(0)))) as i64,
        required_checks: requirements(row.get("required_checks")),
        required_flags: requirements(row.get("required_flags")),
        created_at: to_iso(row.get("created_at")).unwrap_or_else(|| EPOCH.into()),
        updated_at: to_iso(row.get("updated_at")).unwrap_or_else(|| EPOCH.into()),
    }
}

fn unknown_state(detail: Option<String>) -> EnvironmentStateView {
    EnvironmentStateView {
        health: EnvironmentHealth::Unknown,
        version: None,
        commit: None,
        deployed_at: None,
        checked_at: None,
        source: EnvironmentStateSource::Unknown,
        stale: false,
        detail,
        checks: Vec::new(),
        flags: Vec::new(),
    }
}

/// `normalizeObservation`: a provider's observation or a stored row, in one shape.
struct Observation {
    health: EnvironmentHealth,
    version: Option<String>,
    commit: Option<String>,
    deployed_at: Option<String>,
    checked_at: String,
    detail: Option<String>,
    checks: Vec<EnvironmentCheck>,
    flags: Vec<EnvironmentFlag>,
}

fn either<'a>(data: &'a Row, first: &str, second: &str) -> Option<&'a Value> {
    data.get(first).filter(|value| !value.is_null()).or_else(|| data.get(second))
}

fn normalize_observation(data: &Row) -> Observation {
    Observation {
        health: health_of(data.get("health")),
        version: optional_text(data.get("version")),
        commit: optional_text(either(data, "commit", "commit_sha")),
        deployed_at: to_iso(either(data, "deployedAt", "deployed_at")),
        checked_at: to_iso(either(data, "checkedAt", "checked_at")).unwrap_or_else(|| iso(now())),
        detail: optional_text(data.get("detail")),
        checks: checks(data.get("checks")),
        flags: flags(data.get("flags")),
    }
}

fn state_from(observation: Observation, source: EnvironmentStateSource, detail: Option<String>) -> EnvironmentStateView {
    let stale = environment_is_stale(Some(&observation.checked_at), now().timestamp_millis() as f64, ENVIRONMENT_STALE_AFTER_MS);
    EnvironmentStateView {
        health: observation.health,
        version: observation.version,
        commit: observation.commit,
        deployed_at: observation.deployed_at,
        checked_at: Some(observation.checked_at),
        source,
        stale,
        detail: detail.or(observation.detail),
        checks: observation.checks,
        flags: observation.flags,
    }
}

/* ------------------------------------------------------------------ */
/* The repository provider: what a repository's forge says             */
/* ------------------------------------------------------------------ */

struct Repository {
    id: String,
    name: String,
    remote_url: Option<String>,
    default_branch: String,
    provider: Option<String>,
}

fn repository(row: &Row) -> Repository {
    let default_branch = text(row.get("default_branch").filter(|value| !value.is_null()), "main");
    Repository {
        id: text(row.get("id"), ""),
        name: text(row.get("name"), ""),
        remote_url: js::truthy(row.get("remote_url")).then(|| text(row.get("remote_url"), "")),
        default_branch: if default_branch.is_empty() { "main".into() } else { default_branch },
        provider: js::truthy(row.get("provider")).then(|| text(row.get("provider"), "")),
    }
}

/// The forge a repository's deployments are read from, and its `owner/name`; none when it cannot say.
fn source(host: &PluginHost, repo: &Repository) -> Option<(Forge, String)> {
    let remote_url = repo.remote_url.as_deref()?;
    let slug = parse_repo_slug(Some(remote_url))?;
    match host.provider_for_remote(Some(remote_url), repo.provider.as_deref()) {
        Provider::Forge(forge) if forge.deployments => Some((forge, slug)),
        _ => None,
    }
}

/// A forge call, given up on after `READ_TIMEOUT`.
async fn forge_read(host: &PluginHost, forge: &Forge, method: &str, args: Value) -> Result<Value, String> {
    match tokio::time::timeout(READ_TIMEOUT, host.forge_call(&forge.id, method, args)).await {
        Ok(answer) => answer.map_err(|error| error.message),
        Err(_) => Err("The forge did not answer in time.".into()),
    }
}

async fn repositories(db: &PgPool, project_id: &str) -> sqlx::Result<Vec<Repository>> {
    let rows = sqlx::query("select * from repos where project_id = $1 order by sort_order asc, created_at asc").bind(project_id).fetch_all(db).await?;
    Ok(rows.iter().map(|row| repository(&node_row(row))).collect())
}

/// What detection finds for one repository; empty when its forge cannot say.
async fn detect(host: &PluginHost, repo: &Repository) -> Result<Vec<DetectedEnvironment>, String> {
    let Some((forge, slug)) = source(host, repo) else { return Ok(Vec::new()) };
    let signals = forge_read(host, &forge, "deployments.signals", json!([slug, repo.default_branch])).await?;
    let signals: DeploymentSignals = serde_json::from_value(signals).map_err(|error| error.to_string())?;
    Ok(detect_environments(&signals))
}

/// The tag a deployment's ref names, when it names one rather than a branch or a sha.
fn version_of(git_ref: &str) -> Option<String> {
    static VERSION: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"^v?\d+\.\d+").unwrap());
    VERSION.is_match(git_ref).then(|| git_ref.to_string())
}

fn str_field<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn observation(fields: Value) -> Option<Row> {
    fields.as_object().cloned()
}

/// `fromDeployments`: the deployed identity and health from deployment records, newest first.
fn from_deployments(records: &[Value], checked_at: &str) -> Option<Row> {
    let live = records.iter().find(|record| str_field(record, "state") == Some("success"));
    let newest = records.first();
    let Some(live) = live else {
        let newest = newest?;
        let failed = str_field(newest, "state") == Some("failure");
        return observation(json!({
            "health": if failed { "down" } else { "unknown" },
            "checkedAt": checked_at,
            "detail": if failed {
                "The only recorded deployment failed, so nothing is known to be live."
            } else {
                "A deployment is recorded but has not succeeded yet."
            },
        }));
    };
    let newest_state = newest.and_then(|newest| str_field(newest, "state"));
    let failed = newest_state == Some("failure");
    let detail = if failed {
        json!("The newest deployment failed; the previous successful one is still live.")
    } else if newest_state == Some("pending") {
        json!("A newer deployment is in progress.")
    } else {
        Value::Null
    };
    observation(json!({
        "health": if failed { "degraded" } else { "healthy" },
        "version": version_of(str_field(live, "ref").unwrap_or_default()),
        "commit": live.get("sha"),
        "deployedAt": live.get("createdAt"),
        "checkedAt": checked_at,
        "detail": detail,
    }))
}

/// `fromRuns`: the deployed identity and health from workflow runs, newest first.
fn from_runs(runs: &[&Value], checked_at: &str) -> Option<Row> {
    let finished: Vec<&&Value> = runs.iter().filter(|run| matches!(str_field(run, "status"), Some("passed" | "failed"))).collect();
    let live = finished.iter().find(|run| str_field(run, "status") == Some("passed"));
    let newest = finished.first();
    let Some(live) = live else {
        newest?;
        return observation(json!({
            "health": "down",
            "checkedAt": checked_at,
            "detail": "The deploy workflow's runs have all failed, so nothing is known to be live.",
        }));
    };
    let failed = newest.is_some_and(|newest| str_field(newest, "status") == Some("failed"));
    observation(json!({
        "health": if failed { "degraded" } else { "healthy" },
        "version": null,
        "commit": live.get("sha"),
        "deployedAt": live.get("startedAt"),
        "checkedAt": checked_at,
        "detail": if failed { json!("The newest deploy run failed; the previous successful one is still live.") } else { Value::Null },
    }))
}

fn without_yaml(name: &str) -> &str {
    name.strip_suffix(".yml").or_else(|| name.strip_suffix(".yaml")).unwrap_or(name)
}

async fn read_flow(host: &PluginHost, forge: &Forge, slug: &str, repo: &Repository, flow: &EnvironmentReleaseFlow) -> Result<Option<Row>, String> {
    let checked_at = iso(now());
    match flow.read_from {
        EnvironmentReadFrom::Deployment => {
            let records = forge_read(host, forge, "deployments.deployments", json!([slug, flow.deployment])).await?;
            Ok(from_deployments(records.as_array().map(Vec::as_slice).unwrap_or_default(), &checked_at))
        }
        EnvironmentReadFrom::Workflow => {
            let Some(workflow) = flow.workflow.as_deref().filter(|_| forge.ci) else { return Ok(None) };
            let wanted = workflow.to_lowercase();
            let branch = flow.branch.clone().unwrap_or_else(|| repo.default_branch.clone());
            let runs = forge_read(host, forge, "ci.runs", json!([slug, branch, null])).await?;
            let matching: Vec<&Value> = runs
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .filter(|run| {
                    let name = str_field(run, "name").unwrap_or_default().to_lowercase();
                    name == wanted || without_yaml(&name) == without_yaml(&wanted)
                })
                .collect();
            Ok(from_runs(&matching, &checked_at))
        }
        EnvironmentReadFrom::Tag => {
            let tags = forge_read(host, forge, "deployments.tags", json!([slug])).await?;
            let latest = tags
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default()
                .iter()
                .find(|tag| tag_matches(flow.tag.as_deref(), str_field(tag, "name").unwrap_or_default()))
                .cloned();
            let Some(latest) = latest else { return Ok(None) };
            let name = str_field(&latest, "name").unwrap_or_default();
            Ok(observation(json!({
                "health": "unknown",
                "version": name,
                "commit": latest.get("sha"),
                "deployedAt": latest.get("date"),
                "checkedAt": checked_at,
                "detail": format!("Read from the newest release tag {name}. A tag does not say whether the deploy it triggered succeeded."),
            })))
        }
        EnvironmentReadFrom::Branch => {
            let branch = flow.branch.clone().unwrap_or_else(|| repo.default_branch.clone());
            let head = forge_read(host, forge, "deployments.branchHead", json!([slug, branch])).await?;
            if head.is_null() {
                return Ok(None);
            }
            Ok(observation(json!({
                "health": "unknown",
                "version": null,
                "commit": head.get("sha"),
                "deployedAt": head.get("date"),
                "checkedAt": checked_at,
                "detail": format!("Read from the head of {branch}. A branch head does not say whether it was deployed."),
            })))
        }
    }
}

fn reading_key(environment_id: &str, flow: &EnvironmentReleaseFlow) -> String {
    format!("{environment_id}:{}", flow_json(flow))
}

/// Drop an environment's reused readings, so the next read asks its provider again.
pub fn forget_readings(environment_id: &str) {
    let prefix = format!("{environment_id}:");
    lock(&READINGS).retain(|key, _| !key.starts_with(&prefix));
}

/// `RepositoryEnvironments.observe`: an environment's state through its release flow, reused for a minute.
async fn observe(db: &PgPool, host: &PluginHost, record: &EnvironmentRecord) -> Result<Option<Row>, String> {
    let (Some(flow), Some(repository_id)) = (&record.release_flow, &record.repository_id) else { return Ok(None) };
    let key = reading_key(&record.id, flow);
    if let Some((at, value)) = lock(&READINGS).get(&key) {
        if at.elapsed() < READ_TTL {
            return Ok(value.clone());
        }
    }
    let row = sqlx::query("select * from repos where id = $1").bind(repository_id).fetch_optional(db).await.map_err(|error| error.to_string())?;
    let Some(row) = row else { return Ok(None) };
    let repo = repository(&node_row(&row));
    let Some((forge, slug)) = source(host, &repo) else { return Ok(None) };
    let value = read_flow(host, &forge, &slug, &repo, flow).await?;
    lock(&READINGS).insert(key, (Instant::now(), value.clone()));
    Ok(value)
}

/* ------------------------------------------------------------------ */
/* The ledger                                                           */
/* ------------------------------------------------------------------ */

async fn rows(db: &PgPool, project_id: &str) -> sqlx::Result<Vec<EnvironmentRecord>> {
    let rows = sqlx::query(
        "select e.*, r.name as repository_name
           from project_environments e
           left join repos r on r.id = e.repository_id
          where e.project_id = $1
          order by e.sort_order asc, e.created_at asc, e.name asc",
    )
    .bind(project_id)
    .fetch_all(db)
    .await?;
    Ok(rows.iter().map(|row| record(&node_row(row))).collect())
}

/// `ensureInventory`: a project that never declared one gets a derived production and preview.
async fn ensure_inventory(db: &PgPool, project_id: &str) -> Result<Vec<EnvironmentRecord>> {
    if !crate::domain::projects::exists(db, project_id).await? {
        return Ok(Vec::new());
    }
    let existing = rows(db, project_id).await?;
    if !existing.is_empty() {
        return Ok(existing);
    }
    for (name, kind, protected, sort_order) in [("Production", "production", true, 0), ("Preview", "preview", false, 1)] {
        sqlx::query(
            "insert into project_environments (id, project_id, name, kind, provider, protected, derived, sort_order)
             values ($1, $2, $3, $4, 'none', $5, true, $6)
             on conflict (project_id, name) do nothing",
        )
        .bind(new_id("env"))
        .bind(project_id)
        .bind(name)
        .bind(kind)
        .bind(protected)
        .bind(sort_order)
        .execute(db)
        .await?;
    }
    Ok(rows(db, project_id).await?)
}

async fn next_sort_order(db: &PgPool, project_id: &str) -> sqlx::Result<i32> {
    sqlx::query_scalar("select (coalesce(max(sort_order), -1) + 1)::int from project_environments where project_id = $1").bind(project_id).fetch_one(db).await
}

/// `recordDetection`: whether a finding was recorded. A manually declared environment is never overwritten.
async fn record_detection(db: &PgPool, project_id: &str, repo: &Repository, several: bool, item: &DetectedEnvironment) -> Result<bool> {
    let detection = json!({ "confidence": item.confidence, "source": item.source, "evidence": item.evidence, "detectedAt": iso(now()) });
    let flow = flow_json(&item.flow);
    let kind = as_text(&item.kind);
    let own = sqlx::query(
        "select * from project_environments where project_id = $1 and repository_id = $2 and kind = $3
          order by sort_order asc limit 1",
    )
    .bind(project_id)
    .bind(&repo.id)
    .bind(&kind)
    .fetch_optional(db)
    .await?
    .map(|row| node_row(&row));
    if let Some(own) = own {
        if own.get("detection").is_none_or(Value::is_null) && own.get("derived") != Some(&Value::Bool(true)) {
            return Ok(false);
        }
        sqlx::query(
            "update project_environments
                set release_flow = $1::jsonb, detection = $2::jsonb, provider = $3,
                    url = coalesce(url, $4), derived = false, updated_at = now()
              where id = $5",
        )
        .bind(&flow)
        .bind(&detection)
        .bind(REPOSITORY_PROVIDER)
        .bind(&item.url)
        .bind(text(own.get("id"), ""))
        .execute(db)
        .await?;
        return Ok(true);
    }
    let placeholder: Option<String> = sqlx::query_scalar(
        "select id from project_environments
          where project_id = $1 and kind = $2 and repository_id is null and derived = true
            and provider = 'none' and detection is null
          order by sort_order asc limit 1",
    )
    .bind(project_id)
    .bind(&kind)
    .fetch_optional(db)
    .await?;
    let name = if several { format!("{} · {}", item.name, repo.name) } else { item.name.clone() };
    if let Some(placeholder) = placeholder {
        sqlx::query(
            "update project_environments
                set repository_id = $1, release_flow = $2::jsonb, detection = $3::jsonb, provider = $4,
                    url = coalesce(url, $5), derived = false, name = $6, updated_at = now()
              where id = $7",
        )
        .bind(&repo.id)
        .bind(&flow)
        .bind(&detection)
        .bind(REPOSITORY_PROVIDER)
        .bind(&item.url)
        .bind(&name)
        .bind(&placeholder)
        .execute(db)
        .await?;
        return Ok(true);
    }
    let order = next_sort_order(db, project_id).await?;
    sqlx::query(
        "insert into project_environments
           (id, project_id, name, kind, url, provider, protected, derived, repository_id,
            release_flow, detection, sort_order)
         values ($1, $2, $3, $4, $5, $6, $7, false, $8, $9::jsonb, $10::jsonb, $11)
         on conflict (project_id, name) do nothing",
    )
    .bind(new_id("env"))
    .bind(project_id)
    .bind(&name)
    .bind(&kind)
    .bind(&item.url)
    .bind(REPOSITORY_PROVIDER)
    .bind(item.kind == EnvironmentKind::Production)
    .bind(&repo.id)
    .bind(&flow)
    .bind(&detection)
    .bind(order)
    .execute(db)
    .await?;
    Ok(true)
}

/// `detectInventory`: look in each of the project's repositories for the
/// environments its CI and commits describe, and record what is found. A
/// forge that cannot answer leaves the inventory as it was and is asked again
/// on the next read; `force` skips the per-repository wait.
async fn detect_inventory(db: &PgPool, host: &PluginHost, project_id: &str, force: bool) -> Result<(usize, Vec<String>)> {
    let repos: Vec<Repository> = repositories(db, project_id).await?.into_iter().filter(|repo| repo.remote_url.is_some()).collect();
    let several = repos.len() > 1;
    let (mut detected, mut errors) = (0, Vec::new());
    for repo in &repos {
        {
            let mut detected_at = lock(&DETECTED_AT);
            if !force && detected_at.get(&repo.id).is_some_and(|at| at.elapsed() < DETECTION_INTERVAL) {
                continue;
            }
            detected_at.insert(repo.id.clone(), Instant::now());
        }
        let found = match detect(host, repo).await {
            Ok(found) => found,
            Err(error) => {
                lock(&DETECTED_AT).remove(&repo.id);
                errors.push(format!("{}: {error}", repo.name));
                continue;
            }
        };
        for item in &found {
            if record_detection(db, project_id, repo, several, item).await? {
                detected += 1;
            }
        }
    }
    Ok((detected, errors))
}

async fn store_observation(db: &PgPool, environment_id: &str, observation: &Observation) -> sqlx::Result<()> {
    sqlx::query(
        "insert into environment_observations
           (id, environment_id, health, version, commit_sha, deployed_at, checks, flags, detail, checked_at)
         values ($1, $2, $3, $4, $5, $6::timestamptz, $7::jsonb, $8::jsonb, $9, $10::timestamptz)",
    )
    .bind(new_id("obs"))
    .bind(environment_id)
    .bind(as_text(&observation.health))
    .bind(&observation.version)
    .bind(&observation.commit)
    .bind(&observation.deployed_at)
    .bind(json!(observation.checks))
    .bind(json!(observation.flags))
    .bind(&observation.detail)
    .bind(&observation.checked_at)
    .execute(db)
    .await?;
    Ok(())
}

/// `stateFor`: what the environment's provider reports, else the last reading, else unknown.
async fn state_for(db: &PgPool, host: &PluginHost, record: &EnvironmentRecord) -> Result<EnvironmentStateView> {
    let provider = record.provider == REPOSITORY_PROVIDER;
    let last = sqlx::query(
        "select * from environment_observations
          where environment_id = $1
          order by checked_at desc, created_at desc
          limit 1",
    )
    .bind(&record.id)
    .fetch_optional(db)
    .await?
    .map(|row| node_row(&row));
    if provider {
        let observed = match observe(db, host, record).await {
            Ok(Some(observed)) => {
                let normalized = normalize_observation(&observed);
                store_observation(db, &record.id, &normalized).await.map(|()| Some(normalized)).map_err(|error| error.to_string())
            }
            Ok(None) => Ok(None),
            Err(error) => Err(error),
        };
        match observed {
            Ok(Some(normalized)) => return Ok(state_from(normalized, EnvironmentStateSource::Provider, None)),
            Ok(None) => {}
            // A provider that cannot answer is not a healthy environment: the last reading, saying why it is the last one.
            Err(_) => {
                return Ok(match &last {
                    Some(last) => {
                        let detail = optional_text(last.get("detail"))
                            .unwrap_or_else(|| format!("The {} provider could not be reached. Showing the last reading.", record.provider));
                        state_from(normalize_observation(last), EnvironmentStateSource::LastKnown, Some(detail))
                    }
                    None => unknown_state(Some(format!("The {} provider could not be reached.", record.provider))),
                });
            }
        }
    }
    if let Some(last) = &last {
        return Ok(state_from(normalize_observation(last), EnvironmentStateSource::LastKnown, None));
    }
    Ok(unknown_state(Some(if provider {
        format!("The {} provider has not reported this environment yet.", record.provider)
    } else {
        "No state provider is connected for this environment.".into()
    })))
}

fn blockers_for(
    record: &EnvironmentRecord,
    state: &EnvironmentStateView,
    candidate: &ReleaseCandidateView,
    task_by_id: &HashMap<String, Value>,
    running: Option<&ReleaseView>,
) -> Vec<EnvironmentBlocker> {
    let blocker = |kind: EnvironmentBlockerKind, key: &str, label: String, detail: String| EnvironmentBlocker { kind, key: key.to_string(), label, detail };
    let mut blockers = Vec::new();
    if state.source == EnvironmentStateSource::Unknown {
        let detail = state.detail.clone().unwrap_or_else(|| "No provider has reported this environment. Connect one before releasing.".into());
        blockers.push(blocker(EnvironmentBlockerKind::State, "unknown", "Deployment state is unknown".into(), detail));
    } else if state.stale {
        let detail = format!("Last checked {}; a release needs a current reading.", state.checked_at.as_deref().unwrap_or("at an unknown time"));
        blockers.push(blocker(EnvironmentBlockerKind::State, "stale", "Deployment state is stale".into(), detail));
    }
    for required in &record.required_checks {
        let check = state.checks.iter().find(|entry| entry.key == required.key);
        if check.is_some_and(|check| check.state == EnvironmentCheckState::Passed) {
            continue;
        }
        let detail = match check {
            Some(check) => check.detail.clone().unwrap_or_else(|| format!("Reported as {}.", as_text(&check.state))),
            None => "The provider has not reported this check.".into(),
        };
        blockers.push(blocker(EnvironmentBlockerKind::Check, &required.key, format!("Check {} has not passed", required.label), detail));
    }
    for required in &record.required_flags {
        let flag = state.flags.iter().find(|entry| entry.key == required.key);
        if flag.is_some_and(|flag| flag.enabled) {
            continue;
        }
        let detail = if flag.is_some() { "Turn the flag on in the provider before releasing." } else { "The provider has not reported this flag." };
        blockers.push(blocker(EnvironmentBlockerKind::Flag, &required.key, format!("Feature flag {} is off", required.label), detail.into()));
    }
    if candidate.version.is_none() || candidate.commit.is_none() {
        blockers.push(blocker(
            EnvironmentBlockerKind::Candidate,
            "candidate",
            "No merged change is ready to release".into(),
            "Merge a change first; the production candidate is the newest unreleased merge.".into(),
        ));
    } else {
        for feature in &candidate.features {
            let task = task_by_id.get(&feature.id);
            if let Some(block) = task.and_then(|task| task.get("designBlock")).filter(|block| js::truthy(Some(block))) {
                let design = block.get("designTaskTitle").and_then(Value::as_str).unwrap_or("its design");
                let detail = match block.get("stage").filter(|stage| js::truthy(Some(stage))) {
                    Some(stage) => format!("The design is at {} and has not been approved.", text(Some(stage), "")),
                    None => "The design has not been approved.".into(),
                };
                blockers.push(blocker(EnvironmentBlockerKind::DependentFeature, &feature.id, format!("{} still depends on {design}", feature.title), detail));
                continue;
            }
            let status = task.and_then(|task| task.get("status")).filter(|status| !status.is_null()).map_or_else(|| feature.status.clone(), |status| text(Some(status), ""));
            if status != "done" {
                blockers.push(blocker(
                    EnvironmentBlockerKind::DependentFeature,
                    &feature.id,
                    format!("{} is not done", feature.title),
                    format!("The planning ticket is still {status}, so the feature cannot ship independently."),
                ));
            }
        }
    }
    if let Some(running) = running {
        blockers.push(blocker(
            EnvironmentBlockerKind::Release,
            &running.id,
            "A release is already running".into(),
            format!("Started by {}; wait for it to finish before releasing again.", running.triggered_by),
        ));
    }
    blockers
}

/// `mergedChanges`: the project's merged changes with their merge commit, newest first.
async fn merged_changes(db: &PgPool, project_id: &str, repository_id: Option<&str>) -> sqlx::Result<Vec<Row>> {
    let rows = sqlx::query(
        "select id, project_task_id, title, pr_status, updated_at
           from workstreams
          where project_id = $1 and pr_status is not null
            and ($2::text is null or repo_id is null or repo_id = $2)
          order by updated_at desc, id desc",
    )
    .bind(project_id)
    .bind(repository_id)
    .fetch_all(db)
    .await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let mut row = node_row(row);
            let change = parse_json(row.get("pr_status"));
            if change.get("merged") != Some(&Value::Bool(true)) {
                return None;
            }
            let commit = optional_text(change.get("mergeCommitSha"))?;
            row.insert("merge_commit_sha".into(), json!(commit));
            Some(row)
        })
        .collect())
}

fn no_candidate() -> ReleaseCandidateView {
    ReleaseCandidateView { version: None, commit: None, source: ReleaseCandidateSource::Unknown, detected_at: None, features: Vec::new() }
}

/// `candidate`: the newest merged change production does not have yet.
async fn candidate(db: &PgPool, project_id: &str, production: Option<&EnvironmentRecord>, state: Option<&EnvironmentStateView>) -> Result<ReleaseCandidateView> {
    let merged = merged_changes(db, project_id, production.and_then(|record| record.repository_id.as_deref())).await?;
    if merged.is_empty() {
        return Ok(no_candidate());
    }
    let successful = sqlx::query(
        "select finished_at, created_at from environment_releases
          where project_id = $1 and status = 'succeeded'
          order by finished_at desc nulls last, created_at desc
          limit 1",
    )
    .bind(project_id)
    .fetch_optional(db)
    .await?
    .map(|row| node_row(&row));
    let released = successful.as_ref().and_then(|row| to_iso(row.get("finished_at")).or_else(|| to_iso(row.get("created_at"))));
    let deployed = state.filter(|state| state.source != EnvironmentStateSource::Unknown);
    let deployed_commit = deployed.and_then(|state| state.commit.as_ref()).map(|commit| commit.to_lowercase());
    // A deployed commit that is one of our merges anchors exactly what production has; one that
    // is not (a direct push, a rollback target) can only be placed by when it was deployed.
    let anchor = deployed_commit.as_ref().and_then(|deployed| {
        merged.iter().find(|row| {
            let commit = text(row.get("merge_commit_sha"), "").to_lowercase();
            commit.starts_with(deployed.as_str()) || deployed.starts_with(&commit)
        })
    });
    let deployed_at = match anchor {
        Some(anchor) => to_iso(anchor.get("updated_at")),
        None => deployed.and_then(|state| state.deployed_at.clone()),
    };
    let mut marks: Vec<String> = [released, deployed_at].into_iter().flatten().filter(|at| !at.is_empty()).collect();
    marks.sort();
    let covered_at = marks.pop();
    let pending: Vec<&Row> = merged
        .iter()
        .filter(|row| covered_at.as_ref().is_none_or(|covered| to_iso(row.get("updated_at")).unwrap_or_default().as_str() > covered.as_str()))
        .collect();
    let Some(head) = pending.first() else { return Ok(no_candidate()) };
    let commit = optional_text(head.get("merge_commit_sha")).or_else(|| optional_text(head.get("commit")));
    let version = short_commit(commit.as_deref(), 7);
    let mut task_ids: Vec<String> = Vec::new();
    for id in pending.iter().filter_map(|row| optional_text(row.get("project_task_id"))) {
        if !task_ids.contains(&id) {
            task_ids.push(id);
        }
    }
    let tasks = if task_ids.is_empty() { Vec::new() } else { list_project_task_views(db, &[project_id.to_string()]).await? };
    let features = task_ids
        .into_iter()
        .map(|id| {
            let task = tasks.iter().find(|task| task.get("id").and_then(Value::as_str) == Some(id.as_str()));
            let field = |name: &str| task.and_then(|task| task.get(name)).filter(|value| !value.is_null()).map(|value| text(Some(value), ""));
            EnvironmentCandidateFeature { title: field("title").unwrap_or_else(|| format!("Task {id}")), status: field("status").unwrap_or_else(|| "unknown".into()), id }
        })
        .collect();
    Ok(ReleaseCandidateView { version, commit, source: ReleaseCandidateSource::Repository, detected_at: to_iso(head.get("updated_at")), features })
}

fn map_release(row: &Row) -> ReleaseView {
    let blockers = match parse_json(row.get("blockers")) {
        Value::Array(items) => items.into_iter().filter_map(|item| serde_json::from_value(item).ok()).collect(),
        _ => Vec::new(),
    };
    ReleaseView {
        id: text(row.get("id"), ""),
        environment_id: text(row.get("environment_id"), ""),
        environment_name: text(row.get("environment_name"), ""),
        version: text(row.get("version"), ""),
        commit: optional_text(row.get("commit_sha")),
        status: release_status_of(row.get("status")),
        triggered_by: text(row.get("triggered_by"), ""),
        message: text(row.get("message"), ""),
        blockers,
        workstream_id: optional_text(row.get("workstream_id")),
        steps: match parse_json(row.get("steps")) {
            Value::Array(items) => items.into_iter().filter_map(|item| serde_json::from_value(item).ok()).collect(),
            _ => Vec::new(),
        },
        failed_step: optional_text(row.get("failed_step")),
        created_at: to_iso(row.get("created_at")).unwrap_or_else(|| EPOCH.into()),
        finished_at: to_iso(row.get("finished_at")),
    }
}

async fn releases(db: &PgPool, project_id: &str) -> sqlx::Result<Vec<ReleaseView>> {
    let rows = sqlx::query(
        "select r.*, e.name as environment_name
           from environment_releases r
           join project_environments e on e.id = r.environment_id
          where r.project_id = $1
          order by r.created_at desc, r.id desc
          limit 20",
    )
    .bind(project_id)
    .fetch_all(db)
    .await?;
    let mut releases: Vec<ReleaseView> = rows.iter().map(|row| map_release(&node_row(row))).collect();
    sort_releases(&mut releases);
    Ok(releases)
}

/// `ledger`: the project's environments with their state, the production candidate and the releases.
pub async fn ledger(db: &PgPool, host: &PluginHost, project_id: &str) -> Result<EnvironmentLedger> {
    ensure_inventory(db, project_id).await?;
    detect_inventory(db, host, project_id, false).await?;
    releases::settle_abandoned(db, project_id).await?;
    let runbook = releases::runbook(db, project_id).await?.is_some();
    let records = rows(db, project_id).await?;
    let mut states = Vec::with_capacity(records.len());
    for record in &records {
        states.push(state_for(db, host, record).await?);
    }
    let production = records.iter().position(|record| record.kind == EnvironmentKind::Production);
    let candidate = candidate(db, project_id, production.map(|at| &records[at]), production.map(|at| &states[at])).await?;
    let tasks = if candidate.features.is_empty() { Vec::new() } else { list_project_task_views(db, &[project_id.to_string()]).await? };
    let task_by_id: HashMap<String, Value> = tasks.into_iter().filter_map(|task| Some((task.get("id")?.as_str()?.to_string(), task))).collect();
    let releases = releases(db, project_id).await?;
    let running = releases.iter().find(|release| release.status == ReleaseStatus::Running);
    let environments: Vec<EnvironmentView> = records
        .into_iter()
        .zip(states)
        .enumerate()
        .map(|(at, (record, state))| {
            let blockers = if Some(at) == production { blockers_for(&record, &state, &candidate, &task_by_id, running) } else { Vec::new() };
            EnvironmentView {
                id: record.id,
                project_id: record.project_id,
                name: record.name,
                kind: record.kind,
                url: record.url,
                provider: record.provider,
                protected: record.protected,
                derived: record.derived,
                repository_id: record.repository_id,
                repository_name: record.repository_name,
                release_flow: record.release_flow,
                detection: record.detection,
                sort_order: record.sort_order,
                required_checks: record.required_checks,
                required_flags: record.required_flags,
                state,
                blockers,
                created_at: record.created_at,
                updated_at: record.updated_at,
            }
        })
        .collect();
    let production = production.map(|at| environments[at].clone());
    Ok(EnvironmentLedger { project_id: project_id.to_string(), environments, production, candidate, releases, runbook })
}

/* ------------------------------------------------------------------ */
/* The commands                                                         */
/* ------------------------------------------------------------------ */

fn is_unique_violation(error: &sqlx::Error) -> bool {
    static UNIQUE: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)duplicate key|unique").unwrap());
    UNIQUE.is_match(&error.to_string())
}

/// `declare`. `payload` is the command as sent: a missing `repositoryId` or
/// `releaseFlow` keeps what is stored, where `null` clears it.
async fn declare(db: &PgPool, host: &PluginHost, input: &EnvironmentDeclare, payload: &Value) -> Result<Result<EnvironmentView, String>> {
    if !crate::domain::projects::exists(db, &input.project_id).await? {
        return Ok(Err("Unknown project.".into()));
    }
    ensure_inventory(db, &input.project_id).await?;
    let existing = match &input.environment_id {
        Some(id) => sqlx::query("select * from project_environments where id = $1 and project_id = $2")
            .bind(id)
            .bind(&input.project_id)
            .fetch_optional(db)
            .await?
            .map(|row| node_row(&row)),
        None => None,
    };
    if input.environment_id.is_some() && existing.is_none() {
        return Ok(Err("Unknown environment for this project.".into()));
    }
    let kind = input.kind;
    let protected = input.protected.unwrap_or_else(|| match &existing {
        Some(existing) => existing.get("protected") == Some(&Value::Bool(true)),
        None => kind == EnvironmentKind::Production,
    });
    let url = optional_text(input.url.as_ref().map(|url| json!(url)).as_ref());
    let required_checks = requirements(Some(&json!(input.required_checks)));
    let required_flags = requirements(Some(&json!(input.required_flags)));
    let sent = |key: &str| payload.get(key).is_some();
    let repository_id = if sent("repositoryId") {
        optional_text(input.repository_id.as_ref().map(|id| json!(id)).as_ref())
    } else {
        existing.as_ref().and_then(|existing| optional_text(existing.get("repository_id")))
    };
    if let Some(repository_id) = &repository_id {
        let known: Option<String> = sqlx::query_scalar("select id from repos where id = $1 and project_id = $2")
            .bind(repository_id)
            .bind(&input.project_id)
            .fetch_optional(db)
            .await?;
        if known.is_none() {
            return Ok(Err("Unknown application for this project.".into()));
        }
    }
    let flow = if sent("releaseFlow") {
        release_flow_of(payload.get("releaseFlow"))
    } else {
        existing.as_ref().and_then(|existing| release_flow_of(existing.get("release_flow")))
    };
    if flow.is_some() && repository_id.is_none() {
        return Ok(Err("Choose the application whose repository the release flow reads from.".into()));
    }
    if let Some(issue) = flow.as_ref().and_then(release_flow_issue) {
        return Ok(Err(issue.into()));
    }
    let configured = sent("releaseFlow") || sent("repositoryId");
    let provider = js::trim(&input.provider);
    let provider = if flow.is_some() && (provider.is_empty() || provider == "none") {
        REPOSITORY_PROVIDER.to_string()
    } else if provider.is_empty() {
        "none".into()
    } else {
        provider.to_string()
    };
    let flow_value = flow.as_ref().map(flow_json);
    let name = js::trim(&input.name).to_string();
    let kind_text = as_text(&kind);
    let written = match &existing {
        Some(existing) => {
            sqlx::query(
                "update project_environments
                    set name = $1, kind = $2, url = $3, provider = $4, protected = $5,
                        required_checks = $6::jsonb, required_flags = $7::jsonb,
                        repository_id = $8, release_flow = $9::jsonb,
                        detection = case when $10 then null else detection end,
                        derived = case when $10 then false else derived end,
                        updated_at = now()
                  where id = $11 and project_id = $12",
            )
            .bind(&name)
            .bind(&kind_text)
            .bind(&url)
            .bind(&provider)
            .bind(protected)
            .bind(json!(required_checks))
            .bind(json!(required_flags))
            .bind(&repository_id)
            .bind(&flow_value)
            .bind(configured)
            .bind(text(existing.get("id"), ""))
            .bind(&input.project_id)
            .execute(db)
            .await
        }
        None => {
            let order = next_sort_order(db, &input.project_id).await?;
            sqlx::query(
                "insert into project_environments
                   (id, project_id, name, kind, url, provider, protected, derived,
                    repository_id, release_flow, required_checks, required_flags, sort_order)
                 values ($1, $2, $3, $4, $5, $6, $7, false, $8, $9::jsonb, $10::jsonb, $11::jsonb, $12)",
            )
            .bind(new_id("env"))
            .bind(&input.project_id)
            .bind(&name)
            .bind(&kind_text)
            .bind(&url)
            .bind(&provider)
            .bind(protected)
            .bind(&repository_id)
            .bind(&flow_value)
            .bind(json!(required_checks))
            .bind(json!(required_flags))
            .bind(order)
            .execute(db)
            .await
        }
    };
    match written {
        Ok(_) => {}
        Err(error) if is_unique_violation(&error) => return Ok(Err("An environment with this name already exists on this project.".into())),
        Err(error) => return Err(error.into()),
    }
    let ledger = ledger(db, host, &input.project_id).await?;
    let wanted_id = existing.as_ref().map(|existing| text(existing.get("id"), ""));
    let environment = ledger.environments.into_iter().find(|env| match &wanted_id {
        Some(id) if input.environment_id.is_some() => env.id == *id,
        _ => env.name == name,
    });
    Ok(environment.ok_or_else(|| "The environment could not be read back.".to_string()))
}

/// Why a release did not happen, with the attempt it recorded and what blocked it, when there are.
struct ReleaseRefusal {
    error: String,
    release: Option<ReleaseView>,
    blockers: Option<Vec<EnvironmentBlocker>>,
}

fn refusal(error: impl Into<String>, blockers: Option<Vec<EnvironmentBlocker>>) -> ReleaseRefusal {
    ReleaseRefusal { error: error.into(), release: None, blockers }
}

/// What every record of one release attempt names.
struct Attempt<'a> {
    project_id: &'a str,
    environment_id: &'a str,
    version: &'a str,
    commit: Option<&'a str>,
    triggered_by: &'a str,
    confirmation: &'a str,
}

pub async fn release_by_id(db: &PgPool, id: &str) -> sqlx::Result<Option<ReleaseView>> {
    let row = sqlx::query(
        "select r.*, e.name as environment_name
           from environment_releases r
           join project_environments e on e.id = r.environment_id
          where r.id = $1",
    )
    .bind(id)
    .fetch_optional(db)
    .await?;
    Ok(row.map(|row| map_release(&node_row(&row))))
}

async fn insert_release(db: &PgPool, input: &Attempt<'_>, status: ReleaseStatus, message: &str, blockers: &[EnvironmentBlocker]) -> Result<ReleaseView> {
    let id = new_id("rel");
    let at = now();
    sqlx::query(
        "insert into environment_releases
           (id, project_id, environment_id, version, commit_sha, status, triggered_by,
            confirmation, message, blockers, created_at, started_at, finished_at)
         values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10::jsonb, $11, $12, $13)",
    )
    .bind(&id)
    .bind(input.project_id)
    .bind(input.environment_id)
    .bind(input.version)
    .bind(input.commit)
    .bind(as_text(&status))
    .bind(input.triggered_by)
    .bind(input.confirmation)
    .bind(message)
    .bind(json!(blockers))
    .bind(at)
    .bind(matches!(status, ReleaseStatus::Running | ReleaseStatus::Succeeded).then_some(at))
    .bind((status == ReleaseStatus::Blocked).then_some(at))
    .execute(db)
    .await?;
    release_by_id(db, &id).await?.ok_or_else(|| anyhow::anyhow!("The release record could not be read back."))
}

/// `release`: guard, record and start one production release. A blocked
/// attempt is recorded with its blockers; one nothing blocks is handed to
/// the release agent, and without a runbook it is recorded as failed. None
/// of them touches the last reading.
async fn release(reach: &Reach<'_>, input: &EnvironmentRelease, actor_id: &str) -> Result<Result<ReleaseView, ReleaseRefusal>> {
    let (db, host) = (reach.db, reach.host);
    let row = sqlx::query("select * from project_environments where id = $1 and project_id = $2")
        .bind(&input.environment_id)
        .bind(&input.project_id)
        .fetch_optional(db)
        .await?;
    let Some(row) = row else { return Ok(Err(refusal("Unknown environment for this project.", None))) };
    let environment = record(&node_row(&row));
    if environment.kind != EnvironmentKind::Production {
        return Ok(Err(refusal("Only a production environment can be released from this surface.", None)));
    }
    let ledger = ledger(db, host, &input.project_id).await?;
    let Some(view) = ledger.environments.iter().find(|env| env.id == environment.id) else {
        return Ok(Err(refusal("The environment could not be read back.", None)));
    };
    let blockers = view.blockers.clone();
    let (Some(version), Some(commit)) = (ledger.candidate.version.clone(), ledger.candidate.commit.clone()) else {
        return Ok(Err(refusal("There is no merged production candidate to release yet.", Some(blockers))));
    };
    if version != input.version {
        return Ok(Err(refusal(format!("The production candidate changed to {version}; review it again before releasing."), Some(blockers))));
    }
    if input.commit.as_deref().is_some_and(|wanted| !wanted.is_empty() && wanted != commit) {
        return Ok(Err(refusal("The production candidate's commit changed; review it again before releasing.", Some(blockers))));
    }
    let confirmation = release_confirmation_issue(&ReleaseConfirmationInput {
        environment_name: environment.name.clone(),
        version: version.clone(),
        confirm_environment: input.confirm_environment.clone(),
        confirm_version: input.confirm_version.clone(),
        confirmed: input.confirm,
    });
    if let Some(issue) = confirmation {
        return Ok(Err(refusal(issue, None)));
    }
    let confirmation = format!("{} / {}", input.confirm_environment, input.confirm_version);
    let attempt = Attempt {
        project_id: &input.project_id,
        environment_id: &environment.id,
        version: &input.version,
        commit: Some(&commit),
        triggered_by: actor_id,
        confirmation: &confirmation,
    };
    if !blockers.is_empty() {
        let labels: Vec<&str> = blockers.iter().map(|blocker| blocker.label.as_str()).collect();
        let message = format!("Release blocked: {}.", labels.join("; "));
        let release = insert_release(db, &attempt, ReleaseStatus::Blocked, &message, &blockers).await?;
        return Ok(Err(ReleaseRefusal { error: message, release: Some(release), blockers: Some(blockers) }));
    }
    let start = releases::StartInput {
        project_id: &input.project_id,
        environment_id: Some(&environment.id),
        actor_id,
        confirmation: &confirmation,
        version: Some(&input.version),
        commit: Some(&commit),
    };
    let error = match releases::start(reach, &start).await? {
        Ok(release) => return Ok(Ok(release)),
        Err(error) => error,
    };
    let running = insert_release(db, &attempt, ReleaseStatus::Running, "", &[]).await?;
    sqlx::query("update environment_releases set status = $1, message = $2, finished_at = $3 where id = $4")
        .bind("failed")
        .bind(&error)
        .bind(now())
        .bind(&running.id)
        .execute(db)
        .await?;
    let release = release_by_id(db, &running.id).await?;
    Ok(Err(ReleaseRefusal { error, release, blockers: None }))
}

async fn board_changed(db: &PgPool) -> Result<()> {
    let mut conn = db.acquire().await?;
    crate::stream::publish_hint(&mut conn, StreamHintKind::Board).await?;
    Ok(())
}

/// `environment.declare`, `detect` and `release`, answered as `CommandService` did.
pub async fn execute(reach: &Reach<'_>, command: &CommandInput, payload: Option<&Value>, actor_id: &str) -> Result<Value> {
    let (db, host) = (reach.db, reach.host);
    let payload = payload.cloned().unwrap_or(Value::Null);
    Ok(match command {
        CommandInput::EnvironmentDeclare(input) => match declare(db, host, input, &payload).await? {
            Ok(environment) => {
                board_changed(db).await?;
                done(json!({ "environment": environment }))
            }
            Err(error) => refused(error),
        },
        CommandInput::EnvironmentDetect(input) => {
            let (detected, errors) = detect_inventory(db, host, &input.project_id, true).await?;
            if detected == 0 && !errors.is_empty() {
                refused(errors.join(" "))
            } else {
                let ledger = ledger(db, host, &input.project_id).await?;
                done(json!({ "ledger": ledger, "detected": detected, "errors": errors }))
            }
        }
        CommandInput::EnvironmentRelease(input) => match release(reach, input, actor_id).await? {
            Ok(release) => {
                board_changed(db).await?;
                done(json!({ "release": release }))
            }
            Err(ReleaseRefusal { error, release: Some(release), blockers }) => {
                let mut result = json!({ "release": release });
                if let Some(blockers) = blockers {
                    result["blockers"] = json!(blockers);
                }
                json!({ "ok": false, "error": error, "result": result })
            }
            Err(ReleaseRefusal { error, .. }) => refused(error),
        },
        other => anyhow::bail!("{} is not an environment command", other.kind()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deployments_name_the_live_commit_and_the_newest_attempt() {
        let record = |state: &str, sha: &str, git_ref: &str| json!({ "state": state, "sha": sha, "ref": git_ref, "createdAt": "2026-01-01T00:00:00Z" });
        let live = from_deployments(&[record("failure", "b", "main"), record("success", "a", "v1.2.0")], "now").unwrap();
        assert_eq!(live["health"], "degraded");
        assert_eq!(live["version"], "v1.2.0");
        assert_eq!(live["commit"], "a");
        let failed = from_deployments(&[record("failure", "b", "main")], "now").unwrap();
        assert_eq!(failed["health"], "down");
        let pending = from_deployments(&[record("pending", "b", "main"), record("success", "a", "main")], "now").unwrap();
        assert_eq!(pending["detail"], "A newer deployment is in progress.");
        assert_eq!(pending["version"], Value::Null);
        assert!(from_deployments(&[], "now").is_none());
    }

    #[test]
    fn runs_name_the_last_passing_commit() {
        let run = |status: &str, sha: &str| json!({ "status": status, "sha": sha, "startedAt": "2026-01-01T00:00:00Z" });
        let (failed, passed, running) = (run("failed", "b"), run("passed", "a"), run("running", "c"));
        let reading = from_runs(&[&running, &failed, &passed], "now").unwrap();
        assert_eq!(reading["health"], "degraded");
        assert_eq!(reading["commit"], "a");
        assert_eq!(from_runs(&[&failed], "now").unwrap()["health"], "down");
        assert!(from_runs(&[&running], "now").is_none());
    }

    #[test]
    fn stored_values_read_as_the_typescript_service_read_them() {
        assert_eq!(release_flow_of(Some(&json!({ "readFrom": "tag", "tag": "  " }))).unwrap().tag, None);
        assert!(release_flow_of(Some(&json!({ "readFrom": "moon" }))).is_none());
        assert!(release_flow_of(Some(&json!("not json"))).is_none());
        let requirements = requirements(Some(&json!([{ "key": "a", "label": "A" }, { "key": "a", "label": "B" }, { "key": " ", "label": "C" }, "x"])));
        assert_eq!(requirements.len(), 1);
        assert_eq!(kind_of(Some(&json!("moon"))), EnvironmentKind::Custom);
        assert_eq!(to_iso(Some(&json!(""))), None);
    }
}
