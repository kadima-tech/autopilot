//! The two-way sync between a repository's issues and a project's board, and
//! the claim before work starts (`syncGithubIntegration`, `claimGithubTask`).
//! A remote close or assignment moves a card but never starts an agent.

use anyhow::{anyhow, bail, Result};
use autopilot_contracts::js;
use serde_json::{json, Value};
use sqlx::PgPool;

use super::account::{mark_needs_reauthorization, resolve_credential, Connection, Env, GithubConfig, PROVIDER};
use super::api::{api_request, redact_secrets, Credential, GithubError, Http};
use crate::db::{node_row, stored_object};
use crate::domain::tracker_sync::{self, claim_result, decide, first_connection, local_values, optional, record_claim, record_sync_error, task_row, text, Decision, Failure, Row, Summary, Ticket};

const PAGE_SIZE: usize = 100;
const REMOTE_KEYS: [&str; 5] = ["title", "description", "state", "stateReason", "assigneeId"];

/// A GitHub user as a card records it; GitHub assigns by login, so the login is the id.
#[derive(Debug, Clone, PartialEq)]
pub struct User {
    pub login: String,
    pub name: Option<String>,
    pub email: Option<String>,
}

impl User {
    fn from(node: &Value) -> User {
        User {
            login: js::to_string(node.get("login")).unwrap_or_default(),
            name: node.get("name").and_then(Value::as_str).filter(|name| !js::trim(name).is_empty()).map(str::to_string),
            email: node.get("email").and_then(Value::as_str).map(str::to_string),
        }
    }

    fn display(&self) -> &str {
        self.name.as_deref().unwrap_or(&self.login)
    }

    fn json(&self) -> Value {
        json!({ "id": self.login, "login": self.login, "name": self.name, "email": self.email })
    }
}

/// An issue as the sync reads it (`GithubIssue`).
#[derive(Debug, Clone)]
pub struct Issue {
    pub id: String,
    pub number: i64,
    pub title: String,
    pub body: Option<String>,
    pub closed: bool,
    pub state_reason: Option<String>,
    pub url: String,
    pub updated_at: String,
    pub labels: Vec<String>,
    pub assignee: Option<User>,
    /// GitHub lists pull requests through the issues endpoint too.
    pub is_pull_request: bool,
    pub owner: String,
    pub repo: String,
    identifier: String,
}

impl Issue {
    fn from(node: &Value, owner: &str, repo: &str) -> Issue {
        let labels = node.get("labels").and_then(Value::as_array).into_iter().flatten().map(|label| label.as_str().map_or_else(|| js::to_string(label.get("name")).unwrap_or_default(), str::to_string)).filter(|label| !label.is_empty()).collect();
        let assignees: Vec<User> = node.get("assignees").and_then(Value::as_array).into_iter().flatten().map(User::from).collect();
        let number = js::to_number(node.get("number")) as i64;
        let id = [node.get("id"), node.get("number")].into_iter().flatten().find(|value| !value.is_null()).and_then(|value| js::to_string(Some(value))).unwrap_or_default();
        Issue {
            id,
            number,
            title: js::to_string(node.get("title")).unwrap_or_default(),
            body: node.get("body").and_then(Value::as_str).map(str::to_string),
            closed: node.get("state").and_then(Value::as_str) == Some("closed"),
            state_reason: node.get("state_reason").and_then(Value::as_str).map(str::to_string),
            url: [node.get("html_url"), node.get("url")].into_iter().flatten().find(|value| !value.is_null()).and_then(|value| js::to_string(Some(value))).unwrap_or_default(),
            updated_at: js::to_string(node.get("updated_at")).unwrap_or_default(),
            labels,
            assignee: node.get("assignee").filter(|assignee| js::truthy(Some(assignee))).map(User::from).or_else(|| assignees.first().cloned()),
            is_pull_request: js::truthy(node.get("pull_request")),
            owner: owner.to_string(),
            repo: repo.to_string(),
            identifier: format!("{owner}/{repo}#{number}"),
        }
    }

