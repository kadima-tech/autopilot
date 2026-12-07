//! The technical debt plugin (`autopilot.tech-debt`), native in the server.
//!
//! Installing it adds no node to any project: a project opts in by listing
//! `autopilot.tech-debt/post-merge` (linked from Engineering's `pr.merged`)
//! and `autopilot.tech-debt/scanner`. A debt agent writes `debt.json`; each
//! finding becomes an item that outlives the turn, and each turn a check, so a
//! run that found nothing still says it looked. Nothing here emits an event
//! and every handler catches its own failure, so a debt node can be skipped or
//! fail without holding up a ticket or a merge. The Project Lead reads the
//! record and, only after asking the user, solves or reprioritises an item.

use anyhow::Result;
use autopilot_contracts::js;
use futures_util::future::BoxFuture;
use futures_util::FutureExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use sqlx::PgPool;

use super::native::{param, plugin_log, project_node, NativeBinding, NativePlugin, NativeStorage, NativeTool, WorkflowCall};
use crate::domain::hosted_commands::Reach;
use crate::domain::workstream_transcript::{clip_middle, workstream_transcript, TRANSCRIPT_CHARS};
use crate::plugin_host::ToolCaller;
use autopilot_contracts::project_workflow::ProjectWorkflowNode;

pub const TECH_DEBT_PLUGIN_ID: &str = "autopilot.tech-debt";
pub const POST_MERGE_AGENT: &str = "autopilot.tech-debt/post-merge";
pub const SCANNER_AGENT: &str = "autopilot.tech-debt/scanner";
/// The platform's event for a merged change request.
const MERGED_EVENT: &str = "pr.merged";
/// The event that starts a codebase scan; a workflow link or the Project Lead sends it.
const SCAN_EVENT: &str = "debt.scan_requested";

const ITEMS: &str = "items";
const CHECKS: &str = "checks";
const PENDING: &str = "pending";
const CHECK_LIMIT: usize = 50;
const DIFF_CHARS: usize = 16_000;
/// The planning conversations whose user messages are the user's answers.
const PLANNING_SURFACES: [&str; 2] = ["planning", "breakout"];

const OUTPUT: &str = concat!(
    "Write debt.json and no other file. Its JSON is ",
    r#"{"checked":true|false,"summary":"one short paragraph on what you looked at and concluded","findings":[{"title":"...","description":"what the debt is","location":"file path or area","whyItMatters":"what it costs if left","priority":"critical|high|medium|low"}],"couldNotInspect":["anything you could not read"]}."#,
    r#" checked is true when you actually read what you were given, including when you found nothing: then write "findings":[] and say in summary what you checked. Set checked to false only when you could read none of it."#,
    " Report real debt only: a finding names a place and a cost. Do not pad the list, do not repeat one problem as several findings, and rank by what hurts most (critical: breaks or blocks work soon; high: slows every change; medium: a known annoyance; low: tidy-up). Never change the code, never open a pull request and never start work: you only report.",
);

/// What the post-merge agent is told; the wording belongs to this plugin.
const POST_MERGE_INSTRUCTIONS: [&str; 3] = [
    "You are the technical debt reviewer for a change that has just merged. You are given the merged change's code diff and the transcript of the agent that wrote it.",
    "From the transcript, identify shortcuts the agent took: things it skipped, stubbed, hard-coded, left half done, worked around or said it would come back to. From the diff, identify technical debt the change created or revealed: duplicated logic, missing tests for new behaviour, leaky abstractions, dead code, TODOs, brittle assumptions, or older debt the change had to work around.",
    OUTPUT,
];

const SCANNER_INSTRUCTIONS: [&str; 4] = [
    "You are a technical debt scanner. No ticket is running: read the repository on your own and report existing technical debt.",
    "Clone each repository named in the task read-only and shallow (git clone --depth 1) into your working directory, then read it. Cover the areas the scope names, or the whole of each repository when it names none. Look for duplicated logic, modules that grew past one responsibility, missing or flaky tests around risky code, stale TODO and FIXME notes, dead code, outdated or pinned-for-no-reason dependencies, and brittle configuration.",
    "If you cannot clone or read a repository, say so in couldNotInspect; do not guess its contents.",
    OUTPUT,
];

const PM_INSTRUCTIONS: &str = "Technical debt. If the autopilot.tech-debt tools are offered to you, the project keeps a record of technical debt found after merges and by codebase scans. Read it with autopilot.tech-debt.list; start a scan with autopilot.tech-debt.scan only when the user asks for one.\nNever solve or reprioritise a debt item on your own. To propose solving one (starting a workstream for it) or prioritising it, call autopilot.tech-debt.ask, put the question to the user in your reply and stop. Only after they answer, call autopilot.tech-debt.act. A yes to solving gives you a ticket brief: propose it with planning.action, so the project's autonomy and worker-start rules still apply. A failed or missing debt check is never a reason to hold up a ticket or a merge.";

const PRIORITIES: [&str; 4] = ["critical", "high", "medium", "low"];
const ORIGINS: [&str; 3] = ["shortcut", "code_change", "existing"];

