//! Initiatives: the PM's living account of one outcome above its tickets, and
//! a person's edits to it (`initiative.edit`). Port of the read model and
//! `applyInitiativeOperation` in `apps/plugin-host/src/domain/initiatives.ts`, which
//! keeps its copy for the PM's tool and the planning context.
//!
//! A phase or an item is checked off only with evidence verified against the
//! control plane's own records (a completed run, a merged pull request,
//! passing CI, a completed worker report, a Done ticket, or a person's own
//! confirmation). A linked ticket's state is always read from the ticket.

use std::collections::{BTreeMap, HashMap, HashSet};

use autopilot_contracts::initiatives::{
    initiative_phase_required, initiative_status, InitiativeEvidenceInput, InitiativeEvidenceKind, InitiativeItemInput, InitiativeItemKind,
    InitiativeOperation, InitiativePhase, InitiativeStatus, PhaseProgress, INITIATIVE_ITEMS_MAX, INITIATIVE_PHASES, INITIATIVE_TITLE_MAX,
};
use autopilot_contracts::js;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgConnection, PgPool, Row};

use crate::db::{iso, stored_json};
use crate::domain::ids::new_id;
use crate::domain::views::parse_stored_change;
use crate::stream;

/// Who changed an initiative. A command's actor is a person.
pub struct InitiativeActor {
    pub kind: &'static str,
    pub id: String,
    pub name: String,
    pub conversation_id: Option<String>,
}

