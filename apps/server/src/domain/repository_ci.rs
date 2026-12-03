//! A repository's live CI, read through whichever forge it is assigned to,
//! through the plugin host. Port of `RepositoryCi` (`repository-ci.ts`), its
//! store (`ci-store.ts`) and the recording of each reading
//! (`ciObserver`, `ci-observation.ts`). Nothing here names a provider, and
//! nothing here re-runs, cancels or merges.
//!
//! The TypeScript API keeps its copy for the CI watch (`CiWatch`, the
//! selector's summaries), which reads through its own copy of the forges.

use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use anyhow::Result;
use autopilot_contracts::js;
use futures_util::future::join_all;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::db::node_row;
use crate::domain::providers::parse_repo_slug;
use crate::domain::repository_freshness::record_repository_reading;
use crate::domain::store::append_workstream;
use crate::domain::views::parse_stored_change;
use crate::plugin_host::process::CallError;
use crate::plugin_host::{Forge, PluginHost, Provider};

const UNCONFIGURED: &str = "CI is not configured for this repository. Choose a provider and target in CI source.";
/// How long an answer that may still change is reused before the provider is asked again (`LIVE_MS`).
const LIVE: Duration = Duration::from_secs(15);
const STORE_ENTRIES: usize = 500;

/// Why there are no results: a provider's refusal (`CiError`, with its
/// `failure`) or anything else, which the route answers by its wording.
#[derive(Debug, Clone)]
pub struct CiFailure {
    pub message: String,
    pub failure: Option<String>,
}

impl CiFailure {
    fn plain(message: impl Into<String>) -> CiFailure {
        CiFailure { message: message.into(), failure: None }
    }
}

impl From<CallError> for CiFailure {
    fn from(error: CallError) -> CiFailure {
        let failure = error.state.filter(|_| error.name.as_deref() == Some("CiError"));
        CiFailure { message: error.message, failure }
    }
}

/// The answer a route sends, or why not.
pub type CiAnswer = std::result::Result<Value, CiFailure>;

struct Entry {
    at: Instant,
    value: Value,
    final_: bool,
    used: u64,
}

/// `Held`: entries by key, least recently used dropped past `STORE_ENTRIES`.
#[derive(Default)]
struct Held {
    entries: HashMap<String, Entry>,
    clock: u64,
}

impl Held {
    fn get(&mut self, key: &str) -> Option<Value> {
        self.clock += 1;
        let clock = self.clock;
        let entry = self.entries.get_mut(key)?;
        if !entry.final_ && entry.at.elapsed() >= LIVE {
            return None;
        }
        entry.used = clock;
        Some(entry.value.clone())
    }

    fn put(&mut self, key: String, value: Value, final_: bool) {
        self.clock += 1;
        self.entries.insert(key, Entry { at: Instant::now(), value, final_, used: self.clock });
        while self.entries.len() > STORE_ENTRIES {
            let Some(oldest) = self.entries.iter().min_by_key(|(_, entry)| entry.used).map(|(key, _)| key.clone()) else { break };
            self.entries.remove(&oldest);
        }
    }

    fn reopen(&mut self, key: &str) {
        if self.entries.get(key).is_some_and(|entry| entry.final_) {
            self.entries.remove(key);
        }
    }
}

/// `CiStore`: what is already held of CI, so a read asks the provider only for what it lacks.
#[derive(Default)]
struct CiStore {
    commits: Held,
    details: Held,
    heads: Held,
}

static STORE: LazyLock<Mutex<CiStore>> = LazyLock::new(Default::default);

fn store() -> std::sync::MutexGuard<'static, CiStore> {
    STORE.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn place_key(provider: &str, target: &str, id: &str) -> String {
    format!("{provider}\u{0}{target}\u{0}{id}")
}

fn status_of(run: &Value) -> &str {
    run.get("status").and_then(Value::as_str).unwrap_or_default()
}

/// `isFinal`: a status that will not change.
fn is_final(status: &str) -> bool {
    status != "running" && status != "pending"
}

