mod ci;
#[cfg(test)]
mod tests;

use std::sync::LazyLock;
use std::time::Duration;

use anyhow::Result;
use autopilot_contracts::js;
use futures_util::future::BoxFuture;
use regex::Regex;
use serde_json::{json, Value};

use crate::auth::encode_uri_component;
use crate::domain::hosted_commands::Reach;
use crate::domain::providers::{exec_tool, file_paths, parse_repo_slug, push_branch, ref_path, remote_host, unified_patch, ComparedFile};
use crate::plugin_host::process::CallError;
use crate::plugin_host::Forge;
use crate::plugins::forge_review::{As, PostedReview};
use crate::plugins::native::{no_such_method, NativeForge, NativePlugin, WorkflowCall};

pub const GITLAB_PLUGIN_ID: &str = "autopilot.gitlab";
const NOT_AUTHENTICATED: &str = "GitLab is not authenticated";
const COMPARE_FILE_LIMIT: usize = 300;
/// GitLab lists 100 entries a page.
const TREE_PAGES: usize = 20;

pub struct GitLabPlugin;

impl NativePlugin for GitLabPlugin {
    fn id(&self) -> &'static str {
        GITLAB_PLUGIN_ID
    }

    fn workflow_event<'a>(&'a self, _reach: &'a Reach<'a>, call: WorkflowCall<'a>) -> BoxFuture<'a, Result<Value>> {
        Box::pin(async move { anyhow::bail!("No handler for {} on {}", call.event, call.agent) })
    }

    fn forges(&self) -> Vec<&'static dyn NativeForge> {
        vec![&GitLabForge]
    }
}

pub struct GitLabForge;

impl NativeForge for GitLabForge {
    fn descriptor(&self) -> Forge {
        Forge {
            id: "gitlab".into(),
            label: "GitLab".into(),
            remote_hosts_containing: vec!["gitlab".into()],
            ci: true,
            ci_label: Some("GitLab CI".into()),
            ci_default_target: true,
            change_noun: Some("merge request".into()),
            merged_state: Some("merged".into()),
            ..Forge::default()
        }
    }

    fn call<'a>(&'a self, _reach: &'a Reach<'a>, method: &'a str, args: Vec<Value>) -> BoxFuture<'a, Result<Value, CallError>> {
        Box::pin(async move {
            let api = GitLab { base: base_url(std::env::var("GITLAB_HOST").ok().as_deref()), token: token().await, http: &LiveHttp, now_ms: js::now_ms() };
            api.call(method, &args).await
        })
    }
}

fn base_url(host: Option<&str>) -> String {
    let host = host.unwrap_or("gitlab.com");
    if host.starts_with("http") {
        host.trim_end_matches('/').to_string()
    } else {
        format!("https://{host}")
    }
}

async fn token() -> Option<String> {
    for name in ["GITLAB_TOKEN", "GL_TOKEN"] {
        if let Some(token) = std::env::var(name).ok().filter(|token| !token.is_empty()) {
            return Some(token);
        }
    }
    static TOKEN: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)Token:\s*(\S+)").unwrap());
    let cli = exec_tool("glab", &["auth", "status", "--show-token"], Duration::from_secs(5), &[]).await;
    let found = [&cli.stdout, &cli.stderr].into_iter().find_map(|output| TOKEN.captures(output).map(|found| found[1].to_string()));
    found
}

pub struct Request {
    pub method: &'static str,
    pub url: String,
    pub token: String,
    pub body: Option<Value>,
}

pub struct Reply {
    pub status: u16,
    pub body: String,
}

impl Reply {
    fn ok(&self) -> bool {
        (200..300).contains(&self.status)
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.body).unwrap_or_else(|_| json!({}))
    }
}

pub trait Http: Sync {
    fn send<'a>(&'a self, request: Request) -> BoxFuture<'a, Result<Reply, String>>;
}

struct LiveHttp;

impl Http for LiveHttp {
    fn send<'a>(&'a self, request: Request) -> BoxFuture<'a, Result<Reply, String>> {
        Box::pin(async move {
            let method = reqwest::Method::from_bytes(request.method.as_bytes()).map_err(|err| err.to_string())?;
            let mut builder = crate::http::client().request(method, &request.url).header("private-token", &request.token);
            if let Some(body) = &request.body {
                builder = builder.header("content-type", "application/json").body(body.to_string());
            }
            let response = builder.send().await.map_err(|err| format!("fetch failed: {err}"))?;
            let status = response.status().as_u16();
            Ok(Reply { status, body: response.text().await.unwrap_or_default() })
        })
    }
}

