//! Importing from Conductor. Port of `apps/plugin-host/src/domain/conductor.ts`:
//! reading Conductor's SQLite catalog (repositories, workspaces, sessions,
//! chat and attachments, whose columns are discovered because the schema
//! changed across releases), the status read (`GET /api/import/conductor`),
//! `project.importConductor`, `project.syncConductor` and the sync this
//! server runs when it starts, which adopts each open workspace as a
//! workstream with its history, chat and images.
//!
//! The catalog is read-only: opened read-only first, and with
//! `immutable=1` when Conductor's journal cannot be shared, as the
//! TypeScript API fell back to the `sqlite3` CLI.

use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

use anyhow::Result;
use autopilot_contracts::attachments::{MAX_ATTACHMENTS, MAX_ATTACHMENT_BYTES, MAX_ATTACHMENT_TOTAL_BYTES};
use autopilot_contracts::commands::{CommandInput, ProjectImportConductor};
use autopilot_contracts::harnesses::harness_by_name;
use autopilot_contracts::js;
use autopilot_contracts::mentions::{parse_attachment_mentions, strip_attachment_mentions, AttachmentMention};
use autopilot_contracts::stream::StreamHintKind;
use autopilot_contracts::views::{
    ConductorChangeSummary, ConductorImportCounts, ConductorImportStatus, ConductorProjectCandidate, ConductorSessionSummary, ConductorWorkspaceSummary,
};
use base64::Engine;
use regex::Regex;
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool, Row as _};

use crate::db::iso;
use crate::domain::attachments::{insert_attachment, prepare_attachments, ImageInput, PreparedAttachment};
use crate::domain::commands::{done, refused};
use crate::domain::ids::new_id;
use crate::domain::repo_manager::mirror_path;
use crate::domain::slug::{project_slug, slugify};
use crate::domain::store::append_workstream_at;

type Row = Map<String, Value>;
/// A stored `user.message`: its seq and payload.
type StoredMessage = (i64, Map<String, Value>);

pub const COMMANDS: &[&str] = &["project.importConductor", "project.syncConductor"];
const ACTOR: &str = "system:conductor";

/// The host and repository path of a URL or scp-style remote.
fn remote_parts(remote_url: Option<&str>) -> Option<(String, String)> {
    static SCHEME: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)^[a-z][a-z0-9+.-]*://").unwrap());
    static GIT_SUFFIX: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.git$").unwrap());
    static SCP: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(?:[^@/]+@)?([^:/]+):(.+)$").unwrap());
    let trimmed = autopilot_contracts::js::trim(remote_url?);
    let value = GIT_SUFFIX.replace(trimmed, "");
    if value.is_empty() {
        return None;
    }
    if SCHEME.is_match(&value) {
        let parsed = url::Url::parse(&value).ok()?;
        let host = parsed.host_str().filter(|host| !host.is_empty())?.to_string();
        let path = parsed.path().trim_start_matches('/').to_string();
        return (!path.is_empty()).then_some((host, path));
    }
    let captures = SCP.captures(&value)?;
    Some((captures[1].to_string(), captures[2].trim_start_matches('/').to_string()))
}

/// `decodeURIComponent`, keeping the text as it is where that would throw.
fn decode_uri_component(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            let hex = text.get(index + 1..index + 3).and_then(|hex| u8::from_str_radix(hex, 16).ok());
            let Some(byte) = hex else { return text.to_string() };
            out.push(byte);
            index += 3;
        } else {
            out.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(out).unwrap_or_else(|_| text.to_string())
}

/// The remote's owner or group (`github.com/kadima-tech/…` → `kadima-tech`).
pub fn organization_from_remote(remote_url: Option<&str>) -> Option<String> {
    let (_, path) = remote_parts(remote_url)?;
    path.split('/').find(|segment| !segment.is_empty()).map(decode_uri_component)
}

/// The form two remotes are compared in, across https, ssh and scp spellings.
pub fn normalize_remote_url(remote_url: Option<&str>) -> Option<String> {
    let (host, path) = remote_parts(remote_url)?;
    Some(format!("{}/{}", host.to_lowercase(), path.to_lowercase()))
}

/* ------------------------------------------------------------------ */
/* Reading the catalog                                                  */
/* ------------------------------------------------------------------ */

/// `conductorDbCandidates`: `CONDUCTOR_DB_PATH`, then where Conductor keeps its catalog on macOS.
pub fn conductor_db_candidates() -> Vec<String> {
    let home = std::env::var("HOME").unwrap_or_default();
    let support = Path::new(&home).join("Library").join("Application Support");
    let mut candidates: Vec<String> = Vec::new();
    let configured = std::env::var("CONDUCTOR_DB_PATH").ok().map(|path| js::trim(&path).to_string()).filter(|path| !path.is_empty());
    for candidate in configured.into_iter().chain([
        support.join("com.conductor.app").join("conductor.db").display().to_string(),
        support.join("Conductor").join("conductor.db").display().to_string(),
    ]) {
        if !candidates.contains(&candidate) {
            candidates.push(candidate);
        }
    }
    candidates
}

pub fn find_conductor_db() -> Option<String> {
    conductor_db_candidates().into_iter().find(|candidate| Path::new(candidate).exists())
}

fn query_rows(conn: &rusqlite::Connection, sql: &str) -> rusqlite::Result<Vec<Row>> {
    use rusqlite::types::ValueRef;
    let mut statement = conn.prepare(sql)?;
    let names: Vec<String> = statement.column_names().iter().map(|name| name.to_string()).collect();
    let mut rows = statement.query([])?;
    let mut out = Vec::new();
    while let Some(row) = rows.next()? {
        let mut map = Map::new();
        for (index, name) in names.iter().enumerate() {
            let value = match row.get_ref(index)? {
                ValueRef::Null | ValueRef::Blob(_) => Value::Null,
                ValueRef::Integer(number) => json!(number),
                ValueRef::Real(number) => json!(number),
                ValueRef::Text(text) => Value::String(String::from_utf8_lossy(text).into_owned()),
            };
            map.insert(name.clone(), value);
        }
        out.push(map);
    }
    Ok(out)
}

/// `file:` URI for a path, escaping what SQLite reads as URI syntax.
fn immutable_uri(path: &str) -> String {
    let escaped = path.replace('%', "%25").replace('?', "%3f").replace('#', "%23");
    format!("file:{escaped}?immutable=1")
}

fn read_rows_blocking(path: &str, sql: &str) -> Result<Vec<Row>, String> {
    use rusqlite::{Connection, OpenFlags};
    let read_only = OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let first = Connection::open_with_flags(path, read_only).and_then(|conn| {
        conn.busy_timeout(Duration::from_millis(1500))?;
        query_rows(&conn, sql)
    });
    match first {
        Ok(rows) => Ok(rows),
        // Conductor may hold the catalog with a journal this process cannot share.
        Err(_) => Connection::open_with_flags(immutable_uri(path), read_only | OpenFlags::SQLITE_OPEN_URI)
            .and_then(|conn| query_rows(&conn, sql))
            .map_err(|error| error.to_string()),
    }
}

async fn read_rows(path: &str, sql: String) -> Result<Vec<Row>, String> {
    let path = path.to_string();
    tokio::task::spawn_blocking(move || read_rows_blocking(&path, &sql)).await.map_err(|error| error.to_string())?
}

/// `String(value)`.
fn string_of(value: Option<&Value>) -> String {
    match value {
        None => "undefined".into(),
        Some(Value::Null) => "null".into(),
        other => js::to_string(other).unwrap_or_default(),
    }
}

/// `firstText`: the first value that is text with something in it (trimmed), or a finite number.
fn first_text(values: &[Option<&Value>]) -> Option<String> {
    values.iter().find_map(|value| match value {
        Some(Value::String(text)) => Some(js::trim(text).to_string()).filter(|text| !text.is_empty()),
        Some(Value::Number(number)) => number.as_f64().filter(|number| number.is_finite()).map(js::number),
        _ => None,
    })
}

fn text_value(text: &str) -> Value {
    Value::String(text.to_string())
}

fn truthy_text(value: Option<&Value>) -> Option<String> {
    js::truthy(value).then(|| string_of(value))
}

/// The table's columns by lower-case name.
fn columns_of(info: &[Row]) -> HashMap<String, String> {
    info.iter().filter_map(|column| first_text(&[column.get("name")])).map(|name| (name.to_lowercase(), name)).collect()
}

fn find_column(columns: &HashMap<String, String>, aliases: &[&str]) -> Option<String> {
    aliases.iter().find_map(|alias| columns.get(&alias.to_lowercase()).cloned())
}

fn quote_identifier(value: &str) -> String {
    format!("\"{}\"", value.replace('"', "\"\""))
}

fn sql_string(value: &str) -> String {
    format!("'{}'", value.replace('\'', "''"))
}

/// Select the first column that exists, aliased to a stable name.
fn workspace_column(columns: &HashMap<String, String>, aliases: &[&str], alias: &str, fallback: &str) -> String {
    match find_column(columns, aliases) {
        Some(actual) => format!("{} as {alias}", quote_identifier(&actual)),
        None => format!("{fallback} as {alias}"),
    }
}

