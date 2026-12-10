//! Data isolation between profiles.
//!
//! Every project, ticket, note, memory, workstream, task, run and worktree
//! belongs to one profile (`owner_profile_id`), and every row hanging off one
//! of them (a planning conversation, an attachment, a step run…) belongs to
//! its parent's profile. A request acts as one profile ([`ActingProfile`]):
//!
//! - [`guard`] finds every owned id the request names, in its path, query or
//!   JSON body, and answers `404 Not found` when one belongs to another
//!   profile, the same answer a missing row gets. Writes are refused the same
//!   way, so one profile can neither read nor change another's data.
//! - Reads that list or aggregate (the snapshot, lists, search, reports, the
//!   PM's portfolio and the stream) filter by [`current`].
//! - New rows take the owner of the project or workstream they belong to
//!   (database triggers in `migrations.sql`), and a new project the acting
//!   profile.
//!
//! Which tables own an id is read from the live schema once
//! ([`owner_index`]): a table with `owner_profile_id`, or with a
//! `project_id`, `workstream_id` or `run_id` naming an owned parent. A table
//! added later is covered without a change here.

use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

use autopilot_contracts::profiles::DEFAULT_PROFILE_ID;
use axum::body::{to_bytes, Body};
use axum::extract::{Request, State};
use axum::http::{header, Method, StatusCode};
use axum::middleware::Next;
use axum::response::Response;
use regex::Regex;
use serde_json::Value;
use sqlx::PgPool;
use tokio::sync::OnceCell;

use crate::auth::ActingProfile;
use crate::http::{error, BODY_LIMIT};
use crate::state::AppState;

pub use autopilot_contracts::profiles::PROFILE_HEADER;

/// What another profile's id answers: the same as an id nobody has.
pub const NOT_FOUND: &str = "Not found";

/// Tables with an owner that names no profile's data: the profiles
/// themselves, and the install's one credential vault (its key is the
/// install's; what is sealed under it is each profile's own row). Harness
/// accounts, their credentials and broker accounts are owned like data, so a
/// request naming another profile's account is refused the same way.
const NOT_DATA: &[&str] = &["profiles", "credential_vaults"];

/// At most this many distinct ids are checked in one request; a body naming
/// more is refused rather than checked in part.
const MAX_IDS: usize = 500;

tokio::task_local! {
    static ACTING: String;
}

/// The profile the current request acts as; the default profile outside one
/// (boot, background work started by the server itself).
pub fn current() -> String {
    ACTING.try_with(Clone::clone).unwrap_or_else(|_| DEFAULT_PROFILE_ID.to_owned())
}

/// Run `future` acting as `profile`, so [`current`] answers it.
pub async fn acting<F: std::future::Future>(profile: String, future: F) -> F::Output {
    ACTING.scope(profile, future).await
}

/// `tokio::spawn`, still acting as the profile that spawned it: a task does
/// not inherit its spawner's task-locals, so work a request starts in the
/// background (a step, a sync, a note's routing) would otherwise act as the
/// default profile and read its harness accounts and settings.
pub fn spawn<F>(future: F) -> tokio::task::JoinHandle<F::Output>
where
    F: std::future::Future + Send + 'static,
    F::Output: Send + 'static,
{
    tokio::spawn(acting(current(), future))
}

/// The profile that owns `id` (a project, workstream, run, turn, review…),
/// or the default profile for an id nobody owns.
pub async fn owner_of(db: &PgPool, id: &str) -> sqlx::Result<String> {
    let id = id.to_owned();
    Ok(owners(db, std::slice::from_ref(&id)).await?.remove(&id).unwrap_or_else(|| DEFAULT_PROFILE_ID.to_owned()))
}

/// Run `future` acting as the profile that owns `id`: work the server does
/// on its own (a lease, a signal, a workflow step) for one profile's data
/// reads that profile's harness accounts, credentials and settings, never
/// another's. Inside a request for the same profile this changes nothing.
pub async fn for_owner<F: std::future::Future>(db: &PgPool, id: &str, future: F) -> sqlx::Result<F::Output> {
    let owner = owner_of(db, id).await?;
    Ok(acting(owner, future).await)
}

