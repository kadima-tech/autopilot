//! GitHub as a forge (`forge.ts`, `forge-git-auth.ts`): pull requests,
//! comparisons, git's credential, and the CI, deployment and repository
//! sources beside them.
//!
//! Credentials, first usable wins: a token in the environment (`GITHUB_TOKEN`
//! / `GH_TOKEN`), the GitHub connection made in the app, then the `gh` CLI. The
//! same token authenticates REST and git transport (`gitEnv`), so a pull
//! request is never opened for a branch that could not be pushed.

use std::future::Future;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use autopilot_contracts::git_access::git_config_env;
use autopilot_contracts::js;
use futures_util::future::BoxFuture;
use indexmap::IndexMap;
use regex::Regex;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use super::account::{mark_needs_reauthorization, resolve_credential, text, Env};
use super::api::{redact_secrets, rest_api, Http, LiveHttp, Reply, Request};
use crate::db::stored_object;
use crate::domain::providers::{exec_tool, parse_repo_slug, push_branch, ref_path, unified_patch, ComparedFile};
use crate::plugin_host::process::CallError;
use crate::plugin_host::Forge;
use crate::plugins::native::{no_such_method, NativeForge};

const NOT_AUTHENTICATED: &str = "GitHub is not authenticated";
/// GitHub returns at most this many files for a comparison, and no way to page them.
const COMPARE_FILE_LIMIT: usize = 300;
/// How long a probed identity is used before it is checked again.
const IDENTITY_TTL: Duration = Duration::from_secs(30);

const TOKEN_VAR: &str = "AUTOPILOT_GITHUB_TOKEN";
/// npm and pnpm read a registry's token from `npm_config_//<host>/:_authToken`,
/// so private GitHub Packages install with the connection's token, sent there and nowhere else.
pub const GITHUB_PACKAGES_AUTH_VAR: &str = "npm_config_//npm.pkg.github.com/:_authToken";
const GITHUB_HTTPS: &str = "https://github.com/";
const GITHUB_SSH_PREFIXES: [&str; 2] = ["git@github.com:", "ssh://git@github.com/"];

/// `isGithubRemote`: an HTTPS or SSH github.com remote.
pub fn is_github_remote(remote_url: Option<&str>) -> bool {
    let url = js::trim(remote_url.unwrap_or_default()).to_lowercase();
    url.starts_with(GITHUB_HTTPS) || GITHUB_SSH_PREFIXES.iter().any(|prefix| url.starts_with(prefix))
}

/// `githubGitEnv`: environment that makes git, and `gh`, authenticate to
/// github.com with `token`. An empty helper first clears inherited helpers
/// (a keychain holding another account would otherwise answer first), then a
/// helper reads the token from the environment at call time; SSH remotes are
/// rewritten to HTTPS. Entries go after `base`'s own `GIT_CONFIG_*` entries.
pub fn github_git_env<'a>(token: &str, base: impl IntoIterator<Item = (&'a str, &'a str)>) -> IndexMap<String, String> {
    let helper = "credential.https://github.com.helper".to_string();
    let mut entries = vec![
        (helper.clone(), String::new()),
        (helper, format!("!f() {{ test \"$1\" = get && echo username=x-access-token && echo \"password=${TOKEN_VAR}\"; }}; f")),
    ];
    entries.extend(GITHUB_SSH_PREFIXES.iter().map(|prefix| (format!("url.{GITHUB_HTTPS}.insteadOf"), prefix.to_string())));
    let mut env = IndexMap::new();
    for name in [TOKEN_VAR, "GH_TOKEN", GITHUB_PACKAGES_AUTH_VAR] {
        env.insert(name.to_string(), token.to_string());
    }
    env.extend(git_config_env(&entries, base));
    env
}