fn priority_rank(priority: &str) -> usize {
    PRIORITIES.iter().position(|known| *known == priority).unwrap_or(PRIORITIES.len())
}

/// One finding as the agent writes it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebtFinding {
    pub title: String,
    pub description: String,
    /// A file path, a directory or an area of the product.
    pub location: String,
    pub why_it_matters: String,
    pub priority: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub origin: Option<String>,
}

/// The agent's `debt.json`: `checked` is true when it read what it was given.
#[derive(Debug, Clone, PartialEq)]
pub struct DebtOutput {
    pub checked: bool,
    pub summary: String,
    pub findings: Vec<DebtFinding>,
    pub could_not_inspect: Vec<String>,
}

/// Where an item or check came from, and the ticket and run to link back to.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebtSource {
    pub kind: String,
    #[serde(default)]
    pub turn_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workstream_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub task_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub title: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub number: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
}

/// What the Project Lead asked the user, and when the user answered.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebtProposal {
    pub kind: String,
    pub question: String,
    /// The planning conversation the question was put in.
    pub conversation_id: String,
    /// The newest event of that conversation when it was asked; the answer is a later user message.
    pub asked_after_seq: i64,
    pub asked_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub priority: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebtItem {
    pub id: String,
    pub project_id: String,
    pub title: String,
    pub description: String,
    pub location: String,
    pub why_it_matters: String,
    pub priority: String,
    pub origin: String,
    pub status: String,
    pub source: DebtSource,
    pub created_at: String,
    pub updated_at: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ticket_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub workstream_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proposal: Option<DebtProposal>,
}

/// One turn's record: `checked` read everything, `incomplete` some, `failed` none.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DebtCheck {
    pub id: String,
    pub project_id: String,
    pub kind: String,
    pub state: String,
    pub summary: String,
    pub found: i64,
    #[serde(default)]
    pub could_not_inspect: Vec<String>,
    pub source: DebtSource,
    pub at: String,
}

/// A trimmed string of 1 to `max` characters, as the agent's schema requires.
fn bounded(value: &Value, max: usize) -> Option<String> {
    let text = js::trim(value.as_str()?).to_string();
    let length = text.encode_utf16().count();
    (length >= 1 && length <= max).then_some(text)
}

fn parse_finding(value: &Value) -> Option<DebtFinding> {
    let priority = value.get("priority")?.as_str().filter(|priority| PRIORITIES.contains(priority))?.to_string();
    let origin = match value.get("origin") {
        None | Some(Value::Null) => None,
        Some(origin) => Some(origin.as_str().filter(|origin| ORIGINS.contains(origin))?.to_string()),
    };
    Some(DebtFinding {
        title: bounded(value.get("title")?, 200)?,
        description: bounded(value.get("description")?, 2000)?,
        location: bounded(value.get("location")?, 400)?,
        why_it_matters: bounded(value.get("whyItMatters")?, 1000)?,
        priority,
        origin,
    })
}

/// `DebtOutputSchema`: the agent's `debt.json`, or none when it does not parse.
pub fn parse_output(value: &Value) -> Option<DebtOutput> {
    let list = |name: &str, max: usize| -> Option<Vec<Value>> {
        match value.get(name) {
            None | Some(Value::Null) => Some(Vec::new()),
            Some(Value::Array(entries)) if entries.len() <= max => Some(entries.clone()),
            Some(_) => None,
        }
    };
    Some(DebtOutput {
        checked: value.get("checked")?.as_bool()?,
        summary: bounded(value.get("summary")?, 2000)?,
        findings: list("findings", 30)?.iter().map(parse_finding).collect::<Option<_>>()?,
        could_not_inspect: list("couldNotInspect", 20)?.iter().map(|entry| bounded(entry, 400)).collect::<Option<_>>()?,
    })
}

/// The same finding at the same place is the same item, however often a scan finds it.
pub fn item_id(project_id: &str, location: &str, title: &str) -> String {
    let digest = Sha1::digest(format!("{project_id}\n{}\n{}", location.to_lowercase(), title.to_lowercase()));
    let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
    format!("debt_{}", &hex[..16])
}

/// The ticket brief that solving an item starts from.
pub fn debt_ticket_brief(item: &DebtItem) -> Value {
    let from = if item.source.kind == "merge" {
        let url = item.source.url.as_deref().map(|url| format!(" ({url})")).unwrap_or_default();
        format!("Found after merging {}{url}.", item.source.title.as_deref().unwrap_or("a change"))
    } else {
        "Found by a codebase scan.".to_string()
    };
    let objective = [item.description.clone(), String::new(), format!("Where: {}", item.location), format!("Why it matters: {}", item.why_it_matters), format!("Priority: {}", item.priority), from].join("\n");
    json!({ "title": js::truncate(&format!("Resolve technical debt: {}", item.title), 300), "objective": objective })
}

/// The plugin's own storage, keyed `<project>:<id>` as the TypeScript plugin kept it.
pub struct DebtStore<'a>(NativeStorage<'a>);

