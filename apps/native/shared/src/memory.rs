//! Project memory: the read models, the local search/correction client and
//! the wording the native Memory tab and worker note use. The server owns
//! retrieval, selection and the write path; this module never invents a
//! memory and never writes one directly.

use crate::api::{encode, ApiClient, ApiError, ApiResult};
use crate::de;
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MemoryAuthor {
    #[serde(deserialize_with = "de::string")]
    pub kind: String,
    #[serde(deserialize_with = "de::string")]
    pub id: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MemorySourceRef {
    #[serde(deserialize_with = "de::string")]
    pub surface: String,
    #[serde(deserialize_with = "de::string")]
    pub id: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MemoryItem {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub project_id: String,
    #[serde(deserialize_with = "de::string")]
    pub owner_project_id: String,
    #[serde(deserialize_with = "de::string")]
    pub title: String,
    #[serde(deserialize_with = "de::string")]
    pub statement: String,
    #[serde(deserialize_with = "de::vec")]
    pub tags: Vec<String>,
    #[serde(deserialize_with = "de::number")]
    pub importance: i64,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::number")]
    pub revision: i64,
    #[serde(deserialize_with = "de::opt_string")]
    pub supersedes_id: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub superseded_by_id: Option<String>,
    #[serde(deserialize_with = "de::opt")]
    pub source: Option<MemorySourceRef>,
    pub author: MemoryAuthor,
    #[serde(deserialize_with = "de::string")]
    pub assessed_by: String,
    #[serde(deserialize_with = "de::string")]
    pub assessed_at: String,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
    #[serde(deserialize_with = "de::string")]
    pub updated_at: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub retired_at: Option<String>,
    #[serde(deserialize_with = "de::opt_string")]
    pub retired_by: Option<String>,
    #[serde(deserialize_with = "de::flag")]
    pub shared: bool,
    #[serde(deserialize_with = "de::opt_string")]
    pub shared_from_project_id: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub citation: String,
    pub score: Option<f64>,
    #[serde(deserialize_with = "de::vec")]
    pub reasons: Vec<String>,
}

impl MemoryItem {
    pub fn heading(&self) -> String {
        if self.title.trim().is_empty() {
            self.statement.chars().take(72).collect()
        } else {
            self.title.clone()
        }
    }

    pub fn is_active(&self) -> bool {
        self.status == "active"
    }

    /// The one-line provenance the notice and page share.
    pub fn provenance(&self) -> String {
        if self.citation.trim().is_empty() {
            format!("v{} · {}", self.revision, self.assessed_by)
        } else {
            self.citation.clone()
        }
    }
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MemoryVersion {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::number")]
    pub revision: i64,
    #[serde(deserialize_with = "de::string")]
    pub statement: String,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::string")]
    pub correction_reason: String,
    #[serde(deserialize_with = "de::string")]
    pub corrected_by: String,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MemoryShare {
    #[serde(deserialize_with = "de::string")]
    pub to_project_id: String,
    #[serde(deserialize_with = "de::string")]
    pub shared_by: String,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MemoryDetail {
    #[serde(flatten)]
    pub memory: MemoryItem,
    #[serde(deserialize_with = "de::vec")]
    pub versions: Vec<MemoryVersion>,
    #[serde(deserialize_with = "de::vec")]
    pub shares: Vec<MemoryShare>,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MemoryEmbedding {
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::string")]
    pub reason: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MemoryIndexState {
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub indexed_at: Option<String>,
    #[serde(deserialize_with = "de::number")]
    pub pending: i64,
    #[serde(deserialize_with = "de::opt_string")]
    pub error: Option<String>,
    pub embedding: MemoryEmbedding,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MemorySearchResponse {
    #[serde(deserialize_with = "de::string")]
    pub query: String,
    #[serde(deserialize_with = "de::vec")]
    pub items: Vec<MemoryItem>,
    #[serde(deserialize_with = "de::number")]
    pub total: i64,
    #[serde(deserialize_with = "de::number")]
    pub limit: i64,
    #[serde(deserialize_with = "de::number")]
    pub offset: i64,
    #[serde(deserialize_with = "de::string")]
    pub state: String,
    pub index: MemoryIndexState,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MemorySelection {
    #[serde(deserialize_with = "de::vec")]
    pub memory_ids: Vec<String>,
    #[serde(deserialize_with = "de::vec")]
    pub items: Vec<MemoryItem>,
    #[serde(deserialize_with = "de::string")]
    pub query: String,
    #[serde(deserialize_with = "de::number")]
    pub token_estimate: i64,
    #[serde(deserialize_with = "de::number")]
    pub char_count: i64,
    #[serde(deserialize_with = "de::string")]
    pub note: String,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct WorkerMemoryContext {
    #[serde(deserialize_with = "de::string")]
    pub run_id: String,
    #[serde(deserialize_with = "de::string")]
    pub workstream_id: String,
    #[serde(deserialize_with = "de::string")]
    pub project_id: String,
    #[serde(deserialize_with = "de::opt_string")]
    pub task_id: Option<String>,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
    pub selection: MemorySelection,
}

#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct MemoryCandidate {
    #[serde(deserialize_with = "de::string")]
    pub id: String,
    #[serde(deserialize_with = "de::string")]
    pub statement: String,
    #[serde(deserialize_with = "de::string")]
    pub evidence: String,
    #[serde(deserialize_with = "de::string")]
    pub status: String,
    #[serde(deserialize_with = "de::string")]
    pub created_at: String,
}

/// The status filter as the page renders it: label and API value.
pub const MEMORY_FILTERS: [(&str, &str); 4] = [
    ("Active", "active"),
    ("Superseded", "superseded"),
    ("Retired", "retired"),
    ("All", "all"),
];

pub fn filter_value(index: usize) -> &'static str {
    MEMORY_FILTERS
        .get(index)
        .map(|(_, value)| *value)
        .unwrap_or("active")
}

/// A short result line; the score/reasons are the search contract, so show
/// them rather than a fabricated snippet.
pub fn match_line(memory: &MemoryItem) -> String {
    let score = memory
        .score
        .map(|score| format!("{score:.3}"))
        .unwrap_or_else(|| "—".to_owned());
    let reasons = if memory.reasons.is_empty() {
        "Project memory".to_owned()
    } else {
        memory.reasons.join(" · ")
    };
    format!("score {score} · {reasons}")
}

pub fn index_label(index: &MemoryIndexState) -> String {
    match index.status.as_str() {
        "building" => format!("Index building · {} pending", index.pending),
        "unavailable" => format!(
            "Index unavailable{} · retry",
            index
                .error
                .as_deref()
                .filter(|error| !error.trim().is_empty())
                .map(|error| format!(": {error}"))
                .unwrap_or_default()
        ),
        _ => match index.indexed_at.as_deref() {
            Some(at) => format!(
                "Keyword index ready · {}",
                at.chars().take(16).collect::<String>()
            ),
            None => "Keyword index ready".to_owned(),
        },
    }
}

/// Where a claim came from: the session that settled it, who assessed it and
/// when, and who forgot it if it no longer takes part in recall.
pub fn origin_line(memory: &MemoryItem) -> String {
    let by = if memory.assessed_by.trim().is_empty() {
        "the PM"
    } else {
        memory.assessed_by.as_str()
    };
    let date: String = memory.assessed_at.chars().take(10).collect();
    let mut line = match &memory.source {
        Some(source) if !source.id.is_empty() => {
            let surface = match source.surface.as_str() {
                "pm" | "planning" | "" => "PM session".to_owned(),
                other => format!("{other} session"),
            };
            format!("From {surface} {} · written by {by}", source.id)
        }
        _ => format!("Written by {by}"),
    };
    if !date.is_empty() {
        line.push_str(&format!(" · {date}"));
    }
    if memory.status == "retired" {
        let who = memory.retired_by.as_deref().unwrap_or("the user");
        line.push_str(&format!(" · forgotten by {who}; no longer recalled"));
    }
    line
}

/// Why results are keyword-only; the server's reason is already a sentence.
pub fn embedding_hint(reason: &str) -> String {
    let reason = reason.trim().trim_end_matches('.');
    format!("Semantic search unavailable: {reason}. Keyword results are shown.")
}

/// The reason recorded when the user forgets a claim from the Memory tab.
pub const FORGET_REASON: &str = "Forgotten by the user";

/// The correction that forgets a claim: it is retired, so it stops being
/// recalled while its history stays.
pub fn forget_body(expected_revision: i64) -> Value {
    correction_body(None, None, FORGET_REASON, expected_revision, true)
}

pub fn empty_message(state: &str, query: &str) -> &'static str {
    match state {
        "empty" => "Project memory is empty. Nothing has been written yet: the PM writes a claim when a session settles something durable, and recall stays empty until then.",
        "no-match" => if query.trim().is_empty() {
            "No memory matches this filter. Forgotten claims are listed under Retired."
        } else {
            "No memory matches this search."
        },
        _ => "",
    }
}

pub fn correction_body(
    statement: Option<&str>,
    title: Option<&str>,
    reason: &str,
    expected_revision: i64,
    retire: bool,
) -> Value {
    let mut body = json!({
        "expectedRevision": expected_revision,
        "reason": reason,
        "retire": retire,
    });
    if let Some(statement) = statement.filter(|value| !value.trim().is_empty()) {
        body["statement"] = json!(statement.trim());
    }
    if let Some(title) = title.filter(|value| !value.trim().is_empty()) {
        body["title"] = json!(title.trim());
    }
    body
}

fn query_value(value: &str) -> String {
    value
        .bytes()
        .map(|byte| match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                (byte as char).to_string()
            }
            b' ' => "%20".to_owned(),
            other => format!("%{other:02X}"),
        })
        .collect()
}

impl ApiClient {
    /// One page of the project's memory search/list. An empty query lists by
    /// importance/recency; a query uses the server's local keyword index.
    pub fn memories(
        &self,
        project_id: &str,
        query: &str,
        status: &str,
    ) -> ApiResult<MemorySearchResponse> {
        let mut path = format!(
            "/api/projects/{}/memories?status={}",
            encode(project_id),
            query_value(status)
        );
        if !query.trim().is_empty() {
            path.push_str(&format!("&query={}", query_value(query.trim())));
        }
        self.get_json(&path)
    }

    pub fn memory(&self, project_id: &str, memory_id: &str) -> ApiResult<MemoryDetail> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            memory: MemoryDetail,
        }
        self.get_json::<Body>(&format!(
            "/api/projects/{}/memories/{}",
            encode(project_id),
            encode(memory_id)
        ))
        .map(|body| body.memory)
    }

    pub fn correct_memory(
        &self,
        project_id: &str,
        memory_id: &str,
        body: Value,
    ) -> ApiResult<MemoryDetail> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            memory: MemoryDetail,
        }
        let value = self.send_json(
            "PATCH",
            &format!(
                "/api/projects/{}/memories/{}",
                encode(project_id),
                encode(memory_id)
            ),
            body,
        )?;
        serde_json::from_value::<Body>(value)
            .map(|body| body.memory)
            .map_err(|error| ApiError::Decode(error.to_string()))
    }

    pub fn share_memory(
        &self,
        project_id: &str,
        memory_id: &str,
        target_project_id: &str,
    ) -> ApiResult<MemoryDetail> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            memory: MemoryDetail,
        }
        let value = self.send_json(
            "POST",
            &format!(
                "/api/projects/{}/memories/{}/share",
                encode(project_id),
                encode(memory_id)
            ),
            json!({ "projectId": target_project_id }),
        )?;
        serde_json::from_value::<Body>(value)
            .map(|body| body.memory)
            .map_err(|error| ApiError::Decode(error.to_string()))
    }

    pub fn rebuild_memory_index(&self, project_id: &str) -> ApiResult<MemoryIndexState> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            index: MemoryIndexState,
        }
        let value = self.send_json(
            "POST",
            &format!(
                "/api/projects/{}/memories/rebuild-index",
                encode(project_id)
            ),
            json!({}),
        )?;
        serde_json::from_value::<Body>(value)
            .map(|body| body.index)
            .map_err(|error| ApiError::Decode(error.to_string()))
    }

    pub fn memory_worker_contexts(&self, project_id: &str) -> ApiResult<Vec<WorkerMemoryContext>> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            #[serde(deserialize_with = "de::vec")]
            contexts: Vec<WorkerMemoryContext>,
        }
        self.get_json::<Body>(&format!(
            "/api/projects/{}/memories/worker-contexts",
            encode(project_id)
        ))
        .map(|body| body.contexts)
    }

    /// The immutable memory snapshot one workstream's latest worker started
    /// with. `None` means that run predates memory or nothing was selected.
    pub fn workstream_memory_context(
        &self,
        workstream_id: &str,
    ) -> ApiResult<Option<WorkerMemoryContext>> {
        #[derive(Deserialize, Default)]
        #[serde(default)]
        struct Body {
            context: Option<WorkerMemoryContext>,
        }
        self.get_json::<Body>(&format!(
            "/api/workstreams/{}/memory-context",
            encode(workstream_id)
        ))
        .map(|body| body.context)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_origin_names_the_session_the_author_and_a_forget() {
        let mut memory = MemoryItem {
            assessed_by: "claude / sonnet".into(),
            assessed_at: "2026-11-21T10:00:00.000Z".into(),
            source: Some(MemorySourceRef {
                surface: "pm".into(),
                id: "pturn_1".into(),
            }),
            status: "active".into(),
            ..Default::default()
        };
        assert_eq!(
            origin_line(&memory),
            "From PM session pturn_1 · written by claude / sonnet · 2026-11-21"
        );
        memory.status = "retired".into();
        memory.retired_by = Some("local-user".into());
        assert!(origin_line(&memory).ends_with("forgotten by local-user; no longer recalled"));
        memory.source = None;
        assert!(origin_line(&memory).starts_with("Written by claude / sonnet"));
    }

    #[test]
    fn the_embedding_hint_ends_each_sentence_once() {
        assert_eq!(
            embedding_hint("No embedder is configured."),
            "Semantic search unavailable: No embedder is configured. Keyword results are shown."
        );
    }

    #[test]
    fn forgetting_retires_with_its_reason_and_keeps_the_statement() {
        let body = forget_body(3);
        assert_eq!(body["retire"], json!(true));
        assert_eq!(body["expectedRevision"], json!(3));
        assert_eq!(body["reason"], json!(FORGET_REASON));
        assert!(body.get("statement").is_none());
    }

    #[test]
    fn filter_values_follow_the_filters() {
        for (index, (_, value)) in MEMORY_FILTERS.iter().enumerate() {
            assert_eq!(filter_value(index), *value);
        }
        assert_eq!(filter_value(MEMORY_FILTERS.len()), "active");
    }

    #[test]
    fn a_memory_heading_falls_back_to_the_statement_and_provenance_is_stable() {
        let mut memory = MemoryItem {
            statement: "Retry transient failures with backoff".into(),
            revision: 2,
            assessed_by: "claude / sonnet".into(),
            citation: "mem_1 · v2 · claude / sonnet · 2026-11-12".into(),
            ..Default::default()
        };
        assert!(memory.heading().starts_with("Retry transient"));
        assert_eq!(
            memory.provenance(),
            "mem_1 · v2 · claude / sonnet · 2026-11-12"
        );
        memory.title = "Backoff".into();
        assert_eq!(memory.heading(), "Backoff");
    }

    #[test]
    fn match_reasons_are_not_invented() {
        let memory = MemoryItem {
            score: Some(0.4123),
            reasons: vec!["Text: retry".into(), "Recent".into()],
            ..Default::default()
        };
        assert_eq!(match_line(&memory), "score 0.412 · Text: retry · Recent");
        let empty = MemoryItem::default();
        assert_eq!(match_line(&empty), "score — · Project memory");
    }

    #[test]
    fn index_states_are_honest() {
        let building = MemoryIndexState {
            status: "building".into(),
            pending: 3,
            ..Default::default()
        };
        assert_eq!(index_label(&building), "Index building · 3 pending");
        let unavailable = MemoryIndexState {
            status: "unavailable".into(),
            error: Some("no table".into()),
            ..Default::default()
        };
        assert_eq!(
            index_label(&unavailable),
            "Index unavailable: no table · retry"
        );
        assert_eq!(
            index_label(&MemoryIndexState::default()),
            "Keyword index ready"
        );
    }

    #[test]
    fn empty_and_no_match_copy_do_not_claim_results() {
        assert!(empty_message("empty", "").starts_with("Project memory is empty"));
        assert!(empty_message("no-match", "retry").contains("No memory matches this search"));
        assert!(empty_message("no-match", "").contains("No memory matches this filter"));
        assert_eq!(empty_message("ok", "retry"), "");
    }

    #[test]
    fn correction_body_only_sends_changed_fields() {
        let body = correction_body(Some("  new claim  "), None, "typo", 3, false);
        assert_eq!(body["statement"], "new claim");
        assert_eq!(body["expectedRevision"], 3);
        assert_eq!(body["retire"], false);
        assert!(body.get("title").is_none());
    }

    #[test]
    fn the_server_detail_shape_deserializes_without_inventing_fields() {
        let value = serde_json::json!({
            "id": "mem_1",
            "projectId": "p1",
            "ownerProjectId": "p1",
            "title": "Retry policy",
            "statement": "Retry transient failures with backoff.",
            "tags": ["retry"],
            "importance": 4,
            "status": "active",
            "revision": 2,
            "source": { "surface": "pm", "id": "pturn_1" },
            "author": { "kind": "pm", "id": "pm" },
            "assessedBy": "claude",
            "assessedAt": "2026-11-12T10:00:00Z",
            "createdAt": "2026-11-12T10:00:00Z",
            "updatedAt": "2026-11-12T11:00:00Z",
            "shared": false,
            "citation": "mem_1 · v2 · claude · 2026-11-12",
            "versions": [{
                "id": "memver_1", "memoryId": "mem_1", "projectId": "p1", "revision": 2,
                "title": "Retry policy", "statement": "Retry transient failures with backoff.",
                "tags": ["retry"], "importance": 4, "status": "active",
                "correctionReason": "clarify", "correctedBy": "local-user",
                "createdAt": "2026-11-12T11:00:00Z"
            }],
            "shares": []
        });
        let detail: MemoryDetail = serde_json::from_value(value).expect("detail parses");
        assert_eq!(detail.memory.id, "mem_1");
        assert_eq!(detail.memory.revision, 2);
        assert_eq!(detail.versions.len(), 1);
        assert_eq!(detail.versions[0].correction_reason, "clarify");
    }

    #[test]
    fn query_values_are_encoded() {
        assert_eq!(query_value("retry backoff"), "retry%20backoff");
        assert_eq!(query_value("a&b=c"), "a%26b%3Dc");
        assert_eq!(query_value("active"), "active");
    }
}