/// `mergeMethodsFor`: the methods the repository allows (merge, squash,
/// rebase), then those whose setting is unknown; never one it disallows.
pub fn merge_methods_for(settings: &Value) -> Vec<&'static str> {
    let allowed = [("merge", settings.get("allow_merge_commit")), ("squash", settings.get("allow_squash_merge")), ("rebase", settings.get("allow_rebase_merge"))];
    let mut methods: Vec<&'static str> = allowed.iter().filter(|(_, allow)| *allow == Some(&Value::Bool(true))).map(|(method, _)| *method).collect();
    methods.extend(allowed.iter().filter(|(_, allow)| allow.is_none()).map(|(method, _)| *method));
    if methods.is_empty() {
        vec!["merge"]
    } else {
        methods
    }
}

/// `refusesMergeMethod`: GitHub refused the merge method itself (not the pull request), so another may succeed.
pub fn refuses_merge_method(status: u16, message: &str) -> bool {
    static METHOD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)\b(merge commits|squash merges|rebase merges)\b.*\bnot allowed\b|linear history|must not contain merge commits").unwrap());
    (status == 405 || status == 422) && METHOD.is_match(message)
}

fn mergeable_state(pull: &Value, merged: bool) -> String {
    if merged {
        return "merged".into();
    }
    if js::truthy(pull.get("draft")) {
        return "draft".into();
    }
    let raw = pull.get("mergeable_state").and_then(Value::as_str).unwrap_or_default().to_lowercase();
    if raw == "dirty" || raw == "conflicting" {
        return "conflicting".into();
    }
    match pull.get("mergeable") {
        Some(Value::Bool(false)) => if raw.is_empty() { "not_mergeable".into() } else { raw },
        None | Some(Value::Null) => "unknown".into(),
        _ => if raw.is_empty() { "mergeable".into() } else { raw },
    }
}

/// The token GitHub accepted and the login it belongs to.
#[derive(Debug, Clone, PartialEq)]
pub struct Identity {
    pub token: String,
    pub login: String,
}

/// Where a call's identity comes from; the tests give a fixed one.
pub trait IdentitySource: Sync {
    fn identity(&self) -> BoxFuture<'_, Option<Identity>>;
}

/// The last identity found, used for 30 seconds. One lookup at a time:
/// refresh tokens rotate on use, so two concurrent renewals of the app's
/// connection would invalidate each other.
pub struct IdentityCache(tokio::sync::Mutex<Option<(Instant, Identity)>>);

impl IdentityCache {
    pub const fn new() -> IdentityCache {
        IdentityCache(tokio::sync::Mutex::const_new(None))
    }

    pub async fn get(&self, probe: impl Future<Output = Option<Identity>>) -> Option<Identity> {
        let mut state = self.0.lock().await;
        if let Some((_, identity)) = state.as_ref().filter(|(at, _)| at.elapsed() < IDENTITY_TTL) {
            return Some(identity.clone());
        }
        let found = probe.await;
        *state = found.clone().map(|identity| (Instant::now(), identity));
        found
    }
}

impl Default for IdentityCache {
    fn default() -> IdentityCache {
        IdentityCache::new()
    }
}

/// The login a token belongs to, or none when GitHub refuses it.
async fn login_for(http: &dyn Http, api: &str, token: &str) -> Option<String> {
    let request = Request::new("GET", format!("{api}/user")).bearer(token).header("accept", "application/vnd.github+json").header("user-agent", "autopilot");
    let reply = http.send(request).await.ok().filter(Reply::ok)?;
    Some(reply.json().get("login").and_then(Value::as_str).unwrap_or("unknown").to_string())
}

/// The first candidate token GitHub accepts. A candidate is only run when the ones before it found nothing.
pub async fn probe(http: &dyn Http, api: &str, candidates: Vec<BoxFuture<'_, Option<String>>>) -> Option<Identity> {
    for candidate in candidates {
        let Some(token) = candidate.await.filter(|token| !token.is_empty()) else { continue };
        if let Some(login) = login_for(http, api, &token).await {
            return Some(Identity { token, login });
        }
    }
    None
}

static LIVE_IDENTITY: IdentityCache = IdentityCache::new();

/// The install's GitHub credential: the environment, the app's connection, or `gh auth token`.
pub struct LiveIdentity<'a> {
    pub db: &'a PgPool,
}