impl<'a> DebtStore<'a> {
    pub fn new(db: &'a PgPool) -> Self {
        DebtStore(NativeStorage { db, plugin_id: TECH_DEBT_PLUGIN_ID })
    }

    async fn entries<T: for<'de> Deserialize<'de>>(&self, collection: &str, project_id: &str) -> Result<Vec<T>> {
        let prefix = format!("{project_id}:");
        Ok(self
            .0
            .list(collection)
            .await?
            .into_iter()
            .filter(|(key, _)| key.starts_with(&prefix))
            .filter_map(|(_, value)| serde_json::from_value(value).ok())
            .collect())
    }

    /// Every item of a project, most urgent first, then newest; entries that no longer parse are skipped.
    pub async fn items(&self, project_id: &str) -> Result<Vec<DebtItem>> {
        let mut items: Vec<DebtItem> = self.entries(ITEMS, project_id).await?;
        items.sort_by(|a, b| priority_rank(&a.priority).cmp(&priority_rank(&b.priority)).then_with(|| b.created_at.cmp(&a.created_at)));
        Ok(items)
    }

    pub async fn item(&self, project_id: &str, id: &str) -> Result<Option<DebtItem>> {
        Ok(serde_json::from_value(self.0.get(ITEMS, &format!("{project_id}:{id}")).await?).ok())
    }

    pub async fn put_item(&self, item: &DebtItem) -> Result<()> {
        self.0.put(ITEMS, &format!("{}:{}", item.project_id, item.id), serde_json::to_value(item)?).await
    }

    /// The newest checks of a project, newest first.
    pub async fn checks(&self, project_id: &str) -> Result<Vec<DebtCheck>> {
        let mut checks: Vec<DebtCheck> = self.entries(CHECKS, project_id).await?;
        checks.sort_by(|a, b| b.at.cmp(&a.at));
        checks.truncate(CHECK_LIMIT);
        Ok(checks)
    }

    async fn put_check(&self, check: &DebtCheck) -> Result<()> {
        self.0.put(CHECKS, &format!("{}:{}", check.project_id, check.id), serde_json::to_value(check)?).await
    }

    /// What a queued turn needs to remember until the worker answers.
    pub async fn remember_turn(&self, project_id: &str, source: &DebtSource) -> Result<()> {
        self.0.put(PENDING, &format!("{project_id}:{}", source.turn_id), serde_json::to_value(source)?).await
    }

    pub async fn recall_turn(&self, project_id: &str, turn_id: &str) -> Result<Option<DebtSource>> {
        Ok(serde_json::from_value(self.0.get(PENDING, &format!("{project_id}:{turn_id}")).await?).ok())
    }

    async fn forget_turn(&self, project_id: &str, turn_id: &str) -> Result<()> {
        self.0.delete(PENDING, &format!("{project_id}:{turn_id}")).await
    }
}

/// The turn a debt node queues, before the harness is chosen.
struct DebtTurn {
    agent: &'static str,
    project_id: String,
    workstream_id: Option<String>,
    task_id: Option<String>,
    title: String,
    objective: String,
    instructions: Vec<String>,
}

/// Queue one debt turn on the node's own harness, else the project's worker
/// default, and remember where it came from so its result can be recorded.
/// A harness that cannot run is an error the caller reports.
async fn queue_debt_turn(db: &PgPool, turn: DebtTurn, node: Option<&ProjectWorkflowNode>, mut source: DebtSource) -> Result<std::result::Result<String, String>> {
    let harness = match crate::domain::task_worker::node_turn_harness(db, &turn.project_id, node, "Technical debt").await? {
        Ok(harness) => harness,
        Err(error) => return Ok(Err(error)),
    };
    let request = json!({
        "agent": turn.agent,
        "projectId": turn.project_id,
        "workstreamId": turn.workstream_id,
        "projectTaskId": turn.task_id,
        "title": turn.title,
        "objective": turn.objective,
        "instructions": turn.instructions,
    });
    let id = match crate::domain::node_turns::enqueue_on_harness(db, request, harness).await {
        Ok(id) => id,
        Err(error) => return Ok(Err(error)),
    };
    source.turn_id = id.clone();
    DebtStore::new(db).remember_turn(&turn.project_id, &source).await?;
    Ok(Ok(id))
}

fn text(payload: &Value, name: &str) -> Option<String> {
    payload.get(name).and_then(Value::as_str).map(js::trim).filter(|text| !text.is_empty()).map(str::to_string)
}

/// `pr.merged` reached a project's post-merge debt node: read the code the
/// merged change request changed and queue the debt turn ([`queue_merged`]).
pub async fn on_merged(reach: &Reach<'_>, project_id: &str, payload: &Value, node: Option<&ProjectWorkflowNode>) -> Result<std::result::Result<String, String>> {
    let diff = match text(payload, "remoteUrl") {
        Some(remote) => {
            let (base, head) = (text(payload, "base"), text(payload, "head"));
            let number = payload.get("number").and_then(Value::as_i64);
            Some(crate::domain::diffs::read_change_diff(reach.host, &remote, number, base.as_deref(), head.as_deref()).await)
        }
        None => None,
    };
    queue_merged(reach.db, project_id, payload, diff, node).await
}

