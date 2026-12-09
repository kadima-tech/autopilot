//! Deployments, releases, tags and workflows (`DeploymentSource`), read with
//! the token the forge holds. A read that may legitimately find nothing (a
//! repository without environments) answers empty rather than failing.

use autopilot_contracts::js;
use futures_util::future::join_all;
use serde_json::{json, Value};

use super::api::Reply;
use super::forge::GitHub;
use crate::auth::encode_uri_component;
use crate::domain::environment_detection::hosting_for;
use crate::plugin_host::process::CallError;

/// Tags whose commit date is looked up; GitHub lists tags unordered by date.
const TAGS_READ: usize = 20;
const WORKFLOWS_READ: usize = 12;
const DEPLOYMENTS_READ: usize = 30;
const DEPLOYMENT_STATUS_READS: usize = 6;
const RAW: &str = "application/vnd.github.raw+json";

/// `githubDeploymentState`: a deployment's state is the newest status it has; with none it is still pending.
pub fn deployment_state(status: Option<&str>) -> &'static str {
    match status {
        Some("success") => "success",
        Some("failure" | "error") => "failure",
        Some("inactive") => "inactive",
        _ => "pending",
    }
}

fn text<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

fn rows(value: Value) -> Vec<Value> {
    match value {
        Value::Array(rows) => rows,
        _ => Vec::new(),
    }
}

fn names(rows: &[Value]) -> Vec<String> {
    rows.iter().filter_map(|row| text(row, "name")).filter(|name| !name.is_empty()).map(str::to_string).collect()
}