impl IdentitySource for LiveIdentity<'_> {
    fn identity(&self) -> BoxFuture<'_, Option<Identity>> {
        Box::pin(async move {
            let api = rest_api();
            let environment: BoxFuture<'_, Option<String>> = Box::pin(async { ["GITHUB_TOKEN", "GH_TOKEN"].iter().find_map(|name| std::env::var(name).ok().filter(|token| !token.is_empty())) });
            // A connection that needs reauthorization fails; fall through to the CLI.
            let account: BoxFuture<'_, Option<String>> = Box::pin(async { resolve_credential(self.db, None, &LiveHttp, &Env::default(), js::now_ms()).await.ok().map(|config| config.token) });
            // `gh auth token` is the supported way to read the CLI's stored token.
            let cli: BoxFuture<'_, Option<String>> = Box::pin(async {
                let cli = exec_tool("gh", &["auth", "token"], Duration::from_secs(5), &[]).await;
                cli.ok.then(|| js::trim(&cli.stdout).to_string())
            });
            LIVE_IDENTITY.get(probe(&LiveHttp, &api, vec![environment, account, cli])).await
        })
    }
}

/// `parseRepoSlug(repo.remoteUrl) ?? repo.slug` of a `RepoRef`.
fn repo_slug(repo: &Value) -> String {
    parse_repo_slug(repo.get("remoteUrl").and_then(Value::as_str)).or_else(|| js::to_string(repo.get("slug"))).unwrap_or_default()
}

fn arg(args: &[Value], index: usize) -> &Value {
    args.get(index).unwrap_or(&Value::Null)
}

fn arg_text(args: &[Value], index: usize) -> String {
    js::to_string(args.get(index)).unwrap_or_default()
}

fn or_null(value: Option<&Value>) -> Value {
    value.filter(|value| !value.is_null()).cloned().unwrap_or(Value::Null)
}

/// GitHub's own words for a refusal: `message`, else the HTTP status.
fn refusal(payload: &Value, status: u16) -> String {
    payload.get("message").and_then(Value::as_str).map_or_else(|| format!("HTTP {status}"), str::to_string)
}

fn subject(message: &str) -> String {
    message.split('\n').next().unwrap_or_default().to_string()
}

/// A text change without a patch means GitHub judged the diff too large to send.
fn partial(files: &[Value]) -> bool {
    files.len() >= COMPARE_FILE_LIMIT || files.iter().any(|file| js::to_number(Some(file.get("changes").unwrap_or(&json!(0)))) > 0.0 && !js::truthy(file.get("patch")))
}

/// `comparisonFromFiles`: the change a comparison's files describe, in the shape every diff route answers with.
fn comparison(files: &[Value], mut fields: Map<String, Value>) -> Value {
    let status = |file: &Value| file.get("status").and_then(Value::as_str).unwrap_or("modified").to_string();
    let path = |file: &Value| js::to_string(file.get("filename")).unwrap_or_default();
    let count = |file: &Value, key: &str| js::number_value(js::to_number(Some(file.get(key).unwrap_or(&json!(0)))));
    let listed: Vec<Value> = files.iter().map(|file| json!({ "path": path(file), "additions": count(file, "additions"), "deletions": count(file, "deletions"), "status": status(file) })).collect();
    let owned: Vec<(String, Option<String>, String, String)> = files
        .iter()
        .map(|file| (path(file), file.get("previous_filename").and_then(Value::as_str).map(str::to_string), status(file), file.get("patch").and_then(Value::as_str).unwrap_or_default().to_string()))
        .collect();
    let compared: Vec<ComparedFile> = owned.iter().map(|(path, previous, status, hunks)| ComparedFile { path, previous_path: previous.as_deref(), status, hunks }).collect();
    fields.insert("files".into(), Value::Array(listed));
    fields.insert("patch".into(), Value::String(unified_patch(&compared)));
    Value::Object(fields)
}

/// What `gitAuthFailure` is told: the project, the remote and git's error.
pub struct GitAuthFailure<'a> {
    pub project_id: &'a str,
    pub remote_url: &'a str,
}