/// Queue the agent that looks for shortcuts and debt in a merged change: the
/// workstream's transcript and the change's diff (`diff`, none when the change
/// names no remote). A node that cannot start says why.
pub async fn queue_merged(db: &PgPool, project_id: &str, payload: &Value, diff: Option<std::result::Result<Value, String>>, node: Option<&ProjectWorkflowNode>) -> Result<std::result::Result<String, String>> {
    let workstream_id = text(payload, "workstreamId");
    let title = text(payload, "title").unwrap_or_else(|| "the merged change".into());
    let number = payload.get("number").and_then(Value::as_i64);
    let url = text(payload, "url");
    let transcript = match &workstream_id {
        Some(id) => workstream_transcript(db, id, TRANSCRIPT_CHARS).await?,
        None => String::new(),
    };
    let (diff, diff_error) = match diff {
        Some(Ok(comparison)) => (clip_middle(comparison.get("patch").and_then(Value::as_str).unwrap_or_default(), DIFF_CHARS), None),
        Some(Err(error)) => (String::new(), Some(error)),
        None => (String::new(), None),
    };
    let task_id = text(payload, "taskId");
    let objective = [
        format!("Merged change: {title}"),
        number.map(|number| format!("Pull request #{number}")).unwrap_or_default(),
        url.clone().unwrap_or_default(),
        "Find the technical debt this change created or revealed, and the shortcuts taken to deliver it.".into(),
    ]
    .into_iter()
    .filter(|line| !line.is_empty())
    .collect::<Vec<_>>()
    .join("\n");
    let mut instructions: Vec<String> = POST_MERGE_INSTRUCTIONS.iter().map(|line| line.to_string()).collect();
    instructions.push(format!("Transcript of the agent that wrote the change:\n{}", if transcript.is_empty() { "(no transcript was recorded)" } else { &transcript }));
    instructions.push(if diff.is_empty() {
        let why = diff_error.map(|error| format!(" ({error})")).unwrap_or_default();
        format!("The code changes could not be read{why}. Say so in couldNotInspect and judge from the transcript alone.")
    } else {
        format!("Code changes (diff of the merged pull request):\n{diff}")
    });
    let turn = DebtTurn {
        agent: POST_MERGE_AGENT,
        project_id: project_id.to_string(),
        workstream_id: workstream_id.clone(),
        task_id: task_id.clone(),
        title: js::truncate(&format!("Technical debt after {title}"), 200),
        objective,
        instructions,
    };
    let source = DebtSource { kind: "merge".into(), turn_id: String::new(), workstream_id, task_id, title: Some(title), number, url };
    queue_debt_turn(db, turn, node, source).await
}

/// Start a codebase scan: one agent that reads the project's repositories on
/// its own, outside any ticket run. `scope` narrows it to an area.
pub async fn start_scan(db: &PgPool, project_id: &str, scope: Option<&str>, node: Option<&ProjectWorkflowNode>) -> Result<std::result::Result<String, String>> {
    let repos: Vec<(String, Option<String>, String)> =
        sqlx::query_as("select name, remote_url, default_branch from repos where project_id = $1 order by sort_order, id").bind(project_id).fetch_all(db).await?;
    let readable: Vec<_> = repos.into_iter().filter_map(|(name, remote, branch)| remote.filter(|remote| !remote.is_empty()).map(|remote| (name, remote, branch))).collect();
    if readable.is_empty() {
        return Ok(Err("The project has no repository with a remote to scan.".into()));
    }
    let scope = scope.map(js::trim).unwrap_or_default();
    let mut objective = vec!["Repositories:".to_string()];
    objective.extend(readable.iter().map(|(name, remote, branch)| format!("- {name}: {remote} (branch {branch})")));
    objective.push(if scope.is_empty() { "Scope: the whole codebase.".into() } else { format!("Scope: {scope}") });
    let turn = DebtTurn {
        agent: SCANNER_AGENT,
        project_id: project_id.to_string(),
        workstream_id: None,
        task_id: None,
        title: "Scan the codebase for technical debt".into(),
        objective: objective.join("\n"),
        instructions: SCANNER_INSTRUCTIONS.iter().map(|line| line.to_string()).collect(),
    };
    let title = if scope.is_empty() { "Codebase scan".to_string() } else { format!("Scan: {scope}") };
    let source = DebtSource { kind: "scan".into(), turn_id: String::new(), workstream_id: None, task_id: None, title: Some(title), number: None, url: None };
    queue_debt_turn(db, turn, node, source).await
}