/// `rollupStatus`: any failure fails it, then running, then pending.
fn rollup_status(checks: &[Value]) -> &'static str {
    let has = |status: &str| checks.iter().any(|check| status_of(check) == status);
    if has("failed") {
        "failed"
    } else if has("running") {
        "running"
    } else if has("pending") {
        "pending"
    } else if checks.is_empty() {
        "skipped"
    } else if has("passed") {
        "passed"
    } else if has("cancelled") {
        "cancelled"
    } else {
        "skipped"
    }
}

/// `mergeRuns`: each run once (the first list that has it wins), newest first.
fn merge_runs(lists: Vec<Vec<Value>>) -> Vec<Value> {
    let mut seen: Vec<Value> = Vec::new();
    for run in lists.into_iter().flatten() {
        let id = run.get("id").cloned();
        if !seen.iter().any(|known| known.get("id") == id.as_ref()) {
            seen.push(run);
        }
    }
    let started = |run: &Value| run.get("startedAt").and_then(Value::as_str).and_then(js::parse_date_ms).unwrap_or(0.0);
    let number = |run: &Value| js::to_string(run.get("id")).and_then(|id| js::trim(&id).parse::<f64>().ok());
    seen.sort_by(|a, b| {
        let by_start = started(b) - started(a);
        let by_id = match (number(b), number(a)) {
            (Some(b), Some(a)) => b - a,
            _ => 0.0,
        };
        let order = if by_start != 0.0 { by_start } else { by_id };
        order.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
    });
    seen
}

fn as_runs(value: Value) -> Vec<Value> {
    match value {
        Value::Array(runs) => runs,
        _ => Vec::new(),
    }
}

/// The head of the workstream's change request as the sync last stored it, or "".
fn stored_change_head(ws: &Map<String, Value>) -> String {
    parse_stored_change(ws.get("pr_status").cloned())
        .and_then(|change| change.get("headSha").and_then(Value::as_str).map(|sha| js::trim(sha).to_string()))
        .unwrap_or_default()
}

/// `workstreamCommits`: the change request's head and the pushed head, each once.
fn workstream_commits(ws: &Map<String, Value>, change_head: &str) -> Vec<String> {
    let pushed = ws.get("head_sha").and_then(Value::as_str).map(js::trim).unwrap_or_default();
    let mut commits: Vec<String> = Vec::new();
    for sha in [js::trim(change_head), pushed] {
        if !sha.is_empty() && !commits.iter().any(|known| known == sha) {
            commits.push(sha.to_string());
        }
    }
    commits
}

fn text<'a>(row: &'a Map<String, Value>, key: &str) -> Option<&'a str> {
    row.get(key).and_then(Value::as_str)
}

/// `repo.provider ?? null`.
fn explicit_provider(repo: &Map<String, Value>) -> Option<&str> {
    text(repo, "provider")
}

struct Chosen {
    forge: Forge,
    target: String,
    assigned: bool,
}

pub struct RepositoryCi<'a> {
    db: &'a PgPool,
    host: &'a PluginHost,
}

