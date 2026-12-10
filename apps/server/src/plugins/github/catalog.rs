use std::sync::LazyLock;

use autopilot_contracts::js;
use regex::Regex;
use serde_json::{json, Value};
use sqlx::PgPool;

use super::account::{resolve_credential, text, Env};
use super::api::{redact_secrets, Credential, GithubError, Http};
use super::oauth::OAuth;
use super::repos::{self, NewRepository, Repository};
use crate::plugin_host::process::CallError;
use crate::plugins::native::{param, NativeTool};

const NO_CONNECTION: &str = "Connect GitHub before choosing or creating a repository.";
const MAX_CANDIDATES: usize = 20;

fn choice(repository: &Repository) -> Value {
    json!({
        "forge": "github",
        "fullName": repository.full_name,
        "owner": repository.owner,
        "name": repository.name,
        "private": repository.private,
        "defaultBranch": repository.default_branch,
        "description": repository.description,
        "remoteUrl": format!("{}.git", repository.html_url.trim_end_matches('/')),
    })
}

fn catalog_error(state: &str, message: impl Into<String>) -> CallError {
    CallError { message: message.into(), name: Some("RepositoryCatalogError".into()), state: Some(state.into()) }
}

fn caught(err: GithubError) -> CallError {
    static NO_CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^Connect GitHub|has no credential").unwrap());
    let message = redact_secrets(&err.message);
    if err.auth {
        return catalog_error("needs_reauthorization", message);
    }
    if NO_CREDENTIAL.is_match(&message) {
        return catalog_error("no_connection", NO_CONNECTION);
    }
    catalog_error("refused", message)
}

async fn credential(db: &PgPool, http: &dyn Http, env: &Env) -> Result<Credential, CallError> {
    let config = resolve_credential(db, None, http, env, js::now_ms()).await.map_err(caught)?;
    if config.token.is_empty() {
        return Err(catalog_error("no_connection", NO_CONNECTION));
    }
    Ok(config.credential())
}

pub async fn list(db: &PgPool, http: &dyn Http, env: &Env, project_id: &str, query: Option<&str>) -> Result<Value, CallError> {
    let oauth = OAuth { db, http, env, now_ms: js::now_ms() };
    let listed = oauth.list_repositories(project_id, None, query.filter(|query| !query.is_empty())).await.map_err(caught)?;
    Ok(json!({ "repositories": listed.repositories.iter().map(choice).collect::<Vec<_>>(), "truncated": listed.truncated }))
}

/// `repositories.list`, `.owners` or `.create`.
pub async fn call(db: &PgPool, http: &dyn Http, method: &str, args: &[Value]) -> Result<Value, CallError> {
    let env = Env::process();
    match method {
        "repositories.list" => list(db, http, &env, &js::to_string(args.first()).unwrap_or_default(), args.get(1).and_then(Value::as_str)).await,
        "repositories.owners" => {
            let credential = credential(db, http, &env).await?;
            repos::owners(http, &credential).await.map(|owners| json!(owners)).map_err(caught)
        }
        _ => {
            let credential = credential(db, http, &env).await?;
            let input = NewRepository::from_input(args.first().unwrap_or(&Value::Null));
            repos::create(http, &credential, &input).await.map(|created| choice(&created)).map_err(caught)
        }
    }
}

/// A named state, never a thrown error the agent has to parse.
pub async fn search(db: &PgPool, http: &dyn Http, env: &Env, project_id: &str, query: &str) -> Result<Value, CallError> {
    let listed = match list(db, http, env, project_id, Some(query)).await {
        Ok(listed) => listed,
        Err(err) if err.name.as_deref() == Some("RepositoryCatalogError") => {
            return Ok(json!({ "state": err.state, "forge": "github", "message": err.message }));
        }
        Err(err) => return Err(err),
    };
    let repositories = listed["repositories"].as_array().cloned().unwrap_or_default();
    if repositories.is_empty() {
        return Ok(json!({ "state": "no_matches", "forge": "github", "query": query }));
    }
    let truncated = listed["truncated"] == Value::Bool(true) || repositories.len() > MAX_CANDIDATES;
    Ok(json!({ "state": "ok", "forge": "github", "repositories": repositories.into_iter().take(MAX_CANDIDATES).collect::<Vec<_>>(), "truncated": truncated }))
}

pub const SEARCH_TOOL: &str = "repository.search";

pub fn search_tool() -> NativeTool {
    NativeTool {
        id: SEARCH_TOOL,
        name: "Find repositories",
        description: "Search the repositories the project's connected GitHub account can already reach.",
        usage: "autopilot tool autopilot.github.repository.search '{\"query\":\"billing\"}' — returns candidates, or a state: no_connection, needs_reauthorization, no_matches, refused. Then propose one with planning action add_repository (forge, fullName) or a new one with create_repository (forge, owner, name, visibility). The user always approves the exact repository first.",
        permission: "planning:read",
        parameters: json!([param("query", "string", "Part of the repository name or description. Empty lists everything reachable.", false)]),
        roles: &["pm"],
        checks_availability: false,
    }
}

/// A string, trimmed; anything else lists everything.
pub fn search_query(input: &Value) -> String {
    text(input.get("query"))
}

pub const REPOSITORY_PM_INSTRUCTIONS: &str = "When the project needs a repository, find one first with the autopilot.github.repository.search tool, and offer the relevant candidates. To link one, propose a planning action of kind add_repository; to make a new one, propose create_repository with owner, name and visibility. Nothing is linked or created until the user approves that exact action, even when tool auto-approve is on. If the user denies it, report that and propose again only if asked.";
