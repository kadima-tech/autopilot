//! The repositories a GitHub account can reach, and creating one
//! (`listGithubRepositories`, `createGithubRepository`, `listGithubRepositoryOwners`).

use autopilot_contracts::js;
use serde_json::{json, Value};

use super::account::text;
use super::api::{api_request, Credential, GithubError, Http};
use crate::auth::encode_uri_component;

const PAGE_SIZE: usize = 100;
const PAGE_LIMIT: usize = 10;
pub const MAX_REPOSITORIES: usize = PAGE_SIZE * PAGE_LIMIT;

/// `GithubRepositorySummary`.
#[derive(Debug, Clone, PartialEq)]
pub struct Repository {
    pub full_name: String,
    pub owner: String,
    pub name: String,
    pub private: bool,
    pub default_branch: Option<String>,
    pub description: Option<String>,
    pub html_url: String,
    pub pushed_at: Option<String>,
}

impl Repository {
    pub fn json(&self) -> Value {
        json!({
            "fullName": self.full_name,
            "owner": self.owner,
            "name": self.name,
            "private": self.private,
            "defaultBranch": self.default_branch,
            "description": self.description,
            "htmlUrl": self.html_url,
            "pushedAt": self.pushed_at,
        })
    }
}

/// `GithubRepositoryList`: `truncated` when the page cap stopped the read before GitHub ran out.
#[derive(Debug, Clone, PartialEq)]
pub struct RepositoryList {
    pub repositories: Vec<Repository>,
    pub truncated: bool,
}

impl RepositoryList {
    pub fn json(&self) -> Value {
        json!({ "repositories": self.repositories.iter().map(Repository::json).collect::<Vec<_>>(), "truncated": self.truncated })
    }
}

fn optional(value: Option<&Value>) -> Option<String> {
    Some(text(value)).filter(|text| !text.is_empty())
}

fn repository(node: &Value) -> Option<Repository> {
    let full_name = optional(node.get("full_name"))?;
    let owner = optional(node.pointer("/owner/login"))?;
    let name = optional(node.get("name"))?;
    Some(Repository {
        html_url: optional(node.get("html_url")).unwrap_or_else(|| format!("https://github.com/{full_name}")),
        full_name,
        owner,
        name,
        private: node.get("private") == Some(&Value::Bool(true)),
        default_branch: optional(node.get("default_branch")),
        description: optional(node.get("description")),
        pushed_at: optional(node.get("pushed_at")),
    })
}

/// Repositories the connected account can see, for the link picker: up to
/// 1,000, filtered by `query` (name or description) on the server.
pub async fn list(http: &dyn Http, credential: &Credential, query: Option<&str>, max: Option<usize>) -> Result<RepositoryList, GithubError> {
    let query = js::trim(query.unwrap_or_default()).to_lowercase();
    let max = max.map_or(MAX_REPOSITORIES, |max| max.clamp(1, MAX_REPOSITORIES));
    let mut repositories: Vec<Repository> = Vec::new();
    let mut seen = std::collections::HashSet::new();
    let mut truncated = false;
    for page in 1..=PAGE_LIMIT {
        let path = format!("/user/repos?per_page={PAGE_SIZE}&page={page}&sort=full_name&direction=asc");
        let payload = api_request(http, credential, &path, "GET", None).await?;
        let Some(nodes) = payload.as_array() else { return Err(GithubError::new("GitHub returned an unexpected repository list")) };
        for node in nodes {
            let Some(found) = repository(node) else { continue };
            if !seen.insert(found.full_name.to_lowercase()) {
                continue;
            }
            let matches = found.full_name.to_lowercase().contains(&query) || found.description.as_deref().unwrap_or_default().to_lowercase().contains(&query);
            if !query.is_empty() && !matches {
                continue;
            }
            repositories.push(found);
            if repositories.len() >= max {
                truncated = true;
                break;
            }
        }
        if truncated || nodes.len() < PAGE_SIZE {
            break;
        }
    }
    Ok(RepositoryList { repositories, truncated })
}

/// What a new repository is (`{ owner?, name, visibility, description? }`).
#[derive(Debug, Clone, PartialEq)]
pub struct NewRepository {
    pub owner: String,
    pub name: String,
    pub private: bool,
    pub description: Option<String>,
}

impl NewRepository {
    pub fn from_input(input: &Value) -> NewRepository {
        NewRepository {
            owner: text(input.get("owner")),
            name: js::to_string(input.get("name")).unwrap_or_default(),
            private: input.get("visibility").and_then(Value::as_str) == Some("private"),
            description: input.get("description").filter(|description| js::truthy(Some(description))).and_then(|description| js::to_string(Some(description))),
        }
    }
}

/// Create a repository under the connected account, or under an organization
/// it can create repositories in. GitHub's own refusal is passed on as given.
pub async fn create(http: &dyn Http, credential: &Credential, input: &NewRepository) -> Result<Repository, GithubError> {
    let mut endpoint = "/user/repos".to_string();
    if !input.owner.is_empty() {
        let viewer = api_request(http, credential, "/user", "GET", None).await?;
        if text(viewer.get("login")).to_lowercase() != input.owner.to_lowercase() {
            endpoint = format!("/orgs/{}/repos", encode_uri_component(&input.owner));
        }
    }
    let mut body = json!({ "name": input.name, "private": input.private, "auto_init": false });
    if let Some(description) = &input.description {
        body["description"] = json!(description);
    }
    let payload = api_request(http, credential, &endpoint, "POST", Some(&body)).await?;
    repository(&payload).ok_or_else(|| GithubError::new("GitHub created the repository but returned an unexpected answer"))
}

/// The accounts a repository can be created under: the connected login first, then its organisations.
pub async fn owners(http: &dyn Http, credential: &Credential) -> Result<Vec<String>, GithubError> {
    let viewer = api_request(http, credential, "/user", "GET", None).await?;
    let organisations = api_request(http, credential, "/user/orgs?per_page=100", "GET", None).await?;
    let mut logins: Vec<String> = Vec::new();
    for node in std::iter::once(&viewer).chain(organisations.as_array().into_iter().flatten()) {
        let login = text(node.get("login"));
        if !login.is_empty() && !logins.contains(&login) {
            logins.push(login);
        }
    }
    Ok(logins)
}