impl<'a> RepositoryCi<'a> {
    pub fn new(db: &'a PgPool, host: &'a PluginHost) -> RepositoryCi<'a> {
        RepositoryCi { db, host }
    }

    async fn workstream(&self, workstream_id: &str) -> Result<std::result::Result<(Map<String, Value>, Map<String, Value>), CiFailure>> {
        let ws = sqlx::query("select id, repo_id, branch, pr_number, pr_status, head_sha from workstreams where id = $1")
            .bind(workstream_id)
            .fetch_optional(self.db)
            .await?
            .map(|row| node_row(&row));
        let Some(ws) = ws else { return Ok(Err(CiFailure::plain("unknown workstream"))) };
        let repo = match text(&ws, "repo_id").filter(|id| !id.is_empty()) {
            Some(id) => sqlx::query("select * from repos where id = $1").bind(id).fetch_optional(self.db).await?.map(|row| node_row(&row)),
            None => None,
        };
        Ok(repo.map(|repo| (ws, repo)).ok_or_else(|| CiFailure::plain("This workstream has no repository.")))
    }

    /// `ci.defaultTarget?.(slug) ?? slug`.
    async fn default_target(&self, forge: &Forge, slug: &str) -> std::result::Result<String, CiFailure> {
        if !forge.ci_default_target {
            return Ok(slug.to_string());
        }
        let target = self.host.forge_call(&forge.id, "ci.defaultTarget", json!([slug])).await?;
        Ok(target.as_str().map_or_else(|| slug.to_string(), str::to_string))
    }

    fn ci_label(forge: &Forge) -> String {
        forge.ci_label.clone().unwrap_or_else(|| forge.label.clone())
    }

    /// The providers a repository's CI can be assigned to, with a starting target.
    async fn choices(&self, repo: &Map<String, Value>) -> std::result::Result<Vec<Value>, CiFailure> {
        let slug = parse_repo_slug(text(repo, "remote_url")).unwrap_or_default();
        let mut choices = Vec::new();
        for forge in self.host.forges().into_iter().filter(|forge| forge.ci) {
            let default_target = self.default_target(&forge, &slug).await?;
            choices.push(json!({ "id": forge.id, "label": Self::ci_label(&forge), "defaultTarget": default_target }));
        }
        Ok(choices)
    }

    /// The assigned provider and target, else the host's own.
    async fn resolve(&self, repo: &Map<String, Value>) -> std::result::Result<Option<Chosen>, CiFailure> {
        let remote_url = text(repo, "remote_url").filter(|url| !url.is_empty());
        let slug = parse_repo_slug(remote_url);
        if let (Some(provider), Some(target)) = (text(repo, "ci_provider").filter(|v| !v.is_empty()), text(repo, "ci_target").filter(|v| !v.is_empty())) {
            if let Some(forge) = self.host.provider(provider).as_ref().and_then(Provider::ci) {
                return Ok(Some(Chosen { forge: forge.clone(), target: target.to_string(), assigned: true }));
            }
        }
        let (Some(remote_url), Some(slug)) = (remote_url, slug) else { return Ok(None) };
        let hosting = self.host.provider_for_remote(Some(remote_url), explicit_provider(repo));
        let Some(forge) = hosting.ci() else { return Ok(None) };
        let target = self.default_target(forge, &slug).await?;
        Ok(Some(Chosen { forge: forge.clone(), target, assigned: false }))
    }

    /// The change request's head: as stored, else asked of the forge (held for a while); "" when it cannot answer.
    async fn change_head(&self, ws: &Map<String, Value>, repo: &Map<String, Value>, change: Option<&Value>) -> String {
        let stored = stored_change_head(ws);
        let remote_url = text(repo, "remote_url").filter(|url| !url.is_empty());
        let (Some(change), Some(remote_url), true) = (change, remote_url, stored.is_empty()) else { return stored };
        let Some(slug) = parse_repo_slug(Some(remote_url)) else { return String::new() };
        let Provider::Forge(forge) = self.host.provider_for_remote(Some(remote_url), explicit_provider(repo)) else { return String::new() };
        let key = place_key(&forge.id, &slug, &format!("change:{}", js::to_string(Some(change)).unwrap_or_default()));
        if let Some(held) = store().heads.get(&key) {
            return held.as_str().unwrap_or_default().to_string();
        }
        let read = self.host.forge_call(&forge.id, "getChangeRequest", json!([{ "slug": slug, "remoteUrl": remote_url }, change])).await;
        let head = match read {
            Ok(status) => status.get("headSha").and_then(Value::as_str).map(|sha| js::trim(sha).to_string()).unwrap_or_default(),
            Err(_) => return String::new(),
        };
        if !head.is_empty() {
            store().heads.put(key, json!(head), false);
        }
        head
    }

    /// `read`: through the repository's CI source, `ok` with what `read` returned or the state that says why there is none.
    async fn read<F, Fut>(&self, repo: &Map<String, Value>, read: F) -> std::result::Result<(Map<String, Value>, Option<Value>), CiFailure>
    where
        F: FnOnce(Forge, String) -> Fut,
        Fut: std::future::Future<Output = std::result::Result<Value, CiFailure>>,
    {
        let remote_url = text(repo, "remote_url").filter(|url| !url.is_empty());
        let host_label = remote_url.map(|url| self.host.provider_for_remote(Some(url), explicit_provider(repo)).label().to_string());
        let mut view = Map::new();
        view.insert("repository".into(), json!(js::to_string(repo.get("name")).unwrap_or_else(|| "null".into())));
        view.insert("host".into(), json!(host_label));
        view.insert("verifiedAt".into(), Value::Null);
        let Some(chosen) = self.resolve(repo).await? else {
            view.insert("state".into(), json!("unconfigured"));
            view.insert("source".into(), Value::Null);
            view.insert("message".into(), json!(UNCONFIGURED));
            return Ok((view, None));
        };
        view.insert(
            "source".into(),
            json!({ "provider": chosen.forge.id, "label": Self::ci_label(&chosen.forge), "target": chosen.target, "assigned": chosen.assigned }),
        );
        match read(chosen.forge, chosen.target).await {
            Ok(result) => {
                view.insert("state".into(), json!("ok"));
                view.insert("verifiedAt".into(), json!(js::now_iso()));
                view.insert("message".into(), Value::Null);
                Ok((view, Some(result)))
            }
            Err(failure) => {
                let state = match failure.failure.as_deref() {
                    Some("no_connection") => "connection_required",
                    Some("denied") => "denied",
                    _ => "error",
                };
                view.insert("state".into(), json!(state));
                view.insert("message".into(), json!(failure.message));
                Ok((view, None))
            }
        }
    }

    /// `view`: the runs of the workstream's branch and its change request, newest first.
    pub async fn view(&self, workstream_id: &str) -> Result<CiAnswer> {
        let (ws, repo) = match self.workstream(workstream_id).await? {
            Ok(found) => found,
            Err(failure) => return Ok(Err(failure)),
        };
        let branch = js::to_string(ws.get("branch")).unwrap_or_default();
        let change = ws.get("pr_number").filter(|number| !number.is_null()).cloned();
        let commits = workstream_commits(&ws, &self.change_head(&ws, &repo, change.as_ref()).await);
        let host = self.host;
        let read = self
            .read(&repo, |forge, target| {
                let (branch, commits, change) = (branch.clone(), commits.clone(), change.clone());
                async move {
                    // A workstream with no branch yet has no history of its own; asking for "" would answer every branch's.
                    if branch.is_empty() && commits.is_empty() {
                        return Ok(json!([]));
                    }
                    let history = if branch.is_empty() {
                        Vec::new()
                    } else {
                        as_runs(host.forge_call(&forge.id, "ci.runs", json!([target, branch, change])).await?)
                    };
                    {
                        let mut store = store();
                        for run in history.iter().filter(|run| !is_final(status_of(run))) {
                            store.details.reopen(&place_key(&forge.id, &target, &js::to_string(run.get("id")).unwrap_or_default()));
                            store.commits.reopen(&place_key(&forge.id, &target, &js::to_string(run.get("sha")).unwrap_or_default()));
                        }
                    }
                    let own = join_all(commits.iter().map(|sha| commit_runs(host, &forge.id, &target, sha))).await;
                    let mut lists = vec![history];
                    for runs in own {
                        lists.push(runs?);
                    }
                    Ok(Value::Array(merge_runs(lists)))
                }
            })
            .await;
        let (mut view, result) = match read {
            Ok(read) => read,
            Err(failure) => return Ok(Err(failure)),
        };
        let providers = match self.choices(&repo).await {
            Ok(providers) => providers,
            Err(failure) => return Ok(Err(failure)),
        };
        view.insert("providers".into(), json!(providers));
        view.insert("branch".into(), json!(branch));
        view.insert("change".into(), change.unwrap_or(Value::Null));
        view.insert("commits".into(), json!(commits));
        view.insert("runs".into(), result.unwrap_or_else(|| json!([])));
        self.observe(workstream_id, &view).await?;
        Ok(Ok(Value::Object(view)))
    }

    /// `remember` and `ciObserver`: record the reading, and a changed one as `ci.observed`.
    async fn observe(&self, workstream_id: &str, view: &Map<String, Value>) -> Result<()> {
        let runs = view.get("runs").and_then(Value::as_array).cloned().unwrap_or_default();
        let latest: Vec<Value> = match runs.first().and_then(|run| run.get("sha")).filter(|sha| js::truthy(Some(sha))) {
            Some(sha) => runs.iter().filter(|run| run.get("sha") == Some(sha)).cloned().collect(),
            None => Vec::new(),
        };
        let status = (!latest.is_empty()).then(|| rollup_status(&latest));
        let conclusion = status
            .and_then(|status| latest.iter().find(|run| status_of(run) == status && js::truthy(run.get("conclusion"))))
            .and_then(|run| run.get("conclusion").cloned())
            .unwrap_or(Value::Null);
        let state = view.get("state").and_then(Value::as_str).unwrap_or("error");
        let message = view.get("message").and_then(Value::as_str).filter(|message| !message.is_empty());
        let unanswered = matches!(state, "error" | "denied" | "connection_required");
        let error = unanswered.then(|| message.map_or_else(|| format!("CI could not be read ({state})"), str::to_string));
        record_repository_reading(self.db, workstream_id, "ci", error.as_deref()).await?;
        if state == "error" {
            return Ok(());
        }
        let before: Option<Value> = sqlx::query_scalar("select ci_status from workstreams where id = $1")
            .bind(workstream_id)
            .fetch_optional(self.db)
            .await?
            .flatten();
        let before = match before {
            Some(Value::String(text)) => serde_json::from_str(&text).ok(),
            other => other,
        };
        let status_value = status.map_or(Value::Null, |status| json!(status));
        let same = before.as_ref().filter(|before| !before.is_null() && js::truthy(Some(before))).is_some_and(|before| {
            before.get("state").and_then(Value::as_str) == Some(state)
                && before.get("status").cloned().unwrap_or(Value::Null) == status_value
                && before.get("conclusion").cloned().unwrap_or(Value::Null) == conclusion
        });
        if same {
            return Ok(());
        }
        let reading = json!({ "state": state, "status": status_value, "conclusion": conclusion, "verifiedAt": view.get("verifiedAt").cloned().unwrap_or(Value::Null) });
        let mut tx = self.db.begin().await?;
        append_workstream(&mut tx, workstream_id, &[("ci.observed", reading)], "system").await?;
        tx.commit().await?;
        if state == "ok" && status == Some("failed") {
            let _ = self.host.branch_ci_failed(workstream_id).await;
        }
        Ok(())
    }

    /// `run`: one run's jobs, steps and logs, through the repository's CI source.
    pub async fn run(&self, workstream_id: &str, run_id: &str) -> Result<CiAnswer> {
        let repo = match self.workstream(workstream_id).await? {
            Ok((_, repo)) => repo,
            Err(failure) => return Ok(Err(failure)),
        };
        let chosen = match self.resolve(&repo).await {
            Ok(Some(chosen)) => chosen,
            Ok(None) => return Ok(Err(CiFailure { message: "No CI source is assigned.".into(), failure: Some("refused".into()) })),
            Err(failure) => return Ok(Err(failure)),
        };
        let key = place_key(&chosen.forge.id, &chosen.target, run_id);
        if let Some(held) = store().details.get(&key) {
            return Ok(Ok(held));
        }
        let detail = match self.host.forge_call(&chosen.forge.id, "ci.run", json!([chosen.target, run_id])).await {
            Ok(detail) => detail,
            Err(error) => return Ok(Err(error.into())),
        };
        let final_ = is_final(detail.pointer("/run/status").and_then(Value::as_str).unwrap_or_default());
        store().details.put(key, detail.clone(), final_);
        Ok(Ok(detail))
    }

    /// `project`: the default branch's CI of every repository a project owns.
    pub async fn project(&self, project_id: &str) -> Result<CiAnswer> {
        let repos: Vec<Map<String, Value>> = sqlx::query("select * from repos where project_id = $1 order by created_at, name")
            .bind(project_id)
            .fetch_all(self.db)
            .await?
            .iter()
            .map(node_row)
            .collect();
        let host = self.host;
        let reads = join_all(repos.iter().map(|repo| async move {
            let branch = repo.get("default_branch").filter(|branch| !branch.is_null()).and_then(|branch| js::to_string(Some(branch))).unwrap_or_else(|| "main".into());
            let read = self
                .read(repo, |forge, target| {
                    let branch = branch.clone();
                    async move { Ok(host.forge_call(&forge.id, "ci.head", json!([target, branch])).await?) }
                })
                .await;
            read.map(|(mut view, scope)| {
                view.insert("repositoryId".into(), json!(js::to_string(repo.get("id")).unwrap_or_default()));
                view.insert("branch".into(), json!(branch));
                view.insert("scope".into(), scope.unwrap_or(Value::Null));
                Value::Object(view)
            })
        }))
        .await;
        Ok(reads.into_iter().collect::<std::result::Result<Vec<_>, _>>().map(|repositories| json!({ "repositories": repositories })))
    }

    /// `assign`: save where the repository's CI lives; no provider goes back to the code host's own.
    pub async fn assign(&self, workstream_id: &str, provider: Option<&str>, target: Option<&str>) -> Result<std::result::Result<(), CiFailure>> {
        let repo = match self.workstream(workstream_id).await? {
            Ok((_, repo)) => repo,
            Err(failure) => return Ok(Err(failure)),
        };
        *store() = CiStore::default();
        let repo_id = js::to_string(repo.get("id")).unwrap_or_default();
        let Some(provider) = provider.filter(|provider| !provider.is_empty()) else {
            sqlx::query("update repos set ci_provider = null, ci_target = null, updated_at = now() where id = $1").bind(&repo_id).execute(self.db).await?;
            return Ok(Ok(()));
        };
        if self.host.provider(provider).as_ref().and_then(Provider::ci).is_none() {
            return Ok(Err(CiFailure::plain("That provider does not report CI.")));
        }
        let trimmed = js::trim(target.unwrap_or_default());
        if trimmed.is_empty() {
            return Ok(Err(CiFailure::plain("Enter the CI target for that provider.")));
        }
        sqlx::query("update repos set ci_provider = $2, ci_target = $3, updated_at = now() where id = $1")
            .bind(&repo_id)
            .bind(provider)
            .bind(trimmed)
            .execute(self.db)
            .await?;
        Ok(Ok(()))
    }
}