fn unique(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    values.into_iter().filter(|value| !value.is_empty() && seen.insert(value.clone())).collect()
}

const CATALOG_SQL: &str = "
select
  r.id                    as id,
  r.name                  as name,
  r.remote_url            as remote_url,
  r.root_path             as root_path,
  coalesce(r.default_branch, 'main') as default_branch,
  coalesce(r.display_order, 0)       as display_order,
  coalesce(r.hidden, 0)              as hidden,
  count(w.local_id)                  as workspace_count,
  coalesce(sum(case
    when w.local_id is not null
     and lower(coalesce(w.state, 'active')) != 'archived'
     and coalesce(w.DEPRECATED_archived, 0) = 0
    then 1 else 0 end), 0)           as open_workspace_count,
  max(case
    when w.local_id is not null
     and lower(coalesce(w.state, 'active')) != 'archived'
     and coalesce(w.DEPRECATED_archived, 0) = 0
    then w.updated_at else null end) as last_active_at
from repos r
left join workspaces w on w.repository_id = r.id
group by r.id
order by coalesce(r.display_order, 0) asc, r.name asc
";

/// A repository as Conductor stores it, with its workspace counts.
struct ConductorRepo {
    id: String,
    name: String,
    remote_url: Option<String>,
    root_path: Option<String>,
    default_branch: String,
    hidden: bool,
    workspace_count: i64,
    open_workspace_count: i64,
    last_active_at: Option<String>,
    workspaces: Vec<ConductorWorkspace>,
}

/// A workspace as Conductor's catalog stores it.
struct ConductorWorkspace {
    summary: ConductorWorkspaceSummary,
    repository_id: String,
    active_session_id: Option<String>,
}

async fn read_conductor_repos(path: &str) -> Result<Vec<ConductorRepo>, String> {
    let rows = read_rows(path, CATALOG_SQL.into()).await?;
    Ok(rows
        .iter()
        .map(|row| {
            let name = row.get("name").filter(|value| !value.is_null()).map_or_else(|| "Untitled repository".to_string(), |value| string_of(Some(value)));
            let default_branch = truthy_text(row.get("default_branch")).unwrap_or_else(|| "main".into());
            let number = |key: &str| js::to_number(row.get(key).filter(|value| !value.is_null()).or(Some(&json!(0))));
            ConductorRepo {
                id: string_of(row.get("id")),
                name,
                remote_url: truthy_text(row.get("remote_url")),
                root_path: truthy_text(row.get("root_path")),
                default_branch,
                hidden: number("hidden") != 0.0,
                workspace_count: number("workspace_count") as i64,
                open_workspace_count: number("open_workspace_count") as i64,
                last_active_at: truthy_text(row.get("last_active_at")),
                workspaces: Vec::new(),
            }
        })
        .collect())
}

async fn read_conductor_workspaces(path: &str) -> Result<Vec<ConductorWorkspace>, String> {
    let columns = columns_of(&read_rows(path, "pragma table_info(workspaces)".into()).await?);
    if columns.is_empty() {
        return Ok(Vec::new());
    }
    let select = [
        workspace_column(&columns, &["local_id", "localid", "workspace_id", "workspaceid", "id"], "local_id", "null"),
        workspace_column(&columns, &["repository_id", "repositoryid", "repo_id", "repoid", "repository"], "repository_id", "null"),
        workspace_column(
            &columns,
            &["name", "title", "display_name", "displayname", "workspace_name", "workspacename", "directory", "directory_name", "directoryname"],
            "name",
            "null",
        ),
        workspace_column(&columns, &["branch", "branch_name", "branchname", "git_branch", "gitbranch"], "branch", "null"),
        workspace_column(&columns, &["base_branch", "basebranch", "base", "base_ref", "baseref", "default_branch", "defaultbranch"], "base_branch", "null"),
        workspace_column(
            &columns,
            &["path", "workspace_path", "workspacepath", "worktree_path", "worktreepath", "directory", "directory_name", "directoryname"],
            "path",
            "null",
        ),
        workspace_column(&columns, &["state", "status", "workspace_state", "workspacestate"], "state", "'active'"),
        workspace_column(&columns, &["manual_status", "manualstatus"], "manual_status", "null"),
        workspace_column(&columns, &["derived_status", "derivedstatus", "workspace_status", "workspacestatus"], "derived_status", "'in-progress'"),
        workspace_column(&columns, &["active_session_id", "activesessionid"], "active_session_id", "null"),
        workspace_column(&columns, &["deprecated_archived", "deprecatedarchived", "is_archived", "isarchived", "archived"], "deprecated_archived", "0"),
        workspace_column(&columns, &["updated_at", "updatedat", "last_active_at", "lastactiveat"], "updated_at", "null"),
    ];
    let rows = read_rows(path, format!("select {} from workspaces", select.join(", "))).await?;
    Ok(rows
        .iter()
        .filter_map(|row| {
            let id = first_text(&[row.get("local_id")])?;
            let branch = first_text(&[row.get("branch"), row.get("local_id")]).unwrap_or_else(|| id.clone());
            let branch_value = text_value(&branch);
            let name = first_text(&[row.get("name"), Some(&branch_value)]).unwrap_or_else(|| id.clone());
            let state = first_text(&[row.get("state")]).unwrap_or_else(|| "active".into());
            let in_progress = text_value("in-progress");
            let status = first_text(&[row.get("manual_status"), row.get("derived_status"), row.get("status"), Some(&in_progress)]);
            let archived_flag = js::to_number(row.get("deprecated_archived").filter(|value| !value.is_null()).or(Some(&json!(0))));
            Some(ConductorWorkspace {
                repository_id: first_text(&[row.get("repository_id")]).unwrap_or_default(),
                active_session_id: first_text(&[row.get("active_session_id")]),
                summary: ConductorWorkspaceSummary {
                    archived: archived_flag != 0.0 || state.to_lowercase() == "archived",
                    id,
                    name,
                    branch,
                    base_branch: first_text(&[row.get("base_branch")]),
                    path: first_text(&[row.get("path")]),
                    state,
                    updated_at: first_text(&[row.get("updated_at")]),
                    status: Some(status.unwrap_or_else(|| "in-progress".into())),
                    session: None,
                    remote_url: None,
                    changes: None,
                },
            })
        })
        .collect())
}

fn open_conductor_workspace(workspace: &ConductorWorkspaceSummary) -> bool {
    !workspace.archived && js::trim(&workspace.state).to_lowercase() != "archived"
}

/// `conductorAdapter`: the Autopilot adapter that drives a Conductor harness.
/// ACP names its harness in the model's provider prefix (`opencode:…`).
pub fn conductor_adapter(harness: Option<&str>, model: Option<&str>) -> Option<String> {
    let name = js::trim(harness.unwrap_or_default()).to_lowercase();
    let provider = js::trim(model.unwrap_or_default()).to_lowercase();
    let wanted = if name == "acp" { provider.split([':', '/']).next().unwrap_or_default().to_string() } else { name };
    harness_by_name(&wanted).and_then(|definition| definition.spec.adapter)
}

/// `conductorModel`: Conductor's `opencode:provider/model` as `opencode/provider/model`.
pub fn conductor_model(model: Option<&str>) -> Option<String> {
    let value = js::trim(model?);
    if value.is_empty() {
        return None;
    }
    if value.to_lowercase().starts_with("opencode:") {
        return Some(format!("opencode/{}", &value["opencode:".len()..]));
    }
    Some(value.to_string())
}

struct ConductorSession {
    workspace_id: String,
    summary: ConductorSessionSummary,
}