/// `gitAuthFailure`: a run's own git command was refused. Keep the same
/// per-project reconnect marker the Issues sync uses, and name the account and
/// the scope that can restore git access.
pub async fn git_auth_failure(db: &PgPool, input: &GitAuthFailure<'_>) -> Result<String, CallError> {
    let failed = |err: sqlx::Error| CallError::new(err.to_string());
    let rows = sqlx::query("select id, config from project_integrations where project_id = $1 and provider = 'github'").bind(input.project_id).fetch_all(db).await.map_err(failed)?;
    let mut ids = Vec::new();
    let mut configs = Vec::new();
    for row in &rows {
        ids.push(row.try_get::<String, _>("id").map_err(failed)?);
        configs.push(stored_object(row.try_get("config").map_err(failed)?));
    }
    let login = configs.iter().map(|config| text(config.get("oauthLogin"))).find(|login| !login.is_empty());
    let has_repo_scope = configs.iter().any(|config| config.get("oauthScopes").and_then(Value::as_array).is_some_and(|scopes| scopes.iter().any(|scope| scope.as_str() == Some("repo"))));
    let account = login.map_or_else(|| "the connected GitHub account".to_string(), |login| format!("GitHub account {login}"));
    let scope = if has_repo_scope { "a valid repo-scoped credential" } else { "the \"repo\" and \"workflow\" scopes" };
    let remote = match url::Url::parse(input.remote_url) {
        Ok(mut url) => {
            let _ = url.set_username("");
            let _ = url.set_password(None);
            url.to_string()
        }
        Err(_) => input.remote_url.to_string(),
    };
    let message = js::slice(
        &redact_secrets(&format!("GitHub refused the git credential for {remote} as {account}. Reconnect GitHub and grant {scope} so runs can fetch and push this repository.")),
        0,
        400,
    );
    for id in ids {
        mark_needs_reauthorization(db, &id, &message).await.map_err(|err| CallError::new(err.message))?;
    }
    Ok(message)
}

/// The GitHub API as one call uses it.
pub struct GitHub<'a> {
    /// The REST API's base (`GITHUB_REST_API`).
    pub api: String,
    pub http: &'a dyn Http,
    pub identity: &'a dyn IdentitySource,
    /// The database, for the methods that read connections.
    pub db: Option<&'a PgPool>,
    pub now_ms: f64,
}