/// `CiStore.commitRuns`: every run of `sha`, held or read. A commit with no runs yet is not final: its CI may not have started.
async fn commit_runs(host: &PluginHost, forge: &str, target: &str, sha: &str) -> std::result::Result<Vec<Value>, CiFailure> {
    let key = place_key(forge, target, sha);
    if let Some(held) = store().commits.get(&key) {
        return Ok(as_runs(held));
    }
    let runs = as_runs(host.forge_call(forge, "ci.commitRuns", json!([target, sha])).await?);
    let final_ = !runs.is_empty() && runs.iter().all(|run| is_final(status_of(run)));
    store().commits.put(key, json!(runs), final_);
    Ok(runs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(id: &str, sha: &str, status: &str, started: Option<&str>) -> Value {
        json!({ "id": id, "sha": sha, "status": status, "startedAt": started })
    }

    #[test]
    fn runs_merge_once_each_newest_first() {
        let merged = merge_runs(vec![
            vec![run("2", "a", "passed", Some("2024-01-02T00:00:00Z")), run("1", "a", "failed", Some("2024-01-01T00:00:00Z"))],
            vec![run("2", "a", "failed", None), run("3", "b", "passed", None), run("4", "b", "passed", None)],
        ]);
        let ids: Vec<&str> = merged.iter().map(|run| run["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["2", "1", "4", "3"]);
        assert_eq!(merged[0]["status"], "passed", "the first list that has a run wins");
    }

    #[test]
    fn a_rollup_names_the_worst_status() {
        assert_eq!(rollup_status(&[]), "skipped");
        assert_eq!(rollup_status(&[run("1", "a", "passed", None), run("2", "a", "running", None)]), "running");
        assert_eq!(rollup_status(&[run("1", "a", "pending", None), run("2", "a", "failed", None)]), "failed");
        assert_eq!(rollup_status(&[run("1", "a", "cancelled", None), run("2", "a", "skipped", None)]), "cancelled");
    }
}
