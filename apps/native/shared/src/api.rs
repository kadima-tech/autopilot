//! Typed client for the control-plane endpoints the native views read.
//!
//! The types mirror `packages/contracts` (`WorkstreamView`, `Snapshot`,
//! `StoredEvent`, the diff payload) but only carry the fields a native screen
//! renders. Unknown fields are ignored and malformed values fall back to
//! defaults, so a contract addition never breaks the desktop app.

use crate::de;
use serde::de::DeserializeOwned;
use serde::Deserialize;
use serde_json::{Map, Value};
use std::time::Duration;

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Project {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub name: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Run {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::number")]
    pub attempt: i64,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::string")]
    pub adapter: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub model: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub summary: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub error: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub started_at: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub finished_at: Option<String>,
}

impl Run {
    pub fn is_active(&self) -> bool {
        matches!(
            self.status.as_str(),
            "pending_approval" | "queued" | "leased" | "running"
        )
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Attention {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub kind: String,
    #[serde(deserialize_with = "de::string")]
    pub severity: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub detail: String,
    #[serde(deserialize_with = "de::string")]
    pub action: String,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Stats {
    #[serde(deserialize_with = "de::number")]
    pub files_changed: i64,
    #[serde(deserialize_with = "de::number")]
    pub additions: i64,
    #[serde(deserialize_with = "de::number")]
    pub deletions: i64,
    #[serde(deserialize_with = "de::number")]
    pub commits: i64,
    #[serde(deserialize_with = "de::number")]
    pub tests_passed: i64,
    #[serde(deserialize_with = "de::number")]
    pub tests_failed: i64,
    #[serde(deserialize_with = "de::number")]
    pub steps_done: i64,
    #[serde(deserialize_with = "de::number")]
    pub steps_total: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct ImportedSession {
    #[serde(deserialize_with = "de::opt_string")]
    pub harness: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub model: Option<String>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Workstream {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub project_id: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub objective: String,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::string")]
    pub branch: String,
    #[serde(deserialize_with = "de::string")]
    pub base_branch: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub repo_name: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub source: Option<String>,
    #[serde(deserialize_with = "de::opt")]
    pub imported_session: Option<ImportedSession>,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
    #[serde(deserialize_with = "de::string")]
    pub updated_at: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub pr_url: Option<String>,
    #[serde(deserialize_with = "de::opt_number")]
    pub pr_number: Option<i64>,
    #[serde(deserialize_with = "de::flag")]
    pub archived: bool,
    #[serde(deserialize_with = "de::opt")]
    pub latest_run: Option<Run>,
    #[serde(deserialize_with = "de::number")]
    pub run_count: i64,
    #[serde(deserialize_with = "de::vec")]
    pub attentions: Vec<Attention>,
    #[serde(deserialize_with = "de::opt")]
    pub change_request: Option<Value>,
    pub stats: Stats,
}

impl Workstream {
    /// Harness/model to show for the workstream, matching the web list.
    pub fn model_label(&self) -> Option<String> {
        let model = self
            .latest_run
            .as_ref()
            .and_then(|run| run.model.clone())
            .or_else(|| {
                self.imported_session
                    .as_ref()
                    .and_then(|session| session.model.clone())
            })?;
        Some(model.split('/').next().unwrap_or(&model).to_owned())
    }

    pub fn run_active(&self) -> bool {
        self.latest_run.as_ref().is_some_and(Run::is_active)
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Snapshot {
    #[serde(deserialize_with = "de::number")]
    pub cursor: i64,
    #[serde(deserialize_with = "de::vec")]
    pub projects: Vec<Project>,
    #[serde(deserialize_with = "de::vec")]
    pub workstreams: Vec<Workstream>,
    #[serde(deserialize_with = "de::string")]
    pub now: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct StoredEvent {
    #[serde(deserialize_with = "de::number")]
    pub seq: i64,
    #[serde(deserialize_with = "de::opt_string")]
    pub workstream_id: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub run_id: Option<String>,
    #[serde(rename = "type", deserialize_with = "de::string")]
    pub kind: String,
    #[serde(deserialize_with = "de::object")]
    pub payload: Map<String, Value>,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
}

impl StoredEvent {
    pub fn text(&self, key: &str) -> String {
        match self.payload.get(key) {
            Some(Value::String(text)) => text.clone(),
            Some(Value::Number(number)) => number.to_string(),
            Some(Value::Bool(flag)) => flag.to_string(),
            _ => String::new(),
        }
    }

    pub fn number(&self, key: &str) -> Option<f64> {
        self.payload.get(key).and_then(Value::as_f64)
    }

    pub fn flag(&self, key: &str) -> bool {
        matches!(self.payload.get(key), Some(Value::Bool(true)))
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct EventPage {
    #[serde(deserialize_with = "de::vec")]
    pub events: Vec<StoredEvent>,
    #[serde(deserialize_with = "de::flag")]
    pub has_more: bool,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Commit {
    #[serde(deserialize_with = "de::string")]
    pub sha: String,
    #[serde(deserialize_with = "de::string")]
    pub subject: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct NumStat {
    #[serde(deserialize_with = "de::string")]
    pub path: String,
    #[serde(deserialize_with = "de::number")]
    pub additions: i64,
    #[serde(deserialize_with = "de::number")]
    pub deletions: i64,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Diff {
    #[serde(deserialize_with = "de::string")]
    pub patch: String,
    #[serde(deserialize_with = "de::number")]
    pub files: i64,
    #[serde(deserialize_with = "de::number")]
    pub additions: i64,
    #[serde(deserialize_with = "de::number")]
    pub deletions: i64,
    #[serde(deserialize_with = "de::vec")]
    pub commits: Vec<Commit>,
    #[serde(deserialize_with = "de::vec")]
    pub numstat: Vec<NumStat>,
    #[serde(deserialize_with = "de::opt_string")]
    pub base: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub head: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub note: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApiError {
    /// Nothing answered: the control plane is down or the URL is wrong.
    Unreachable(String),
    Status {
        status: u16,
        message: String,
    },
    Decode(String),
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Unreachable(detail) => write!(f, "control plane unreachable: {detail}"),
            Self::Status { status, message } => write!(f, "HTTP {status}: {message}"),
            Self::Decode(detail) => write!(f, "unexpected response: {detail}"),
        }
    }
}

impl std::error::Error for ApiError {}

pub type ApiResult<T> = Result<T, ApiError>;

/// Blocking client. Call it from a background thread, never a UI thread.
#[derive(Clone)]
pub struct ApiClient {
    base: String,
    agent: ureq::Agent,
}

impl ApiClient {
    /// `base` is the API origin (`http://127.0.0.1:3001`) or the workbench
    /// origin, which proxies `/api`.
    pub fn new(base: impl Into<String>) -> Self {
        Self::with_timeout(base, Duration::from_secs(15))
    }

    pub fn with_timeout(base: impl Into<String>, timeout: Duration) -> Self {
        let base = base.into().trim().trim_end_matches('/').to_owned();
        Self {
            base,
            agent: ureq::AgentBuilder::new().timeout(timeout).build(),
        }
    }

    pub fn base(&self) -> &str {
        &self.base
    }

    pub fn url(&self, path: &str) -> String {
        format!("{}{}", self.base, path)
    }

    pub fn get_json<T: DeserializeOwned>(&self, path: &str) -> ApiResult<T> {
        let response = match self.agent.get(&self.url(path)).call() {
            Ok(response) => response,
            Err(ureq::Error::Status(status, response)) => {
                let message = response
                    .into_json::<Value>()
                    .ok()
                    .and_then(|body| body.get("error").and_then(Value::as_str).map(str::to_owned))
                    .unwrap_or_else(|| "request failed".to_owned());
                return Err(ApiError::Status { status, message });
            }
            Err(error) => return Err(ApiError::Unreachable(error.to_string())),
        };
        response
            .into_json::<T>()
            .map_err(|error| ApiError::Decode(error.to_string()))
    }

    pub fn health(&self) -> ApiResult<()> {
        self.get_json::<Value>("/api/health").map(|_| ())
    }

    pub fn snapshot(&self) -> ApiResult<Snapshot> {
        self.get_json("/api/snapshot")
    }

    /// The raw snapshot, for callers that apply their own lenient parsing.
    pub fn snapshot_value(&self) -> ApiResult<Value> {
        self.get_json("/api/snapshot")
    }

    pub fn workstreams(&self, archived: bool) -> ApiResult<Vec<Workstream>> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            #[serde(deserialize_with = "de::vec")]
            workstreams: Vec<Workstream>,
        }
        let path = if archived {
            "/api/workstreams?archived=1"
        } else {
            "/api/workstreams"
        };
        self.get_json::<Body>(path).map(|body| body.workstreams)
    }

    pub fn workstream(&self, id: &str) -> ApiResult<Workstream> {
        self.get_json(&format!("/api/workstreams/{}", encode(id)))
    }

    /// Newest page of a workstream's events, or the page older than `before`.
    pub fn workstream_events(
        &self,
        id: &str,
        before: Option<i64>,
        limit: u32,
    ) -> ApiResult<EventPage> {
        let mut path = format!("/api/workstreams/{}/events?limit={limit}", encode(id));
        if let Some(before) = before {
            path.push_str(&format!("&before={before}"));
        }
        self.get_json(&path)
    }

    pub fn workstream_diff(&self, id: &str) -> ApiResult<Diff> {
        self.get_json(&format!("/api/workstreams/{}/diff", encode(id)))
    }

    pub fn run_diff(&self, run_id: &str) -> ApiResult<Diff> {
        self.get_json(&format!("/api/runs/{}/diff", encode(run_id)))
    }
}

/// Percent-encode a path segment. Ids are opaque strings from the API.
fn encode(segment: &str) -> String {
    let mut out = String::with_capacity(segment.len());
    for byte in segment.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn workstreams_parse_leniently_and_drop_malformed_rows() {
        let snapshot: Snapshot = serde_json::from_value(json!({
            "cursor": 42,
            "projects": [{ "id": "p1", "name": "Notes" }],
            "workstreams": [
                {
                    "id": "ws_1",
                    "projectId": "p1",
                    "title": "Add search",
                    "objective": null,
                    "status": "running",
                    "branch": "ap/search",
                    "prNumber": 12,
                    "latestRun": { "id": "run_1", "status": "running", "model": "anthropic/claude", "attempt": 1 },
                    "attentions": [{ "id": "a", "kind": "approval", "title": "Approve" }, 7],
                    "stats": { "filesChanged": 3, "additions": 10, "deletions": "2" },
                    "futureField": { "ignored": true }
                },
                "not a workstream"
            ]
        }))
        .expect("snapshot");
        assert_eq!(snapshot.cursor, 42);
        assert_eq!(snapshot.workstreams.len(), 1);
        let ws = &snapshot.workstreams[0];
        assert_eq!(ws.objective, "");
        assert_eq!(ws.pr_number, Some(12));
        assert_eq!(ws.attentions.len(), 1);
        assert_eq!(ws.stats.deletions, 2);
        assert_eq!(ws.model_label().as_deref(), Some("anthropic"));
        assert!(ws.run_active());
    }

    #[test]
    fn events_keep_their_type_and_payload() {
        let page: EventPage = serde_json::from_value(json!({
            "events": [{
                "seq": 7, "workstreamId": "ws_1", "runId": null, "type": "tool.call",
                "payload": { "name": "bash", "ok": true }, "actorId": "agent", "createdAt": "2026-01-01T00:00:00.000Z"
            }],
            "hasMore": true
        }))
        .expect("page");
        assert!(page.has_more);
        assert_eq!(page.events[0].kind, "tool.call");
        assert_eq!(page.events[0].text("name"), "bash");
        assert!(page.events[0].flag("ok"));
    }

    #[test]
    fn path_segments_are_encoded() {
        assert_eq!(encode("ws_1"), "ws_1");
        assert_eq!(encode("a/b c"), "a%2Fb%20c");
    }

    #[test]
    fn base_url_is_normalised() {
        let client = ApiClient::new("http://127.0.0.1:3001/ ");
        assert_eq!(
            client.url("/api/health"),
            "http://127.0.0.1:3001/api/health"
        );
    }

    #[test]
    fn an_unreachable_server_is_reported_as_such() {
        let client = ApiClient::with_timeout("http://127.0.0.1:9", Duration::from_millis(300));
        assert!(matches!(client.health(), Err(ApiError::Unreachable(_))));
    }
}