fn refusal(payload: &Value, status: u16) -> String {
    ["message", "error"].iter().find_map(|key| js::to_string(payload.get(*key))).unwrap_or_else(|| format!("HTTP {status}"))
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn flag(value: &Value, key: &str) -> bool {
    value.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn or_null(value: Option<&Value>) -> Value {
    value.cloned().unwrap_or(Value::Null)
}

fn repo_slug(repo: &Value) -> String {
    parse_repo_slug(text(repo, "remoteUrl")).or_else(|| js::to_string(repo.get("slug"))).unwrap_or_default()
}

fn arg(args: &[Value], index: usize) -> &Value {
    args.get(index).unwrap_or(&Value::Null)
}

fn arg_text(args: &[Value], index: usize) -> String {
    js::to_string(args.get(index)).unwrap_or_default()
}

static DRAFT_PREFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^\s*(?:(?:draft|wip)\s*:|\[(?:draft|wip)\]|\((?:draft|wip)\))\s*").unwrap());

pub fn gitlab_draft(mr: &Value) -> bool {
    flag(mr, "draft") || flag(mr, "work_in_progress") || DRAFT_PREFIX.is_match(text(mr, "title").unwrap_or_default())
}

pub fn strip_draft_prefix(title: &str) -> String {
    let mut next = js::trim(title).to_string();
    while DRAFT_PREFIX.is_match(&next) {
        next = js::trim(&DRAFT_PREFIX.replace(&next, "")).to_string();
    }
    next
}

fn mergeable_state(mr: &Value, merged: bool) -> String {
    if merged {
        return "merged".into();
    }
    if gitlab_draft(mr) {
        return "draft".into();
    }
    let detailed = text(mr, "detailed_merge_status").unwrap_or_default().to_lowercase();
    let raw = text(mr, "merge_status").unwrap_or_default().to_lowercase();
    if flag(mr, "has_conflicts") || detailed == "conflict" || raw == "cannot_be_merged" {
        return "conflicting".into();
    }
    if detailed == "mergeable" || raw == "can_be_merged" {
        return "mergeable".into();
    }
    if ["unchecked", "checking", "cannot_be_merged_recheck"].contains(&raw.as_str()) {
        return "unknown".into();
    }
    [detailed, raw].into_iter().find(|status| !status.is_empty()).unwrap_or_else(|| "unknown".into())
}

fn diff_status(diff: &Value) -> &'static str {
    if flag(diff, "new_file") {
        "added"
    } else if flag(diff, "deleted_file") {
        "removed"
    } else if flag(diff, "renamed_file") {
        "renamed"
    } else {
        "modified"
    }
}

fn changed_lines(hunks: &str) -> (usize, usize) {
    let lines = || hunks.split('\n');
    let additions = lines().filter(|line| line.starts_with('+') && !line.starts_with("+++")).count();
    let deletions = lines().filter(|line| line.starts_with('-') && !line.starts_with("---")).count();
    (additions, deletions)
}

fn diff_path(diff: &Value) -> &str {
    text(diff, "new_path").or_else(|| text(diff, "old_path")).unwrap_or_default()
}

fn partial(diffs: &[Value]) -> bool {
    diffs.iter().any(|diff| flag(diff, "too_large") || flag(diff, "collapsed"))
}

fn comparison(diffs: &[Value], ahead_by: usize, commits: Vec<Value>, truncated: bool, url: String) -> Value {
    let files: Vec<Value> = diffs
        .iter()
        .map(|diff| {
            let (additions, deletions) = changed_lines(text(diff, "diff").unwrap_or_default());
            json!({ "path": diff_path(diff), "additions": additions, "deletions": deletions, "status": diff_status(diff) })
        })
        .collect();
    let compared: Vec<ComparedFile> = diffs
        .iter()
        .map(|diff| ComparedFile { path: diff_path(diff), previous_path: text(diff, "old_path"), status: diff_status(diff), hunks: text(diff, "diff").unwrap_or_default() })
        .collect();
    json!({ "aheadBy": ahead_by, "commits": commits, "truncated": truncated, "url": url, "files": files, "patch": unified_patch(&compared) })
}

pub struct GitLab<'a> {
    pub base: String,
    pub token: Option<String>,
    pub http: &'a dyn Http,
    pub now_ms: f64,
}