/// The worker finished a debt turn: record what it found and that it
/// checked. A failed or unreadable turn is a failed check and nothing else.
/// Never emits an event, so a debt node cannot hold up what it follows.
pub async fn record_debt_turn(db: &PgPool, result: &Value, default_origin: &str, now: &str) -> Result<Option<DebtCheck>> {
    let store = DebtStore::new(db);
    let (project_id, turn_id) = (text(result, "projectId").unwrap_or_default(), text(result, "turnId").unwrap_or_default());
    let Some(source) = store.recall_turn(&project_id, &turn_id).await? else { return Ok(None) };
    let recorded = record_with(&store, result, &project_id, &turn_id, source, default_origin, now).await;
    store.forget_turn(&project_id, &turn_id).await.ok();
    Ok(recorded.ok())
}

async fn record_with(store: &DebtStore<'_>, result: &Value, project_id: &str, turn_id: &str, source: DebtSource, default_origin: &str, now: &str) -> Result<DebtCheck> {
    let check = |state: &str, summary: String, found: i64, could_not_inspect: Vec<String>| DebtCheck {
        id: turn_id.to_string(),
        project_id: project_id.to_string(),
        kind: source.kind.clone(),
        state: state.to_string(),
        summary,
        found,
        could_not_inspect,
        source: source.clone(),
        at: now.to_string(),
    };
    let status = result.get("status").and_then(Value::as_str).unwrap_or_default();
    let parsed = if status == "completed" { result.get("output").and_then(parse_output) } else { None };
    let Some(output) = parsed else {
        let why = if status != "completed" {
            text(result, "error").unwrap_or_else(|| format!("The turn {status}."))
        } else {
            "The agent finished without a readable debt.json.".into()
        };
        let saved = check("failed", why, 0, Vec::new());
        store.put_check(&saved).await?;
        return Ok(saved);
    };
    let mut found = 0;
    for finding in &output.findings {
        let id = item_id(project_id, &finding.location, &finding.title);
        // A finding already on record keeps its priority, status and any question put to the user.
        let item = match store.item(project_id, &id).await? {
            Some(existing) => DebtItem { description: finding.description.clone(), why_it_matters: finding.why_it_matters.clone(), updated_at: now.to_string(), ..existing },
            None => DebtItem {
                id,
                project_id: project_id.to_string(),
                title: finding.title.clone(),
                description: finding.description.clone(),
                location: finding.location.clone(),
                why_it_matters: finding.why_it_matters.clone(),
                priority: finding.priority.clone(),
                origin: finding.origin.clone().unwrap_or_else(|| default_origin.to_string()),
                status: "open".into(),
                source: source.clone(),
                created_at: now.to_string(),
                updated_at: now.to_string(),
                ticket_id: None,
                workstream_id: None,
                proposal: None,
            },
        };
        store.put_item(&item).await?;
        found += 1;
    }
    let state = match (output.checked, output.could_not_inspect.is_empty()) {
        (true, true) => "checked",
        (true, false) => "incomplete",
        (false, _) => "failed",
    };
    let saved = check(state, output.summary, found, output.could_not_inspect);
    store.put_check(&saved).await?;
    Ok(saved)
}

/// The conversation's newest event, so a later user message is known to be an answer.
async fn newest_seq(db: &PgPool, conversation_id: &str) -> Result<i64> {
    let seq: Option<i64> = sqlx::query_scalar("select max(seq)::bigint from events where chat_surface = any($1::text[]) and chat_id = $2")
        .bind(&PLANNING_SURFACES[..])
        .bind(conversation_id)
        .fetch_one(db)
        .await?;
    Ok(seq.unwrap_or(0))
}

async fn answered_since(db: &PgPool, conversation_id: &str, seq: i64) -> Result<bool> {
    let row: Option<i64> = sqlx::query_scalar(
        "select seq::bigint from events where chat_surface = any($1::text[]) and chat_id = $2 and type = 'user.message' and seq > $3 limit 1",
    )
    .bind(&PLANNING_SURFACES[..])
    .bind(conversation_id)
    .bind(seq)
    .fetch_optional(db)
    .await?;
    Ok(row.is_some())
}

fn describe(item: &DebtItem) -> Value {
    let mut out = json!({
        "id": item.id,
        "title": item.title,
        "description": item.description,
        "location": item.location,
        "whyItMatters": item.why_it_matters,
        "priority": item.priority,
        "status": item.status,
        "origin": item.origin,
        "source": item.source,
    });
    if let Some(ticket_id) = &item.ticket_id {
        out["ticketId"] = json!(ticket_id);
    }
    if let Some(workstream_id) = &item.workstream_id {
        out["workstreamId"] = json!(workstream_id);
    }
    if let Some(proposal) = &item.proposal {
        out["awaitingYourQuestionAnswer"] = json!(proposal.answered_at.is_none());
        out["proposal"] = json!(proposal);
    }
    out
}

fn refused(error: &str) -> Value {
    json!({ "ok": false, "error": error })
}

const NOT_ASKED: &str = "Only the planning conversation can ask the user; a worker run cannot.";

/// Whether the project added either debt node.
async fn opted_in(db: &PgPool, project_id: &str) -> Result<bool> {
    Ok(project_node(db, project_id, POST_MERGE_AGENT).await?.is_some() || project_node(db, project_id, SCANNER_AGENT).await?.is_some())
}