/// `readConductorSessions`: newest first, so choosing the active or last one does not depend on row order.
async fn read_conductor_sessions(path: &str, workspace_ids: &[String]) -> Result<Vec<ConductorSession>, String> {
    let ids = unique(workspace_ids.iter().cloned());
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let columns = columns_of(&read_rows(path, "pragma table_info(sessions)".into()).await?);
    let (Some(id_col), Some(workspace_col)) =
        (find_column(&columns, &["id", "session_id", "sessionid"]), find_column(&columns, &["workspace_id", "workspaceid", "workspace_local_id", "workspacelocalid"]))
    else {
        return Ok(Vec::new());
    };
    let optional = |aliases: &[&str]| find_column(&columns, aliases).map_or_else(|| "null".to_string(), |column| quote_identifier(&column));
    let select = [
        format!("{} as workspace_id", quote_identifier(&workspace_col)),
        format!("{} as id", quote_identifier(&id_col)),
        format!("{} as model", optional(&["model", "model_id", "modelid"])),
        format!("{} as harness", optional(&["agent_type", "agenttype", "harness", "harness_id", "harnessid"])),
        format!("{} as native_session_id", optional(&["claude_session_id", "claudesessionid", "harness_session_id", "harnesssessionid"])),
    ]
    .join(", ");
    let order = find_column(&columns, &["last_message_at", "lastmessageat", "updated_at", "updatedat", "created_at", "createdat"])
        .map(|column| format!("order by {} desc", quote_identifier(&column)))
        .unwrap_or_default();
    let mut result = Vec::new();
    for chunk in ids.chunks(200) {
        let list = chunk.iter().map(|id| sql_string(id)).collect::<Vec<_>>().join(", ");
        let sql = format!("select {select} from \"sessions\"\n          where {} in ({list})\n          {order}", quote_identifier(&workspace_col));
        // An old catalog without the optional columns still yields the ids.
        let Ok(rows) = read_rows(path, sql).await else { continue };
        for row in &rows {
            let (Some(workspace_id), Some(id)) = (first_text(&[row.get("workspace_id")]), first_text(&[row.get("id")])) else { continue };
            let harness = first_text(&[row.get("harness")]).unwrap_or_else(|| "unknown".into());
            let model = conductor_model(first_text(&[row.get("model")]).as_deref());
            result.push(ConductorSession {
                workspace_id,
                summary: ConductorSessionSummary {
                    id,
                    adapter: conductor_adapter(Some(&harness), model.as_deref()),
                    harness,
                    model,
                    session_id: first_text(&[row.get("native_session_id")]),
                },
            });
        }
    }
    Ok(result)
}

/// `selectConductorSession`: the active session, else the most recent one.
fn select_conductor_session(workspace: &ConductorWorkspace, sessions: &[ConductorSession]) -> Option<ConductorSessionSummary> {
    let own: Vec<&ConductorSession> = sessions.iter().filter(|session| session.workspace_id == workspace.summary.id).collect();
    let active = workspace.active_session_id.as_ref().and_then(|active| own.iter().find(|session| session.summary.id == *active));
    active.or(own.first()).map(|session| session.summary.clone())
}

fn is_git_checkout(path: &str) -> bool {
    Path::new(path).join(".git").exists()
}

async fn conductor_git(cwd: &str, args: &[&str]) -> Option<String> {
    let output = tokio::process::Command::new("git").arg("-C").arg(cwd).args(args).env("GIT_TERMINAL_PROMPT", "0").output().await.ok()?;
    output.status.success().then(|| js::trim(&String::from_utf8_lossy(&output.stdout)).to_string())
}

/// `readConductorWorkspaceChanges`: committed and uncommitted changes against
/// the base, plus untracked files. Best-effort: a missing checkout is none.
async fn read_conductor_workspace_changes(workspace_path: Option<&str>, base_branch: Option<&str>) -> Option<ConductorChangeSummary> {
    let path = workspace_path.filter(|path| !path.is_empty() && is_git_checkout(path))?;
    let base = base_branch.map(js::trim).filter(|base| !base.is_empty()).unwrap_or("HEAD");
    let numstat = match conductor_git(path, &["diff", "--numstat", base]).await {
        Some(numstat) => numstat,
        None => conductor_git(path, &["diff", "--numstat", "HEAD"]).await?,
    };
    let status = conductor_git(path, &["status", "--porcelain"]).await.unwrap_or_default();
    let mut files: HashSet<String> = HashSet::new();
    let (mut additions, mut deletions) = (0i64, 0i64);
    let count = |text: &str| {
        let number = js::to_number(Some(&text_value(text)));
        if number.is_finite() { number as i64 } else { 0 }
    };
    for line in numstat.split('\n').filter(|line| !js::trim(line).is_empty()) {
        let mut parts = line.split('\t');
        let (added, removed, file) = (parts.next().unwrap_or_default(), parts.next().unwrap_or_default(), parts.next().unwrap_or_default());
        if file.is_empty() {
            continue;
        }
        files.insert(file.to_string());
        additions += count(added);
        deletions += count(removed);
    }
    for line in status.split('\n') {
        let file = js::trim(&js::slice(line, 3, usize::MAX)).to_string();
        if !file.is_empty() {
            files.insert(file);
        }
    }
    Some(ConductorChangeSummary { files_changed: files.len() as i64, additions, deletions })
}

/// `conductorWorkstreamStatus`: Conductor's backlog, in progress, in review, done and canceled as a workstream status.
pub fn conductor_workstream_status(status: Option<&str>, changes: Option<&ConductorChangeSummary>) -> &'static str {
    static SEPARATORS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[\s_]+").unwrap());
    let value = SEPARATORS.replace_all(&js::trim(status.unwrap_or_default()).to_lowercase(), "-").to_string();
    let has_changes = changes.map(|changes| changes.files_changed > 0);
    match value.as_str() {
        "backlog" => "backlog",
        "in-progress" | "inprogress" | "active" | "ready" => {
            if has_changes == Some(false) {
                "backlog"
            } else {
                "running"
            }
        }
        "in-review" | "inreview" | "review" => "ready_for_review",
        "done" | "completed" | "merged" => "done",
        "canceled" | "cancelled" | "cancelled-by-user" => "cancelled",
        "queued" | "scheduled" => "queued",
        "failed" | "error" => "failed",
        _ if has_changes == Some(false) => "backlog",
        _ => "running",
    }
}

#[derive(Debug, Clone)]
struct ChatAttachment {
    id: String,
    kind: String,
    name: String,
    path: Option<String>,
}

#[derive(Debug, Clone)]
struct ChatMessage {
    id: String,
    user: bool,
    text: String,
    created_at: Option<String>,
    attachments: Vec<ChatAttachment>,
}

/// `conductorAssistantText`: the text the user saw. Tool calls and reasoning are activity, not chat.
pub fn conductor_assistant_text(content: &str) -> Option<String> {
    let raw = js::trim(content);
    if raw.is_empty() {
        return None;
    }
    let trimmed = |text: &str| Some(js::trim(text).to_string()).filter(|text| !text.is_empty());
    let parsed: Value = match serde_json::from_str(raw) {
        Ok(parsed) => parsed,
        Err(_) => return Some(raw.to_string()),
    };
    let object = match &parsed {
        Value::String(text) => return trimmed(text),
        Value::Object(object) => object,
        Value::Array(_) => return None,
        _ => return Some(raw.to_string()),
    };
    let kind = object.get("type").and_then(Value::as_str);
    if kind == Some("assistant") && js::truthy(object.get("message")) {
        match object.get("message").and_then(|message| message.get("content")) {
            Some(Value::String(blocks)) => return trimmed(blocks),
            Some(Value::Array(blocks)) => {
                let parts: Vec<String> = blocks
                    .iter()
                    .filter(|block| block.get("type").and_then(Value::as_str) == Some("text"))
                    .filter_map(|block| block.get("text").and_then(Value::as_str))
                    .map(|text| js::trim(text).to_string())
                    .filter(|text| !text.is_empty())
                    .collect();
                return (!parts.is_empty()).then(|| parts.join("\n\n"));
            }
            _ => {}
        }
    }
    if kind == Some("error") {
        if let Some(Value::String(content)) = object.get("content") {
            return trimmed(content);
        }
    }
    None
}

fn conductor_chat_message(row: &Row) -> Option<ChatMessage> {
    let role = row.get("role").filter(|value| !value.is_null()).map(|value| string_of(Some(value))).unwrap_or_default().to_lowercase();
    if role != "user" && role != "assistant" {
        return None;
    }
    let raw = row.get("content").filter(|value| !value.is_null()).map(|value| string_of(Some(value))).unwrap_or_default();
    if js::trim(&raw).is_empty() {
        return None;
    }
    let user = role == "user";
    let text = if user { js::trim(&raw).to_string() } else { conductor_assistant_text(&raw)? };
    let session_id = first_text(&[row.get("session_id")])?;
    let position = row.get("position").filter(|value| !value.is_null()).map_or_else(|| js::length(&text).to_string(), |value| string_of(Some(value)));
    Some(ChatMessage {
        id: first_text(&[row.get("id")]).unwrap_or_else(|| format!("{session_id}:{position}")),
        user,
        text,
        created_at: first_text(&[row.get("created_at")]),
        attachments: Vec::new(),
    })
}

/// `path.basename`.
fn basename(path: &str) -> String {
    path.trim_end_matches('/').rsplit('/').next().unwrap_or_default().to_string()
}