impl InitiativeActor {
    /// A single-user install: the person at this app is "You".
    pub fn user(actor_id: &str) -> InitiativeActor {
        let name = if actor_id == "local-user" { "You".to_string() } else { actor_id.to_string() };
        InitiativeActor { kind: "user", id: actor_id.to_string(), name, conversation_id: None }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Evidence {
    pub kind: String,
    #[serde(rename = "ref")]
    pub reference: String,
    pub label: String,
    pub note: String,
    pub url: Option<String>,
    pub verified_at: String,
    pub verified_by: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct StoredItem {
    id: String,
    kind: InitiativeItemKind,
    title: String,
    #[serde(default)]
    owner: String,
    task_id: Option<String>,
    state: String,
    #[serde(default)]
    evidence: Vec<Evidence>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
struct StoredPhase {
    #[serde(default)]
    evidence: Vec<Evidence>,
    at: String,
    by: String,
}

type Phases = BTreeMap<String, StoredPhase>;

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct ItemView {
    id: String,
    kind: InitiativeItemKind,
    kind_label: &'static str,
    phase: InitiativePhase,
    title: String,
    owner: String,
    task_id: Option<String>,
    state: String,
    state_label: String,
    tone: &'static str,
    evidence: Vec<Evidence>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct PhaseView {
    phase: InitiativePhase,
    label: &'static str,
    required: bool,
    done: bool,
    evidence: Vec<Evidence>,
    completed_at: Option<String>,
    completed_by: Option<String>,
    open_items: Vec<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct EventView {
    id: String,
    actor_kind: &'static str,
    actor_name: String,
    operation: String,
    summary: String,
    evidence: Vec<Evidence>,
    at: String,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitiativeView {
    pub(crate) id: String,
    pub(crate) title: String,
    pub(crate) summary: String,
    pub(crate) owner: String,
    pub(crate) status: InitiativeStatus,
    pub(crate) status_label: &'static str,
    pub(crate) tone: &'static str,
    pub(crate) headline: String,
    open_items: usize,
    phases: Vec<PhaseView>,
    items: Vec<ItemView>,
    signed_off: Value,
    proof: Vec<Evidence>,
    latest: Option<EventView>,
    events: Vec<EventView>,
    revision: i64,
    pub(crate) updated_at: String,
}

fn ticket_status_label(status: &str) -> Option<&'static str> {
    Some(match status {
        "backlog" => "Backlog",
        "planned" => "Planned",
        "in_progress" => "In progress",
        "in_review" => "In review",
        "done" => "Done",
        "cancelled" => "Cancelled",
        _ => return None,
    })
}

fn item_state_label(state: &str) -> &'static str {
    match state {
        "open" => "Open",
        "watching" => "Watching",
        "active" => "Active",
        "done" => "Done",
        _ => "Cancelled",
    }
}

fn item_state_tone(state: &str) -> &'static str {
    match state {
        "open" => "attention",
        "done" => "good",
        _ => "info",
    }
}

/// The state an item starts in, and returns to when reopened.
fn initial_state(kind: InitiativeItemKind) -> &'static str {
    match kind {
        InitiativeItemKind::Flag => "active",
        InitiativeItemKind::Watch => "watching",
        _ => "open",
    }
}

/// Done, or a linked ticket that was cancelled. Only done items prove anything.
fn closed(state: &str) -> bool {
    state == "done" || state == "cancelled"
}

fn links_ticket(item: &StoredItem) -> bool {
    item.task_id.is_some() && matches!(item.kind, InitiativeItemKind::Ticket | InitiativeItemKind::FollowUp)
}

fn lower_label(kind: InitiativeItemKind) -> String {
    kind.label().to_lowercase()
}

fn from_stored<T: for<'de> Deserialize<'de> + Default>(value: Option<Value>) -> T {
    value.map(|value| stored_json(&value)).filter(|value| !value.is_null()).and_then(|value| serde_json::from_value(value).ok()).unwrap_or_default()
}

/// A change the rules refuse; the message says what is missing.
type Refusal = String;

/* ------------------------------------------------------------------ */
/* Evidence                                                             */
/* ------------------------------------------------------------------ */

async fn workstream_in_project(tx: &mut PgConnection, project_id: &str, id: &str) -> anyhow::Result<Result<PgRow, Refusal>> {
    let row = sqlx::query("select id, title, pr_status, ci_status from workstreams where id = $1 and project_id = $2")
        .bind(id)
        .bind(project_id)
        .fetch_optional(&mut *tx)
        .await?;
    Ok(row.ok_or_else(|| format!("Workstream {id} is not in this project, so it cannot be evidence.")))
}

/// Check one piece of claimed evidence against the control plane's records.
async fn verify_evidence(tx: &mut PgConnection, project_id: &str, input: &InitiativeEvidenceInput, actor: &InitiativeActor) -> anyhow::Result<Result<Evidence, Refusal>> {
    let reference = &input.r#ref;
    let stored = |label: String, url: Option<String>| Evidence {
        kind: input.kind.as_str().to_string(),
        reference: reference.clone(),
        label: if input.note.is_empty() { label } else { format!("{label} · {}", input.note) },
        note: input.note.clone(),
        url,
        verified_at: js::now_iso(),
        verified_by: actor.name.clone(),
    };
    macro_rules! workstream {
        () => {
            match workstream_in_project(tx, project_id, reference).await? {
                Ok(row) => row,
                Err(refusal) => return Ok(Err(refusal)),
            }
        };
    }
    Ok(match input.kind {
        InitiativeEvidenceKind::Run => {
            let run: Option<(String, String, String)> = sqlx::query_as(
                "select r.id, r.status, w.title from runs r join workstreams w on w.id = r.workstream_id where r.id = $1 and w.project_id = $2",
            )
            .bind(reference)
            .bind(project_id)
            .fetch_optional(&mut *tx)
            .await?;
            match run {
                None => Err(format!("Run {reference} is not in this project, so it cannot be evidence.")),
                Some((_, status, _)) if status != "completed" => {
                    Err(format!("Run {reference} has not completed (it is {status}), so it does not show this yet."))
                }
                Some((id, _, title)) => Ok(stored(format!("Run {id} · {title}"), None)),
            }
        }
        InitiativeEvidenceKind::Pr => {
            let ws = workstream!();
            let title: String = ws.try_get("title")?;
            match parse_stored_change(ws.try_get("pr_status")?) {
                None => Err(format!("\"{title}\" has no pull request, so there is no merge to show.")),
                Some(change) => {
                    let number = js::to_string(change.get("number")).unwrap_or_default();
                    if change.get("merged") != Some(&Value::Bool(true)) {
                        let state = js::to_string(change.get("state")).unwrap_or_default();
                        Err(format!("PR #{number} for \"{title}\" has not merged (it is {state})."))
                    } else {
                        Ok(stored(format!("PR #{number}"), change.get("url").and_then(Value::as_str).map(str::to_string)))
                    }
                }
            }
        }
        InitiativeEvidenceKind::Check => {
            let ws = workstream!();
            let title: String = ws.try_get("title")?;
            let ci: Map<String, Value> = from_stored(ws.try_get("ci_status")?);
            if ci.get("state") != Some(&json!("ok")) || ci.get("status") != Some(&json!("passed")) {
                let why = js::to_string(ci.get("status")).unwrap_or_else(|| match js::to_string(ci.get("state")).filter(|_| js::truthy(ci.get("state"))) {
                    Some(state) => format!("could not be read: {state}"),
                    None => "nothing has run".into(),
                });
                Err(format!("CI on \"{title}\" has not passed ({why})."))
            } else {
                Ok(stored(format!("Checks passed · {title}"), None))
            }
        }
        InitiativeEvidenceKind::Brief => {
            let ws = workstream!();
            let id: String = ws.try_get("id")?;
            let title: String = ws.try_get("title")?;
            let report: Option<i32> =
                sqlx::query_scalar("select 1 from pm_reports where project_id = $1 and workstream_id = $2 and kind = 'completed' limit 1")
                    .bind(project_id)
                    .bind(&id)
                    .fetch_optional(&mut *tx)
                    .await?;
            match report {
                None => Err(format!("\"{title}\" has no completed worker report to point at.")),
                Some(_) => Ok(stored(format!("Worker report · {title}"), None)),
            }
        }
        InitiativeEvidenceKind::Ticket => {
            let task: Option<(String, String)> = sqlx::query_as("select title, status from project_tasks where id = $1 and project_id = $2")
                .bind(reference)
                .bind(project_id)
                .fetch_optional(&mut *tx)
                .await?;
            match task {
                None => Err(format!("Ticket {reference} is not in this project.")),
                Some((title, status)) if status != "done" => {
                    let label = ticket_status_label(&status).map_or(status.clone(), str::to_string);
                    Err(format!("\"{title}\" is {label}, not Done; its status is the delivery truth."))
                }
                Some((title, _)) => Ok(stored(format!("Ticket · {title}"), None)),
            }
        }
        InitiativeEvidenceKind::User => {
            if actor.kind != "user" {
                Err("Only a person can confirm something themselves. Link a run, PR, check, brief or Done ticket instead.".into())
            } else {
                // The confirmation is the claim itself, so the label is not suffixed again.
                let confirmed = if input.note.is_empty() { reference } else { &input.note };
                Ok(Evidence { label: format!("{} confirmed · {confirmed}", actor.name), ..stored(String::new(), None) })
            }
        }
    })
}

/* ------------------------------------------------------------------ */
/* Read model                                                           */
/* ------------------------------------------------------------------ */

/// The linked tickets' title and status, by id.
async fn tickets_for(tx: &mut PgConnection, project_id: &str, items: &[StoredItem]) -> sqlx::Result<HashMap<String, (String, String)>> {
    let mut ids: Vec<String> = Vec::new();
    for id in items.iter().filter_map(|item| item.task_id.clone()) {
        if !ids.contains(&id) {
            ids.push(id);
        }
    }
    if ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows: Vec<(String, String, String)> = sqlx::query_as("select id, title, status from project_tasks where project_id = $1 and id = any($2::text[])")
        .bind(project_id)
        .bind(&ids)
        .fetch_all(&mut *tx)
        .await?;
    Ok(rows.into_iter().map(|(id, title, status)| (id, (title, status))).collect())
}

fn item_view(item: &StoredItem, tickets: &HashMap<String, (String, String)>) -> ItemView {
    let linked = links_ticket(item);
    let ticket = if linked { item.task_id.as_ref().and_then(|id| tickets.get(id)) } else { None };
    let state = if linked {
        match ticket.map(|(_, status)| status.as_str()) {
            Some("done") => "done".to_string(),
            Some("cancelled") => "cancelled".to_string(),
            _ => "open".to_string(),
        }
    } else {
        item.state.clone()
    };
    let state_label = match (linked, ticket) {
        (true, Some((_, status))) => ticket_status_label(status).map_or(status.clone(), str::to_string),
        (true, None) => "Ticket missing".to_string(),
        (false, _) => item_state_label(&state).to_string(),
    };
    ItemView {
        id: item.id.clone(),
        kind: item.kind,
        kind_label: item.kind.label(),
        phase: item.kind.phase(),
        title: ticket.map(|(title, _)| title.clone()).filter(|title| !title.is_empty()).unwrap_or_else(|| item.title.clone()),
        owner: item.owner.clone(),
        task_id: item.task_id.clone(),
        tone: item_state_tone(&state),
        state,
        state_label,
        evidence: item.evidence.clone(),
    }
}

fn event_view(row: &PgRow) -> sqlx::Result<EventView> {
    Ok(EventView {
        id: row.try_get("id")?,
        actor_kind: if row.try_get::<String, _>("actor_kind")? == "user" { "user" } else { "pm" },
        actor_name: row.try_get("actor_name")?,
        operation: row.try_get("operation")?,
        summary: row.try_get("summary")?,
        evidence: from_stored(row.try_get("evidence")?),
        at: iso(row.try_get("created_at")?),
    })
}

/// What `initiativeView` reads from a row, with the items and phases as they stand.
#[derive(Clone)]
struct Record {
    id: String,
    title: String,
    summary: String,
    owner: String,
    items: Vec<StoredItem>,
    phases: Phases,
    signed_off: Value,
    revision: i64,
    updated_at: DateTime<Utc>,
}

impl Record {
    fn read(row: &PgRow) -> sqlx::Result<Record> {
        Ok(Record {
            id: row.try_get("id")?,
            title: row.try_get("title")?,
            summary: row.try_get::<Option<String>, _>("summary")?.unwrap_or_default(),
            owner: row.try_get::<Option<String>, _>("owner")?.unwrap_or_default(),
            items: from_stored(row.try_get("items")?),
            phases: from_stored(row.try_get("phases")?),
            signed_off: row.try_get::<Option<Value>, _>("signed_off")?.map(|value| stored_json(&value)).unwrap_or(Value::Null),
            revision: row.try_get::<i32, _>("revision").map(i64::from).or_else(|_| row.try_get::<i64, _>("revision"))?,
            updated_at: row.try_get("updated_at")?,
        })
    }
}

fn initiative_view(record: &Record, tickets: &HashMap<String, (String, String)>, events: Vec<EventView>) -> InitiativeView {
    let items: Vec<ItemView> = record.items.iter().map(|item| item_view(item, tickets)).collect();
    let phases: Vec<PhaseView> = INITIATIVE_PHASES
        .iter()
        .map(|&phase| {
            let own: Vec<&ItemView> = items.iter().filter(|item| item.phase == phase).collect();
            let open: Vec<String> = own.iter().filter(|item| !closed(&item.state)).map(|item| item.title.clone()).collect();
            let completed = record.phases.get(phase.as_str());
            PhaseView {
                phase,
                label: phase.label(),
                required: initiative_phase_required(phase, own.len(), completed.is_some()),
                done: completed.is_some() && open.is_empty(),
                evidence: completed.map(|done| done.evidence.clone()).unwrap_or_default(),
                completed_at: completed.map(|done| done.at.clone()),
                completed_by: completed.map(|done| done.by.clone()),
                open_items: open,
            }
        })
        .collect();
    let signed_off = js::truthy(Some(&record.signed_off));
    let progress: Vec<PhaseProgress> = phases.iter().map(|phase| PhaseProgress { phase: phase.phase, done: phase.done, required: phase.required }).collect();
    let status = initiative_status(&progress, signed_off);
    let open_items: Vec<&ItemView> = items.iter().filter(|item| !closed(&item.state)).collect();
    let first_open = INITIATIVE_PHASES.iter().find_map(|phase| open_items.iter().find(|item| item.phase == *phase));
    let first_phase = phases.iter().find(|phase| phase.required && !phase.done);
    let headline = if !record.summary.is_empty() {
        record.summary.clone()
    } else if let Some(item) = first_open {
        item.title.clone()
    } else if let Some(phase) = first_phase {
        format!("{} needs evidence", phase.label)
    } else {
        status.label().to_string()
    };
    let mut seen = HashSet::new();
    let proof: Vec<Evidence> = phases
        .iter()
        .filter(|phase| phase.done)
        .flat_map(|phase| phase.evidence.iter())
        .chain(items.iter().filter(|item| item.state == "done").flat_map(|item| item.evidence.iter()))
        .filter(|evidence| seen.insert(format!("{}:{}:{}", evidence.kind, evidence.reference, evidence.note)))
        .cloned()
        .collect();
    let latest = events.iter().find(|event| !event.evidence.is_empty()).or(events.first()).cloned();
    InitiativeView {
        id: record.id.clone(),
        title: record.title.clone(),
        summary: record.summary.clone(),
        owner: record.owner.clone(),
        status,
        status_label: status.label(),
        tone: status.tone(),
        headline,
        open_items: open_items.len(),
        phases,
        items,
        signed_off: if signed_off { record.signed_off.clone() } else { Value::Null },
        proof,
        latest,
        events,
        revision: record.revision,
        updated_at: iso(record.updated_at),
    }
}

const EVENTS_SHOWN: i64 = 30;

/// Every initiative of a project: open ones first, then the recently signed off.
pub async fn list_initiatives(db: &mut PgConnection, project_id: &str) -> anyhow::Result<Vec<InitiativeView>> {
    let rows = sqlx::query("select * from project_initiatives where project_id = $1 order by (signed_off is not null), updated_at desc limit 200")
        .bind(project_id)
        .fetch_all(&mut *db)
        .await?;
    if rows.is_empty() {
        return Ok(Vec::new());
    }
    let records: Vec<Record> = rows.iter().map(Record::read).collect::<sqlx::Result<_>>()?;
    let all_items: Vec<StoredItem> = records.iter().flat_map(|record| record.items.iter().cloned()).collect();
    let tickets = tickets_for(db, project_id, &all_items).await?;
    let events = sqlx::query(
        "select * from (select e.*, row_number() over (partition by initiative_id order by created_at desc, id desc) as n
           from project_initiative_events e where project_id = $1) ranked where n <= $2 order by created_at desc, id desc",
    )
    .bind(project_id)
    .bind(EVENTS_SHOWN)
    .fetch_all(&mut *db)
    .await?;
    records
        .iter()
        .map(|record| {
            let own = events
                .iter()
                .filter(|event| event.try_get::<String, _>("initiative_id").is_ok_and(|id| id == record.id))
                .map(event_view)
                .collect::<sqlx::Result<Vec<_>>>()?;
            Ok(initiative_view(record, &tickets, own))
        })
        .collect()
}

/* ------------------------------------------------------------------ */
/* Changes                                                              */
/* ------------------------------------------------------------------ */

async fn resolve_item(tx: &mut PgConnection, project_id: &str, input: &InitiativeItemInput) -> anyhow::Result<Result<StoredItem, Refusal>> {
    let mut title = input.title.clone().unwrap_or_default();
    if let Some(task_id) = &input.task_id {
        if !matches!(input.kind, InitiativeItemKind::Ticket | InitiativeItemKind::FollowUp) {
            return Ok(Err(format!("A {} item does not link a ticket.", lower_label(input.kind))));
        }
        let task: Option<String> = sqlx::query_scalar("select title from project_tasks where id = $1 and project_id = $2")
            .bind(task_id)
            .bind(project_id)
            .fetch_optional(&mut *tx)
            .await?;
        let Some(task_title) = task else { return Ok(Err(format!("Ticket {task_id} is not in this project."))) };
        if title.is_empty() {
            title = task_title;
        }
        if input.state.is_some() {
            return Ok(Err("A linked ticket's state is its ticket status; change the ticket, not the initiative.".into()));
        }
    } else if input.kind == InitiativeItemKind::Ticket {
        return Ok(Err("A ticket item needs the taskId of an existing ticket.".into()));
    }
    if title.is_empty() {
        return Ok(Err(format!("A {} item needs a title.", lower_label(input.kind))));
    }
    Ok(Ok(StoredItem {
        id: new_id("item"),
        kind: input.kind,
        title: js::truncate(&title, INITIATIVE_TITLE_MAX),
        owner: input.owner.clone().unwrap_or_default(),
        task_id: input.task_id.clone(),
        state: input.state.map_or(initial_state(input.kind), |state| state.as_str()).to_string(),
        evidence: Vec::new(),
    }))
}

fn find_item<'a>(items: &'a mut [StoredItem], item_id: &str) -> Result<&'a mut StoredItem, Refusal> {
    items.iter_mut().find(|item| item.id == item_id).ok_or_else(|| format!("Item {item_id} is not on this initiative."))
}