impl GitHub<'_> {
    pub async fn call(&self, method: &str, args: &[Value]) -> Result<Value, CallError> {
        let plain = |result: Result<Value, String>| result.map_err(CallError::new);
        match method {
            "detect" => Ok(self.detect().await),
            "gitEnv" => Ok(json!(self.git_env(args.first().and_then(Value::as_str)).await)),
            "gitAuthFailure" => {
                let input = arg(args, 0);
                let db = self.db.ok_or_else(|| CallError::new("gitAuthFailure needs the database"))?;
                let failure = GitAuthFailure { project_id: input.get("projectId").and_then(Value::as_str).unwrap_or_default(), remote_url: input.get("remoteUrl").and_then(Value::as_str).unwrap_or_default() };
                git_auth_failure(db, &failure).await.map(Value::String)
            }
            "push" => {
                let (repo_path, branch, remote_url) = (arg_text(args, 0), arg_text(args, 1), arg_text(args, 2));
                let target = js::to_string(args.get(3)).unwrap_or_else(|| branch.clone());
                let env: Vec<(String, String)> = self.git_env(Some(&remote_url)).await.into_iter().collect();
                push_branch(&repo_path, &branch, &remote_url, &target, &env).await.map(|_| Value::Null).map_err(CallError::new)
            }
            "createChangeRequest" => plain(self.create_change_request(arg(args, 0)).await),
            "getChangeRequest" => plain(self.get_change_request(arg(args, 0), js::to_number(args.get(1))).await),
            "markChangeRequestReady" => plain(self.mark_ready(arg(args, 0)).await),
            "commentOnChangeRequest" => plain(self.comment(arg(args, 0)).await),
            "mergeChangeRequest" => plain(self.merge(arg(args, 0)).await),
            "closeChangeRequest" => plain(self.close(arg(args, 0)).await),
            "compare" => self.compare(&arg_text(args, 0), &arg_text(args, 1), &arg_text(args, 2)).await,
            "changeRequestDiff" => plain(self.change_request_diff(&arg_text(args, 0), js::to_number(args.get(1))).await),
            "ci.defaultTarget" => Ok(Value::String(arg_text(args, 0))),
            "ci.head" => self.ci_head(&arg_text(args, 0), &arg_text(args, 1)).await,
            "ci.runs" => self.ci_runs(&arg_text(args, 0), &arg_text(args, 1)).await,
            "ci.commitRuns" => self.ci_commit_runs(&arg_text(args, 0), &arg_text(args, 1)).await,
            "ci.run" => self.ci_run(&arg_text(args, 0), &arg_text(args, 1)).await,
            "deployments.signals" => self.signals(&arg_text(args, 0), &arg_text(args, 1)).await,
            "deployments.deployments" => self.deployments(&arg_text(args, 0), args.get(1).and_then(Value::as_str)).await,
            "deployments.tags" => self.tags(&arg_text(args, 0)).await,
            "deployments.branchHead" => self.branch_head(&arg_text(args, 0), &arg_text(args, 1)).await,
            "repositories.list" | "repositories.owners" | "repositories.create" => {
                let db = self.db.ok_or_else(|| CallError::new("The repository catalog needs the database"))?;
                super::catalog::call(db, self.http, method, args).await
            }
            _ => Err(no_such_method(method)),
        }
    }

    /// The identity's token, or none.
    pub(super) async fn token(&self) -> Option<String> {
        self.identity.identity().await.map(|identity| identity.token)
    }

    async fn authenticated(&self) -> Result<String, String> {
        self.token().await.ok_or_else(|| NOT_AUTHENTICATED.to_string())
    }

    /// A request to the REST API with the forge's headers.
    pub(super) fn request(&self, token: &str, method: &'static str, path: &str, body: Option<&Value>) -> Request {
        let request = Request::new(method, format!("{}{path}", self.api)).bearer(token).header("accept", "application/vnd.github+json").header("user-agent", "autopilot");
        match body {
            Some(body) => request.json(body),
            None => request,
        }
    }

    pub(super) async fn send_with(&self, token: &str, method: &'static str, path: &str, body: Option<&Value>) -> Result<Reply, String> {
        self.http.send(self.request(token, method, path, body)).await
    }

    async fn send(&self, method: &'static str, path: &str, body: Option<&Value>) -> Result<Reply, String> {
        let token = self.authenticated().await?;
        self.send_with(&token, method, path, body).await
    }

    async fn detect(&self) -> Value {
        let identity = self.identity.identity().await;
        let status = |available: bool, account: Value, detail: String| {
            json!({ "id": "github", "label": "GitHub", "host": "github.com", "capabilities": { "push": true, "changeRequests": true }, "available": available, "account": account, "detail": detail })
        };
        match identity {
            Some(identity) => status(true, json!(identity.login), format!("authenticated as {}", identity.login)),
            None => status(false, Value::Null, "no credentials — connect GitHub in Settings, set GITHUB_TOKEN, or run `gh auth login`".into()),
        }
    }

    /// `gitEnv`: the same token REST uses, and SSH remotes rewritten to HTTPS;
    /// empty for other hosts or when no credential is available.
    async fn git_env(&self, remote_url: Option<&str>) -> IndexMap<String, String> {
        if !is_github_remote(remote_url) {
            return IndexMap::new();
        }
        match self.token().await {
            Some(token) => {
                let count = std::env::var("GIT_CONFIG_COUNT").ok();
                github_git_env(&token, count.as_deref().map(|count| ("GIT_CONFIG_COUNT", count)))
            }
            None => IndexMap::new(),
        }
    }

    async fn create_change_request(&self, input: &Value) -> Result<Value, String> {
        let slug = repo_slug(&input["repo"]);
        let draft = input.get("draft").filter(|draft| !draft.is_null()).cloned().unwrap_or(Value::Bool(false));
        let body = json!({ "title": or_null(input.get("title")), "body": or_null(input.get("body")), "head": or_null(input.get("head")), "base": or_null(input.get("base")), "draft": draft });
        let reply = self.send("POST", &format!("/repos/{slug}/pulls"), Some(&body)).await?;
        let payload = reply.json();
        if !reply.ok() {
            let detail = payload.get("message").and_then(Value::as_str).or_else(|| payload.pointer("/errors/0/message").and_then(Value::as_str)).map_or_else(|| format!("HTTP {}", reply.status), str::to_string);
            return Err(format!("GitHub refused the pull request: {detail}"));
        }
        Ok(json!({
            "number": js::number_value(js::to_number(Some(payload.get("number").unwrap_or(&json!(0))))),
            "url": js::to_string(payload.get("html_url")).unwrap_or_default(),
            "state": js::to_string(payload.get("state")).unwrap_or_else(|| "open".into()),
            "provider": "github",
        }))
    }

    async fn get_change_request(&self, repo: &Value, number: f64) -> Result<Value, String> {
        let slug = repo_slug(repo);
        let reply = self.send("GET", &format!("/repos/{slug}/pulls/{}", js::number(number)), None).await?;
        let pull = reply.json();
        if !reply.ok() {
            return Err(format!("GitHub could not read pull request #{}: {}", js::number(number), refusal(&pull, reply.status)));
        }
        let merged = js::truthy(pull.get("merged")) || pull.get("state").and_then(Value::as_str) == Some("merged");
        Ok(json!({
            "provider": "github",
            "number": js::number_value(pull.get("number").filter(|found| !found.is_null()).map_or(number, |found| js::to_number(Some(found)))),
            "url": js::to_string(pull.get("html_url")).unwrap_or_default(),
            "state": js::to_string(pull.get("state")).unwrap_or_else(|| "unknown".into()),
            "merged": merged,
            "draft": js::truthy(pull.get("draft")),
            "mergeable": pull.get("mergeable").filter(|mergeable| mergeable.is_boolean()).cloned().unwrap_or(Value::Null),
            "mergeableState": mergeable_state(&pull, merged),
            "headBranch": or_null(pull.pointer("/head/ref")),
            "headSha": or_null(pull.pointer("/head/sha")),
            "baseSha": or_null(pull.pointer("/base/sha")),
            "mergeCommitSha": or_null(pull.get("merge_commit_sha")),
        }))
    }

    /// GitHub keeps draft state outside the REST payload and only exposes the
    /// transition through GraphQL; a REST `draft` update would look successful
    /// while leaving the pull request in draft.
    async fn mark_ready(&self, input: &Value) -> Result<Value, String> {
        let (repo, number) = (&input["repo"], js::to_number(input.get("number")));
        let slug = repo_slug(repo);
        let mut parts = slug.split('/');
        let (Some(owner), Some(name)) = (parts.next().filter(|owner| !owner.is_empty()), parts.next().filter(|name| !name.is_empty())) else {
            return Err(format!("Cannot parse the GitHub repository from \"{slug}\""));
        };
        let token = self.authenticated().await?;
        let graph = |query: &'static str, variables: Value| {
            let token = token.clone();
            async move {
                let reply = self.send_with(&token, "POST", "/graphql", Some(&json!({ "query": query, "variables": variables }))).await?;
                let payload = reply.json();
                let errors = payload.get("errors").and_then(Value::as_array).filter(|errors| !errors.is_empty());
                if !reply.ok() || errors.is_some() {
                    let detail = payload.pointer("/errors/0/message").and_then(Value::as_str).map_or_else(|| format!("HTTP {}", reply.status), str::to_string);
                    return Err(format!("GitHub refused to update pull request #{}: {detail}", js::number(number)));
                }
                Ok(payload.pointer("/data/repository/pullRequest").cloned().unwrap_or(Value::Null))
            }
        };
        let pull = graph(
            "query($owner: String!, $name: String!, $number: Int!) {\n        repository(owner: $owner, name: $name) {\n          pullRequest(number: $number) { id isDraft }\n        }\n      }",
            json!({ "owner": owner, "name": name, "number": js::number_value(number) }),
        )
        .await?;
        let Some(id) = pull.get("id").filter(|id| js::truthy(Some(id))).cloned() else {
            return Err(format!("GitHub could not find pull request #{} in {slug}", js::number(number)));
        };
        if pull.get("isDraft") == Some(&Value::Bool(true)) {
            graph("mutation($id: ID!) {\n        markPullRequestReadyForReview(input: { pullRequestId: $id }) {\n          pullRequest { id isDraft }\n        }\n      }", json!({ "id": id })).await?;
        }
        self.get_change_request(repo, number).await
    }

    async fn comment(&self, input: &Value) -> Result<Value, String> {
        let number = js::to_number(input.get("number"));
        let path = format!("/repos/{}/issues/{}/comments", repo_slug(&input["repo"]), js::number(number));
        let reply = self.send("POST", &path, Some(&json!({ "body": or_null(input.get("body")) }))).await?;
        if !reply.ok() {
            return Err(format!("GitHub refused to comment on pull request #{}: {}", js::number(number), refusal(&reply.json(), reply.status)));
        }
        Ok(Value::Null)
    }

    /// Each repository decides which merge methods it allows; use the first it
    /// allows, and when GitHub still refuses a method (a ruleset requiring
    /// linear history, or settings the token cannot read) try the next one.
    async fn merge(&self, input: &Value) -> Result<Value, String> {
        let slug = repo_slug(&input["repo"]);
        let number = js::to_number(input.get("number"));
        let token = self.authenticated().await?;
        let settings = match self.send_with(&token, "GET", &format!("/repos/{slug}"), None).await {
            Ok(reply) if reply.ok() => reply.json(),
            _ => json!({}),
        };
        let mut refused = String::new();
        for method in merge_methods_for(&settings) {
            let mut body = json!({ "merge_method": method });
            if let Some(sha) = input.get("sha").filter(|sha| js::truthy(Some(sha))) {
                body["sha"] = sha.clone();
            }
            let reply = self.send_with(&token, "PUT", &format!("/repos/{slug}/pulls/{}/merge", js::number(number)), Some(&body)).await?;
            let payload = reply.json();
            if reply.ok() && payload.get("merged") != Some(&Value::Bool(false)) {
                return Ok(json!({ "merged": true, "sha": or_null(payload.get("sha")), "message": js::to_string(payload.get("message")).unwrap_or_else(|| "merged".into()) }));
            }
            refused = refusal(&payload, reply.status);
            if !refuses_merge_method(reply.status, &refused) {
                break;
            }
        }
        Err(format!("GitHub refused to merge pull request #{}: {refused}", js::number(number)))
    }

    /// A pull request is an issue to GitHub, so the reason is an issue comment; the close is a state update.
    async fn close(&self, input: &Value) -> Result<Value, String> {
        let (repo, number) = (&input["repo"], js::to_number(input.get("number")));
        let slug = repo_slug(repo);
        let token = self.authenticated().await?;
        let refused = |reply: &Reply| format!("GitHub refused to close pull request #{}: {}", js::number(number), refusal(&reply.json(), reply.status));
        if let Some(comment) = input.get("comment").filter(|comment| js::truthy(Some(comment))) {
            let reply = self.send_with(&token, "POST", &format!("/repos/{slug}/issues/{}/comments", js::number(number)), Some(&json!({ "body": comment }))).await?;
            if !reply.ok() {
                return Err(refused(&reply));
            }
        }
        let reply = self.send_with(&token, "PATCH", &format!("/repos/{slug}/pulls/{}", js::number(number)), Some(&json!({ "state": "closed" }))).await?;
        if !reply.ok() {
            return Err(refused(&reply));
        }
        self.get_change_request(repo, number).await
    }

    async fn compare(&self, remote_url: &str, base: &str, head: &str) -> Result<Value, CallError> {
        let slug = parse_repo_slug(Some(remote_url)).ok_or_else(|| CallError::new(format!("Cannot parse the GitHub repository from \"{remote_url}\"")))?;
        let range = format!("{}...{}", ref_path(base), ref_path(head));
        let reply = self.send("GET", &format!("/repos/{slug}/compare/{range}?per_page=100"), None).await.map_err(CallError::new)?;
        let payload = reply.json();
        if !reply.ok() {
            let message = format!("GitHub could not compare {base} with {head}: {}", refusal(&payload, reply.status));
            let name = (reply.status == 404).then(|| "ForgeRefNotFoundError".to_string());
            return Err(CallError { message, name, state: None });
        }
        let list = |key: &str| payload.get(key).and_then(Value::as_array).cloned().unwrap_or_default();
        let (files, commits) = (list("files"), list("commits"));
        let ahead_by = payload.get("ahead_by").filter(|ahead| !ahead.is_null()).map_or(commits.len() as f64, |ahead| js::to_number(Some(ahead)));
        let behind_by = payload.get("behind_by").filter(|behind| !behind.is_null()).map_or(0.0, |behind| js::to_number(Some(behind)));
        let listed: Vec<Value> = commits
            .iter()
            .rev()
            .map(|commit| json!({ "sha": js::to_string(commit.get("sha")).unwrap_or_default(), "subject": subject(&js::to_string(commit.pointer("/commit/message")).unwrap_or_default()) }))
            .collect();
        let url = js::to_string(payload.get("html_url")).unwrap_or_else(|| format!("https://github.com/{slug}/compare/{range}"));
        let fields = json!({ "aheadBy": js::number_value(ahead_by), "behindBy": js::number_value(behind_by), "commits": listed, "truncated": partial(&files), "url": url });
        Ok(comparison(&files, fields.as_object().cloned().unwrap_or_default()))
    }

    /// A pull request's own files: GitHub's comparison is empty once the base
    /// contains the head, so a merged pull request needs this to keep showing
    /// its changes. Paged to the same 300-file cap as a comparison.
    async fn change_request_diff(&self, remote_url: &str, number: f64) -> Result<Value, String> {
        let slug = parse_repo_slug(Some(remote_url)).ok_or_else(|| format!("Cannot parse the GitHub repository from \"{remote_url}\""))?;
        let token = self.authenticated().await?;
        let mut files: Vec<Value> = Vec::new();
        let mut page = 1;
        while files.len() < COMPARE_FILE_LIMIT {
            let reply = self.send_with(&token, "GET", &format!("/repos/{slug}/pulls/{}/files?per_page=100&page={page}", js::number(number)), None).await?;
            let payload = reply.json();
            if !reply.ok() {
                let message = if payload.is_array() { format!("HTTP {}", reply.status) } else { refusal(&payload, reply.status) };
                return Err(format!("GitHub could not read pull request #{}: {message}", js::number(number)));
            }
            let batch = payload.as_array().cloned().unwrap_or_default();
            let short = batch.len() < 100;
            files.extend(batch);
            if short {
                break;
            }
            page += 1;
        }
        let fields = json!({ "aheadBy": 0, "commits": [], "truncated": partial(&files), "url": format!("https://github.com/{slug}/pull/{}", js::number(number)) });
        Ok(comparison(&files, fields.as_object().cloned().unwrap_or_default()))
    }
}

/// GitHub as the forge the plugin provides.
pub struct GitHubForge;

impl NativeForge for GitHubForge {
    fn descriptor(&self) -> Forge {
        Forge {
            id: "github".into(),
            label: "GitHub".into(),
            remote_hosts_containing: vec!["github".into()],
            owners: true,
            repositories: true,
            ci: true,
            ci_label: Some("GitHub Actions".into()),
            ci_default_target: true,
            change_noun: Some("pull request".into()),
            deployments: true,
            merged_state: Some("closed".into()),
        }
    }

    fn call<'a>(&'a self, reach: &'a crate::domain::hosted_commands::Reach<'a>, method: &'a str, args: Vec<Value>) -> BoxFuture<'a, Result<Value, CallError>> {
        Box::pin(async move {
            let identity = LiveIdentity { db: reach.db };
            let api = GitHub { api: rest_api(), http: &LiveHttp, identity: &identity, db: Some(reach.db), now_ms: js::now_ms() };
            api.call(method, &args).await
        })
    }
}

/// The install's GitHub token, as the bug reporter and the release reader use it (`github.token()`).
pub async fn install_token(db: &PgPool) -> Option<String> {
    LiveIdentity { db }.identity().await.map(|identity| identity.token)
}