/// Whether `text` has the shape of a stored id (`proj_1a2b3c4d5e`,
/// `proj_notes`): a lowercase prefix, `_`, and a short token. Free text, URLs
/// and natural keys with spaces never do.
fn looks_like_id(text: &str) -> bool {
    static SHAPE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^[a-z][a-z0-9]{0,15}_[A-Za-z0-9_-]{1,64}$").expect("static pattern"));
    SHAPE.is_match(text)
}

fn push(out: &mut Vec<String>, text: &str) {
    for part in text.split(',') {
        let part = part.trim();
        if looks_like_id(part) && !out.iter().any(|seen| seen == part) {
            out.push(part.to_owned());
        }
    }
}

/// Every id-shaped string in a JSON value, keys excluded.
pub fn ids_in_value(value: &Value, out: &mut Vec<String>) {
    match value {
        Value::String(text) => push(out, text),
        Value::Array(items) => items.iter().for_each(|item| ids_in_value(item, out)),
        Value::Object(map) => map.values().for_each(|item| ids_in_value(item, out)),
        _ => {}
    }
}

/// Every id-shaped path segment and query value of a request URI.
pub fn ids_in_uri(path: &str, query: Option<&str>, out: &mut Vec<String>) {
    for segment in path.split('/') {
        push(out, &percent_decode(segment));
    }
    for pair in query.unwrap_or_default().split('&') {
        let value = pair.split_once('=').map_or(pair, |(_, value)| value);
        push(out, &percent_decode(&value.replace('+', " ")));
    }
}

fn percent_decode(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        if bytes[at] == b'%' && at + 2 < bytes.len() {
            let hex = |byte: u8| (byte as char).to_digit(16);
            if let (Some(high), Some(low)) = (hex(bytes[at + 1]), hex(bytes[at + 2])) {
                out.push((high * 16 + low) as u8);
                at += 3;
                continue;
            }
        }
        out.push(bytes[at]);
        at += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// One `select id, owner` per table that owns ids, unioned, for `id = any($1)`.
async fn owner_index(db: &PgPool) -> sqlx::Result<&'static str> {
    static INDEX: OnceCell<String> = OnceCell::const_new();
    INDEX
        .get_or_try_init(|| async {
            let columns: Vec<(String, String, String)> = sqlx::query_as(
                "select c.table_name::text, c.column_name::text, c.data_type::text
                   from information_schema.columns c
                   join information_schema.tables t on t.table_schema = c.table_schema and t.table_name = c.table_name
                  where c.table_schema = current_schema() and t.table_type = 'BASE TABLE'
                    and c.column_name in ('id', 'owner_profile_id', 'project_id', 'workstream_id', 'run_id')
                  order by c.table_name",
            )
            .fetch_all(db)
            .await?;
            let mut tables: HashMap<String, HashSet<String>> = HashMap::new();
            for (table, column, kind) in columns {
                if kind == "text" {
                    tables.entry(table).or_default().insert(column);
                }
            }
            Ok::<_, sqlx::Error>(owner_index_sql(&tables))
        })
        .await
        .map(String::as_str)
}

/// The union [`owner_index`] runs, from each table's text columns.
fn owner_index_sql(tables: &HashMap<String, HashSet<String>>) -> String {
    let mut names: Vec<&String> = tables.keys().collect();
    names.sort();
    let mut parts = Vec::new();
    for table in names {
        let columns = &tables[table];
        if NOT_DATA.contains(&table.as_str()) || !columns.contains("id") {
            continue;
        }
        let quoted = format!("\"{}\"", table.replace('"', "\"\""));
        let part = if columns.contains("owner_profile_id") {
            format!("select id, owner_profile_id as owner from {quoted} where id = any($1)")
        } else if columns.contains("project_id") {
            format!("select t.id, p.owner_profile_id from {quoted} t join projects p on p.id = t.project_id where t.id = any($1)")
        } else if columns.contains("workstream_id") {
            format!("select t.id, w.owner_profile_id from {quoted} t join workstreams w on w.id = t.workstream_id where t.id = any($1)")
        } else if columns.contains("run_id") {
            format!("select t.id, r.owner_profile_id from {quoted} t join runs r on r.id = t.run_id where t.id = any($1)")
        } else {
            continue;
        };
        parts.push(part);
    }
    parts.join("\nunion all\n")
}