fn one_target(item_id: &Option<String>, phase: &Option<InitiativePhase>) -> Result<(), Refusal> {
    if item_id.is_some() == phase.is_some() {
        return Err("Name exactly one of itemId and phase.".into());
    }
    Ok(())
}

fn operation_name(change: &InitiativeOperation) -> &'static str {
    match change {
        InitiativeOperation::Create(_) => "create",
        InitiativeOperation::Update(_) => "update",
        InitiativeOperation::AddItem(_) => "add_item",
        InitiativeOperation::UpdateItem(_) => "update_item",
        InitiativeOperation::RemoveItem(_) => "remove_item",
        InitiativeOperation::Complete(_) => "complete",
        InitiativeOperation::Reopen(_) => "reopen",
        InitiativeOperation::SignOff(_) => "sign_off",
    }
}

/// What a change did: the initiative it touched, its summary and the evidence it linked.
struct Applied {
    id: String,
    summary: String,
    evidence: Vec<Evidence>,
    duplicate: bool,
}

/// How `save` treats the sign-off.
enum SignOff {
    Keep,
    Clear,
    Set(Value),
}

struct Change<'a> {
    tx: &'a mut PgConnection,
    project_id: &'a str,
    actor: &'a InitiativeActor,
    operation: &'static str,
}

