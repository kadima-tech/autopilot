//! GitHub's OAuth device flow and repository picker, as the web runs them
//! (`GithubReconnect.tsx`, `startGithubOAuth` / `pollGithubOAuth` /
//! `fetchGithubRepositories` / `fetchGithubOAuthStatus`). The device code and
//! token stay on the server; only the short user code reaches the client.

use crate::api::{encode, ApiClient, ApiError};
use crate::de;
use crate::projects::integrations::GithubAccount;
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::Duration;

/// One started device-flow attempt.
#[derive(Debug, Clone, PartialEq)]
pub struct DeviceFlow {
    pub flow_id: String,
    pub user_code: String,
    pub verification_uri: String,
    pub expires_at: String,
    pub interval_seconds: f64,
}

fn text(value: &Value, key: &str) -> Option<String> {
    match value.get(key)? {
        Value::String(s) if !s.is_empty() => Some(s.clone()),
        Value::Number(n) => Some(n.to_string()),
        _ => None,
    }
}

impl DeviceFlow {
    /// The `oauth/start` reply; an attempt missing its id, code or URL is refused.
    pub fn parse(body: &Value) -> Result<Self, String> {
        match (
            text(body, "flowId"),
            text(body, "userCode"),
            text(body, "verificationUri"),
        ) {
            (Some(flow_id), Some(user_code), Some(verification_uri)) => Ok(Self {
                flow_id,
                user_code,
                verification_uri,
                expires_at: text(body, "expiresAt").unwrap_or_default(),
                interval_seconds: body
                    .get("intervalSeconds")
                    .and_then(Value::as_f64)
                    .unwrap_or(5.),
            }),
            _ => Err("GitHub OAuth returned an incomplete device flow.".to_owned()),
        }
    }
}

/// One `oauth/:flowId/poll` answer.
#[derive(Debug, Clone, PartialEq)]
pub enum OAuthPoll {
    Pending { interval_seconds: f64 },
    Complete { login: Option<String> },
    Error(String),
}

impl OAuthPoll {
    pub fn parse(body: &Value) -> Self {
        match body.get("state").and_then(Value::as_str) {
            Some("complete") => OAuthPoll::Complete {
                login: text(body, "login"),
            },
            Some("error") => OAuthPoll::Error(text(body, "error").unwrap_or_default()),
            _ => OAuthPoll::Pending {
                interval_seconds: body
                    .get("intervalSeconds")
                    .and_then(Value::as_f64)
                    .unwrap_or(0.),
            },
        }
    }
}

/// `Math.max(5, Number(intervalSeconds) || 5)` seconds.
pub fn poll_delay(interval_seconds: f64) -> Duration {
    let seconds = if interval_seconds.is_finite() && interval_seconds != 0. {
        interval_seconds
    } else {
        5.
    };
    Duration::from_secs_f64(seconds.max(5.))
}

/// What the poll loop does after an answer.
#[derive(Debug, Clone, PartialEq)]
pub enum Step {
    /// Poll again after this long.
    Wait(Duration),
    /// Authorised: refresh, and tell the panel this sentence.
    Connected { reconnected: String },
    /// The attempt is over (refused, expired, cancelled or unreachable).
    Stopped,
}

/// `GithubReconnect`'s state: the attempt in flight and its messages.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Reconnect {
    pub flow: Option<DeviceFlow>,
    /// Waiting for `oauth/start` to answer.
    pub starting: bool,
    pub note: Option<String>,
    pub error: Option<String>,
    pub next_step: Option<String>,
}

impl Reconnect {
    pub fn begin(&mut self) {
        *self = Reconnect {
            starting: true,
            ..Default::default()
        };
    }

    /// Apply the `oauth/start` answer. `true` when an attempt began, so the
    /// caller opens the verification page and starts polling at once.
    pub fn started(&mut self, result: Result<DeviceFlow, String>) -> bool {
        self.starting = false;
        match result {
            Ok(flow) => {
                self.note = Some(format!(
                    "Enter the code {} on GitHub to finish reconnecting.",
                    flow.user_code
                ));
                self.flow = Some(flow);
                true
            }
            Err(error) => {
                self.error = Some(error);
                self.next_step = Some("Check that GITHUB_OAUTH_CLIENT_ID belongs to an OAuth App with Device Flow enabled, then try again.".to_owned());
                false
            }
        }
    }