/// The owner of each of `ids` that names an owned row; ids nobody owns are absent.
pub async fn owners(db: &PgPool, ids: &[String]) -> sqlx::Result<HashMap<String, String>> {
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let sql = owner_index(db).await?;
    if sql.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(String, String)> = sqlx::query_as(sql).bind(ids).fetch_all(db).await?;
    Ok(rows.into_iter().collect())
}

/// Whether any of `ids` belongs to a profile other than `profile`.
pub async fn names_foreign(db: &PgPool, profile: &str, ids: &[String]) -> sqlx::Result<bool> {
    Ok(owners(db, ids).await?.values().any(|owner| owner != profile))
}

/// The profile a client asked to act as, when it names one that may act:
/// an active profile. `Err` for an unknown or disabled profile.
pub async fn resolve(db: &PgPool, requested: Option<&str>) -> Result<String, Box<Response>> {
    let Some(requested) = requested.map(str::trim).filter(|value| !value.is_empty()) else {
        return Ok(DEFAULT_PROFILE_ID.to_owned());
    };
    let status: Option<String> = sqlx::query_scalar("select status from profiles where id = $1")
        .bind(requested)
        .fetch_optional(db)
        .await
        .map_err(|err| Box::new(error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string())))?;
    match status.as_deref() {
        Some("active") => Ok(requested.to_owned()),
        _ => Err(Box::new(error(StatusCode::FORBIDDEN, "This profile does not exist or is disabled."))),
    }
}

/// What another profile hears from the Head of Product's and the voice
/// agent's routes: they are one conversation each, the default profile's.
pub const SUPERVISOR_ONLY: &str = "The Head of Product and voice chats belong to the default profile.";

/// The Head of Product's and the voice agent's routes, and their chat pages.
fn supervisor_route(path: &str) -> bool {
    path == "/api/supervisor" || path.starts_with("/api/supervisor/") || path.starts_with("/api/voice/") || path.starts_with("/api/chat/supervisor/")
}

fn has_json_body(request: &Request) -> bool {
    !matches!(*request.method(), Method::GET | Method::HEAD | Method::OPTIONS)
        && request
            .headers()
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|kind| kind.to_ascii_lowercase().contains("json"))
}

/// The profile a scoped token's route acts as: a run's tool token acts as
/// its run's profile, a PM turn's as its project's, the voice agent's as the
/// Head of Product's. `None` for any other route, or a token that names
/// nothing live (the route refuses it itself).
async fn token_profile(db: &PgPool, path: &str, token: Option<&str>) -> sqlx::Result<Option<String>> {
    if path.starts_with("/api/voice/tools/") {
        return Ok(Some(crate::domain::supervisor::SUPERVISOR_PROFILE.to_owned()));
    }
    let Some(token) = token.map(str::trim).filter(|token| !token.is_empty()) else { return Ok(None) };
    let sql = if path == "/api/agent/tools" || path.starts_with("/api/agent/tools/") {
        "select r.owner_profile_id from leases l join runs r on r.id = l.run_id
          where l.tool_token = $1 and l.status = 'active' and l.expires_at > now()
          order by l.created_at desc limit 1"
    } else if path == "/api/planning/tools" {
        "select p.owner_profile_id from chat_turns t
           join planning_conversations c on c.id = t.conversation_id
           join projects p on p.id = c.project_id
          where t.token = $1 and t.status = 'running' and t.expires_at > now()
          limit 1"
    } else {
        return Ok(None);
    };
    sqlx::query_scalar(sql).bind(token).fetch_optional(db).await
}