/// `readConductorMessageAttachments`: the attachments Conductor linked to the messages, drafts left out.
async fn read_message_attachments(path: &str, message_ids: &[String]) -> HashMap<String, Vec<ChatAttachment>> {
    let mut result: HashMap<String, Vec<ChatAttachment>> = HashMap::new();
    let ids = unique(message_ids.iter().cloned());
    if ids.is_empty() {
        return result;
    }
    let Ok(info) = read_rows(path, "pragma table_info(attachments)".into()).await else { return result };
    let columns = columns_of(&info);
    let (Some(id_col), Some(message_col)) =
        (find_column(&columns, &["id", "attachment_id", "attachmentid"]), find_column(&columns, &["session_message_id", "sessionmessageid", "message_id", "messageid"]))
    else {
        return result;
    };
    let optional = |aliases: &[&str]| find_column(&columns, aliases).map_or_else(|| "null".to_string(), |column| quote_identifier(&column));
    let select = [
        format!("{} as message_id", quote_identifier(&message_col)),
        format!("{} as id", quote_identifier(&id_col)),
        format!("{} as type", optional(&["type", "kind", "mime_type", "mimetype"])),
        format!("{} as name", optional(&["original_name", "originalname", "name", "filename", "file_name"])),
        format!("{} as path", optional(&["path", "file_path", "filepath", "local_path", "localpath"])),
    ]
    .join(", ");
    let draft_filter = find_column(&columns, &["is_draft", "isdraft"]).map(|column| format!("and coalesce({}, 0) = 0", quote_identifier(&column))).unwrap_or_default();
    for chunk in ids.chunks(200) {
        let list = chunk.iter().map(|id| sql_string(id)).collect::<Vec<_>>().join(", ");
        let sql = format!("select {select} from \"attachments\"\n          where {} in ({list}) {draft_filter}", quote_identifier(&message_col));
        let Ok(rows) = read_rows(path, sql).await else { continue };
        for row in &rows {
            let (Some(message_id), Some(id)) = (first_text(&[row.get("message_id")]), first_text(&[row.get("id")])) else { continue };
            let file = first_text(&[row.get("path")]);
            let base = text_value(&basename(file.as_deref().unwrap_or_default()));
            let id_value = text_value(&id);
            let name = first_text(&[row.get("name"), Some(&base), Some(&id_value)]).unwrap_or_else(|| id.clone());
            result.entry(message_id).or_default().push(ChatAttachment {
                kind: first_text(&[row.get("type")]).unwrap_or_else(|| "image".into()).to_lowercase(),
                id,
                name,
                path: file,
            });
        }
    }
    result
}

/// A stable merge sort that never panics on a comparator JavaScript would accept.
fn stable_sort<T: Clone>(items: &mut [T], before: &impl Fn(&T, &T) -> std::cmp::Ordering) {
    if items.len() < 2 {
        return;
    }
    let middle = items.len() / 2;
    stable_sort(&mut items[..middle], before);
    stable_sort(&mut items[middle..], before);
    let (left, right) = (items[..middle].to_vec(), items[middle..].to_vec());
    let (mut l, mut r) = (0, 0);
    for slot in items.iter_mut() {
        let take_right = l >= left.len() || (r < right.len() && before(&right[r], &left[l]) == std::cmp::Ordering::Less);
        if take_right {
            *slot = right[r].clone();
            r += 1;
        } else {
            *slot = left[l].clone();
            l += 1;
        }
    }
}

/// `readConductorChatMessages`: each workspace's conversation, oldest first, with its attachments.
async fn read_conductor_chat_messages(path: &str, workspace_ids: &[String]) -> Result<Vec<(String, Vec<ChatMessage>)>, String> {
    let mut result: Vec<(String, Vec<ChatMessage>)> = Vec::new();
    let ids = unique(workspace_ids.iter().cloned());
    if ids.is_empty() {
        return Ok(result);
    }
    let session_columns = columns_of(&read_rows(path, "pragma table_info(sessions)".into()).await?);
    let message_columns = columns_of(&read_rows(path, "pragma table_info(session_messages)".into()).await?);
    let (Some(session_id_col), Some(workspace_id_col), Some(message_session_col), Some(role_col), Some(content_col)) = (
        find_column(&session_columns, &["id", "session_id", "sessionid"]),
        find_column(&session_columns, &["workspace_id", "workspaceid", "workspace_local_id", "workspacelocalid"]),
        find_column(&message_columns, &["session_id", "sessionid"]),
        find_column(&message_columns, &["role", "sender", "author"]),
        find_column(&message_columns, &["content", "text", "message"]),
    ) else {
        return Ok(result);
    };
    let message_id_col = find_column(&message_columns, &["id", "message_id", "messageid"]);
    let sent_at_col = find_column(&message_columns, &["sent_at", "sentat"]);
    let created_at_col = find_column(&message_columns, &["created_at", "createdat"]);
    let column = |table: &str, name: &str| format!("{table}.{}", quote_identifier(name));
    let session_id = column("s", &session_id_col);
    let workspace_id = column("s", &workspace_id_col);
    let message_session = column("m", &message_session_col);
    let role = column("m", &role_col);
    let content = column("m", &content_col);
    let sent_at = sent_at_col.as_deref().map_or_else(|| "null".to_string(), |name| column("m", name));
    let created_at = created_at_col.as_deref().map_or_else(|| "null".to_string(), |name| column("m", name));
    let message_id = message_id_col.as_deref().map_or_else(|| "m.rowid".to_string(), |name| column("m", name));
    let select = [
        format!("{workspace_id} as workspace_id"),
        format!("{session_id} as session_id"),
        format!("{message_id} as id"),
        format!("{role} as role"),
        format!("{content} as content"),
        format!("{sent_at} as sent_at"),
        format!("{created_at} as created_at"),
        format!("{message_id} as position"),
    ]
    .join(", ");
    // An unsent prompt was never part of the conversation.
    let sent_filter = if sent_at_col.is_some() { format!("and (lower({role}) <> 'user' or {sent_at} is not null)") } else { String::new() };
    let chat_filter = format!(
        "and (lower({role}) = 'user'\n      or (json_valid({content}) and json_extract({content}, '$.type') in ('assistant', 'error'))\n      or not json_valid({content}))"
    );
    let order_by = if sent_at_col.is_some() || created_at_col.is_some() {
        format!("order by coalesce({sent_at}, {created_at}) asc, {message_id} asc")
    } else {
        String::new()
    };
    for chunk in ids.chunks(200) {
        let list = chunk.iter().map(|id| sql_string(id)).collect::<Vec<_>>().join(", ");
        let from = format!(
            "from \"session_messages\" m\n      join \"sessions\" s on {session_id} = {message_session}\n      where {workspace_id} in ({list})\n        and lower({role}) in ('user', 'assistant') {sent_filter}"
        );
        let rows = match read_rows(path, format!("select {select} {from} {chat_filter} {order_by}")).await {
            Ok(rows) => rows,
            Err(_) => read_rows(path, format!("select {select} {from} {order_by}")).await?,
        };
        for row in &rows {
            let (Some(workspace), Some(message)) = (first_text(&[row.get("workspace_id")]), conductor_chat_message(row)) else { continue };
            match result.iter_mut().find(|(id, _)| *id == workspace) {
                Some((_, list)) => list.push(message),
                None => result.push((workspace, vec![message])),
            }
        }
    }
    for (_, list) in result.iter_mut() {
        let first_seen: HashMap<String, usize> = list.iter().enumerate().map(|(index, message)| (message.id.clone(), index)).collect();
        let at = |message: &ChatMessage| message.created_at.as_deref().and_then(js::parse_date_ms);
        stable_sort(list, &|a: &ChatMessage, b: &ChatMessage| match (at(a), at(b)) {
            (Some(a_at), Some(b_at)) if a_at != b_at => a_at.partial_cmp(&b_at).unwrap_or(std::cmp::Ordering::Equal),
            _ => first_seen.get(&a.id).unwrap_or(&0).cmp(first_seen.get(&b.id).unwrap_or(&0)),
        });
    }
    let message_ids: Vec<String> = result.iter().flat_map(|(_, list)| list.iter().map(|message| message.id.clone())).collect();
    let attachments = read_message_attachments(path, &message_ids).await;
    for (_, list) in result.iter_mut() {
        for message in list.iter_mut() {
            if let Some(linked) = attachments.get(&message.id).filter(|linked| !linked.is_empty()) {
                message.attachments = linked.clone();
            }
        }
    }
    Ok(result)
}

/// `imageMimeType`: an image identified by its bytes, the extension only as a fallback.
fn image_mime_type(data: &[u8], name: &str) -> Option<&'static str> {
    if data.starts_with(&[0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a]) {
        return Some("image/png");
    }
    if data.starts_with(&[0xff, 0xd8, 0xff]) {
        return Some("image/jpeg");
    }
    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        return Some("image/gif");
    }
    if data.len() >= 12 && &data[0..4] == b"RIFF" && &data[8..12] == b"WEBP" {
        return Some("image/webp");
    }
    if data.len() >= 12 && &data[4..8] == b"ftyp" && (&data[8..12] == b"avif" || &data[8..12] == b"avis") {
        return Some("image/avif");
    }
    let base = basename(name);
    let extension = base.rfind('.').filter(|at| *at > 0).map(|at| base[at..].to_lowercase()).unwrap_or_default();
    match extension.as_str() {
        ".png" => Some("image/png"),
        ".jpg" | ".jpeg" => Some("image/jpeg"),
        ".gif" => Some("image/gif"),
        ".webp" => Some("image/webp"),
        ".avif" => Some("image/avif"),
        _ => None,
    }
}