impl Change<'_> {
    async fn record(&mut self, initiative_id: &str, summary: String, evidence: Vec<Evidence>) -> anyhow::Result<Result<Applied, Refusal>> {
        sqlx::query(
            "insert into project_initiative_events(id, initiative_id, project_id, actor_kind, actor_id, actor_name, conversation_id, operation, summary, evidence)
             values ($1,$2,$3,$4,$5,$6,$10,$7,$8,$9)",
        )
        .bind(new_id("ievt"))
        .bind(initiative_id)
        .bind(self.project_id)
        .bind(self.actor.kind)
        .bind(&self.actor.id)
        .bind(&self.actor.name)
        .bind(self.operation)
        .bind(&summary)
        .bind(serde_json::to_value(&evidence)?)
        .bind(&self.actor.conversation_id)
        .execute(&mut *self.tx)
        .await?;
        Ok(Ok(Applied { id: initiative_id.to_string(), summary, evidence, duplicate: false }))
    }

    async fn save(&mut self, record: &Record, title: Option<&str>, summary: Option<&str>, owner: Option<&str>, sign_off: SignOff) -> anyhow::Result<()> {
        let signed_off = match sign_off {
            SignOff::Set(value) => value,
            SignOff::Clear => Value::Null,
            SignOff::Keep => record.signed_off.clone(),
        };
        sqlx::query(
            "update project_initiatives set title = $2, summary = $3, owner = $4, items = $5, phases = $6,
               signed_off = $7, revision = revision + 1, updated_at = now() where id = $1",
        )
        .bind(&record.id)
        .bind(title.unwrap_or(&record.title))
        .bind(summary.unwrap_or(&record.summary))
        .bind(owner.unwrap_or(&record.owner))
        .bind(serde_json::to_value(&record.items)?)
        .bind(serde_json::to_value(&record.phases)?)
        .bind((!signed_off.is_null()).then_some(signed_off))
        .execute(&mut *self.tx)
        .await?;
        Ok(())
    }

    async fn verify_all(&mut self, inputs: &[InitiativeEvidenceInput]) -> anyhow::Result<Result<Vec<Evidence>, Refusal>> {
        let mut verified = Vec::new();
        for input in inputs {
            match verify_evidence(self.tx, self.project_id, input, self.actor).await? {
                Ok(evidence) => verified.push(evidence),
                Err(refusal) => return Ok(Err(refusal)),
            }
        }
        Ok(Ok(verified))
    }
}