/// Refuse a request that names another profile's data, then run it acting
/// as its profile: the operator's choice ([`ActingProfile`]), or what a
/// scoped token names ([`token_profile`]). A route with neither (git, MCP,
/// a worker's socket) is left to its own check.
pub async fn guard(State(state): State<AppState>, request: Request, next: Next) -> Response {
    let operator = request.extensions().get::<ActingProfile>().map(|ActingProfile(profile)| profile.clone());
    let path = request.uri().path().to_owned();
    if let Some(profile) = &operator {
        if supervisor_route(&path) && profile != crate::domain::supervisor::SUPERVISOR_PROFILE {
            return error(StatusCode::FORBIDDEN, SUPERVISOR_ONLY);
        }
    }
    let mut ids = Vec::new();
    ids_in_uri(&path, request.uri().query(), &mut ids);
    let mut body_token = None;
    let request = if has_json_body(&request) {
        let (parts, body) = request.into_parts();
        let Ok(bytes) = to_bytes(body, BODY_LIMIT).await else {
            return error(StatusCode::PAYLOAD_TOO_LARGE, "Request body too large");
        };
        if let Ok(value) = serde_json::from_slice::<Value>(&bytes) {
            ids_in_value(&value, &mut ids);
            body_token = value.get("token").and_then(Value::as_str).map(str::to_owned);
        }
        Request::from_parts(parts, Body::from(bytes))
    } else {
        request
    };
    let profile = match operator {
        Some(profile) => profile,
        None => {
            let bearer = request
                .headers()
                .get(header::AUTHORIZATION)
                .and_then(|value| value.to_str().ok())
                .and_then(|value| value.strip_prefix("Bearer "))
                .map(str::to_owned);
            match token_profile(&state.db, &path, bearer.or(body_token).as_deref()).await {
                Ok(Some(profile)) => profile,
                Ok(None) => return next.run(request).await,
                Err(err) => return error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
            }
        }
    };
    if ids.len() > MAX_IDS {
        return error(StatusCode::BAD_REQUEST, "This request names too many items at once.");
    }
    match names_foreign(&state.db, &profile, &ids).await {
        Ok(true) => error(StatusCode::NOT_FOUND, NOT_FOUND),
        Ok(false) => acting(profile, next.run(request)).await,
        Err(err) => error(StatusCode::INTERNAL_SERVER_ERROR, &err.to_string()),
    }
}

/// A project slug nobody uses yet: `slug`, else `slug-2`, `slug-3`… Slugs are
/// unique across profiles (they name mirrors and worktrees), so a name
/// another profile took gets a suffix instead of an error that would say it
/// exists.
pub async fn free_slug(db: &PgPool, slug: &str) -> sqlx::Result<String> {
    let taken: HashSet<String> = sqlx::query_scalar("select slug from projects where slug = $1 or slug like $1 || '-%'")
        .bind(slug)
        .fetch_all(db)
        .await?
        .into_iter()
        .collect();
    Ok((1..).map(|n| if n == 1 { slug.to_owned() } else { format!("{slug}-{n}") }).find(|candidate| !taken.contains(candidate)).expect("an unused suffix"))
}

/// The profiles a stream message is about: the owners of the ids it names,
/// and the Head of Product's for its chat. Empty for a message about no
/// profile's data (a computer, a settings refresh), which everyone gets.
pub async fn audience(db: &PgPool, messages: &[&Value]) -> sqlx::Result<Vec<Vec<String>>> {
    let named: Vec<Vec<String>> = messages
        .iter()
        .map(|message| {
            let mut ids = Vec::new();
            ids_in_value(message, &mut ids);
            ids
        })
        .collect();
    let all: Vec<String> = named.iter().flatten().cloned().collect::<HashSet<_>>().into_iter().collect();
    let owners = owners(db, &all).await?;
    Ok(messages
        .iter()
        .zip(named)
        .map(|(message, ids)| {
            let mut profiles: Vec<String> = ids.iter().filter_map(|id| owners.get(id).cloned()).collect();
            if message.get("kind").and_then(Value::as_str) == Some("chat") && message.get("surface").and_then(Value::as_str) == Some("supervisor") {
                profiles.push(crate::domain::supervisor::SUPERVISOR_PROFILE.to_owned());
            }
            profiles.sort();
            profiles.dedup();
            profiles
        })
        .collect())
}