    fn state(&self) -> &'static str {
        if self.closed { "closed" } else { "open" }
    }

    fn state_type(&self) -> &'static str {
        match (self.closed, self.state_reason.as_deref()) {
            (false, _) => "open",
            (true, Some("not_planned")) => "cancelled",
            (true, _) => "completed",
        }
    }

    /// The fields a card keeps of it.
    fn ticket(&self) -> Ticket<'_> {
        Ticket {
            provider: PROVIDER,
            id: &self.id,
            identifier: &self.identifier,
            number: self.number as i32,
            url: &self.url,
            title: &self.title,
            body: self.body.as_deref().unwrap_or_default(),
            state_id: Some(self.state()),
            state_name: Some(if self.closed { "Closed" } else { "Open" }),
            state_type: Some(self.state_type()),
            updated_at: Some(self.updated_at.as_str()).filter(|at| !at.is_empty()),
            assignee: self.assignee.as_ref().map(|user| (user.login.as_str(), user.display(), user.email.as_deref())),
        }
    }

    /// GitHub's values a sync agreed (`SyncSnapshot.remote`).
    fn remote_values(&self) -> Value {
        json!({
            "title": self.title,
            "description": self.body.clone().unwrap_or_default(),
            "state": self.state(),
            "stateReason": self.state_reason,
            "assigneeId": self.assignee.as_ref().map(|user| user.login.clone()),
            "updatedAt": self.updated_at,
        })
    }

    fn snapshot(&self, local: Value, origin: &str) -> Value {
        tracker_sync::next_snapshot(PROVIDER, local, self.remote_values(), origin)
    }
}

/// `statusForGithubIssue`: open/closed is the only remote state. A closed
/// issue marked not planned is Cancelled, so abandoned work is not called
/// Done; an open one lands in Planned and moving the card advances it.
pub fn status_for_issue(closed: bool, state_reason: Option<&str>) -> &'static str {
    match (closed, state_reason) {
        (false, _) => "planned",
        (true, Some("not_planned")) => "cancelled",
        (true, _) => "done",
    }
}

/// `githubStateForStatus`: the remote state for a board column, and its reason when closed.
pub fn state_for_status(status: &str) -> (&'static str, Option<&'static str>) {
    match status {
        "done" => ("closed", Some("completed")),
        "cancelled" => ("closed", Some("not_planned")),
        _ => ("open", None),
    }
}

/// One repository's issues (`createGithubClient`).
pub struct Client<'a> {
    pub http: &'a dyn Http,
    pub credential: Credential,
    pub owner: String,
    pub repo: String,
}

impl Client<'_> {
    fn path(&self, rest: &str) -> String {
        format!("/repos/{}/{}{rest}", self.owner, self.repo)
    }

    async fn request(&self, path: &str, method: &'static str, body: Option<Value>) -> Result<Value, GithubError> {
        api_request(self.http, &self.credential, path, method, body.as_ref()).await
    }

    fn issue(&self, node: &Value) -> Issue {
        Issue::from(node, &self.owner, &self.repo)
    }

    pub async fn viewer(&self) -> Result<User, GithubError> {
        let node = self.request("/user", "GET", None).await?;
        if !js::truthy(node.get("login")) {
            return Err(GithubError::new("GitHub did not return the authenticated user"));
        }
        Ok(User::from(&node))
    }

    /// The newest issues first, up to `max`; whether the cap stopped the read.
    pub async fn issues(&self, max: usize) -> Result<(Vec<Issue>, bool), GithubError> {
        let mut issues = Vec::new();
        for page in 1.. {
            let nodes = self.request(&self.path(&format!("/issues?state=all&per_page={PAGE_SIZE}&page={page}&sort=updated&direction=desc")), "GET", None).await?;
            let list = nodes.as_array().cloned().unwrap_or_default();
            for node in &list {
                if issues.len() >= max {
                    return Ok((issues, true));
                }
                issues.push(self.issue(node));
            }
            if list.len() < PAGE_SIZE {
                break;
            }
            // A full page that exactly filled the cap may have a next page: report the cap.
            if issues.len() >= max {
                return Ok((issues, true));
            }
        }
        Ok((issues, false))
    }

    pub async fn update_issue(&self, number: i64, body: Value) -> Result<Issue, GithubError> {
        let node = self.request(&self.path(&format!("/issues/{number}")), "PATCH", Some(body)).await?;
        Ok(self.issue(&node))
    }

    pub async fn create_issue(&self, title: &str, body: &str, assignee: Option<&str>) -> Result<Issue, GithubError> {
        let mut payload = json!({ "title": title, "body": body });
        if let Some(assignee) = assignee {
            payload["assignees"] = json!([assignee]);
        }
        let node = self.request(&self.path("/issues"), "POST", Some(payload)).await?;
        Ok(self.issue(&node))
    }

    pub async fn claim_issue(&self, number: i64, login: &str) -> Result<Issue, GithubError> {
        let node = self.request(&self.path(&format!("/issues/{number}/assignees")), "POST", Some(json!({ "assignees": [login] }))).await?;
        Ok(self.issue(&node))
    }
}