fn source_for_mention<'a>(mention: &AttachmentMention, sources: &'a [ChatAttachment]) -> Option<&'a ChatAttachment> {
    if let Some(id) = &mention.attachment_id {
        if let Some(found) = sources.iter().find(|source| source.id == *id) {
            return Some(found);
        }
    }
    sources
        .iter()
        .find(|source| source.name == mention.name)
        .or_else(|| sources.iter().find(|source| source.name.to_lowercase() == mention.name.to_lowercase()))
}

/// A user message made safe to replay, with the images it referenced read from disk.
struct PreparedChat {
    text: String,
    prepared: Vec<PreparedAttachment>,
}

/// `prepareConductorChatAttachments`: read the images a prompt mentioned; a
/// file deleted since degrades to its name.
async fn prepare_chat_attachments(message: &ChatMessage) -> PreparedChat {
    let mentions = parse_attachment_mentions(&message.text);
    let sources = &message.attachments;
    let mut prepared: Vec<PreparedAttachment> = Vec::new();
    let mut resolved: HashSet<String> = HashSet::new();
    let mut total = 0usize;
    for mention in &mentions {
        if prepared.len() >= MAX_ATTACHMENTS {
            break;
        }
        let Some(source) = source_for_mention(mention, sources) else { continue };
        if resolved.contains(&source.id) {
            continue;
        }
        let kind = js::trim(&source.kind).to_lowercase();
        if !kind.is_empty() && kind != "image" && !kind.starts_with("image/") {
            continue;
        }
        let Some(path) = &source.path else { continue };
        let Ok(metadata) = tokio::fs::metadata(path).await else { continue };
        let size = metadata.len() as usize;
        if size == 0 || size > MAX_ATTACHMENT_BYTES {
            continue;
        }
        if total + size > MAX_ATTACHMENT_TOTAL_BYTES {
            break;
        }
        let Ok(data) = tokio::fs::read(path).await else { continue };
        let Some(mime_type) = image_mime_type(&data, &source.name) else { continue };
        let input = ImageInput { name: source.name.clone(), mime_type: mime_type.into(), data: base64::engine::general_purpose::STANDARD.encode(&data) };
        let Ok(mut candidate) = prepare_attachments(&[input]) else { continue };
        let Some(candidate) = candidate.pop() else { continue };
        total += candidate.size;
        prepared.push(candidate);
        resolved.insert(source.id.clone());
    }
    let text = strip_attachment_mentions(&message.text, |mention| {
        if resolved.is_empty() {
            return format!("@{}", mention.name);
        }
        match source_for_mention(mention, sources) {
            Some(source) if resolved.contains(&source.id) => String::new(),
            _ => format!("@{}", mention.name),
        }
    });
    PreparedChat { text, prepared }
}

/// `buildConductorCandidates`: the repositories, with what is already imported and what can be.
fn build_candidates(rows: Vec<ConductorRepo>, existing: &[Row]) -> Vec<ConductorProjectCandidate> {
    let mut by_external: HashMap<String, String> = HashMap::new();
    let mut by_remote: HashMap<String, String> = HashMap::new();
    for project in existing {
        let id = string_of(project.get("id"));
        if let (Some(source), Some(external)) = (truthy_text(project.get("external_source")), truthy_text(project.get("external_id"))) {
            by_external.insert(format!("{source}:{external}"), id.clone());
        }
        if let Some(normalized) = normalize_remote_url(truthy_text(project.get("remote_url")).as_deref()) {
            by_remote.insert(normalized, id);
        }
    }
    rows.into_iter()
        .map(|row| {
            let organization = organization_from_remote(row.remote_url.as_deref());
            let normalized = normalize_remote_url(row.remote_url.as_deref());
            let already = by_external.get(&format!("conductor:{}", row.id)).or_else(|| normalized.as_ref().and_then(|remote| by_remote.get(remote))).cloned();
            let path_exists = row.root_path.as_deref().is_some_and(is_git_checkout);
            let reason = if row.remote_url.is_none() && !path_exists {
                Some("The Conductor checkout is missing and the repository has no remote to clone.".to_string())
            } else if !path_exists && row.remote_url.is_some() {
                Some("The local checkout is missing; the mirror will be cloned from the remote.".to_string())
            } else {
                None
            };
            let remote_url = row.remote_url.clone();
            let workspaces = row
                .workspaces
                .into_iter()
                .map(|workspace| ConductorWorkspaceSummary {
                    status: Some(workspace.summary.status.unwrap_or_else(|| "in-progress".into())),
                    session: Some(workspace.summary.session.flatten()),
                    remote_url: Some(remote_url.clone()),
                    changes: Some(workspace.summary.changes.flatten()),
                    ..workspace.summary
                })
                .collect();
            ConductorProjectCandidate {
                external_id: row.id,
                slug: slugify(&row.name),
                name: row.name,
                organization,
                available: row.remote_url.is_some() || path_exists,
                remote_url: row.remote_url,
                root_path: row.root_path,
                root_path_exists: path_exists,
                default_branch: row.default_branch,
                workspace_count: row.workspace_count,
                open_workspace_count: row.open_workspace_count,
                workspaces,
                last_active_at: row.last_active_at,
                hidden: row.hidden,
                already_imported: already.is_some(),
                existing_project_id: already,
                reason,
            }
        })
        .collect()
}

fn empty_status(db_path: Option<String>, detail: String) -> ConductorImportStatus {
    ConductorImportStatus {
        available: false,
        db_path,
        detail,
        candidates: Vec::new(),
        organizations: Vec::new(),
        counts: ConductorImportCounts { projects: 0, open_projects: 0, already_imported: 0 },
        checked_at: iso(chrono::Utc::now()),
    }
}

/// `loadConductorImportStatus`: the catalog's repositories as candidates for the import dialog.
pub async fn load_import_status(db: &PgPool) -> Result<ConductorImportStatus> {
    let Some(path) = find_conductor_db() else {
        return Ok(empty_status(None, format!("No Conductor database found. Looked in {}.", conductor_db_candidates().join(", "))));
    };
    let mut repos = match read_conductor_repos(&path).await {
        Ok(repos) => repos,
        Err(error) => return Ok(empty_status(Some(path), format!("Could not read the Conductor database: {error}"))),
    };
    // A workspace or session read failing must not hide the repositories that did load.
    let mut workspaces = read_conductor_workspaces(&path).await.unwrap_or_default();
    let ids: Vec<String> = workspaces.iter().map(|workspace| workspace.summary.id.clone()).collect();
    let sessions = read_conductor_sessions(&path, &ids).await.unwrap_or_default();
    for workspace in &mut workspaces {
        workspace.summary.session = Some(select_conductor_session(workspace, &sessions));
    }
    for workspace in workspaces {
        if let Some(repo) = repos.iter_mut().find(|repo| repo.id == workspace.repository_id) {
            repo.workspaces.push(workspace);
        }
    }
    let existing: Vec<Row> = sqlx::query(
        "select p.id, p.slug, p.organization, p.external_source, p.external_id, r.remote_url
           from projects p
           left join repos r on r.project_id = p.id
          order by p.created_at asc",
    )
    .fetch_all(db)
    .await?
    .iter()
    .map(crate::db::node_row)
    .collect();
    let candidates = build_candidates(repos, &existing);
    let mut organizations: Vec<String> = unique(candidates.iter().filter_map(|candidate| candidate.organization.clone()));
    organizations.sort_by(|a, b| js::locale_compare(a, b));
    let open_projects = candidates.iter().filter(|candidate| candidate.open_workspace_count > 0).count() as i64;
    let imported = candidates.iter().filter(|candidate| candidate.already_imported).count() as i64;
    Ok(ConductorImportStatus {
        available: true,
        db_path: Some(path),
        detail: format!("Found {} Conductor repositories ({open_projects} with open workspaces).", candidates.len()),
        counts: ConductorImportCounts { projects: candidates.len() as i64, open_projects, already_imported: imported },
        candidates,
        organizations,
        checked_at: iso(chrono::Utc::now()),
    })
}

/* ------------------------------------------------------------------ */
/* Adopting workspaces as workstreams                                   */
/* ------------------------------------------------------------------ */

#[derive(Debug, Default, Clone, Copy, serde::Serialize)]
pub struct SyncResult {
    /// Projects whose Conductor counts were refreshed.
    pub projects: i64,
    /// Workstreams created by this sync.
    pub workstreams: i64,
    /// Imported workstreams whose placeholder state was repaired.
    pub repaired: i64,
    /// `workstream.imported` events appended.
    pub history: i64,
    /// Chat messages adopted into the event log.
    pub messages: i64,
}