    /// Apply a poll answer. An answer for an attempt that is no longer the
    /// current one (cancelled, or replaced) is ignored.
    pub fn polled(&mut self, flow_id: &str, result: Result<OAuthPoll, String>) -> Step {
        if self.flow.as_ref().map(|f| f.flow_id.as_str()) != Some(flow_id) {
            return Step::Stopped;
        }
        match result {
            Err(error) => {
                self.fail(error, "Try the reconnect again when GitHub is reachable.");
                Step::Stopped
            }
            Ok(OAuthPoll::Error(error)) => {
                self.fail(error, "Start the reconnect again when you are ready.");
                Step::Stopped
            }
            Ok(OAuthPoll::Pending { interval_seconds }) => Step::Wait(poll_delay(interval_seconds)),
            Ok(OAuthPoll::Complete { login }) => {
                self.flow = None;
                let (note, reconnected) = match login {
                    Some(login) => (
                        format!("Connected to GitHub as @{login}."),
                        format!("Reconnected to GitHub as @{login}."),
                    ),
                    None => (
                        "Connected to GitHub.".to_owned(),
                        "Reconnected to GitHub.".to_owned(),
                    ),
                };
                self.note = Some(note);
                Step::Connected { reconnected }
            }
        }
    }

    fn fail(&mut self, error: String, next_step: &str) {
        self.flow = None;
        self.error = Some(error);
        self.next_step = Some(next_step.to_owned());
    }

    pub fn cancel(&mut self) {
        self.flow = None;
        self.note = Some("GitHub reconnect cancelled.".to_owned());
    }

    /// `Reconnect failed. <error> <next step>`.
    pub fn failure(&self) -> Option<String> {
        let error = self.error.as_ref()?;
        Some(match &self.next_step {
            Some(next) => format!("Reconnect failed. {error} {next}"),
            None => format!("Reconnect failed. {error}"),
        })
    }
}

/// A repository the connected account can link (`GithubRepository`).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Repository {
    #[serde(deserialize_with = "de::string")]
    pub full_name: String,
    #[serde(deserialize_with = "de::flag")]
    pub private: bool,
    #[serde(deserialize_with = "de::opt_string")]
    pub default_branch: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub description: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(default)]
pub struct RepositoryList {
    #[serde(deserialize_with = "de::vec")]
    pub repositories: Vec<Repository>,
    #[serde(deserialize_with = "de::flag")]
    pub truncated: bool,
}

/// The picker's search: name or description, case-insensitive.
pub fn filter_repositories<'a>(repositories: &'a [Repository], query: &str) -> Vec<&'a Repository> {
    let query = query.trim().to_lowercase();
    repositories
        .iter()
        .filter(|repo| {
            query.is_empty()
                || repo.full_name.to_lowercase().contains(&query)
                || repo
                    .description
                    .as_deref()
                    .unwrap_or_default()
                    .to_lowercase()
                    .contains(&query)
        })
        .collect()
}

/// The `oauth/start` body.
pub fn start_body(integration_id: Option<&str>, config: Value) -> Value {
    match integration_id {
        Some(id) => json!({ "integrationId": id, "config": config }),
        None => json!({ "config": config }),
    }
}

pub fn repositories_path(project_id: &str, integration_id: Option<&str>) -> String {
    let base = format!(
        "/api/projects/{}/integrations/github/repositories",
        encode(project_id)
    );
    match integration_id {
        Some(id) => format!("{base}?integrationId={}", encode(id)),
        None => base,
    }
}

/// The server's `error`, or `HTTP <status>` when it sent none, as the web shows.
fn refusal(error: ApiError) -> String {
    match error {
        ApiError::Status { status, message } if message == "request failed" => {
            format!("HTTP {status}")
        }
        other => other.message(),
    }
}