/// A connection's client, once its credential is usable.
fn client<'a>(http: &'a dyn Http, config: &GithubConfig) -> Client<'a> {
    Client { http, credential: config.credential(), owner: config.owner.clone(), repo: config.repo.clone() }
}

fn connection(row: &Row) -> Connection {
    Connection { id: text(row, "id"), config: row.get("config").cloned().unwrap_or(Value::Null) }
}

/// The state (and reason) a card's column asks of its issue.
fn state_update(status: &str) -> Value {
    let (state, reason) = state_for_status(status);
    let mut update = json!({ "state": state });
    if state == "closed" {
        update["state_reason"] = json!(reason);
    }
    update
}

/// `syncGithubIntegration`: one connection's pass, its summary as the integration view counts it.
pub async fn sync_integration(db: &PgPool, http: &dyn Http, env: &Env, integration_id: &str, project_id: Option<&str>, max_issues: Option<usize>) -> Result<Value> {
    let row = task_row(db, "select * from project_integrations where id = $1", &[integration_id]).await?.ok_or_else(|| anyhow!("Unknown integration"))?;
    let owner_project = text(&row, "project_id");
    if project_id.is_some_and(|project| project != owner_project) {
        bail!("The integration does not belong to this project");
    }
    if text(&row, "provider") != PROVIDER {
        bail!("This integration is not a GitHub Issues connection");
    }
    if row.get("enabled") == Some(&Value::Bool(false)) {
        bail!("This GitHub Issues integration is disabled");
    }
    // Renew an expiring OAuth token first, or mark the row needs_reauth.
    let config = resolve_credential(db, Some(&connection(&row)), http, env, js::now_ms()).await?;
    if config.token.is_empty() {
        bail!("GitHub Issues is not configured: connect the project with GitHub OAuth, or set GITHUB_TOKEN.");
    }
    if config.owner.is_empty() || config.repo.is_empty() {
        bail!("GitHub Issues is not configured: add the repository as \"owner/name\".");
    }
    let client = client(http, &config);
    let mut summary = Summary { skipped: Some(0), ..Summary::default() };
    let mut auth_failure: Option<String> = None;

    let max = max_issues.unwrap_or(config.max_issues as usize);
    let (issues, truncated) = match client.issues(max).await {
        Ok(read) => read,
        Err(err) => {
            if err.auth {
                mark_needs_reauthorization(db, integration_id, &err.message).await?;
            }
            return Err(err.into());
        }
    };
    if truncated {
        summary.errors.push(format!("Stopped at the {max}-issue polling cap; raise maxIssues on the connection to read more."));
    }

    let local_rows: Vec<Row> = sqlx::query("select * from project_tasks where project_id = $1 and (external_source = 'github' or external_source is null) order by created_at asc").bind(&owner_project).fetch_all(db).await?.iter().map(node_row).collect();
    let find = |issue: &Issue| {
        let by = |key: &str, value: &str| local_rows.iter().rev().find(|task| optional(task, key).as_deref() == Some(value));
        by("external_id", &issue.id).or_else(|| by("external_identifier", &issue.identifier)).cloned()
    };
    let blocked: Vec<String> = config.exclude_labels.iter().map(|label| label.to_lowercase()).collect();

    for issue in &issues {
        // Pull requests are not tickets, and excluded labels are never cards.
        if issue.is_pull_request || issue.labels.iter().any(|label| blocked.contains(&label.to_lowercase())) {
            summary.skipped = summary.skipped.map(|skipped| skipped + 1);
            continue;
        }
        let remote_status = status_for_issue(issue.closed, issue.state_reason.as_deref());
        let ticket = issue.ticket();
        let existing = match find(issue) {
            Some(task) => task,
            None if !config.import_issues => {
                summary.unchanged += 1;
                continue;
            }
            None => {
                let imported = json!({
                    "provider": PROVIDER,
                    "issueId": issue.id,
                    "identifier": issue.identifier,
                    "number": issue.number,
                    "repository": { "owner": issue.owner, "repo": issue.repo },
                    "labels": issue.labels,
                    "stateReason": issue.state_reason,
                    "syncedAt": js::now_iso(),
                });
                match ticket.insert(db, &owner_project, remote_status, imported, issue.snapshot(ticket.local(remote_status), PROVIDER)).await {
                    Ok(()) => {
                        summary.imported += 1;
                        continue;
                    }
                    // A concurrent sync may have inserted the same issue: read it once instead of failing the pass.
                    Err(err) => match task_row(db, "select * from project_tasks where project_id = $1 and external_source = 'github' and external_id = $2", &[&owner_project, &issue.id]).await? {
                        Some(task) => task,
                        None => {
                            summary.errors.push(format!("{}: {err:#}", issue.identifier));
                            continue;
                        }
                    },
                }
            }
        };
        let id = text(&existing, "id");
        let snapshot = stored_object(existing.get("sync_state").cloned());
        let local_now = local_values(&existing);
        let (decision, conflict) = decide(&snapshot, &local_now, &issue.remote_values(), &REMOTE_KEYS, config.conflict_policy);
        if conflict {
            summary.conflicts += 1;
        }
        match decision {
            Decision::Push => {
                let mut update = state_update(&text(&existing, "status"));
                update["title"] = json!(text(&existing, "title"));
                update["body"] = json!(text(&existing, "objective"));
                // Assignees replace the whole list: only touch it when the card's assignment changed.
                let assignee = optional(&existing, "assignee_id");
                let agreed = snapshot.get("local").and_then(|local| local.get("assigneeId")).and_then(Value::as_str).map(str::to_string);
                if agreed != assignee {
                    update["assignees"] = json!(assignee.into_iter().collect::<Vec<_>>());
                }
                match client.update_issue(issue.number, update).await {
                    Ok(updated) => {
                        updated.ticket().record(db, &id, updated.snapshot(local_now, "local"), false).await?;
                        summary.pushed_to_remote += 1;
                    }
                    Err(err) => {
                        summary.errors.push(format!("{}: {}", issue.identifier, err.message));
                        if err.auth {
                            mark_needs_reauthorization(db, integration_id, &err.message).await?;
                            auth_failure = Some(err.message.clone());
                        }
                        record_sync_error(db, &id, &err.message).await?;
                    }
                }
            }
            Decision::Pull => {
                ticket.pull(db, &existing, remote_status, issue.snapshot(ticket.local(remote_status), PROVIDER)).await?;
                summary.updated_from_remote += 1;
            }
            Decision::Unchanged => {
                summary.unchanged += 1;
                ticket.refresh(db, &id).await?;
            }
        }
    }

    // Export the cards with no issue yet, when the connection opts in.
    if config.export_tasks {
        for task in local_rows.iter().filter(|task| !js::truthy(task.get("external_id"))) {
            let id = text(task, "id");
            let title = text(task, "title");
            let created = async {
                let created = client.create_issue(&title, &text(task, "objective"), optional(task, "assignee_id").as_deref()).await?;
                let update = state_update(&text(task, "status"));
                if update["state"] == "closed" { client.update_issue(created.number, update).await } else { Ok(created) }
            }
            .await;
            match created {
                Ok(settled) => {
                    settled.ticket().record(db, &id, settled.snapshot(local_values(task), "local"), true).await?;
                    summary.created_in_remote += 1;
                }
                Err(err) => {
                    summary.errors.push(format!("{title}: {}", err.message));
                    if err.auth {
                        mark_needs_reauthorization(db, integration_id, &err.message).await?;
                        auth_failure = Some(err.message.clone());
                    }
                    record_sync_error(db, &id, &err.message).await?;
                }
            }
        }
    }

    let failed = !summary.errors.is_empty();
    let message = auth_failure.clone().map(Value::String).unwrap_or_else(|| if failed { Value::String(redact_secrets(&summary.errors.iter().take(3).cloned().collect::<Vec<_>>().join("; "))) } else { Value::Null });
    let status = json!({
        "state": if failed { "error" } else { "ok" },
        "message": message,
        "stats": summary.stats(),
        "auth": if auth_failure.is_some() { "needs_reauth" } else { "connected" },
        "authMessage": auth_failure,
    });
    tracker_sync::set_status(db, PROVIDER, integration_id, status, true).await?;
    Ok(summary.json(PROVIDER, integration_id, &owner_project))
}