/// Whether a message about `profiles` ([`audience`]) may reach `profile`.
pub fn visible_to(profiles: &[String], profile: &str) -> bool {
    profiles.iter().all(|owner| owner == profile)
}

/// Keep the items of a JSON list that name no other profile's data. For
/// reads that gather rows by something other than an owned id.
pub async fn keep_own(db: &PgPool, profile: &str, items: Vec<Value>) -> sqlx::Result<Vec<Value>> {
    let mut all = Vec::new();
    for item in &items {
        ids_in_value(item, &mut all);
    }
    let owners = owners(db, &all).await?;
    Ok(items
        .into_iter()
        .filter(|item| {
            let mut named = Vec::new();
            ids_in_value(item, &mut named);
            named.iter().all(|id| owners.get(id).is_none_or(|owner| owner == profile))
        })
        .collect())
}

/// [`keep_own`] for anything that serializes to a JSON list, as the acting
/// profile sees it.
pub async fn own_list(db: &PgPool, items: &impl serde::Serialize) -> anyhow::Result<Value> {
    let items = match serde_json::to_value(items)? {
        Value::Array(items) => items,
        other => return Ok(other),
    };
    Ok(Value::Array(keep_own(db, &current(), items).await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ids_are_found_in_paths_queries_and_bodies() {
        let mut ids = Vec::new();
        ids_in_uri("/api/projects/proj_1a2b3c4d5e/notes/pnote_0011223344", Some("ids=ws_aaaaaaaaaa,run_bbbbbbbbbb&q=hello+world"), &mut ids);
        ids_in_value(&json!({ "type": "workstream.create", "payload": { "projectId": "proj_notes", "title": "Fix it", "nested": [{ "taskId": "ptask_c0ffee0000" }] } }), &mut ids);
        assert_eq!(ids, ["proj_1a2b3c4d5e", "pnote_0011223344", "ws_aaaaaaaaaa", "run_bbbbbbbbbb", "proj_notes", "ptask_c0ffee0000"]);
    }

    #[test]
    fn free_text_is_not_an_id() {
        let mut ids = Vec::new();
        ids_in_value(&json!(["Fix the login page", "https://example.com/a_b", "workstream.create", "api", "Proj_ABC", "a b_c"]), &mut ids);
        assert!(ids.is_empty(), "{ids:?}");
    }

    #[test]
    fn percent_encoded_segments_are_decoded() {
        let mut ids = Vec::new();
        ids_in_uri("/api/chat/workstream/ws%5Faaaaaaaaaa", None, &mut ids);
        assert_eq!(ids, ["ws_aaaaaaaaaa"]);
    }

    #[test]
    fn the_index_follows_each_table_to_its_owner() {
        let table = |columns: &[&str]| columns.iter().map(|c| (*c).to_owned()).collect::<HashSet<_>>();
        let tables = HashMap::from([
            ("projects".to_owned(), table(&["id", "owner_profile_id"])),
            ("planning_conversations".to_owned(), table(&["id", "project_id"])),
            ("attachments".to_owned(), table(&["id", "workstream_id", "run_id"])),
            ("step_outputs".to_owned(), table(&["id", "run_id"])),
            ("harness_profiles".to_owned(), table(&["id", "owner_profile_id"])),
            ("settings".to_owned(), table(&["id"])),
        ]);
        let sql = owner_index_sql(&tables);
        assert!(sql.contains("from \"projects\" where"));
        assert!(sql.contains("from \"planning_conversations\" t join projects p"));
        assert!(sql.contains("from \"attachments\" t join workstreams w"));
        assert!(sql.contains("from \"step_outputs\" t join runs r"));
        assert!(sql.contains("from \"harness_profiles\" where"), "harness accounts are owned like data");
        assert!(!sql.contains("\"settings\""));
    }
}