impl GitHub<'_> {
    async fn deployment_get(&self, path: &str, accept: &str) -> Result<Reply, CallError> {
        let Some(token) = self.token().await else { return Err(CallError::new("GitHub is not connected. Connect it in Provider connections.")) };
        let request = self.request(&token, "GET", path, None).header("accept", accept);
        self.http.send(request).await.map_err(|err| CallError::new(format!("GitHub could not be reached: {err}")))
    }

    /// A read that may legitimately answer "nothing here": a 404 (or 403) is `fallback`.
    async fn optional(&self, path: String, fallback: Value) -> Result<Value, CallError> {
        let reply = self.deployment_get(&path, "application/vnd.github+json").await?;
        match reply.status {
            404 | 403 => Ok(fallback),
            401 => Err(CallError::new("GitHub rejected the connection. Reconnect it in Provider connections.")),
            _ if !reply.ok() => Err(CallError::new(format!("GitHub answered HTTP {}.", reply.status))),
            _ => serde_json::from_str(&reply.body).map_err(|err| CallError::new(err.to_string())),
        }
    }

    async fn commit_date(&self, target: &str, sha: &str) -> Option<String> {
        let body = self.optional(format!("/repos/{target}/commits/{}", encode_uri_component(sha)), Value::Null).await.ok()?;
        let date = [body.pointer("/commit/committer/date"), body.pointer("/commit/author/date")].into_iter().flatten().find_map(Value::as_str).map(str::to_string);
        date
    }

    pub(super) async fn deployments(&self, target: &str, environment: Option<&str>) -> Result<Value, CallError> {
        let query = environment.filter(|environment| !environment.is_empty()).map(|environment| format!("&environment={}", encode_uri_component(environment))).unwrap_or_default();
        let listed = rows(self.optional(format!("/repos/{target}/deployments?per_page={DEPLOYMENTS_READ}{query}"), json!([])).await?);
        let mut records = Vec::new();
        // A deployment's state lives on its statuses; the newest few are enough to name each environment's current state.
        for (ix, row) in listed.iter().enumerate() {
            let (Some(sha), Some(environment)) = (text(row, "sha").filter(|sha| !sha.is_empty()), text(row, "environment").filter(|environment| !environment.is_empty())) else { continue };
            let mut state = "pending";
            let mut url = Value::Null;
            if let Some(id) = row.get("id").filter(|id| ix < DEPLOYMENT_STATUS_READS && !id.is_null()) {
                let statuses = rows(self.optional(format!("/repos/{target}/deployments/{}/statuses?per_page=1", js::to_string(Some(id)).unwrap_or_default()), json!([])).await.unwrap_or_default());
                let newest = statuses.first().cloned().unwrap_or(Value::Null);
                state = deployment_state(text(&newest, "state"));
                url = [newest.get("environment_url"), newest.get("target_url")].into_iter().flatten().find(|url| !url.is_null()).cloned().unwrap_or(Value::Null);
            }
            records.push(json!({
                "environment": environment,
                "sha": sha,
                "ref": text(row, "ref").unwrap_or_default(),
                "state": state,
                "createdAt": text(row, "created_at").map_or_else(|| js::iso_from_ms(0.0), str::to_string),
                "url": url,
            }));
        }
        Ok(Value::Array(records))
    }

    pub(super) async fn tags(&self, target: &str) -> Result<Value, CallError> {
        let listed = rows(self.optional(format!("/repos/{target}/tags?per_page={TAGS_READ}"), json!([])).await?);
        let named: Vec<(String, String)> = listed
            .iter()
            .filter_map(|row| Some((text(row, "name").filter(|name| !name.is_empty())?.to_string(), row.pointer("/commit/sha").and_then(Value::as_str).filter(|sha| !sha.is_empty())?.to_string())))
            .collect();
        let dates = join_all(named.iter().map(|(_, sha)| self.commit_date(target, sha))).await;
        let mut dated: Vec<(String, String, Option<String>)> = named.into_iter().zip(dates).map(|((name, sha), date)| (name, sha, date)).collect();
        dated.sort_by(|a, b| js::locale_compare(b.2.as_deref().unwrap_or_default(), a.2.as_deref().unwrap_or_default()));
        Ok(Value::Array(dated.into_iter().map(|(name, sha, date)| json!({ "name": name, "sha": sha, "date": date })).collect()))
    }

    pub(super) async fn branch_head(&self, target: &str, branch: &str) -> Result<Value, CallError> {
        let body = self.optional(format!("/repos/{target}/commits/{}", encode_uri_component(branch)), Value::Null).await?;
        Ok(match text(&body, "sha").filter(|sha| !sha.is_empty()) {
            Some(sha) => json!({ "sha": sha, "date": body.pointer("/commit/committer/date").cloned().unwrap_or(Value::Null) }),
            None => Value::Null,
        })
    }

    async fn workflow_file(&self, target: &str, path: &str) -> Option<Value> {
        let reply = self.deployment_get(&format!("/repos/{target}/contents/{path}"), RAW).await.ok()?;
        reply.ok().then(|| json!({ "path": path, "content": reply.body }))
    }

    pub(super) async fn signals(&self, target: &str, default_branch: &str) -> Result<Value, CallError> {
        let (branches, environments, deployments, tags, releases, workflows, root) = futures_util::join!(
            self.optional(format!("/repos/{target}/branches?per_page=100"), json!([])),
            self.optional(format!("/repos/{target}/environments"), json!({})),
            self.deployments(target, None),
            self.tags(target),
            self.optional(format!("/repos/{target}/releases?per_page=10"), json!([])),
            self.optional(format!("/repos/{target}/contents/.github/workflows"), json!([])),
            self.optional(format!("/repos/{target}/contents"), json!([])),
        );
        let workflow_paths: Vec<String> = rows(workflows?)
            .iter()
            .filter(|row| {
                let name = text(row, "name").unwrap_or_default().to_lowercase();
                text(row, "type") == Some("file") && (name.ends_with(".yml") || name.ends_with(".yaml")) && text(row, "path").is_some_and(|path| !path.is_empty())
            })
            .take(WORKFLOWS_READ)
            .filter_map(|row| text(row, "path").map(str::to_string))
            .collect();
        let workflows: Vec<Value> = join_all(workflow_paths.iter().map(|path| self.workflow_file(target, path))).await.into_iter().flatten().collect();
        let releases: Vec<Value> = rows(releases?)
            .iter()
            .filter(|row| text(row, "tag_name").is_some_and(|tag| !tag.is_empty()) && !js::truthy(row.get("draft")))
            .map(|row| json!({ "tag": text(row, "tag_name"), "sha": null, "publishedAt": row.get("published_at").filter(|at| !at.is_null()).cloned().unwrap_or(Value::Null) }))
            .collect();
        let config_files: Vec<String> = names(&rows(root?)).into_iter().filter(|name| hosting_for(name).is_some()).collect();
        let environments = environments?.get("environments").and_then(Value::as_array).cloned().unwrap_or_default();
        Ok(json!({
            "defaultBranch": default_branch,
            "branches": names(&rows(branches?)),
            "environments": names(&environments),
            "deployments": deployments?,
            "workflows": workflows,
            "tags": tags?,
            "releases": releases,
            "configFiles": config_files,
        }))
    }
}