/// A connection's failed pass: secret-free, and a reconnect case when GitHub refused the credential.
fn failure(err: &anyhow::Error) -> Failure {
    let needs_reauth = err.downcast_ref::<GithubError>().is_some_and(|err| err.auth);
    Failure { message: redact_secrets(&format!("{err:#}")), needs_reauth }
}

/// `syncGithubProject`: every enabled GitHub Issues connection of a project (or the one named).
pub async fn sync_project(db: &PgPool, http: &dyn Http, env: &Env, project_id: &str, integration_id: Option<&str>) -> Result<Value> {
    tracker_sync::sync_project(db, PROVIDER, project_id, integration_id, |id| async move { sync_integration(db, http, env, &id, Some(project_id), None).await }, failure).await
}

/// `syncAllGithubIntegrations`: every enabled connection, for the background tick.
pub async fn sync_all(db: &PgPool, http: &dyn Http, env: &Env) -> Result<Value> {
    tracker_sync::sync_all(db, PROVIDER, |id, project_id| async move { sync_integration(db, http, env, &id, Some(&project_id), None).await }, failure).await
}

/// `claimGithubTask`: assign the issue before work starts. A card that is not
/// a GitHub issue has nothing to claim; a failed claim on one is reported so
/// the start can refuse.
pub async fn claim(db: &PgPool, http: &dyn Http, env: &Env, task_id: &str) -> Result<Value> {
    let Some(task) = task_row(db, "select * from project_tasks where id = $1", &[task_id]).await? else {
        return Ok(claim_result(false, false, false, None, None, Some("Unknown planning task".into())));
    };
    if text(&task, "external_source") != PROVIDER || !js::truthy(task.get("external_id")) {
        return Ok(claim_result(true, false, false, None, None, None));
    }
    let Some(integration) = first_connection(db, PROVIDER, &text(&task, "project_id")).await? else {
        let error = "This issue has no enabled GitHub Issues connection; work can still start, but it was not claimed in GitHub.";
        return Ok(claim_result(true, false, false, None, None, Some(error.into())));
    };
    let integration_id = text(&integration, "id");
    let refused = |error: String| Ok(claim_result(false, false, true, None, Some(&integration_id), Some(error)));
    let config = match resolve_credential(db, Some(&connection(&integration)), http, env, js::now_ms()).await {
        Ok(config) => config,
        Err(err) => {
            let message = redact_secrets(&err.message);
            if err.auth {
                mark_needs_reauthorization(db, &integration_id, &message).await?;
            }
            return refused(format!("Could not claim the GitHub issue: {message}"));
        }
    };
    if !config.configured() {
        return refused("GitHub Issues is not configured for this project; the issue could not be claimed.".into());
    }
    let number_in_identifier = regex::Regex::new(r"#(\d+)\s*$").unwrap().captures(&text(&task, "external_identifier")).map(|caps| caps[1].to_string());
    let number = task.get("external_number").filter(|number| !number.is_null()).map_or_else(|| js::to_number(Some(&json!(number_in_identifier.unwrap_or_else(|| "0".into())))), |number| js::to_number(Some(number)));
    if !number.is_finite() || number <= 0.0 {
        return refused("The GitHub issue number is missing from this task; re-sync the connection before starting work.".into());
    }
    let client = client(http, &config);
    let claimed = async {
        let login = match &config.assignee_login {
            Some(login) => login.clone(),
            None => client.viewer().await?.login,
        };
        if login.is_empty() {
            return Err(GithubError::new("GitHub did not return a login to claim the issue with"));
        }
        let issue = client.claim_issue(number as i64, &login).await?;
        Ok((login, issue))
    }
    .await;
    let (login, issue) = match claimed {
        Ok(claimed) => claimed,
        Err(err) => {
            let message = redact_secrets(&err.message);
            if err.auth {
                mark_needs_reauthorization(db, &integration_id, &message).await?;
            }
            record_sync_error(db, task_id, &message).await?;
            return refused(format!("Could not claim the GitHub issue: {message}"));
        }
    };
    let assignee = issue.assignee.clone().unwrap_or_else(|| User { login: login.clone(), name: Some(login.clone()), email: None });
    let fallback = json!({ "title": issue.title, "description": issue.body.clone().unwrap_or_default(), "state": issue.state(), "stateReason": issue.state_reason, "updatedAt": issue.updated_at });
    let remote_assignee = issue.assignee.as_ref().map_or(assignee.login.as_str(), |user| user.login.as_str());
    record_claim(db, PROVIDER, &task, (&assignee.login, assignee.display(), assignee.email.as_deref()), remote_assignee, fallback).await?;
    Ok(claim_result(true, true, true, Some(assignee.json()), Some(&integration_id), None))
}