/// Whether a project is offered a debt tool: scanning needs the scan node, the rest either debt node.
pub async fn debt_tool_available(db: &PgPool, tool_id: &str, project_id: &str) -> bool {
    let answer = if tool_id == "scan" { project_node(db, project_id, SCANNER_AGENT).await.map(|node| node.is_some()) } else { opted_in(db, project_id).await };
    answer.unwrap_or(false)
}

/// One of the Project Lead's debt tools. Reading and scanning are free.
/// Solving or prioritising is two steps: `ask` records the question, and
/// `act` refuses until the user has sent a message in that conversation after
/// it. Even then `act` starts nothing: a solve hands back the ticket brief for
/// `planning.action`, whose approval and autonomy rules apply as usual.
pub async fn call_debt_tool(db: &PgPool, tool: &str, input: &Value, caller: &ToolCaller, now: &str) -> Result<Value> {
    let store = DebtStore::new(db);
    let project_id = caller.project_id.as_str();
    let arg = |name: &str| input.get(name).and_then(Value::as_str).map(str::to_string);
    match tool {
        "list" => {
            let (id, status) = (arg("id"), arg("status"));
            let items: Vec<Value> = store
                .items(project_id)
                .await?
                .iter()
                .filter(|item| match (&id, &status) {
                    (Some(id), _) => &item.id == id,
                    (None, Some(status)) => &item.status == status,
                    (None, None) => true,
                })
                .map(describe)
                .collect();
            let mut checks = store.checks(project_id).await?;
            checks.truncate(10);
            Ok(json!({ "items": items, "checks": checks }))
        }
        "scan" => {
            let Some(node) = project_node(db, project_id, SCANNER_AGENT).await? else {
                return Ok(refused("This project has not added the Technical debt scan node to its workflow."));
            };
            Ok(match start_scan(db, project_id, arg("scope").as_deref(), Some(&node)).await {
                Ok(Ok(turn_id)) => json!({ "ok": true, "turnId": turn_id, "message": "The scan is queued; its findings will appear in the debt record." }),
                Ok(Err(reason)) => refused(&reason),
                Err(error) => refused(&error.to_string()),
            })
        }
        "ask" => {
            let Some(conversation_id) = caller.conversation_id.as_deref() else { return Ok(refused(NOT_ASKED)) };
            let Some(item) = (match arg("id") {
                Some(id) => store.item(project_id, &id).await?,
                None => None,
            }) else {
                return Ok(refused("That debt item does not exist."));
            };
            let kind = arg("kind").unwrap_or_default();
            if kind != "solve" && kind != "prioritise" {
                return Ok(refused("kind is solve or prioritise."));
            }
            let priority = arg("priority").filter(|priority| PRIORITIES.contains(&priority.as_str()));
            if kind == "prioritise" && priority.is_none() {
                return Ok(refused("A prioritise question needs the priority you propose."));
            }
            let proposal = DebtProposal {
                question: js::truncate(js::trim(&arg("question").unwrap_or_default()), 1000),
                conversation_id: conversation_id.to_string(),
                asked_after_seq: newest_seq(db, conversation_id).await?,
                asked_at: now.to_string(),
                priority: priority.filter(|_| kind == "prioritise"),
                answered_at: None,
                kind,
            };
            store.put_item(&DebtItem { updated_at: now.to_string(), proposal: Some(proposal), ..item }).await?;
            Ok(json!({ "ok": true, "message": "Recorded. Ask the user now and wait for their answer; do not call act until they have replied." }))
        }
        "act" => {
            let Some(conversation_id) = caller.conversation_id.as_deref() else { return Ok(refused(NOT_ASKED)) };
            let Some(item) = (match arg("id") {
                Some(id) => store.item(project_id, &id).await?,
                None => None,
            }) else {
                return Ok(refused("That debt item does not exist."));
            };
            let Some(proposal) = item.proposal.clone().filter(|proposal| proposal.answered_at.is_none()) else {
                return Ok(refused("The user has not been asked about this item. Call ask first."));
            };
            if proposal.conversation_id != conversation_id || !answered_since(db, conversation_id, proposal.asked_after_seq).await? {
                return Ok(refused("The user has not answered yet. Put the question to them and wait; nothing was changed."));
            }
            let done = DebtProposal { answered_at: Some(now.to_string()), ..proposal.clone() };
            if arg("answer").map(|answer| js::trim(&answer).to_lowercase()).as_deref() != Some("yes") {
                store.put_item(&DebtItem { proposal: Some(done), updated_at: now.to_string(), ..item }).await?;
                return Ok(json!({ "ok": true, "message": "The user declined. The item is unchanged." }));
            }
            if proposal.kind == "prioritise" {
                let priority = proposal.priority.clone().unwrap_or_else(|| item.priority.clone());
                let rank = priority_rank(&priority) + 1;
                store.put_item(&DebtItem { priority: priority.clone(), proposal: Some(done), updated_at: now.to_string(), ..item }).await?;
                return Ok(json!({ "ok": true, "message": format!("Priority set to {priority} (rank {rank} of 4).") }));
            }
            let brief = debt_ticket_brief(&item);
            store
                .put_item(&DebtItem {
                    status: "solving".into(),
                    proposal: Some(done),
                    updated_at: now.to_string(),
                    ticket_id: arg("ticketId").or(item.ticket_id.clone()),
                    workstream_id: arg("workstreamId").or(item.workstream_id.clone()),
                    ..item
                })
                .await?;
            Ok(json!({
                "ok": true,
                "message": "The user agreed. Propose the ticket with planning.action (create_task, then delegate); the project's autonomy and worker-start rules still apply, and nothing has been started.",
                "brief": brief,
            }))
        }
        other => anyhow::bail!("This plugin has no tool \"{other}\"."),
    }
}