/// What `GET /api/integrations/github/oauth/status` reports.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct OAuthStatus {
    /// Whether the server can start the device flow.
    pub available: bool,
    /// The install's already-authorized GitHub account, if any.
    pub account: Option<GithubAccount>,
}

impl OAuthStatus {
    pub fn parse(body: &Value) -> Self {
        Self {
            available: body.get("available") == Some(&Value::Bool(true)),
            account: GithubAccount::shared(body),
        }
    }
}

/// `GET /api/integrations/github/oauth/status`; unreachable reads as
/// unavailable with no account.
pub fn oauth_status(client: &ApiClient) -> OAuthStatus {
    client
        .get_json::<Value>("/api/integrations/github/oauth/status")
        .map(|body| OAuthStatus::parse(&body))
        .unwrap_or_default()
}

pub fn repositories(
    client: &ApiClient,
    project_id: &str,
    integration_id: Option<&str>,
) -> Result<RepositoryList, String> {
    client
        .get_json(&repositories_path(project_id, integration_id))
        .map_err(refusal)
}

pub fn start(
    client: &ApiClient,
    project_id: &str,
    integration_id: Option<&str>,
    config: Value,
) -> Result<DeviceFlow, String> {
    let path = format!(
        "/api/projects/{}/integrations/github/oauth/start",
        encode(project_id)
    );
    let body = client
        .send_json("POST", &path, start_body(integration_id, config))
        .map_err(refusal)?;
    DeviceFlow::parse(&body)
}