macro_rules! refuse {
    ($outcome:expr) => {
        match $outcome {
            Ok(value) => value,
            Err(refusal) => return Ok(Err(refusal)),
        }
    };
}

async fn apply(change: &mut Change<'_>, operation: &InitiativeOperation) -> anyhow::Result<Result<Applied, Refusal>> {
    let project_id = change.project_id;
    if let InitiativeOperation::Create(create) = operation {
        if let Some(key) = &create.request_key {
            let existing: Option<String> = sqlx::query_scalar("select id from project_initiatives where project_id = $1 and request_key = $2")
                .bind(project_id)
                .bind(key)
                .fetch_optional(&mut *change.tx)
                .await?;
            if let Some(id) = existing {
                return Ok(Ok(Applied { id, summary: "Already created".into(), evidence: Vec::new(), duplicate: true }));
            }
        }
        let mut items = Vec::new();
        for input in &create.items {
            items.push(refuse!(resolve_item(change.tx, project_id, input).await?));
        }
        let id = new_id("init");
        sqlx::query("insert into project_initiatives(id, project_id, title, summary, owner, items, request_key) values ($1,$2,$3,$4,$5,$6,$7)")
            .bind(&id)
            .bind(project_id)
            .bind(&create.title)
            .bind(&create.summary)
            .bind(&create.owner)
            .bind(serde_json::to_value(&items)?)
            .bind(&create.request_key)
            .execute(&mut *change.tx)
            .await?;
        let plural = if items.len() == 1 { "" } else { "s" };
        return change.record(&id, format!("Started tracking \"{}\" with {} item{plural}", create.title, items.len()), Vec::new()).await;
    }

    let initiative_id = match operation {
        InitiativeOperation::Create(_) => unreachable!(),
        InitiativeOperation::Update(op) => &op.initiative_id,
        InitiativeOperation::AddItem(op) => &op.initiative_id,
        InitiativeOperation::UpdateItem(op) => &op.initiative_id,
        InitiativeOperation::RemoveItem(op) => &op.initiative_id,
        InitiativeOperation::Complete(op) => &op.initiative_id,
        InitiativeOperation::Reopen(op) => &op.initiative_id,
        InitiativeOperation::SignOff(op) => &op.initiative_id,
    };
    let row = sqlx::query("select * from project_initiatives where id = $1 and project_id = $2 for update")
        .bind(initiative_id)
        .bind(project_id)
        .fetch_optional(&mut *change.tx)
        .await?;
    let Some(row) = row else { return Ok(Err(format!("Initiative {initiative_id} is not in this project."))) };
    let mut record = Record::read(&row)?;
    if js::truthy(Some(&record.signed_off)) && !matches!(operation, InitiativeOperation::Reopen(_)) {
        let by = js::to_string(record.signed_off.get("by")).unwrap_or_else(|| "undefined".into());
        return Ok(Err(format!("\"{}\" was signed off by {by}. Reopen it before changing it.", record.title)));
    }

    match operation {
        InitiativeOperation::Create(_) => unreachable!(),
        InitiativeOperation::Update(op) => {
            change.save(&record, op.title.as_deref(), op.summary.as_deref(), op.owner.as_deref(), SignOff::Keep).await?;
            let what: Vec<&str> = [(op.title.is_some(), "title"), (op.summary.is_some(), "summary"), (op.owner.is_some(), "owner")]
                .into_iter()
                .filter_map(|(set, name)| set.then_some(name))
                .collect();
            let what = if what.is_empty() { "nothing".to_string() } else { what.join(", ") };
            change.record(&record.id, format!("Changed the {what}"), Vec::new()).await
        }
        InitiativeOperation::AddItem(op) => {
            if record.items.len() >= INITIATIVE_ITEMS_MAX {
                return Ok(Err(format!("An initiative holds at most {INITIATIVE_ITEMS_MAX} items.")));
            }
            let item = refuse!(resolve_item(change.tx, project_id, &op.item).await?);
            let summary = format!("Added {} \"{}\"", item.kind.as_str().replacen('_', "-", 1), item.title);
            record.items.push(item);
            change.save(&record, None, None, None, SignOff::Keep).await?;
            change.record(&record.id, summary, Vec::new()).await
        }
        InitiativeOperation::UpdateItem(op) => {
            let item = refuse!(find_item(&mut record.items, &op.item_id));
            if let Some(state) = op.state {
                if links_ticket(item) {
                    return Ok(Err("A linked ticket's state is its ticket status; change the ticket, not the initiative.".into()));
                }
                item.state = state.as_str().to_string();
                item.evidence = Vec::new();
            }
            if let Some(title) = &op.title {
                item.title = title.clone();
            }
            if let Some(owner) = &op.owner {
                item.owner = owner.clone();
            }
            let to = op.state.map(|state| format!(" to {}", item_state_label(state.as_str()))).unwrap_or_default();
            let summary = format!("Updated \"{}\"{to}", item.title);
            change.save(&record, None, None, None, SignOff::Keep).await?;
            change.record(&record.id, summary, Vec::new()).await
        }
        InitiativeOperation::RemoveItem(op) => {
            let title = refuse!(find_item(&mut record.items, &op.item_id)).title.clone();
            record.items.retain(|item| item.id != op.item_id);
            change.save(&record, None, None, None, SignOff::Keep).await?;
            change.record(&record.id, format!("Removed \"{title}\": {}", op.reason), Vec::new()).await
        }
        InitiativeOperation::Complete(op) => {
            refuse!(one_target(&op.item_id, &op.phase));
            if let Some(item_id) = &op.item_id {
                let item = refuse!(find_item(&mut record.items, item_id));
                if links_ticket(item) {
                    return Ok(Err(format!(
                        "\"{}\" is done when its ticket is Done; ticket status is the delivery truth and the initiative never sets it.",
                        item.title
                    )));
                }
                let verified = refuse!(change.verify_all(&op.evidence).await?);
                let item = refuse!(find_item(&mut record.items, item_id));
                item.state = "done".into();
                item.evidence = verified.clone();
                let summary = format!("Checked off \"{}\"", item.title);
                change.save(&record, None, None, None, SignOff::Keep).await?;
                return change.record(&record.id, summary, verified).await;
            }
            let phase = op.phase.expect("one target");
            let tickets = tickets_for(change.tx, project_id, &record.items).await?;
            let open: Vec<String> = record
                .items
                .iter()
                .map(|item| item_view(item, &tickets))
                .filter(|item| item.phase == phase && !closed(&item.state))
                .map(|item| format!("\"{}\" is {}", item.title, item.state_label))
                .collect();
            if !open.is_empty() {
                return Ok(Err(format!("{} is not complete: {}. It stays open until each is done.", phase.label(), open.join(", "))));
            }
            let verified = refuse!(change.verify_all(&op.evidence).await?);
            record.phases.insert(phase.as_str().to_string(), StoredPhase { evidence: verified.clone(), at: js::now_iso(), by: change.actor.name.clone() });
            change.save(&record, None, None, None, SignOff::Keep).await?;
            change.record(&record.id, format!("Completed {}", phase.label().to_lowercase()), verified).await
        }
        InitiativeOperation::Reopen(op) => {
            refuse!(one_target(&op.item_id, &op.phase));
            let summary = if let Some(item_id) = &op.item_id {
                let item = refuse!(find_item(&mut record.items, item_id));
                if links_ticket(item) {
                    return Ok(Err("A linked ticket reopens on the board, not here.".into()));
                }
                item.state = initial_state(item.kind).to_string();
                item.evidence = Vec::new();
                format!("Reopened \"{}\": {}", item.title, op.reason)
            } else {
                let phase = op.phase.expect("one target");
                record.phases.remove(phase.as_str());
                format!("Reopened {}: {}", phase.label().to_lowercase(), op.reason)
            };
            change.save(&record, None, None, None, SignOff::Clear).await?;
            change.record(&record.id, summary, Vec::new()).await
        }
        InitiativeOperation::SignOff(op) => {
            if change.actor.kind != "user" {
                return Ok(Err("Only a person signs off an initiative. Tell the user it is ready for sign-off instead.".into()));
            }
            let tickets = tickets_for(change.tx, project_id, &record.items).await?;
            let unsigned = Record { signed_off: Value::Null, ..record.clone() };
            let view = initiative_view(&unsigned, &tickets, Vec::new());
            if view.status != InitiativeStatus::Ready {
                let open: Vec<String> = view.phases.iter().filter(|phase| phase.required && !phase.done).map(|phase| phase.label.to_lowercase()).collect();
                let verb = if open.len() == 1 { "is" } else { "are" };
                return Ok(Err(format!("\"{}\" is not ready for sign-off: {} {verb} still open.", record.title, open.join(", "))));
            }
            let sign_off = json!({ "by": change.actor.name, "at": js::now_iso(), "note": op.note });
            change.save(&record, None, None, None, SignOff::Set(sign_off)).await?;
            let note = if op.note.is_empty() { String::new() } else { format!(": {}", op.note) };
            change.record(&record.id, format!("{} signed off{note}", change.actor.name), view.proof).await
        }
    }
}