/// `autopilot.tech-debt` in the native registry.
pub struct TechDebtPlugin;

impl NativePlugin for TechDebtPlugin {
    fn id(&self) -> &'static str {
        TECH_DEBT_PLUGIN_ID
    }

    fn workflow(&self) -> Vec<NativeBinding> {
        vec![
            NativeBinding { agent: POST_MERGE_AGENT.to_string(), event: MERGED_EVENT },
            NativeBinding { agent: SCANNER_AGENT.to_string(), event: SCAN_EVENT },
        ]
    }

    fn workflow_event<'a>(&'a self, reach: &'a Reach<'a>, call: WorkflowCall<'a>) -> BoxFuture<'a, Result<Value>> {
        async move {
            let node = call.delivery.get("to").and_then(|node| serde_json::from_value::<ProjectWorkflowNode>(node.clone()).ok());
            if call.agent == SCANNER_AGENT {
                let scope = call.payload.get("scope").and_then(Value::as_str);
                return Ok(match start_scan(reach.db, call.project_id, scope, node.as_ref()).await {
                    Ok(Ok(turn_id)) => json!({ "queued": true, "turnId": turn_id }),
                    outcome => {
                        let reason = outcome.map_or_else(|error| error.to_string(), |refusal| refusal.err().unwrap_or_default());
                        plugin_log(TECH_DEBT_PLUGIN_ID, &format!("technical debt scan was not started: {reason}"));
                        json!({ "queued": false, "reason": reason })
                    }
                });
            }
            Ok(match on_merged(reach, call.project_id, call.payload, node.as_ref()).await {
                Ok(Ok(_)) => json!({ "queued": true }),
                outcome => {
                    let reason = outcome.map_or_else(|error| error.to_string(), |refusal| refusal.err().unwrap_or_default());
                    plugin_log(TECH_DEBT_PLUGIN_ID, &format!("technical debt after merge was not started: {reason}"));
                    json!({ "queued": false, "reason": reason })
                }
            })
        }
        .boxed()
    }

    fn turns(&self) -> Vec<String> {
        vec![POST_MERGE_AGENT.to_string(), SCANNER_AGENT.to_string()]
    }

    fn turn_result<'a>(&'a self, reach: &'a Reach<'a>, result: &'a Value) -> BoxFuture<'a, Result<Value>> {
        async move {
            let origin = if result.get("agent").and_then(Value::as_str) == Some(SCANNER_AGENT) { "existing" } else { "code_change" };
            let check = record_debt_turn(reach.db, result, origin, &js::now_iso()).await.ok().flatten();
            Ok(check.map_or(Value::Null, |check| json!(check)))
        }
        .boxed()
    }

    fn tools(&self) -> Vec<NativeTool> {
        vec![
            NativeTool {
                id: "list",
                name: "Read technical debt",
                description: "Read the project's technical debt record: each item's description, location, why it matters, priority and source, and the latest checks (a check that found nothing is recorded too).",
                usage: "Call it to see what debt is on record before proposing anything. Pass id for one item, or status (open, solving, done, dismissed) to filter.",
                permission: "debt:read",
                parameters: json!([param("id", "string", "One item's id.", false), param("status", "string", "open, solving, done or dismissed.", false)]),
                roles: &["pm", "breakout"],
                checks_availability: true,
            },
            NativeTool {
                id: "scan",
                name: "Scan the codebase for technical debt",
                description: "Start a scanner agent that reads the project's repositories on its own, outside any ticket run, and records the debt it finds. Needs the project's Technical debt scan node. It reads and reports; it changes nothing.",
                usage: "Call it when the user wants the codebase checked for debt. Optional scope narrows it to an area. The findings appear in the debt record when the scan ends.",
                permission: "debt:scan",
                parameters: json!([param("scope", "string", "An area or path to focus on.", false)]),
                roles: &["pm"],
                checks_availability: true,
            },
            NativeTool {
                id: "ask",
                name: "Ask the user about a debt item",
                description: "Record that you are asking the user whether to solve a debt item (start a workstream for it) or to prioritise it. Nothing is started or changed by this call.",
                usage: "Call it, then put the question to the user in your reply and stop. Only after they answer, call autopilot.tech-debt.act. kind is solve or prioritise; for prioritise give the priority you propose.",
                permission: "debt:ask",
                parameters: json!([
                    param("id", "string", "The debt item's id.", true),
                    param("kind", "string", "solve or prioritise.", true),
                    param("question", "string", "The question as you put it to the user.", true),
                    param("priority", "string", "For prioritise: critical, high, medium or low.", false),
                ]),
                roles: &["pm"],
                checks_availability: true,
            },
            NativeTool {
                id: "act",
                name: "Act on a debt item the user answered",
                description: "Carry out what the user agreed to for a debt item: record the new priority, or mark the item as being solved and get the ticket brief to propose with planning.action. Refused until the user has answered in the conversation after the question. It starts no worker itself.",
                usage: "Call it after the user answered. answer is yes or no as they said it. For a yes to solving, take the returned brief to planning.action (create_task, then delegate), which asks for approval and follows the project's autonomy rules; pass ticketId or workstreamId here once they exist.",
                permission: "debt:act",
                parameters: json!([
                    param("id", "string", "The debt item's id.", true),
                    param("answer", "string", "yes or no, as the user answered.", true),
                    param("ticketId", "string", "The ticket created for solving it.", false),
                    param("workstreamId", "string", "The workstream started for solving it.", false),
                ]),
                roles: &["pm"],
                checks_availability: true,
            },
        ]
    }

    fn tool_available<'a>(&'a self, reach: &'a Reach<'a>, tool_id: &'a str, project_id: &'a str) -> BoxFuture<'a, bool> {
        debt_tool_available(reach.db, tool_id, project_id).boxed()
    }

    fn call_tool<'a>(&'a self, reach: &'a Reach<'a>, tool_id: &'a str, input: Value, caller: &'a ToolCaller) -> BoxFuture<'a, Result<Value>> {
        async move { call_debt_tool(reach.db, tool_id, &input, caller, &js::now_iso()).await }.boxed()
    }

    fn agents(&self) -> Vec<(String, String)> {
        vec![("pm".to_string(), PM_INSTRUCTIONS.to_string())]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn finding(priority: &str) -> Value {
        json!({ "title": " Hard-coded retry count ", "description": "Retries are fixed at 3.", "location": "src/queue.ts", "whyItMatters": "Cannot tune under load.", "priority": priority })
    }

    #[test]
    fn debt_json_parses_trimmed_and_bounded() {
        let output = parse_output(&json!({ "checked": true, "summary": "Read it.", "findings": [finding("high")] })).unwrap();
        assert_eq!(output.findings[0].title, "Hard-coded retry count");
        assert!(output.could_not_inspect.is_empty());
        assert!(parse_output(&json!({ "nonsense": true })).is_none());
        assert!(parse_output(&json!({ "checked": true, "summary": "x", "findings": [finding("urgent")] })).is_none(), "an unknown priority");
        assert!(parse_output(&json!({ "checked": true, "summary": "  " })).is_none(), "an empty summary");
        let many: Vec<Value> = (0..31).map(|_| finding("low")).collect();
        assert!(parse_output(&json!({ "checked": true, "summary": "x", "findings": many })).is_none(), "at most 30 findings");
    }

    #[test]
    fn an_item_id_ignores_case_and_matches_the_typescript_digest() {
        assert_eq!(item_id("proj_1", "src/A.ts", "Slow"), item_id("proj_1", "src/a.ts", "slow"));
        // sha1("proj_1\nsrc/db.ts\nslow query"), as node:crypto computes it.
        let digest = Sha1::digest("proj_1\nsrc/db.ts\nslow query");
        let hex: String = digest.iter().map(|byte| format!("{byte:02x}")).collect();
        assert_eq!(item_id("proj_1", "src/db.ts", "Slow query"), format!("debt_{}", &hex[..16]));
    }

    #[test]
    fn a_brief_names_the_place_the_cost_and_the_source() {
        let item = DebtItem {
            id: "debt_1".into(),
            project_id: "proj_1".into(),
            title: "Slow query".into(),
            description: "N+1.".into(),
            location: "src/db.ts".into(),
            why_it_matters: "Latency.".into(),
            priority: "medium".into(),
            origin: "code_change".into(),
            status: "open".into(),
            source: DebtSource { kind: "merge".into(), turn_id: "t".into(), workstream_id: None, task_id: None, title: Some("Add the queue".into()), number: None, url: Some("https://example.com/pr/7".into()) },
            created_at: String::new(),
            updated_at: String::new(),
            ticket_id: None,
            workstream_id: None,
            proposal: None,
        };
        let brief = debt_ticket_brief(&item);
        assert_eq!(brief["title"], "Resolve technical debt: Slow query");
        assert_eq!(brief["objective"], "N+1.\n\nWhere: src/db.ts\nWhy it matters: Latency.\nPriority: medium\nFound after merging Add the queue (https://example.com/pr/7).");
    }

    #[test]
    fn priorities_rank_most_urgent_first() {
        let mut priorities = vec!["low", "critical", "medium", "high"];
        priorities.sort_by_key(|priority| priority_rank(priority));
        assert_eq!(priorities, PRIORITIES);
    }
}
