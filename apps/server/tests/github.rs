//! The GitHub plugin against a real database: the OAuth device flow and the
//! shared account it stores, repository discovery through that account, a
//! refused git credential's reconnect state, the tracker's views, sync and
//! claim, and the plugin's routes. Ports of the database-backed parts of
//! `github-oauth.test.ts`, `github.test.ts` and `forge.test.ts`;
//! the rest are in `src/plugins/github/tests.rs`.

mod support;

use std::collections::VecDeque;
use std::sync::Mutex;

use autopilot_server::plugins::github::account::{load_account, resolve_credential, Connection, Env};
use autopilot_server::plugins::github::api::{Http, Reply, Request};
use autopilot_server::plugins::github::forge::{git_auth_failure, GitAuthFailure};
use autopilot_server::plugins::github::oauth::OAuth;
use autopilot_server::plugins::github::sync::{claim, sync_integration, sync_project};
use autopilot_server::domain::project_integrations::{load_project_integration_view, publish_native_views};
use futures_util::future::BoxFuture;
use serde_json::{json, Value};
use sqlx::PgPool;

use support::parity::command;
use support::{start_with, Database};

const API: &str = "https://api.github.com";

/// What the transport saw: the URL, the form body and the bearer token.
#[derive(Debug, Clone)]
struct Captured {
    url: String,
    form: Vec<(String, String)>,
    authorization: Option<String>,
}

impl Captured {
    fn field(&self, name: &str) -> Option<&str> {
        self.form.iter().find(|(key, _)| key == name).map(|(_, value)| value.as_str())
    }
}

/// A tiny GitHub OAuth transport (`oauthFetch`): it answers the device-code,
/// token, viewer and repository endpoints and records every request.
struct OAuthGitHub {
    tokens: Mutex<VecDeque<Value>>,
    repositories: Value,
    device: Option<Value>,
    requests: Mutex<Vec<Captured>>,
}

impl OAuthGitHub {
    fn new(tokens: Vec<Value>) -> OAuthGitHub {
        OAuthGitHub { tokens: Mutex::new(tokens.into()), repositories: json!([]), device: None, requests: Mutex::new(Vec::new()) }
    }

    fn with_repositories(mut self, repositories: Value) -> OAuthGitHub {
        self.repositories = repositories;
        self
    }

    fn requests(&self) -> Vec<Captured> {
        self.requests.lock().unwrap().clone()
    }

    fn last(&self) -> Captured {
        self.requests().last().cloned().unwrap()
    }
}

impl Http for OAuthGitHub {
    fn send<'a>(&'a self, request: Request) -> BoxFuture<'a, Result<Reply, String>> {
        let form = url::form_urlencoded::parse(request.body.as_deref().unwrap_or_default().as_bytes()).map(|(key, value)| (key.to_string(), value.to_string())).collect();
        let authorization = request.header_value("authorization").map(str::to_string);
        self.requests.lock().unwrap().push(Captured { url: request.url.clone(), form, authorization });
        let url = request.url.as_str();
        let (status, body) = if url.ends_with("/login/device/code") {
            (200, self.device.clone().unwrap_or_else(|| json!({ "device_code": "device_test", "user_code": "ABCD-1234", "verification_uri": "https://github.com/login/device", "expires_in": 900, "interval": 5 })))
        } else if url.ends_with("/login/oauth/access_token") {
            (200, self.tokens.lock().unwrap().pop_front().unwrap_or_else(|| json!({ "error": "authorization_pending" })))
        } else if url.ends_with("/user") {
            (200, json!({ "login": "octocat", "id": 1 }))
        } else if url.contains("/user/repos") {
            // One page: shorter than a full one ends the listing.
            (200, if url.contains("page=1&") { self.repositories.clone() } else { json!([]) })
        } else {
            (404, json!({ "message": "Not Found" }))
        };
        Box::pin(async move { Ok(Reply::new(status, body.to_string())) })
    }
}

fn repository() -> Value {
    json!({
        "full_name": "acme/web",
        "name": "web",
        "owner": { "login": "acme" },
        "private": true,
        "default_branch": "main",
        "description": "Storefront",
        "html_url": "https://github.com/acme/web",
        "pushed_at": "2026-01-01T00:00:00.000Z",
    })
}

fn client_env() -> Env {
    Env::of(&[("GITHUB_OAUTH_CLIENT_ID", "client_test")])
}

async fn open() -> Option<(Database, PgPool)> {
    let database = Database::open().await?;
    let db = database.pool().await;
    autopilot_server::db::apply_schema(&db).await.unwrap();
    Some((database, db))
}

async fn run(db: &PgPool, statement: &str, binds: &[Value]) {
    let mut query = sqlx::query(statement);
    for bind in binds {
        query = query.bind(bind.clone());
    }
    query.execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
}

async fn project(db: &PgPool, id: &str) {
    run(db, &format!("insert into projects (id, name, slug) values ('{id}', '{id}', '{id}')"), &[]).await;
}

async fn integration(db: &PgPool, id: &str, project_id: &str, config: Value) {
    run(db, &format!("insert into project_integrations (id, project_id, provider, name, config) values ('{id}', '{project_id}', 'github', 'GitHub Issues', $1::jsonb)"), &[config]).await;
}

async fn row(db: &PgPool, id: &str) -> Value {
    sqlx::query_scalar("select to_jsonb(project_integrations) from project_integrations where id = $1").bind(id).fetch_one(db).await.unwrap()
}