impl GitLab<'_> {
    pub async fn call(&self, method: &str, args: &[Value]) -> Result<Value, CallError> {
        let plain = |result: Result<Value, String>| result.map_err(CallError::new);
        match method {
            "detect" => Ok(self.detect().await),
            "push" => {
                let (repo_path, branch, remote_url) = (arg_text(args, 0), arg_text(args, 1), arg_text(args, 2));
                let target = js::to_string(args.get(3)).unwrap_or_else(|| branch.clone());
                push_branch(&repo_path, &branch, &remote_url, &target, &[]).await.map(|_| Value::Null).map_err(CallError::new)
            }
            "createChangeRequest" => plain(self.create_change_request(arg(args, 0)).await),
            "getChangeRequest" => plain(self.get_change_request(arg(args, 0), js::to_number(args.get(1))).await),
            "markChangeRequestReady" => plain(self.mark_ready(arg(args, 0)).await),
            "commentOnChangeRequest" => plain(self.comment(arg(args, 0)).await),
            "reviewChangeRequest" => plain(self.review(arg(args, 0)).await),
            "mergeChangeRequest" => plain(self.merge(arg(args, 0)).await),
            "closeChangeRequest" => plain(self.close(arg(args, 0)).await),
            "compare" => self.compare(&arg_text(args, 0), &arg_text(args, 1), &arg_text(args, 2)).await,
            "changeRequestDiff" => plain(self.change_request_diff(&arg_text(args, 0), js::to_number(args.get(1))).await),
            "files" => self.files(&arg_text(args, 0), &arg_text(args, 1)).await,
            "ci.defaultTarget" => Ok(Value::String(arg_text(args, 0))),
            "ci.head" => self.ci_head(&arg_text(args, 0), &arg_text(args, 1)).await,
            "ci.runs" => {
                let change = args.get(2).filter(|change| !change.is_null()).map(|change| js::to_number(Some(change)));
                self.ci_runs(&arg_text(args, 0), &arg_text(args, 1), change).await
            }
            "ci.commitRuns" => self.ci_commit_runs(&arg_text(args, 0), &arg_text(args, 1)).await,
            "ci.run" => self.ci_run(&arg_text(args, 0), &arg_text(args, 1)).await,
            _ => Err(no_such_method(method)),
        }
    }

    fn token(&self) -> Result<&str, String> {
        self.token.as_deref().ok_or_else(|| NOT_AUTHENTICATED.to_string())
    }

    fn api(&self, path: &str) -> String {
        format!("{}/api/v4{path}", self.base)
    }

    fn merge_request_url(&self, slug: &str, number: f64) -> String {
        self.api(&format!("/projects/{}/merge_requests/{}", encode_uri_component(slug), js::number(number)))
    }

    async fn send(&self, method: &'static str, url: String, body: Option<Value>) -> Result<Reply, String> {
        let token = self.token()?.to_string();
        self.http.send(Request { method, url, token, body }).await
    }

    async fn detect(&self) -> Value {
        let host = remote_host(Some(&self.base)).unwrap_or_else(|| self.base.clone());
        let status = |available: bool, account: Value, detail: String| {
            json!({ "id": "gitlab", "label": "GitLab", "host": host, "capabilities": { "push": true, "changeRequests": true }, "available": available, "account": account, "detail": detail })
        };
        if self.token.is_none() {
            return status(false, Value::Null, "no credentials — set GITLAB_TOKEN or run `glab auth login`".into());
        }
        match self.send("GET", self.api("/user"), None).await {
            Ok(reply) if reply.ok() => {
                let user = reply.json();
                let name = text(&user, "username").unwrap_or("unknown").to_string();
                status(true, json!(name), format!("authenticated as {name}"))
            }
            _ => status(false, Value::Null, format!("credentials rejected by {host}")),
        }
    }

    async fn open_merge_request_for(&self, slug: &str, head: &str) -> Option<Value> {
        let path = format!("/projects/{}/merge_requests?state=opened&source_branch={}", encode_uri_component(slug), encode_uri_component(head));
        let reply = self.send("GET", self.api(&path), None).await.ok()?;
        let merge_request = reply.ok().then(|| reply.json())?.as_array()?.first()?.clone();
        Some(json!({
            "number": js::number_value(js::to_number(merge_request.get("iid"))),
            "url": js::to_string(merge_request.get("web_url")).unwrap_or_default(),
            "state": js::to_string(merge_request.get("state")).unwrap_or_else(|| "opened".into()),
            "provider": "gitlab",
        }))
    }

    async fn create_change_request(&self, input: &Value) -> Result<Value, String> {
        let slug = repo_slug(&input["repo"]);
        if let Some(open) = self.open_merge_request_for(&slug, input["head"].as_str().unwrap_or_default()).await {
            return Ok(open);
        }
        let title = js::to_string(input.get("title")).unwrap_or_default();
        // GitLab has no draft boolean on create; the title prefix is the API.
        let title = if js::truthy(input.get("draft")) { format!("Draft: {title}") } else { title };
        let body = json!({
            "source_branch": or_null(input.get("head")),
            "target_branch": or_null(input.get("base")),
            "title": title,
            "description": or_null(input.get("body")),
            "remove_source_branch": false,
        });
        let reply = self.send("POST", self.api(&format!("/projects/{}/merge_requests", encode_uri_component(&slug))), Some(body)).await?;
        let payload = reply.json();
        if !reply.ok() {
            return Err(format!("GitLab refused the merge request: {}", refusal(&payload, reply.status)));
        }
        Ok(json!({
            "number": js::number_value(js::to_number(Some(payload.get("iid").unwrap_or(&json!(0))))),
            "url": js::to_string(payload.get("web_url")).unwrap_or_default(),
            "state": js::to_string(payload.get("state")).unwrap_or_else(|| "opened".into()),
            "provider": "gitlab",
        }))
    }

    async fn fetch_merge_request(&self, slug: &str, number: f64) -> Result<Value, String> {
        let reply = self.send("GET", self.merge_request_url(slug, number), None).await?;
        let payload = reply.json();
        if !reply.ok() {
            return Err(format!("GitLab could not read merge request !{}: {}", js::number(number), refusal(&payload, reply.status)));
        }
        Ok(payload)
    }

    async fn get_change_request(&self, repo: &Value, number: f64) -> Result<Value, String> {
        let mr = self.fetch_merge_request(&repo_slug(repo), number).await?;
        let merged = text(&mr, "state") == Some("merged");
        let mergeable = match text(&mr, "merge_status") {
            _ if merged => json!(true),
            Some("can_be_merged") => json!(true),
            Some("cannot_be_merged") => json!(false),
            _ => Value::Null,
        };
        Ok(json!({
            "provider": "gitlab",
            "number": js::number_value(mr.get("iid").filter(|iid| !iid.is_null()).map_or(number, |iid| js::to_number(Some(iid)))),
            "url": js::to_string(mr.get("web_url")).unwrap_or_default(),
            "state": js::to_string(mr.get("state")).unwrap_or_else(|| "unknown".into()),
            "merged": merged,
            "draft": gitlab_draft(&mr),
            "mergeable": mergeable,
            "mergeableState": mergeable_state(&mr, merged),
            "headBranch": or_null(mr.get("source_branch")),
            "headSha": or_null(mr.get("sha")),
            "baseSha": or_null(mr.pointer("/diff_refs/base_sha")),
            "mergeCommitSha": or_null(mr.get("merge_commit_sha")),
        }))
    }

    async fn mark_ready(&self, input: &Value) -> Result<Value, String> {
        let (repo, number) = (&input["repo"], js::to_number(input.get("number")));
        let slug = repo_slug(repo);
        let current = self.fetch_merge_request(&slug, number).await?;
        if !gitlab_draft(&current) {
            return self.get_change_request(repo, number).await;
        }
        let title = strip_draft_prefix(text(&current, "title").unwrap_or_default());
        if title.is_empty() {
            return Err(format!("GitLab merge request !{} has a draft title but no title to restore", js::number(number)));
        }
        let reply = self.send("PUT", self.merge_request_url(&slug, number), Some(json!({ "title": title }))).await?;
        if !reply.ok() {
            return Err(format!("GitLab refused to mark merge request !{} ready: {}", js::number(number), refusal(&reply.json(), reply.status)));
        }
        self.get_change_request(repo, number).await
    }

    async fn comment(&self, input: &Value) -> Result<Value, String> {
        let number = js::to_number(input.get("number"));
        let url = format!("{}/notes", self.merge_request_url(&repo_slug(&input["repo"]), number));
        let reply = self.send("POST", url, Some(json!({ "body": or_null(input.get("body")) }))).await?;
        if !reply.ok() {
            return Err(format!("GitLab refused to comment on merge request !{}: {}", js::number(number), refusal(&reply.json(), reply.status)));
        }
        Ok(Value::Null)
    }

    /// GitLab has no request for changes that every edition knows, so that is a note and the account's approval taken back.
    async fn review(&self, input: &Value) -> Result<Value, String> {
        let review = PostedReview::read(input);
        let url = self.merge_request_url(&repo_slug(&input["repo"]), review.number);
        let refused = |reply: &Reply| format!("GitLab refused the review of merge request !{}: {}", js::number(review.number), refusal(&reply.json(), reply.status));
        let read = self.send("GET", format!("{url}/approvals"), None).await?;
        if !read.ok() {
            return Err(refused(&read));
        }
        let mut approved = flag(&read.json(), "user_has_approved");
        let mut existed = approved;
        if approved != review.approves {
            let body = review.sha.as_ref().filter(|_| review.approves).map(|sha| json!({ "sha": sha }));
            let reply = self.send("POST", format!("{url}/{}", if review.approves { "approve" } else { "unapprove" }), body).await?;
            // An author who may not approve their own merge request is answered 401.
            let not_allowed = review.approves && matches!(reply.status, 401 | 403);
            if !reply.ok() && !not_allowed {
                return Err(refused(&reply));
            }
            approved = review.approves && reply.ok();
        }
        let posted = if approved { As::Review } else { As::Comment };
        if !approved || review.has_comments() {
            let notes = self.send("GET", format!("{url}/notes?sort=desc&order_by=created_at&per_page=100"), None).await?;
            if !notes.ok() {
                return Err(refused(&notes));
            }
            existed = review.among(notes.json().as_array().map(Vec::as_slice).unwrap_or_default()).is_some();
            if !existed {
                let reply = self.send("POST", format!("{url}/notes"), Some(json!({ "body": review.as_comment() }))).await?;
                if !reply.ok() {
                    return Err(refused(&reply));
                }
            }
        }
        Ok(review.answer(posted, existed))
    }

    async fn merge(&self, input: &Value) -> Result<Value, String> {
        let number = js::to_number(input.get("number"));
        let mut body = json!({ "should_remove_source_branch": false });
        if let Some(sha) = input.get("sha").filter(|sha| js::truthy(Some(sha))) {
            body["sha"] = sha.clone();
        }
        let url = format!("{}/merge", self.merge_request_url(&repo_slug(&input["repo"]), number));
        let reply = self.send("PUT", url, Some(body)).await?;
        let payload = reply.json();
        let state = text(&payload, "state").filter(|state| !state.is_empty());
        if !reply.ok() || state.is_some_and(|state| state != "merged" && state != "locked") {
            return Err(format!("GitLab refused to merge merge request !{}: {}", js::number(number), refusal(&payload, reply.status)));
        }
        let sha = payload.get("merge_commit_sha").filter(|sha| !sha.is_null()).or_else(|| payload.get("sha").filter(|sha| !sha.is_null()));
        Ok(json!({ "merged": true, "sha": or_null(sha), "message": if state == Some("merged") { "merged" } else { "merge accepted" } }))
    }

    async fn close(&self, input: &Value) -> Result<Value, String> {
        let (repo, number) = (&input["repo"], js::to_number(input.get("number")));
        let url = self.merge_request_url(&repo_slug(repo), number);
        let refused = |reply: &Reply| format!("GitLab refused to close merge request !{}: {}", js::number(number), refusal(&reply.json(), reply.status));
        if let Some(comment) = input.get("comment").filter(|comment| js::truthy(Some(comment))) {
            let reply = self.send("POST", format!("{url}/notes"), Some(json!({ "body": comment }))).await?;
            if !reply.ok() {
                return Err(refused(&reply));
            }
        }
        let reply = self.send("PUT", url, Some(json!({ "state_event": "close" }))).await?;
        if !reply.ok() {
            return Err(refused(&reply));
        }
        self.get_change_request(repo, number).await
    }

    async fn compare(&self, remote_url: &str, base: &str, head: &str) -> Result<Value, CallError> {
        let slug = parse_repo_slug(Some(remote_url)).ok_or_else(|| CallError::new(format!("Cannot parse the GitLab project from \"{remote_url}\"")))?;
        let query = url::form_urlencoded::Serializer::new(String::new()).append_pair("from", base).append_pair("to", head).finish();
        let url = self.api(&format!("/projects/{}/repository/compare?{query}", encode_uri_component(&slug)));
        let reply = self.send("GET", url, None).await.map_err(CallError::new)?;
        let payload = reply.json();
        if !reply.ok() {
            let message = format!("GitLab could not compare {base} with {head}: {}", refusal(&payload, reply.status));
            let name = (reply.status == 404).then(|| "ForgeRefNotFoundError".to_string());
            return Err(CallError { message, name, state: None });
        }
        let list = |key: &str| payload.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
        let (diffs, commits) = (list("diffs"), list("commits"));
        let listed: Vec<Value> = commits
            .iter()
            .rev()
            .map(|commit| json!({ "sha": js::to_string(commit.get("id")).unwrap_or_default(), "subject": js::to_string(commit.get("title")).unwrap_or_default() }))
            .collect();
        let truncated = js::truthy(payload.get("compare_timeout")) || partial(&diffs);
        let url = js::to_string(payload.get("web_url")).unwrap_or_else(|| format!("{}/{slug}/-/compare/{}...{}", self.base, ref_path(base), ref_path(head)));
        Ok(comparison(&diffs, commits.len(), listed, truncated, url))
    }

    async fn files(&self, remote_url: &str, branch: &str) -> Result<Value, CallError> {
        let slug = parse_repo_slug(Some(remote_url)).ok_or_else(|| CallError::new(format!("Cannot parse the GitLab project from \"{remote_url}\"")))?;
        let mut entries: Vec<Value> = Vec::new();
        for page in 1..=TREE_PAGES {
            let query = url::form_urlencoded::Serializer::new(String::new()).append_pair("ref", branch).finish();
            let url = self.api(&format!("/projects/{}/repository/tree?recursive=true&per_page=100&page={page}&{query}", encode_uri_component(&slug)));
            let reply = self.send("GET", url, None).await.map_err(CallError::new)?;
            let payload = reply.json();
            if !reply.ok() {
                return Err(CallError::new(format!("GitLab could not list the files of {branch}: {}", refusal(&payload, reply.status))));
            }
            let batch = payload.as_array().cloned().unwrap_or_default();
            let last = batch.len() < 100;
            entries.extend(batch);
            if last {
                break;
            }
        }
        Ok(file_paths(&Value::Array(entries)))
    }

    async fn change_request_diff(&self, remote_url: &str, number: f64) -> Result<Value, String> {
        let slug = parse_repo_slug(Some(remote_url)).ok_or_else(|| format!("Cannot parse the GitLab project from \"{remote_url}\""))?;
        let mut diffs: Vec<Value> = Vec::new();
        let mut page = 1;
        while diffs.len() < COMPARE_FILE_LIMIT {
            let url = format!("{}/diffs?per_page=100&page={page}", self.merge_request_url(&slug, number));
            let reply = self.send("GET", url, None).await?;
            let payload = reply.json();
            if !reply.ok() {
                let message = if payload.is_array() { format!("HTTP {}", reply.status) } else { refusal(&payload, reply.status) };
                return Err(format!("GitLab could not read merge request !{}: {message}", js::number(number)));
            }
            let batch = payload.as_array().cloned().unwrap_or_default();
            let short = batch.len() < 100;
            diffs.extend(batch);
            if short {
                break;
            }
            page += 1;
        }
        let truncated = diffs.len() >= COMPARE_FILE_LIMIT || partial(&diffs);
        Ok(comparison(&diffs, 0, Vec::new(), truncated, format!("{}/{slug}/-/merge_requests/{}", self.base, js::number(number))))
    }
}