/// Apply one change under the rules, in one transaction, and record it.
/// Answers the initiative and a sentence on what changed, or the refusal.
pub async fn apply_initiative_operation(
    db: &PgPool,
    project_id: &str,
    operation: &InitiativeOperation,
    actor: &InitiativeActor,
) -> anyhow::Result<Result<(String, InitiativeView, bool), Refusal>> {
    let mut tx = db.begin().await?;
    let applied = {
        let mut change = Change { tx: &mut tx, project_id, actor, operation: operation_name(operation) };
        refuse!(apply(&mut change, operation).await?)
    };
    stream::publish_planning(&mut tx, project_id, "").await?;
    tx.commit().await?;
    let mut conn = db.acquire().await?;
    let initiative = list_initiatives(&mut conn, project_id)
        .await?
        .into_iter()
        .find(|initiative| initiative.id == applied.id)
        .ok_or_else(|| anyhow::anyhow!("initiative {} could not be read back", applied.id))?;
    let message = if applied.duplicate {
        format!("\"{}\" already exists for this request; nothing new was created.", initiative.title)
    } else {
        let with = if applied.evidence.is_empty() {
            String::new()
        } else {
            format!(", with {}", applied.evidence.iter().map(|evidence| evidence.label.as_str()).collect::<Vec<_>>().join("; "))
        };
        format!("{}. \"{}\" is now {}{with}.", applied.summary, initiative.title, initiative.status_label.to_lowercase())
    };
    Ok(Ok((message, initiative, applied.duplicate)))
}