fn oauth<'a>(db: &'a PgPool, http: &'a OAuthGitHub, env: &'a Env) -> OAuth<'a> {
    OAuth { db, http, env, now_ms: autopilot_contracts::js::now_ms() }
}

async fn close(database: Database, db: PgPool) {
    db.close().await;
    database.close().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_device_flow_stores_the_oauth_token_as_the_shared_account_without_exposing_it() {
    let Some((database, db)) = open().await else { return };
    project(&db, "proj_1").await;
    integration(&db, "int_1", "proj_1", json!({ "repository": "acme/web", "apiBaseUrl": API })).await;
    let github = OAuthGitHub::new(vec![json!({ "error": "authorization_pending" }), json!({ "access_token": "gho_test", "token_type": "bearer", "scope": "repo read:user" })]);
    let env = client_env();
    let service = oauth(&db, &github, &env);

    let flow = service.start("proj_1", Some("int_1"), None).await.unwrap();
    assert_eq!(flow["userCode"], "ABCD-1234");
    assert_eq!(flow["verificationUri"], "https://github.com/login/device");
    assert_eq!(flow["intervalSeconds"], 5);
    assert_eq!(github.requests()[0].field("client_id"), Some("client_test"));
    assert_eq!(github.requests()[0].field("scope"), Some("repo workflow read:packages"));
    let flow_id = flow["flowId"].as_str().unwrap();

    assert_eq!(service.poll("proj_1", flow_id).await.unwrap()["state"], "pending");
    let complete = service.poll("proj_1", flow_id).await.unwrap();
    assert_eq!(complete["state"], "complete");
    assert_eq!(complete["login"], "octocat");
    assert_eq!(complete["scopes"], json!(["repo", "read:user"]));
    assert!(!complete.to_string().contains("gho_test"));

    let stored = row(&db, "int_1").await;
    assert_eq!(stored["config"].get("token"), None, "the project row keeps no credential");
    assert_eq!(stored["config"]["repository"], "acme/web");
    assert_eq!(stored["enabled"], true);
    let account = load_account(&db, API).await.unwrap().unwrap();
    assert_eq!(account["token"], "gho_test");
    assert_eq!(account["tokenSource"], "oauth");
    assert_eq!(account["oauthScopes"], json!(["repo", "read:user"]));
    assert!(github.last().url.ends_with("/user"));
    assert_eq!(github.last().authorization.as_deref(), Some("Bearer gho_test"));
    assert!(service.poll("proj_1", flow_id).await.unwrap_err().contains("Unknown or expired"));
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn connecting_a_project_with_no_integration_creates_the_connection_after_approval() {
    let Some((database, db)) = open().await else { return };
    project(&db, "proj_1").await;
    let github = OAuthGitHub::new(vec![json!({ "access_token": "gho_created", "scope": "repo" })]);
    let env = client_env();
    let service = oauth(&db, &github, &env);
    let config = json!({ "repository": "acme/web", "importIssues": false, "excludeLabels": ["wontfix"] });
    let flow = service.start("proj_1", None, config.as_object()).await.unwrap();
    assert_eq!(service.poll("proj_1", flow["flowId"].as_str().unwrap()).await.unwrap()["state"], "complete");

    let stored: Value = sqlx::query_scalar("select to_jsonb(project_integrations) from project_integrations where project_id = 'proj_1'").fetch_one(&db).await.unwrap();
    assert_eq!(stored["provider"], "github");
    assert_eq!(stored["config"]["repository"], "acme/web");
    assert_eq!(stored["config"]["importIssues"], false);
    assert_eq!(stored["config"]["excludeLabels"], json!(["wontfix"]));
    assert_eq!(stored["config"].get("token"), None);
    assert_eq!(load_account(&db, API).await.unwrap().unwrap()["token"], "gho_created");
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn repository_discovery_reuses_the_stored_oauth_token_and_never_returns_it() {
    let Some((database, db)) = open().await else { return };
    project(&db, "proj_1").await;
    integration(&db, "int_1", "proj_1", json!({ "token": "gho_test", "repository": "", "apiBaseUrl": API })).await;
    let github = OAuthGitHub::new(Vec::new()).with_repositories(json!([repository()]));
    let env = client_env();
    let service = oauth(&db, &github, &env);

    let list = service.list_repositories("proj_1", None, Some("web")).await.unwrap();
    let names: Vec<&str> = list.repositories.iter().map(|repository| repository.full_name.as_str()).collect();
    assert_eq!(names, ["acme/web"]);
    assert_eq!(github.last().authorization.as_deref(), Some("Bearer gho_test"));
    assert!(!list.json().to_string().contains("gho_test"));

    let err = service.list_repositories("proj_2", None, None).await.unwrap_err();
    assert!(err.message.contains("Connect GitHub before choosing a repository"), "{}", err.message);
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_flow_is_scoped_to_its_project_and_an_unapproved_request_stores_no_token() {
    let Some((database, db)) = open().await else { return };
    project(&db, "proj_1").await;
    project(&db, "proj_2").await;
    let github = OAuthGitHub::new(vec![json!({ "error": "access_denied" })]);
    let env = client_env();
    let service = oauth(&db, &github, &env);
    let config = json!({ "repository": "acme/web" });
    let flow = service.start("proj_1", None, config.as_object()).await.unwrap();
    let flow_id = flow["flowId"].as_str().unwrap();
    assert!(service.poll("proj_2", flow_id).await.unwrap_err().contains("Unknown or expired"));

    let denied = service.poll("proj_1", flow_id).await.unwrap();
    assert_eq!(denied["state"], "error");
    assert!(denied["error"].as_str().unwrap().to_lowercase().contains("cancelled"));
    let count: i64 = sqlx::query_scalar("select count(*) from project_integrations").fetch_one(&db).await.unwrap();
    assert_eq!(count, 0, "an unapproved flow creates no integration");
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_missing_client_id_fails_before_a_device_code_is_requested_and_a_disabled_device_flow_says_so() {
    let Some((database, db)) = open().await else { return };
    project(&db, "proj_1").await;
    let github = OAuthGitHub::new(Vec::new());
    let config = json!({ "repository": "acme/web" });
    let none = Env::default();
    let err = oauth(&db, &github, &none).start("proj_1", None, config.as_object()).await.unwrap_err();
    assert!(err.contains("GITHUB_OAUTH_CLIENT_ID"), "{err}");
    assert!(github.requests().is_empty());

    let disabled = OAuthGitHub { device: Some(json!({ "error": "device_flow_disabled" })), ..OAuthGitHub::new(Vec::new()) };
    let env = client_env();
    let err = oauth(&db, &disabled, &env).start("proj_1", None, config.as_object()).await.unwrap_err();
    assert!(err.contains("Device Flow is not enabled"), "{err}");
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn authorizing_github_in_one_project_lets_another_list_repositories_without_reauthorizing() {
    let Some((database, db)) = open().await else { return };
    project(&db, "proj_1").await;
    project(&db, "proj_2").await;
    let github = OAuthGitHub::new(vec![json!({ "access_token": "gho_shared", "scope": "repo" })]).with_repositories(json!([repository()]));
    let env = client_env();
    let service = oauth(&db, &github, &env);

    assert_eq!(service.account().await.unwrap(), Value::Null, "nothing is connected yet");
    let config = json!({ "repository": "acme/web" });
    let flow = service.start("proj_1", None, config.as_object()).await.unwrap();
    assert_eq!(service.poll("proj_1", flow["flowId"].as_str().unwrap()).await.unwrap()["state"], "complete");

    // The second project has no connection row at all, yet the account is known.
    // A connection made before Autopilot asked for more scopes says what it lacks.
    assert_eq!(service.account().await.unwrap(), json!({ "login": "octocat", "scopes": ["repo"], "missingScopes": ["workflow", "read:packages"] }));
    let list = service.list_repositories("proj_2", None, None).await.unwrap();
    assert_eq!(list.repositories.len(), 1);
    assert_eq!(github.last().authorization.as_deref(), Some("Bearer gho_shared"));
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_oauth_token_saved_on_a_project_before_sharing_is_adopted_as_the_account() {
    let Some((database, db)) = open().await else { return };
    project(&db, "proj_1").await;
    project(&db, "proj_2").await;
    integration(&db, "int_1", "proj_1", json!({ "repository": "acme/web", "token": "gho_legacy", "tokenSource": "oauth", "oauthLogin": "octocat", "oauthScopes": ["repo"], "oauthConnectedAt": "2026-01-01T00:00:00.000Z" })).await;
    let github = OAuthGitHub::new(Vec::new()).with_repositories(json!([repository()]));
    let env = client_env();
    oauth(&db, &github, &env).list_repositories("proj_2", None, None).await.unwrap();
    assert_eq!(github.last().authorization.as_deref(), Some("Bearer gho_legacy"));
    let stored = row(&db, "int_1").await;
    assert_eq!(stored["config"].get("token"), None, "the credential moved off the project row");
    assert_eq!(stored["config"]["repository"], "acme/web");
    assert_eq!(load_account(&db, API).await.unwrap().unwrap()["oauthLogin"], "octocat");
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_projects_own_access_token_takes_precedence_over_the_shared_account() {
    let Some((database, db)) = open().await else { return };
    project(&db, "proj_1").await;
    run(&db, "insert into app_settings (key, value) values ('integration:github:account:https://api.github.com', $1::jsonb)", &[json!({ "token": "gho_account", "tokenSource": "oauth", "oauthLogin": "octocat" })]).await;
    let connection = Connection { id: "int_1".into(), config: json!({ "repository": "acme/web", "token": "ghp_project" }) };
    let config = resolve_credential(&db, Some(&connection), &OAuthGitHub::new(Vec::new()), &Env::default(), autopilot_contracts::js::now_ms()).await.unwrap();
    assert_eq!(config.token, "ghp_project");
    assert!(!config.shared_credential);
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn renewing_the_shared_credential_updates_the_account_not_the_project_row() {
    let Some((database, db)) = open().await else { return };
    project(&db, "proj_1").await;
    let account = json!({ "token": "ghu_old", "tokenSource": "oauth", "oauthLogin": "octocat", "oauthConnectedAt": "2026-01-01T00:00:00.000Z", "oauthExpiresAt": "2026-01-01T08:00:00.000Z", "oauthRefreshToken": "ghr_old" });
    run(&db, "insert into app_settings (key, value) values ('integration:github:account:https://api.github.com', $1::jsonb)", &[account]).await;
    integration(&db, "int_1", "proj_1", json!({ "repository": "acme/web" })).await;
    let github = OAuthGitHub::new(vec![json!({ "access_token": "ghu_new", "refresh_token": "ghr_new", "expires_in": 28_800, "scope": "repo" })]);
    let connection = Connection { id: "int_1".into(), config: json!({ "repository": "acme/web" }) };
    let now = autopilot_contracts::js::parse_date_ms("2026-01-01T09:00:00.000Z").unwrap();
    let config = resolve_credential(&db, Some(&connection), &github, &client_env(), now).await.unwrap();
    assert_eq!(config.token, "ghu_new");
    let renewed = load_account(&db, API).await.unwrap().unwrap();
    assert_eq!(renewed["token"], "ghu_new");
    assert_eq!(renewed["oauthRefreshToken"], "ghr_new");
    assert_eq!(row(&db, "int_1").await["config"].get("token"), None);
    let refresh = github.requests().into_iter().find(|request| request.url.ends_with("/login/oauth/access_token")).unwrap();
    assert_eq!((refresh.field("grant_type"), refresh.field("refresh_token"), refresh.field("client_id")), (Some("refresh_token"), Some("ghr_old"), Some("client_test")));
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_oauth_token_without_a_refresh_token_is_never_sent_and_marks_the_connection() {
    let Some((database, db)) = open().await else { return };
    project(&db, "proj_1").await;
    let expired = json!({ "repository": "acme/web", "token": "gho_expired_secret", "tokenSource": "oauth", "oauthLogin": "octocat", "oauthExpiresAt": autopilot_contracts::js::iso_from_ms(autopilot_contracts::js::now_ms() - 60_000.0) });
    integration(&db, "int_1", "proj_1", expired.clone()).await;
    let github = OAuthGitHub::new(Vec::new());
    let connection = Connection { id: "int_1".into(), config: expired };
    let err = resolve_credential(&db, Some(&connection), &github, &Env::default(), autopilot_contracts::js::now_ms()).await.unwrap_err();
    assert!(err.message.to_lowercase().contains("authorization has expired"), "{}", err.message);
    assert!(err.auth);
    assert!(github.requests().is_empty(), "an expired token is rejected before a request is made");
    assert_eq!(row(&db, "int_1").await["status"]["auth"], "needs_reauth");
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_refused_git_credential_writes_the_projects_reconnect_state_and_names_the_account_and_scope() {
    let Some((database, db)) = open().await else { return };
    project(&db, "p1").await;
    run(&db, "insert into project_integrations (id, project_id, provider, name, config, status) values ('int_1', 'p1', 'github', 'web', $1::jsonb, '{}'::jsonb)", &[json!({ "owner": "acme", "repo": "app", "oauthLogin": "octo", "oauthScopes": ["read:user"] })]).await;
    let message = git_auth_failure(&db, &GitAuthFailure { project_id: "p1", remote_url: "https://user:ghp_secret@github.com/acme/app.git" }).await.unwrap();
    assert!(message.contains("GitHub account octo"), "{message}");
    assert!(message.contains("\"repo\" and \"workflow\" scopes"), "{message}");
    assert!(!message.contains("ghp_") && !message.contains("user:"));
    let status = &row(&db, "int_1").await["status"];
    assert_eq!(status["auth"], "needs_reauth");
    assert_eq!(status["authMessage"], message.as_str());
    close(database, db).await;
}

/* ------------------------------------------------------------------ */
/* the tracker: views, sync and claim (github.test.ts)                 */
/* ------------------------------------------------------------------ */

const STUB: &str = "http://github.test";

/// A request the stub received: method, path, authorization and body.
type Sent = (String, String, Option<String>, Value);

/// A tiny GitHub REST server over one repository, `acme/web` (`startGithubStub`).
struct IssuesGitHub {
    issues: Mutex<Vec<Value>>,
    tick: Mutex<u32>,
    requests: Mutex<Vec<Sent>>,
}

fn stub_user(login: &str) -> Value {
    json!({ "id": login.len() + 100, "login": login, "name": if login == "autopilot-bot" { "Autopilot Bot" } else { login }, "email": null })
}

fn issue(overrides: Value) -> Value {
    let mut base = json!({
        "id": 1, "number": 1, "title": "Ship onboarding", "body": "Make the first run obvious.", "state": "open", "state_reason": null,
        "html_url": "https://github.com/acme/web/issues/1", "updated_at": "2026-01-01T10:00:00.000Z", "labels": [], "assignee": null, "assignees": [],
    });
    for (key, value) in overrides.as_object().cloned().unwrap_or_default() {
        base[key] = value;
    }
    base
}

impl IssuesGitHub {
    fn new(issues: Vec<Value>) -> IssuesGitHub {
        IssuesGitHub { issues: Mutex::new(issues), tick: Mutex::new(1), requests: Mutex::new(Vec::new()) }
    }

    fn issue(&self, index: usize) -> Value {
        self.issues.lock().unwrap()[index].clone()
    }

    fn edit(&self, index: usize, change: Value) {
        let mut issues = self.issues.lock().unwrap();
        for (key, value) in change.as_object().cloned().unwrap_or_default() {
            issues[index][key] = value;
        }
    }

    fn stamp(&self) -> String {
        let mut tick = self.tick.lock().unwrap();
        *tick += 1;
        format!("2026-01-01T00:{:02}:00.000Z", *tick)
    }

    fn answer(&self, method: &str, path: &str, query: &str, authorization: Option<&str>, body: &Value) -> (u16, Value) {
        if method == "POST" && path == "/login/oauth/access_token" {
            return (200, json!({ "access_token": "ghp_test", "token_type": "bearer", "scope": "repo", "expires_in": 3600, "refresh_token": "ghr_new", "refresh_token_expires_in": 15_897_600 }));
        }
        if authorization != Some("Bearer ghp_test") {
            return (401, json!({ "message": "Bad credentials" }));
        }
        if method == "GET" && path == "/user" {
            return (200, stub_user("autopilot-bot"));
        }
        let parts: Vec<&str> = path.split('/').filter(|part| !part.is_empty()).collect();
        if parts.len() < 4 || parts[..4] != ["repos", "acme", "web", "issues"] {
            return (404, json!({ "message": "Not Found" }));
        }
        let assignees = |body: &Value| -> Vec<Value> { body["assignees"].as_array().into_iter().flatten().filter_map(Value::as_str).filter(|login| ["autopilot-bot", "other-user"].contains(login)).map(stub_user).collect() };
        let issues = self.issues.lock().unwrap();
        if parts.len() == 4 && method == "GET" {
            let param = |name: &str| url::form_urlencoded::parse(query.as_bytes()).find(|(key, _)| key == name).map(|(_, value)| value.parse::<usize>().unwrap_or(1));
            let (page, per_page) = (param("page").unwrap_or(1).max(1), param("per_page").unwrap_or(30));
            return (200, Value::Array(issues.iter().skip((page - 1) * per_page).take(per_page).cloned().collect()));
        }
        if parts.len() == 4 && method == "POST" {
            let number = issues.iter().filter_map(|issue| issue["number"].as_u64()).max().unwrap_or(0) + 1;
            let chosen = assignees(body);
            drop(issues);
            let created = issue(json!({ "id": number, "number": number, "title": body["title"], "body": body["body"], "html_url": format!("https://github.com/acme/web/issues/{number}"), "updated_at": self.stamp(), "assignee": chosen.first().cloned(), "assignees": chosen }));
            self.issues.lock().unwrap().push(created.clone());
            return (201, created);
        }
        let number: u64 = parts[4].parse().unwrap_or(0);
        let Some(target) = issues.iter().position(|issue| issue["number"] == number) else { return (404, json!({ "message": "Not Found" })) };
        drop(issues);
        let stamp = self.stamp();
        let mut issues = self.issues.lock().unwrap();
        let target = &mut issues[target];
        if method == "PATCH" && parts.len() == 5 {
            for key in ["title", "body"] {
                if body[key].is_string() {
                    target[key] = body[key].clone();
                }
            }
            if let Some(state) = body["state"].as_str() {
                target["state"] = json!(state);
                target["state_reason"] = if state == "closed" { body["state_reason"].clone() } else { Value::Null };
            }
            if body["assignees"].is_array() {
                let chosen = assignees(body);
                target["assignee"] = chosen.first().cloned().unwrap_or(Value::Null);
                target["assignees"] = Value::Array(chosen);
            }
            target["updated_at"] = json!(stamp);
            return (200, target.clone());
        }
        if method == "POST" && parts.get(5) == Some(&"assignees") {
            let chosen = assignees(body);
            target["assignee"] = chosen.first().cloned().unwrap_or(Value::Null);
            target["assignees"] = Value::Array(chosen);
            target["updated_at"] = json!(stamp);
            return (201, target.clone());
        }
        (404, json!({ "message": "Not Found" }))
    }
}

impl Http for IssuesGitHub {
    fn send<'a>(&'a self, request: Request) -> BoxFuture<'a, Result<Reply, String>> {
        let url = url::Url::parse(&request.url).unwrap();
        let raw = request.body.clone().unwrap_or_default();
        let body = serde_json::from_str(&raw).unwrap_or_else(|_| Value::Object(url::form_urlencoded::parse(raw.as_bytes()).map(|(key, value)| (key.to_string(), json!(value))).collect()));
        let authorization = request.header_value("authorization").map(str::to_string);
        self.requests.lock().unwrap().push((request.method.to_string(), url.path().to_string(), authorization.clone(), body.clone()));
        let (status, answer) = self.answer(request.method, url.path(), url.query().unwrap_or_default(), authorization.as_deref(), &body);
        Box::pin(async move { Ok(Reply::new(status, answer.to_string())) })
    }
}

async fn seed(db: &PgPool, config: Value) {
    project(db, "proj_1").await;
    let mut stored = json!({ "token": "ghp_test", "repository": "acme/web", "apiBaseUrl": STUB, "excludeLabels": [] });
    for (key, value) in config.as_object().cloned().unwrap_or_default() {
        stored[key] = value;
    }
    integration(db, "int_1", "proj_1", stored).await;
}

async fn sync(db: &PgPool, github: &IssuesGitHub) -> Value {
    sync_integration(db, github, &client_env(), "int_1", None, None).await.unwrap()
}

async fn task(db: &PgPool, sql: &str) -> Value {
    sqlx::query_scalar(&format!("select to_jsonb(project_tasks) from project_tasks {sql}")).fetch_one(db).await.unwrap()
}

/// The connection's view as the server serves it, after a publish.
async fn view(db: &PgPool, id: &str) -> Value {
    publish_native_views(db, &json!({}), &["github".to_string()]).await.unwrap();
    serde_json::to_value(load_project_integration_view(db, id, &[]).await.unwrap().unwrap()).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn sync_imports_issues_skips_pull_requests_and_excluded_labels() {
    let Some((database, db)) = open().await else { return };
    let github = IssuesGitHub::new(vec![
        issue(json!({ "id": 1, "number": 1, "title": "Ship onboarding" })),
        issue(json!({ "id": 2, "number": 2, "title": "A pull request", "pull_request": { "url": "https://api.github.com/repos/acme/web/pulls/2" } })),
        issue(json!({ "id": 3, "number": 3, "title": "Ignore this", "labels": ["wontfix"] })),
        issue(json!({ "id": 4, "number": 4, "title": "Second issue", "updated_at": "2026-01-02T10:00:00.000Z" })),
    ]);
    seed(&db, json!({ "excludeLabels": ["wontfix"] })).await;
    let summary = sync(&db, &github).await;
    assert_eq!((summary["imported"].as_u64(), summary["skipped"].as_u64()), (Some(2), Some(2)), "{summary}");
    let tasks: Vec<Value> = sqlx::query_scalar("select to_jsonb(project_tasks) from project_tasks order by external_number asc").fetch_all(&db).await.unwrap();
    assert_eq!(tasks.len(), 2);
    assert_eq!(tasks[0]["external_source"], "github");
    assert_eq!(tasks[0]["external_identifier"], "acme/web#1");
    assert_eq!(tasks[0]["external_number"], 1);
    assert_eq!(tasks[0]["status"], "planned");
    assert_eq!(tasks[1]["title"], "Second issue");
    assert_eq!(github.requests.lock().unwrap()[0].2.as_deref(), Some("Bearer ghp_test"), "the token is sent as a bearer token");
    let connected = view(&db, "int_1").await;
    assert_eq!((connected["auth"]["state"].as_str(), connected["status"]["state"].as_str(), connected["configured"].as_bool()), (Some("connected"), Some("ok"), Some(true)));
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_inbound_issue_edit_is_applied_within_one_sync() {
    let Some((database, db)) = open().await else { return };
    let github = IssuesGitHub::new(vec![issue(json!({}))]);
    seed(&db, json!({})).await;
    sync(&db, &github).await;
    github.edit(0, json!({ "title": "Ship onboarding v2", "body": "Make the first run obvious, including invites.", "updated_at": "2026-01-03T10:00:00.000Z" }));
    assert_eq!(sync(&db, &github).await["updatedFromRemote"], 1);
    let card = task(&db, "where external_id = '1'").await;
    assert_eq!(card["title"], "Ship onboarding v2");
    assert_eq!(card["objective"], "Make the first run obvious, including invites.");
    let workstreams: i64 = sqlx::query_scalar("select count(*) from workstreams").fetch_one(&db).await.unwrap();
    assert_eq!(workstreams, 0, "an inbound edit must not start work");
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_status_change_closes_the_issue_and_reopening_it_reopens_the_issue() {
    let Some((database, db)) = open().await else { return };
    let github = IssuesGitHub::new(vec![issue(json!({}))]);
    seed(&db, json!({})).await;
    sync(&db, &github).await;
    run(&db, "update project_tasks set title = 'Renamed on our board', status = 'done', updated_at = now() where external_id = '1'", &[]).await;
    assert_eq!(sync(&db, &github).await["pushedToRemote"], 1);
    let closed = github.issue(0);
    assert_eq!((closed["title"].as_str(), closed["state"].as_str(), closed["state_reason"].as_str()), (Some("Renamed on our board"), Some("closed"), Some("completed")));
    run(&db, "update project_tasks set status = 'planned', updated_at = now() where external_id = '1'", &[]).await;
    sync(&db, &github).await;
    assert_eq!((github.issue(0)["state"].as_str(), github.issue(0)["state_reason"].clone()), (Some("open"), Value::Null));
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn claiming_an_issue_assigns_the_token_owner_and_records_it_locally() {
    let Some((database, db)) = open().await else { return };
    let github = IssuesGitHub::new(vec![issue(json!({}))]);
    seed(&db, json!({})).await;
    sync(&db, &github).await;
    let id = task(&db, "where external_id = '1'").await["id"].as_str().unwrap().to_string();
    let claimed = claim(&db, &github, &client_env(), &id).await.unwrap();
    assert_eq!((claimed["ok"].as_bool(), claimed["claimed"].as_bool(), claimed["assignee"]["login"].as_str()), (Some(true), Some(true), Some("autopilot-bot")), "{claimed}");
    assert_eq!(github.issue(0)["assignee"]["login"], "autopilot-bot");
    let card = task(&db, &format!("where id = '{id}'")).await;
    assert_eq!((card["assignee_id"].as_str(), card["assignee_name"].as_str()), (Some("autopilot-bot"), Some("Autopilot Bot")));
    let local = claim(&db, &github, &client_env(), "ptask_missing").await.unwrap();
    assert_eq!((local["ok"].as_bool(), local["error"].as_str()), (Some(false), Some("Unknown planning task")));
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn export_creates_an_issue_for_a_local_card_and_records_its_identity() {
    let Some((database, db)) = open().await else { return };
    let github = IssuesGitHub::new(Vec::new());
    seed(&db, json!({})).await;
    run(&db, "insert into project_tasks (id, project_id, title, objective, status, sort_order) values ('ptask_local','proj_1','Write the migration','Add the column.','planned',0)", &[]).await;
    assert_eq!(sync(&db, &github).await["createdInRemote"], 1);
    assert_eq!(github.issue(0)["title"], "Write the migration");
    let card = task(&db, "where id = 'ptask_local'").await;
    assert_eq!((card["external_source"].as_str(), card["external_identifier"].as_str()), (Some("github"), Some("acme/web#1")));
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_polling_pass_reports_when_it_stops_at_the_issue_cap() {
    let Some((database, db)) = open().await else { return };
    let github = IssuesGitHub::new((1..=5).map(|n| issue(json!({ "id": n, "number": n, "title": format!("Issue {n}") }))).collect());
    seed(&db, json!({})).await;
    let summary = sync_integration(&db, &github, &client_env(), "int_1", None, Some(3)).await.unwrap();
    assert_eq!(summary["imported"], 3);
    assert!(summary["errors"].as_array().unwrap().iter().any(|error| error.as_str().unwrap().contains("polling cap")), "{summary}");
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expired_oauth_token_without_a_refresh_token_fails_the_pass_and_the_view_says_reconnect() {
    let Some((database, db)) = open().await else { return };
    let github = IssuesGitHub::new(Vec::new());
    let expired = autopilot_contracts::js::iso_from_ms(autopilot_contracts::js::now_ms() - 60_000.0);
    seed(&db, json!({ "token": "gho_expired_secret", "tokenSource": "oauth", "oauthLogin": "octocat", "oauthExpiresAt": expired })).await;
    let result = sync_project(&db, &github, &client_env(), "proj_1", None).await.unwrap();
    assert!(result["errors"][0].as_str().unwrap().to_lowercase().contains("authorization has expired"), "{result}");
    assert!(github.requests.lock().unwrap().is_empty(), "an expired token is rejected before a request is made");
    let stored = row(&db, "int_1").await;
    assert_eq!(stored["status"]["auth"], "needs_reauth");
    assert_eq!(view(&db, "int_1").await["auth"]["state"], "needs_reauth");
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_expiring_oauth_token_is_renewed_and_persisted_before_the_sync_uses_it() {
    let Some((database, db)) = open().await else { return };
    let github = IssuesGitHub::new(vec![issue(json!({}))]);
    let now = autopilot_contracts::js::now_ms();
    seed(&db, json!({ "token": "gho_expired_secret", "tokenSource": "oauth", "oauthLogin": "octocat", "oauthExpiresAt": autopilot_contracts::js::iso_from_ms(now - 60_000.0), "oauthRefreshToken": "ghr_old_secret", "oauthRefreshTokenExpiresAt": autopilot_contracts::js::iso_from_ms(now + 86_400_000.0) })).await;
    assert_eq!(sync(&db, &github).await["imported"], 1);
    let refreshes = || github.requests.lock().unwrap().iter().filter(|request| request.1 == "/login/oauth/access_token").cloned().collect::<Vec<_>>();
    let refresh = refreshes().into_iter().next().expect("the expiring token was refreshed");
    assert_eq!((refresh.3["grant_type"].as_str(), refresh.3["refresh_token"].as_str(), refresh.3["client_id"].as_str()), (Some("refresh_token"), Some("ghr_old_secret"), Some("client_test")));
    let stored = row(&db, "int_1").await;
    assert_eq!((stored["config"]["token"].as_str(), stored["config"]["oauthRefreshToken"].as_str(), stored["status"]["auth"].as_str()), (Some("ghp_test"), Some("ghr_new"), Some("connected")));
    sync(&db, &github).await;
    assert_eq!(refreshes().len(), 1, "a valid stored token survives without another refresh");
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn the_published_views_mark_oauth_and_shared_connections_and_never_carry_the_credential() {
    let Some((database, db)) = open().await else { return };
    project(&db, "proj_1").await;
    project(&db, "proj_2").await;
    let github = OAuthGitHub::new(vec![json!({ "access_token": "gho_shared", "scope": "repo" })]);
    let env = client_env();
    let service = oauth(&db, &github, &env);
    let config = json!({ "repository": "acme/web" });
    let flow = service.start("proj_1", None, config.as_object()).await.unwrap();
    let complete = service.poll("proj_1", flow["flowId"].as_str().unwrap()).await.unwrap();
    assert_eq!((complete["integration"]["config"]["hasToken"].as_bool(), complete["integration"]["config"]["tokenSource"].as_str(), complete["integration"]["config"]["oauthLogin"].as_str()), (Some(true), Some("oauth"), Some("octocat")), "{complete}");
    assert!(!complete.to_string().contains("gho_shared"));

    // Linking a repository creates a credential-free row that reads as connected.
    integration(&db, "int_2", "proj_2", json!({ "repository": "acme/api" })).await;
    let shared = view(&db, "int_2").await;
    assert_eq!((shared["configured"].as_bool(), shared["auth"]["state"].as_str()), (Some(true), Some("connected")));
    assert_eq!((shared["config"]["hasToken"].as_bool(), shared["config"]["sharedCredential"].as_bool(), shared["config"]["oauthLogin"].as_str()), (Some(true), Some(true), Some("octocat")));
    assert!(!shared.to_string().contains("gho_shared"));
    assert_eq!(row(&db, "int_2").await["config"].get("token"), None);
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn reconnecting_the_shared_account_clears_needs_reauthorization_on_every_project_using_it() {
    let Some((database, db)) = open().await else { return };
    project(&db, "proj_1").await;
    project(&db, "proj_2").await;
    let reauth = json!({ "state": "error", "message": "Bad credentials", "auth": "needs_reauth", "authMessage": "Bad credentials" });
    run(&db, "insert into project_integrations (id, project_id, provider, name, config, status) values ('int_1','proj_1','github','GitHub Issues',$1::jsonb,$3::jsonb), ('int_2','proj_2','github','GitHub Issues',$2::jsonb,$3::jsonb)", &[json!({ "repository": "acme/web" }), json!({ "repository": "acme/api", "token": "ghp_own" }), reauth]).await;
    let github = OAuthGitHub::new(vec![json!({ "access_token": "gho_again", "scope": "repo" })]);
    let env = client_env();
    let service = oauth(&db, &github, &env);
    let flow = service.start("proj_1", Some("int_1"), None).await.unwrap();
    service.poll("proj_1", flow["flowId"].as_str().unwrap()).await.unwrap();
    assert_eq!(view(&db, "int_1").await["auth"]["state"], "connected");
    assert_eq!(view(&db, "int_2").await["auth"]["state"], "needs_reauth", "a project with its own token keeps its own state");
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_oauth_token_adopted_as_the_account_still_authenticates_its_original_project() {
    let Some((database, db)) = open().await else { return };
    project(&db, "proj_1").await;
    project(&db, "proj_2").await;
    integration(&db, "int_1", "proj_1", json!({ "repository": "acme/web", "token": "gho_legacy", "tokenSource": "oauth", "oauthLogin": "octocat", "oauthScopes": ["repo"], "oauthConnectedAt": "2026-01-01T00:00:00.000Z" })).await;
    let github = OAuthGitHub::new(Vec::new()).with_repositories(json!([repository()]));
    let env = client_env();
    oauth(&db, &github, &env).list_repositories("proj_2", None, None).await.unwrap();
    let original = view(&db, "int_1").await;
    assert_eq!((original["auth"]["state"].as_str(), original["config"]["oauthLogin"].as_str()), (Some("connected"), Some("octocat")));
    close(database, db).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_published_view_says_when_an_expiring_token_stops_working_and_never_carries_it() {
    let Some((database, db)) = open().await else { return };
    project(&db, "proj_pub").await;
    let expires_at = autopilot_contracts::js::now_ms() + 120_000.0;
    integration(&db, "int_pub", "proj_pub", json!({ "token": "ghp_secret_value", "repository": "acme/web", "oauthConnectedAt": "2026-01-01T00:00:00.000Z", "oauthExpiresAt": autopilot_contracts::js::iso_from_ms(expires_at) })).await;
    publish_native_views(&db, &json!({ "id": "int_pub" }), &["github".to_string()]).await.unwrap();
    let published: Value = sqlx::query_scalar("select published from project_integrations where id = 'int_pub'").fetch_one(&db).await.unwrap();
    assert!(!published.to_string().contains("ghp_secret_value"), "never a secret");
    assert_eq!((published["configured"].as_bool(), published["auth"]["state"].as_str()), (Some(true), Some("connected")));
    assert_eq!(published["authFrom"]["at"], autopilot_contracts::js::iso_from_ms(expires_at - 60_000.0), "the token stops working a minute early");
    assert_eq!(published["authFrom"]["auth"]["state"], "needs_reauth");
    close(database, db).await;
}

/* ------------------------------------------------------------------ */
/* routes                                                              */
/* ------------------------------------------------------------------ */

#[tokio::test(flavor = "multi_thread")]
async fn the_routes_answer_while_the_plugin_is_enabled_and_refuse_once_it_is_turned_off() {
    let Some(database) = Database::open().await else { return };
    let envs = [("GITHUB_OAUTH_CLIENT_ID", "client_test"), ("AUTOPILOT_BUG_REPORT_DRY_RUN", "1"), ("GITHUB_TOKEN", ""), ("GH_TOKEN", "")];
    let server = start_with(&database.data_dir(), &database.url, &envs).await;

    let (status, answer) = server.call("GET", "/api/integrations/github/oauth/status", None).await;
    assert_eq!(status, 200, "{answer}");
    assert_eq!(answer, json!({ "available": true, "scope": "repo workflow read:packages", "account": null }));

    let context = json!({
        "reportedAt": "2026-11-11T10:00:00.000Z",
        "view": { "name": "board", "label": "Board", "route": "board", "url": "autopilot://board" },
        "selection": { "projectFilter": "prj_1", "project": { "id": "prj_1", "name": "Notes API" }, "workstream": null, "projectTask": null },
        "app": { "commit": "ca51f63abcdef0123456789", "branch": "main", "startedAt": "2026-11-11T09:00:00.000Z", "shell": "native", "desktopPlatform": "darwin" },
        "runtime": { "connection": "live", "runtimesOnline": 0, "runtimes": [], "harnesses": [], "uiStall": null },
        "environment": { "userAgent": "test", "platform": "MacIntel", "language": "en-GB", "viewport": "1440x900", "pixelRatio": 2, "timeZone": "Europe/London" },
        "errors": [],
    });
    let (status, filed) = server.call("POST", "/api/bug-reports", Some(&json!({ "title": "A dry run", "description": "d", "context": context }))).await;
    assert_eq!(status, 200, "{filed}");
    assert_eq!(filed["dryRun"], true);
    let (status, refused) = server.call("POST", "/api/bug-reports", Some(&json!({ "title": " " }))).await;
    assert_eq!(status, 400, "{refused}");

    let (status, refused) = server.call("GET", "/api/app-releases/assets/not-a-number", None).await;
    assert_eq!(status, 400, "{refused}");
    let (status, refused) = server.call("POST", "/api/projects/p_missing/integrations/github/oauth/start", Some(&json!({}))).await;
    assert_eq!((status, refused["error"].as_str()), (400, Some("Unknown project")));
    let (status, refused) = server.call("POST", "/api/projects/p_missing/integrations/github/oauth/ghflow_x/poll", None).await;
    assert_eq!((status, refused["error"].as_str()), (400, Some("Unknown or expired GitHub OAuth flow")));

    let (status, answer) = server.call("POST", "/api/commands", Some(&command("plugin.disable", json!({ "pluginId": "autopilot.github" })))).await;
    assert!(status == 200 && answer["ok"] == true, "{answer}");
    for (method, path) in [("GET", "/api/integrations/github/oauth/status"), ("POST", "/api/bug-reports"), ("GET", "/api/app-releases/dev"), ("GET", "/api/projects/p1/integrations/github/repositories")] {
        let (status, answer) = server.call(method, path, None).await;
        assert_eq!(status, 404, "{method} {path}: {answer}");
    }

    drop(server);
    database.close().await;
}