/// An event to append, with the time Conductor recorded it when it has one.
type PendingEvent = (&'static str, Value, Option<String>);

fn import_event(workspace: &ConductorWorkspaceSummary, session: Option<&ConductorSessionSummary>, changes: Option<&ConductorChangeSummary>, candidate: &ConductorProjectCandidate) -> PendingEvent {
    let or = |value: &str, fallback: &str| if value.is_empty() { fallback.to_string() } else { value.to_string() };
    let mut payload = json!({
        "source": "conductor",
        "workspaceId": workspace.id,
        "workspaceName": or(&or(&workspace.name, &workspace.branch), &workspace.id),
        "branch": or(&workspace.branch, &workspace.id),
        "baseBranch": workspace.base_branch.clone().filter(|base| !base.is_empty()).unwrap_or_else(|| candidate.default_branch.clone()),
        "state": workspace.state,
        "status": conductor_workstream_status(workspace.status.as_deref(), changes),
        "adapter": session.and_then(|session| session.adapter.clone()),
        "harness": session.map(|session| session.harness.clone()),
        "model": session.and_then(|session| session.model.clone()),
        "sessionId": session.and_then(|session| session.session_id.clone()),
        "remoteUrl": workspace.remote_url.clone().flatten().or_else(|| candidate.remote_url.clone()),
    });
    if let Some(changes) = changes {
        payload["stats"] = json!({ "filesChanged": changes.files_changed, "additions": changes.additions, "deletions": changes.deletions });
        payload["hasChanges"] = json!(changes.files_changed > 0);
    }
    ("workstream.imported", payload, None)
}

fn session_json(session: Option<&ConductorSessionSummary>) -> Option<Value> {
    session.map(|session| json!({ "id": session.id, "harness": session.harness, "adapter": session.adapter, "model": session.model, "sessionId": session.session_id }))
}

fn stats_json(changes: Option<&ConductorChangeSummary>) -> Value {
    json!({
        "filesChanged": changes.map_or(0, |changes| changes.files_changed),
        "additions": changes.map_or(0, |changes| changes.additions),
        "deletions": changes.map_or(0, |changes| changes.deletions),
    })
}

/// A stored object, which may arrive as JSON text.
fn stored_object(value: Option<&Value>) -> Option<Map<String, Value>> {
    match value {
        Some(Value::Object(map)) => Some(map.clone()),
        Some(Value::String(text)) => serde_json::from_str::<Value>(text).ok().and_then(|value| value.as_object().cloned()),
        _ => None,
    }
}

/// `sameImportedSession`: compared by field, since jsonb does not keep key order.
fn same_session(current: Option<&Value>, next: Option<&Value>) -> bool {
    let (left, right) = (stored_object(current), stored_object(next));
    let (Some(left), Some(right)) = (&left, &right) else { return left.is_none() && right.is_none() };
    let as_text = |map: &Map<String, Value>, key: &str| map.get(key).filter(|value| !value.is_null()).map_or_else(String::new, |value| string_of(Some(value)));
    let as_value = |map: &Map<String, Value>, key: &str| map.get(key).cloned().unwrap_or(Value::Null);
    as_text(left, "id") == as_text(right, "id")
        && as_text(left, "harness") == as_text(right, "harness")
        && ["adapter", "model", "sessionId"].iter().all(|key| as_value(left, key) == as_value(right, key))
}

fn same_stats(current: Option<&Value>, changes: Option<&ConductorChangeSummary>) -> bool {
    let value = match current {
        None | Some(Value::Null) => Map::new(),
        Some(Value::String(text)) => match serde_json::from_str::<Value>(text) {
            Ok(Value::Object(map)) => map,
            Ok(_) => Map::new(),
            Err(_) => return false,
        },
        Some(other) => other.as_object().cloned().unwrap_or_default(),
    };
    let field = |key: &str| js::to_number(value.get(key).filter(|value| !value.is_null()).or(Some(&json!(0))));
    field("filesChanged") == changes.map_or(0, |changes| changes.files_changed) as f64
        && field("additions") == changes.map_or(0, |changes| changes.additions) as f64
        && field("deletions") == changes.map_or(0, |changes| changes.deletions) as f64
}

/// `conductorChatEvents`: each message as the event the live chat surfaces use.
fn chat_events(messages: &[ChatMessage], prepared: Option<&HashMap<String, PreparedChat>>) -> Vec<PendingEvent> {
    let mut events = Vec::new();
    for message in messages {
        let ready = prepared.and_then(|prepared| prepared.get(&message.id));
        let text = match ready {
            Some(ready) => ready.text.clone(),
            None => strip_attachment_mentions(&message.text, |mention| format!("@{}", mention.name)),
        };
        let text = js::trim(&text).to_string();
        let attachments: Vec<Value> = ready.map(|ready| ready.prepared.iter().map(PreparedAttachment::reference).collect()).unwrap_or_default();
        // An image-only prompt is still a prompt.
        if text.is_empty() && (!message.user || attachments.is_empty()) {
            continue;
        }
        events.push(if message.user {
            ("user.message", json!({ "text": text, "attachments": attachments }), message.created_at.clone())
        } else {
            ("agent.message", json!({ "text": text, "final": false }), message.created_at.clone())
        });
    }
    events
}

/// `prepareConductorChat`: the images of one transcript, read before the transaction opens.
async fn prepare_chat(messages: &[ChatMessage]) -> HashMap<String, PreparedChat> {
    let mut prepared = HashMap::new();
    for message in messages.iter().filter(|message| message.user) {
        if parse_attachment_mentions(&message.text).is_empty() {
            continue;
        }
        prepared.insert(message.id.clone(), prepare_chat_attachments(message).await);
    }
    prepared
}

/// `insertPreparedChatAttachments`: imported chat has no task or run, so the workstream is the only scope.
async fn insert_prepared(tx: &mut PgConnection, data_dir: &Path, workstream_id: &str, prepared: Option<&HashMap<String, PreparedChat>>) -> Result<()> {
    for message in prepared.into_iter().flat_map(HashMap::values) {
        for attachment in &message.prepared {
            insert_attachment(tx, data_dir, attachment, workstream_id, None, None).await?;
        }
    }
    Ok(())
}

/// `backfillConductorChatImages`: attach the images to a transcript imported
/// before image support, in place: a second copy would duplicate the prompt.
async fn backfill_chat_images(
    tx: &mut PgConnection,
    data_dir: &Path,
    workstream_id: &str,
    messages: &[ChatMessage],
    prepared: &HashMap<String, PreparedChat>,
) -> Result<i64> {
    if prepared.is_empty() {
        return Ok(0);
    }
    let rows = sqlx::query(
        "select seq, payload from events
          where workstream_id = $1 and actor_id = 'system:conductor' and type = 'user.message'
          order by seq asc",
    )
    .bind(workstream_id)
    .fetch_all(&mut *tx)
    .await?;
    let mut by_text: HashMap<String, Vec<StoredMessage>> = HashMap::new();
    for row in &rows {
        let payload = stored_object(row.try_get::<Option<Value>, _>("payload")?.as_ref()).unwrap_or_default();
        let text = payload.get("text").filter(|value| !value.is_null()).map(|value| string_of(Some(value))).unwrap_or_default();
        if !text.is_empty() {
            by_text.entry(text).or_default().push((row.try_get("seq")?, payload));
        }
    }
    let mut updated = 0;
    for message in messages.iter().filter(|message| message.user) {
        let Some(ready) = prepared.get(&message.id) else { continue };
        let Some(list) = by_text.get_mut(&message.text).filter(|list| !list.is_empty()) else { continue };
        let (seq, mut payload) = list.remove(0);
        for attachment in &ready.prepared {
            insert_attachment(tx, data_dir, attachment, workstream_id, None, None).await?;
        }
        payload.insert("text".into(), json!(ready.text));
        payload.insert("attachments".into(), json!(ready.prepared.iter().map(PreparedAttachment::reference).collect::<Vec<_>>()));
        sqlx::query("update events set payload = $2::jsonb where seq = $1").bind(seq).bind(Value::Object(payload)).execute(&mut *tx).await?;
        updated += 1;
    }
    Ok(updated)
}

/// `syncConductorWorkspaces`: adopt the open workspaces of the imported
/// Conductor projects (`project_ids`, or all) as workstreams, keyed by
/// Conductor's id so a repeat changes nothing, and repair the rows an older
/// importer left without history. A branch with runs of its own is left alone.
pub async fn sync_workspaces(db: &PgPool, data_dir: &Path, candidates: Option<Vec<ConductorProjectCandidate>>, project_ids: &[String]) -> Result<SyncResult> {
    let mut result = SyncResult::default();
    let project_rows = sqlx::query(
        "select p.id, p.external_id,
                (select r.id from repos r where r.project_id = p.id order by r.created_at asc limit 1) as repo_id
           from projects p
          where p.external_source = 'conductor' and p.external_id is not null",
    )
    .fetch_all(db)
    .await?;
    let targets: Vec<(String, String, Option<String>)> = project_rows
        .iter()
        .map(|row| Ok((row.try_get::<String, _>("id")?, row.try_get::<String, _>("external_id")?, row.try_get::<Option<String>, _>("repo_id")?)))
        .collect::<sqlx::Result<Vec<_>>>()?
        .into_iter()
        .filter(|(id, _, _)| project_ids.is_empty() || project_ids.contains(id))
        .collect();
    if targets.is_empty() {
        return Ok(result);
    }
    let candidates = match candidates {
        Some(candidates) => candidates,
        None => {
            let status = load_import_status(db).await?;
            if !status.available {
                return Ok(result);
            }
            status.candidates
        }
    };
    let target_external: HashSet<&str> = targets.iter().map(|(_, external, _)| external.as_str()).collect();
    let targeted = || candidates.iter().filter(|candidate| target_external.contains(candidate.external_id.as_str()));
    let workspace_ids: Vec<String> = targeted().flat_map(|candidate| candidate.workspaces.iter().map(|workspace| workspace.id.clone())).collect();

    // Change summaries distinguish an in-progress workspace from one that has not started.
    let mut changes: HashMap<String, Option<ConductorChangeSummary>> = HashMap::new();
    for candidate in targeted() {
        for workspace in &candidate.workspaces {
            if changes.contains_key(&workspace.id) {
                continue;
            }
            let read = match &workspace.changes {
                Some(known) => known.clone(),
                None if !open_conductor_workspace(workspace) => None,
                None => {
                    let base = workspace.base_branch.clone().filter(|base| !base.is_empty()).unwrap_or_else(|| candidate.default_branch.clone());
                    read_conductor_workspace_changes(workspace.path.as_deref(), Some(&base)).await
                }
            };
            changes.insert(workspace.id.clone(), read);
        }
    }

    // Only transcripts that can still be adopted are read: every boot would otherwise scan the catalog.
    let known = sqlx::query(
        "select w.external_id,
                exists(select 1 from runs r where r.workstream_id = w.id) as has_runs,
                exists(select 1 from events e
                        where e.workstream_id = w.id
                          and e.actor_id = 'system:conductor'
                          and e.type in ('user.message', 'agent.message')) as has_imported_chat,
                exists(select 1 from events e
                        where e.workstream_id = w.id
                          and e.actor_id = 'system:conductor'
                          and e.type = 'user.message'
                          and e.payload::text like '%⟦%') as has_unresolved_images
           from workstreams w
          where w.external_source = 'conductor' and w.external_id is not null",
    )
    .fetch_all(db)
    .await?;
    let mut skip: HashSet<String> = HashSet::new();
    for row in &known {
        let (runs, chat, images): (bool, bool, bool) = (row.try_get("has_runs")?, row.try_get("has_imported_chat")?, row.try_get("has_unresolved_images")?);
        if runs || (chat && !images) {
            skip.insert(row.try_get("external_id")?);
        }
    }
    let chat_workspace_ids: Vec<String> = unique(workspace_ids.into_iter().filter(|id| !skip.contains(id)));
    let chat: HashMap<String, Vec<ChatMessage>> = match find_conductor_db() {
        Some(path) => match read_conductor_chat_messages(&path, &chat_workspace_ids).await {
            Ok(chat) => chat.into_iter().collect(),
            Err(error) => {
                eprintln!("[server] could not read Conductor chat history: {error}");
                HashMap::new()
            }
        },
        None => HashMap::new(),
    };
    let mut prepared_chat: HashMap<String, HashMap<String, PreparedChat>> = HashMap::new();
    for (workspace_id, messages) in &chat {
        if !chat_workspace_ids.contains(workspace_id) {
            continue;
        }
        let prepared = prepare_chat(messages).await;
        if !prepared.is_empty() {
            prepared_chat.insert(workspace_id.clone(), prepared);
        }
    }
    let no_messages: Vec<ChatMessage> = Vec::new();

    let mut pending: Vec<(String, Vec<PendingEvent>)> = Vec::new();
    let mut tx = db.begin().await?;
    for (project_id, external_id, repo_id) in &targets {
        let Some(candidate) = candidates.iter().find(|candidate| candidate.external_id == *external_id) else { continue };
        result.projects += 1;
        sqlx::query("update projects set workspace_count = $2, open_workspace_count = $3, last_active_at = $4::timestamptz where id = $1")
            .bind(project_id)
            .bind(candidate.workspace_count as i32)
            .bind(candidate.open_workspace_count as i32)
            .bind(&candidate.last_active_at)
            .execute(&mut *tx)
            .await?;
        if let Some(repo_id) = repo_id {
            sqlx::query(
                "update repos
                    set remote_url = coalesce(nullif($2, ''), remote_url),
                        source_path = coalesce(nullif($3, ''), source_path)
                  where id = $1",
            )
            .bind(repo_id)
            .bind(&candidate.remote_url)
            .bind(&candidate.root_path)
            .execute(&mut *tx)
            .await?;
        }
        let existing_rows = sqlx::query(
            "select w.id, w.external_id, w.title, w.branch, w.base_branch, w.status, w.stats,
                    w.imported_session, w.external_path,
                    exists(select 1 from runs r where r.workstream_id = w.id) as has_runs,
                    exists(select 1 from events e where e.workstream_id = w.id) as has_events,
                    exists(select 1 from events e
                            where e.workstream_id = w.id
                              and e.actor_id = 'system:conductor'
                              and e.type in ('user.message', 'agent.message')) as has_imported_chat,
                    exists(select 1 from events e
                            where e.workstream_id = w.id
                              and e.actor_id = 'system:conductor'
                              and e.type = 'user.message'
                              and e.payload::text like '%⟦%') as has_unresolved_images
               from workstreams w
              where w.project_id = $1 and w.external_source = 'conductor'",
        )
        .bind(project_id)
        .fetch_all(&mut *tx)
        .await?;
        let existing: HashMap<String, Row> = existing_rows.iter().map(crate::db::node_row).map(|row| (string_of(row.get("external_id")), row)).collect();

        for workspace in &candidate.workspaces {
            let or = |value: &str, fallback: &str| if value.is_empty() { fallback.to_string() } else { value.to_string() };
            let title = or(&or(&workspace.name, &workspace.branch), &workspace.id);
            let branch = or(&workspace.branch, &workspace.id);
            let base_branch = workspace.base_branch.clone().filter(|base| !base.is_empty()).unwrap_or_else(|| candidate.default_branch.clone());
            let current = existing.get(&workspace.id);
            let prepared = prepared_chat.get(&workspace.id);
            let session = workspace.session.clone().flatten();
            let change = changes.get(&workspace.id).cloned().flatten().or_else(|| workspace.changes.clone().flatten());
            let event = import_event(workspace, session.as_ref(), change.as_ref(), candidate);
            let status = conductor_workstream_status(workspace.status.as_deref(), change.as_ref());
            let session_value = session_json(session.as_ref());
            let messages = chat.get(&workspace.id).unwrap_or(&no_messages);

            // New arrivals follow Conductor: closed workspaces are not adopted. A row imported earlier is still repaired.
            if current.is_none() && !open_conductor_workspace(workspace) {
                continue;
            }
            if let Some(current) = current {
                let flag = |key: &str| current.get(key) == Some(&Value::Bool(true));
                if flag("has_runs") {
                    continue;
                }
                let id = string_of(current.get("id"));
                let has_imported_chat = flag("has_imported_chat");
                if let (true, true, Some(prepared)) = (has_imported_chat, flag("has_unresolved_images"), prepared) {
                    result.messages += backfill_chat_images(&mut tx, data_dir, &id, messages, prepared).await?;
                }
                let stored = |key: &str| current.get(key).filter(|value| !value.is_null()).map_or_else(String::new, |value| string_of(Some(value)));
                let metadata_changed = stored("title") != title
                    || stored("branch") != branch
                    || stored("base_branch") != base_branch
                    || stored("external_path") != workspace.path.clone().unwrap_or_default();
                let needs_repair = !flag("has_events")
                    || stored("status") != status
                    || !same_stats(current.get("stats"), change.as_ref())
                    || !same_session(current.get("imported_session"), session_value.as_ref());
                if needs_repair || metadata_changed {
                    sqlx::query(
                        "update workstreams
                            set title = $2, branch = $3, base_branch = $4, status = $5, stats = $6::jsonb,
                                imported_session = $7::jsonb, external_path = $8,
                                updated_at = coalesce($9::timestamptz, now())
                          where id = $1",
                    )
                    .bind(&id)
                    .bind(&title)
                    .bind(&branch)
                    .bind(&base_branch)
                    .bind(status)
                    .bind(stats_json(change.as_ref()))
                    .bind(&session_value)
                    .bind(&workspace.path)
                    .bind(&workspace.updated_at)
                    .execute(&mut *tx)
                    .await?;
                }
                let mut events = Vec::new();
                if needs_repair {
                    if !flag("has_events") {
                        result.repaired += 1;
                    }
                    result.history += 1;
                    events.push(event);
                }
                if !has_imported_chat {
                    let adopted = chat_events(messages, prepared);
                    if !adopted.is_empty() {
                        insert_prepared(&mut tx, data_dir, &id, prepared).await?;
                        result.messages += adopted.len() as i64;
                        events.extend(adopted);
                    }
                }
                if !events.is_empty() {
                    pending.push((id, events));
                }
                continue;
            }
            let inserted: Option<String> = sqlx::query_scalar(
                "insert into workstreams
                   (id, project_id, repo_id, title, objective, status, branch, base_branch,
                    external_source, external_id, imported_session, external_path, stats, created_at, updated_at)
                 values ($1,$2,$3,$4,'',$5,$6,$7,'conductor',$8,$9::jsonb,$10,$11::jsonb,
                         coalesce($12::timestamptz, now()), coalesce($13::timestamptz, now()))
                 on conflict (external_source, external_id)
                   where external_source = 'conductor' and external_id is not null
                   do nothing
                 returning id",
            )
            .bind(new_id("ws"))
            .bind(project_id)
            .bind(repo_id)
            .bind(&title)
            .bind(status)
            .bind(&branch)
            .bind(&base_branch)
            .bind(&workspace.id)
            .bind(&session_value)
            .bind(&workspace.path)
            .bind(stats_json(change.as_ref()))
            .bind(&workspace.updated_at)
            .bind(&workspace.updated_at)
            .fetch_optional(&mut *tx)
            .await?;
            let Some(id) = inserted else { continue };
            result.workstreams += 1;
            result.history += 1;
            let adopted = chat_events(messages, prepared);
            if !adopted.is_empty() {
                insert_prepared(&mut tx, data_dir, &id, prepared).await?;
            }
            result.messages += adopted.len() as i64;
            let mut events = vec![event];
            events.extend(adopted);
            pending.push((id, events));
        }
    }
    tx.commit().await?;

    for (workstream_id, events) in pending {
        let mut tx = db.begin().await?;
        append_workstream_at(&mut tx, &workstream_id, &events, ACTOR).await?;
        tx.commit().await?;
    }
    Ok(result)
}

/// The sync this server runs when it starts: it repairs what an older build imported and adopts workspaces opened since.
pub async fn sync_at_start(db: &PgPool, data_dir: &Path) {
    if let Err(error) = crate::plugins::refresh_harness_registry(db).await {
        eprintln!("[server] could not read the harnesses for the Conductor sync: {error:#}");
    }
    match sync_workspaces(db, data_dir, None, &[]).await {
        Ok(synced) if synced.workstreams > 0 || synced.repaired > 0 => {
            println!("[server] reconciled {} new and {} existing Conductor workspace(s)", synced.workstreams, synced.repaired);
        }
        Ok(_) => {}
        Err(error) => eprintln!("[server] could not sync Conductor workspaces: {error:#}"),
    }
}

/// `project.importConductor`: register the chosen repositories as projects
/// (their checkouts seed the mirrors, so nothing is cloned), then adopt their workspaces.
async fn import_projects(db: &PgPool, data_dir: &Path, payload: &ProjectImportConductor) -> Result<Value> {
    let status = load_import_status(db).await?;
    if !status.available {
        return Ok(refused(status.detail));
    }
    let requested: Option<HashSet<&str>> = payload.external_ids.as_ref().map(|ids| ids.iter().map(String::as_str).collect());
    let eligible = |candidate: &ConductorProjectCandidate| match &requested {
        Some(requested) => requested.contains(candidate.external_id.as_str()) && !candidate.already_imported,
        None => !candidate.already_imported && (!candidate.hidden || payload.include_hidden) && candidate.available,
    };
    if !status.candidates.iter().any(eligible) {
        return Ok(refused(if requested.is_some() {
            "The selected repositories are already imported or unavailable."
        } else {
            "No new Conductor repositories are available to import."
        }));
    }
    let mut used: HashSet<String> = sqlx::query_scalar::<_, String>("select slug from projects").fetch_all(db).await?.into_iter().collect();
    let mut sort_order: i32 = sqlx::query_scalar("select (coalesce(max(sort_order), -1) + 1)::int from projects").fetch_one(db).await?;
    let mut skipped: Vec<Value> = Vec::new();
    let mut planned: Vec<(String, String, &ConductorProjectCandidate, String)> = Vec::new();
    for candidate in &status.candidates {
        if requested.as_ref().is_some_and(|requested| requested.contains(candidate.external_id.as_str())) {
            if candidate.already_imported {
                skipped.push(json!({ "externalId": candidate.external_id, "name": candidate.name, "reason": "Already imported" }));
                continue;
            }
            if !candidate.available {
                let reason = candidate.reason.clone().unwrap_or_else(|| "Repository is unavailable".into());
                skipped.push(json!({ "externalId": candidate.external_id, "name": candidate.name, "reason": reason }));
                continue;
            }
        }
        if !eligible(candidate) {
            continue;
        }
        let mut slug = slugify(&candidate.name);
        if used.contains(&slug) {
            slug = project_slug(&candidate.name, candidate.organization.as_deref());
        }
        if used.contains(&slug) {
            let mut suffix = 2;
            while used.contains(&format!("{slug}-{suffix}")) {
                suffix += 1;
            }
            slug = format!("{slug}-{suffix}");
        }
        used.insert(slug.clone());
        planned.push((new_id("proj"), new_id("repo"), candidate, slug));
    }
    if planned.is_empty() {
        return Ok(refused("Nothing was imported. The selected repositories are already present."));
    }
    if let Some(requested) = &payload.external_ids {
        let known: HashSet<&str> = status.candidates.iter().map(|candidate| candidate.external_id.as_str()).collect();
        for id in unique(requested.iter().cloned()) {
            if !known.contains(id.as_str()) {
                skipped.push(json!({ "externalId": id, "name": id, "reason": "Not found in the Conductor catalog" }));
            }
        }
    }
    let mut tx = db.begin().await?;
    for (project_id, repo_id, candidate, slug) in &planned {
        sqlx::query(
            "insert into projects
               (id, name, slug, organization, sort_order, external_source, external_id,
                workspace_count, open_workspace_count, last_active_at)
             values ($1,$2,$3,$4,$5,'conductor',$6,$7,$8,$9::timestamptz)",
        )
        .bind(project_id)
        .bind(&candidate.name)
        .bind(slug)
        .bind(&candidate.organization)
        .bind(sort_order)
        .bind(&candidate.external_id)
        .bind(candidate.workspace_count as i32)
        .bind(candidate.open_workspace_count as i32)
        .bind(&candidate.last_active_at)
        .execute(&mut *tx)
        .await?;
        sqlx::query(
            "insert into repos (id, project_id, name, mirror_path, remote_url, source_path, default_branch)
             values ($1,$2,$3,$4,$5,$6,$7)",
        )
        .bind(repo_id)
        .bind(project_id)
        .bind(&candidate.name)
        .bind(mirror_path(data_dir, repo_id).display().to_string())
        .bind(&candidate.remote_url)
        .bind(&candidate.root_path)
        .bind(&candidate.default_branch)
        .execute(&mut *tx)
        .await?;
        sort_order += 1;
    }
    tx.commit().await?;

    // The projects are registered; their workspaces are an idempotent projection the next start can finish.
    let project_ids: Vec<String> = planned.iter().map(|(project_id, ..)| project_id.clone()).collect();
    let synced = match sync_workspaces(db, data_dir, Some(status.candidates.clone()), &project_ids).await {
        Ok(synced) => synced,
        Err(error) => {
            eprintln!("[server] imported Conductor projects but could not import their workspaces: {error:#}");
            SyncResult::default()
        }
    };
    let mut conn = db.acquire().await?;
    crate::stream::publish_hint(&mut conn, StreamHintKind::Projects).await?;
    let imported: Vec<Value> = planned
        .iter()
        .map(|(project_id, _, candidate, _)| {
            json!({ "projectId": project_id, "externalId": candidate.external_id, "name": candidate.name, "organization": candidate.organization })
        })
        .collect();
    Ok(done(json!({
        "imported": imported,
        "workstreams": synced.workstreams,
        "history": synced.history,
        "messages": synced.messages,
        "skipped": skipped,
        "projects": crate::domain::views::list_project_views(db, &[]).await?,
    })))
}

/// `project.importConductor` and `project.syncConductor`.
pub async fn execute(db: &PgPool, data_dir: &Path, command: &CommandInput) -> Result<Value> {
    Ok(match command {
        CommandInput::ProjectImportConductor(payload) => import_projects(db, data_dir, payload).await?,
        CommandInput::ProjectSyncConductor(payload) => {
            let synced = sync_workspaces(db, data_dir, None, payload.project_ids.as_deref().unwrap_or_default()).await?;
            done(json!(synced))
        }
        other => anyhow::bail!("{} is not a Conductor command", other.kind()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_owner_is_read_from_every_remote_spelling() {
        assert_eq!(organization_from_remote(Some("https://github.com/kadima-tech/autopilot.git")).as_deref(), Some("kadima-tech"));
        assert_eq!(organization_from_remote(Some("git@github.com:kadima-tech/autopilot.git")).as_deref(), Some("kadima-tech"));
        assert_eq!(organization_from_remote(Some("ssh://git@gitlab.com/group%20x/sub/repo")).as_deref(), Some("group x"));
        assert_eq!(organization_from_remote(Some("https://github.com/")), None);
        assert_eq!(organization_from_remote(Some("/srv/git/web.git")), None);
        assert_eq!(organization_from_remote(None), None);
    }
}