pub fn poll(client: &ApiClient, project_id: &str, flow_id: &str) -> Result<OAuthPoll, String> {
    let path = format!(
        "/api/projects/{}/integrations/github/oauth/{}/poll",
        encode(project_id),
        encode(flow_id)
    );
    client
        .send_json("POST", &path, json!({}))
        .map(|body| OAuthPoll::parse(&body))
        .map_err(refusal)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn flow() -> DeviceFlow {
        DeviceFlow::parse(&json!({
            "flowId": "f1",
            "userCode": "ABCD-1234",
            "verificationUri": "https://github.com/login/device",
            "expiresAt": "2026-01-01T00:15:00Z",
            "intervalSeconds": 5,
        }))
        .unwrap()
    }

    #[test]
    fn an_incomplete_start_is_refused() {
        assert_eq!(flow().user_code, "ABCD-1234");
        assert_eq!(
            DeviceFlow::parse(&json!({ "flowId": "f1", "userCode": "X" })),
            Err("GitHub OAuth returned an incomplete device flow.".to_owned())
        );
        let defaults = DeviceFlow::parse(&json!({
            "flowId": "f", "userCode": "c", "verificationUri": "u"
        }))
        .unwrap();
        assert_eq!(defaults.interval_seconds, 5.);
    }

    #[test]
    fn poll_answers_parse() {
        assert_eq!(
            OAuthPoll::parse(&json!({ "state": "pending", "intervalSeconds": 10 })),
            OAuthPoll::Pending {
                interval_seconds: 10.
            }
        );
        assert_eq!(
            OAuthPoll::parse(&json!({ "state": "complete", "login": "octo", "scopes": [] })),
            OAuthPoll::Complete {
                login: Some("octo".into())
            }
        );
        assert_eq!(
            OAuthPoll::parse(&json!({ "state": "complete", "login": null })),
            OAuthPoll::Complete { login: None }
        );
        assert_eq!(
            OAuthPoll::parse(
                &json!({ "state": "error", "error": "GitHub authorization was cancelled." })
            ),
            OAuthPoll::Error("GitHub authorization was cancelled.".into())
        );
    }

    #[test]
    fn polling_waits_at_least_five_seconds() {
        assert_eq!(poll_delay(0.), Duration::from_secs(5));
        assert_eq!(poll_delay(f64::NAN), Duration::from_secs(5));
        assert_eq!(poll_delay(2.), Duration::from_secs(5));
        assert_eq!(poll_delay(10.), Duration::from_secs(10));
    }

    #[test]
    fn a_started_flow_polls_until_connected() {
        let mut state = Reconnect::default();
        state.begin();
        assert!(state.starting);
        assert!(state.started(Ok(flow())));
        assert!(!state.starting);
        assert_eq!(
            state.note.as_deref(),
            Some("Enter the code ABCD-1234 on GitHub to finish reconnecting.")
        );
        assert_eq!(
            state.polled(
                "f1",
                Ok(OAuthPoll::Pending {
                    interval_seconds: 0.
                })
            ),
            Step::Wait(Duration::from_secs(5))
        );
        assert_eq!(
            state.polled(
                "f1",
                Ok(OAuthPoll::Complete {
                    login: Some("octo".into())
                })
            ),
            Step::Connected {
                reconnected: "Reconnected to GitHub as @octo.".into()
            }
        );
        assert_eq!(state.flow, None);
        assert_eq!(state.note.as_deref(), Some("Connected to GitHub as @octo."));
        assert_eq!(state.failure(), None);
    }

    #[test]
    fn a_failed_start_names_the_next_step() {
        let mut state = Reconnect::default();
        state.begin();
        assert!(!state.started(Err("GitHub OAuth is not configured".into())));
        assert_eq!(
            state.failure().unwrap(),
            "Reconnect failed. GitHub OAuth is not configured Check that GITHUB_OAUTH_CLIENT_ID belongs to an OAuth App with Device Flow enabled, then try again."
        );
    }

    #[test]
    fn denied_expired_and_unreachable_stop_polling() {
        for (answer, next) in [
            (
                Ok(OAuthPoll::Error(
                    "The GitHub device code expired before it was approved. Start the connection again.".into(),
                )),
                "Start the reconnect again when you are ready.",
            ),
            (
                Err("HTTP 502".to_owned()),
                "Try the reconnect again when GitHub is reachable.",
            ),
        ] {
            let mut state = Reconnect::default();
            state.started(Ok(flow()));
            assert_eq!(state.polled("f1", answer), Step::Stopped);
            assert_eq!(state.flow, None);
            assert!(state.failure().unwrap().ends_with(next));
        }
    }

    #[test]
    fn a_cancelled_flow_ignores_late_answers() {
        let mut state = Reconnect::default();
        state.started(Ok(flow()));
        state.cancel();
        assert_eq!(state.note.as_deref(), Some("GitHub reconnect cancelled."));
        assert_eq!(
            state.polled("f1", Ok(OAuthPoll::Complete { login: None })),
            Step::Stopped
        );
        assert_eq!(state.note.as_deref(), Some("GitHub reconnect cancelled."));
    }

    #[test]
    fn repositories_filter_by_name_or_description() {
        let repos = vec![
            Repository {
                full_name: "acme/App".into(),
                ..Default::default()
            },
            Repository {
                full_name: "acme/site".into(),
                description: Some("Marketing app".into()),
                ..Default::default()
            },
            Repository {
                full_name: "acme/infra".into(),
                ..Default::default()
            },
        ];
        assert_eq!(filter_repositories(&repos, "  ").len(), 3);
        let names: Vec<_> = filter_repositories(&repos, "APP")
            .into_iter()
            .map(|r| r.full_name.as_str())
            .collect();
        assert_eq!(names, ["acme/App", "acme/site"]);
    }

    #[test]
    fn request_shapes() {
        assert_eq!(
            start_body(Some("i1"), json!({ "importIssues": true })),
            json!({ "integrationId": "i1", "config": { "importIssues": true } })
        );
        assert_eq!(start_body(None, json!({})), json!({ "config": {} }));
        assert_eq!(
            repositories_path("p 1", Some("i/1")),
            "/api/projects/p%201/integrations/github/repositories?integrationId=i%2F1"
        );
        assert_eq!(
            refusal(ApiError::Status {
                status: 400,
                message: "request failed".into()
            }),
            "HTTP 400"
        );
        let list: RepositoryList = serde_json::from_value(json!({
            "repositories": [{ "fullName": "a/b", "private": true, "defaultBranch": "main", "description": null }],
            "truncated": true,
        }))
        .unwrap();
        assert!(list.truncated && list.repositories[0].private);
    }
}
