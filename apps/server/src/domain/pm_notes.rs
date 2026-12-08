//! The PM's capture tool: file one or many raw notes, each into the
//! conversation's project or wherever its `#shorthand` or an explicit
//! project points. Port of `createPmNotes` in `apps/api/src/domain/pm-notes.ts`.
//! A retry with the same request key replays the notes it already filed.

use autopilot_contracts::domain::{NoteRouteCandidate, MAX_PROJECT_NOTE_BODY, MAX_PROJECT_NOTE_TITLE};
use autopilot_contracts::js;
use autopilot_contracts::note_text::project_note_title;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;

use crate::domain::ids::new_id;
use crate::domain::note_routing::{load_route_projects, match_project_reference, parse_note_shorthands, route_note, RouteProject};
use crate::domain::project_notes;

pub struct PmNoteDraft {
    pub title: String,
    pub body: String,
    pub project_id: Option<String>,
    pub project: Option<String>,
}

pub struct PmNotesInput<'a> {
    pub conversation_id: &'a str,
    pub conversation_project_id: &'a str,
    pub request_key: &'a str,
    pub notes: Vec<PmNoteDraft>,
    pub project_id: Option<String>,
    pub project: Option<String>,
}

struct Destination<'a> {
    project: &'a RouteProject,
    basis: Option<&'static str>,
    confidence: Option<f64>,
    shorthand: Option<String>,
}

struct Refusal {
    error: String,
    reason: &'static str,
    candidates: Vec<NoteRouteCandidate>,
}

fn manual(project: &RouteProject) -> Destination<'_> {
    Destination { project, basis: Some("manual"), confidence: Some(1.0), shorthand: None }
}

fn by_id<'a>(project_id: &str, projects: &'a [RouteProject]) -> Result<Destination<'a>, Refusal> {
    match projects.iter().find(|project| project.id == project_id) {
        Some(project) => Ok(manual(project)),
        None => Err(Refusal { error: format!("Unknown project “{project_id}”."), reason: "unknown_project", candidates: Vec::new() }),
    }
}

fn by_reference<'a>(reference: &str, projects: &'a [RouteProject]) -> Result<Destination<'a>, Refusal> {
    let (project, matches) = match_project_reference(reference, projects);
    if let Some(project) = project {
        return Ok(manual(project));
    }
    let candidates = matches
        .iter()
        .take(5)
        .map(|project| NoteRouteCandidate { project_id: project.id.clone(), project_name: project.name.clone(), score: 1.0, reason: "name or alias match".into() })
        .collect();
    Err(if matches.len() > 1 {
        let names = matches.iter().map(|project| project.name.as_str()).collect::<Vec<_>>().join(", ");
        Refusal { error: format!("“{reference}” matches more than one project: {names}. Choose one project."), reason: "needs_project", candidates }
    } else {
        Refusal { error: format!("No project matches “{reference}”. Choose a project."), reason: "unknown_project", candidates }
    })
}

fn by_shorthand<'a>(body: &str, projects: &'a [RouteProject]) -> Option<Result<Destination<'a>, Refusal>> {
    if parse_note_shorthands(body).is_empty() {
        return None;
    }
    let decision = route_note(body, projects);
    if let Some(project) = decision.filed.as_ref().and_then(|id| projects.iter().find(|project| &project.id == id)) {
        return Some(Ok(Destination { project, basis: Some("shorthand"), confidence: Some(decision.confidence), shorthand: decision.shorthand }));
    }
    let error = if decision.reason.is_empty() { "This note's #shorthand did not resolve to one project.".to_string() } else { decision.reason };
    Some(Err(Refusal { error, reason: "needs_project", candidates: decision.candidates }))
}

fn validate(title: &str, body: &str) -> Option<String> {
    if js::trim(title).is_empty() && js::trim(body).is_empty() {
        return Some("Add a title or some text before saving a note.".into());
    }
    if js::length(title) > MAX_PROJECT_NOTE_TITLE {
        return Some(format!("A note title can be at most {MAX_PROJECT_NOTE_TITLE} characters."));
    }
    if js::length(body) > MAX_PROJECT_NOTE_BODY {
        return Some(format!("A note body can be at most {MAX_PROJECT_NOTE_BODY} characters."));
    }
    None
}

fn origin_key(conversation_id: &str, request_key: &str, index: usize) -> String {
    let digest = Sha256::digest(format!("{conversation_id}\u{0}{request_key}\u{0}{index}").as_bytes());
    format!("pmnote:{}", digest.iter().map(|byte| format!("{byte:02x}")).collect::<String>())
}

struct Stored {
    note: Value,
    note_id: String,
    title: String,
    body: String,
    project_id: String,
    project_name: String,
}

async fn find(db: &PgPool, origin_key: &str) -> anyhow::Result<Option<Stored>> {
    let row: Option<(String, String, Option<String>)> =
        sqlx::query_as("select n.id, n.project_id, p.name from project_notes n join projects p on p.id = n.project_id where n.origin_key = $1")
            .bind(origin_key)
            .fetch_optional(db)
            .await?;
    let Some((id, project_id, project_name)) = row else { return Ok(None) };
    let Some(note) = project_notes::detail(db, &project_id, &id).await? else { return Ok(None) };
    Ok(Some(Stored {
        note_id: note.summary.id.clone(),
        title: note.summary.title.clone(),
        body: note.body.clone(),
        note: serde_json::to_value(&note)?,
        project_id,
        project_name: project_name.unwrap_or_default(),
    }))
}

async fn store(db: &PgPool, origin_key: &str, title: &str, body: &str, destination: &Destination<'_>) -> anyhow::Result<(Stored, bool)> {
    let inserted: Option<String> = sqlx::query_scalar(
        "insert into project_notes
           (id, project_id, title, body, status, captured_via, created_by, updated_by, route_basis, route_confidence, route_shorthand, origin_key)
         values ($1,$2,$3,$4,'raw','pm-chat','project-manager','project-manager',$5,$6,$7,$8)
         on conflict (origin_key) where origin_key is not null do nothing
         returning id",
    )
    .bind(new_id("pnote"))
    .bind(&destination.project.id)
    .bind(project_note_title(Some(&json!(title)), Some(&json!(body))))
    .bind(body)
    .bind(destination.basis)
    .bind(destination.confidence)
    .bind(&destination.shorthand)
    .bind(origin_key)
    .fetch_optional(db)
    .await?;
    let stored = find(db, origin_key).await?.ok_or_else(|| anyhow::anyhow!("The note was written but could not be read back."))?;
    Ok((stored, inserted.is_none()))
}

/// The note's one-line name in the confirmation (`noteLabel`).
fn label(title: &str, body: &str) -> String {
    let first = match js::trim(title) {
        "" => body.split('\n').map(|line| js::trim(line.strip_suffix('\r').unwrap_or(line))).find(|line| !line.is_empty()).unwrap_or("Note"),
        title => title,
    };
    let line = first.split_whitespace().collect::<Vec<_>>().join(" ");
    if js::length(&line) > 80 {
        format!("{}…", js::slice(&line, 0, 79).trim_end())
    } else {
        line
    }
}

/// `createPmNotes`: what was filed and what was not, with the confirmation the PM relays.
pub async fn create_pm_notes(db: &PgPool, input: PmNotesInput<'_>) -> anyhow::Result<Result<(Value, Vec<String>), String>> {
    let owner: Option<String> =
        sqlx::query_scalar("select owner_profile_id from projects where id = $1").bind(&input.conversation_project_id).fetch_optional(db).await?;
    let Some(owner) = owner else { return Ok(Err("Unknown project".into())) };
    let projects = load_route_projects(db, &owner).await?;
    let Some(home) = projects.iter().find(|project| project.id == input.conversation_project_id) else { return Ok(Err("Unknown project".into())) };
    let batch = match (&input.project_id, &input.project) {
        (Some(id), _) => by_id(id, &projects),
        (None, Some(reference)) => by_reference(reference, &projects),
        _ => Ok(Destination { project: home, basis: None, confidence: None, shorthand: None }),
    };
    let mut created = Vec::new();
    let mut created_labels = Vec::new();
    let mut failed = Vec::new();
    let mut failed_labels = Vec::new();
    let mut filed_projects: Vec<String> = Vec::new();
    for (index, draft) in input.notes.iter().enumerate() {
        let key = origin_key(input.conversation_id, input.request_key, index);
        let entry = |stored: &Stored, existed: bool| {
            json!({ "index": index, "noteId": stored.note_id, "projectId": stored.project_id, "projectName": stored.project_name, "existed": existed, "note": stored.note })
        };
        if let Some(existing) = find(db, &key).await? {
            created.push(entry(&existing, true));
            created_labels.push((label(&existing.title, &existing.body), existing.project_name.clone(), existing.note_id.clone(), true));
            continue;
        }
        let mut fail = |error: String, reason: &str, candidates: Vec<NoteRouteCandidate>| {
            failed_labels.push((label(&draft.title, &draft.body), error.clone()));
            failed.push(json!({ "index": index, "title": draft.title, "body": draft.body, "error": error, "reason": reason, "candidates": candidates }));
        };
        if let Some(invalid) = validate(&draft.title, &draft.body) {
            fail(invalid, "invalid", Vec::new());
            continue;
        }
        let destination = match by_shorthand(&draft.body, &projects) {
            Some(found) => found,
            None => match (&draft.project_id, &draft.project) {
                (Some(id), _) => by_id(id, &projects),
                (None, Some(reference)) => by_reference(reference, &projects),
                _ => match &batch {
                    Ok(batch) => Ok(Destination { project: batch.project, basis: batch.basis, confidence: batch.confidence, shorthand: batch.shorthand.clone() }),
                    Err(refusal) => Err(Refusal { error: refusal.error.clone(), reason: refusal.reason, candidates: refusal.candidates.clone() }),
                },
            },
        };
        let destination = match destination {
            Ok(destination) => destination,
            Err(refusal) => {
                fail(refusal.error, refusal.reason, refusal.candidates);
                continue;
            }
        };
        match store(db, &key, &draft.title, &draft.body, &destination).await {
            Ok((stored, existed)) => {
                if !existed && !filed_projects.contains(&stored.project_id) {
                    filed_projects.push(stored.project_id.clone());
                }
                created.push(entry(&stored, existed));
                created_labels.push((label(&stored.title, &stored.body), stored.project_name.clone(), stored.note_id.clone(), existed));
            }
            Err(err) => fail(format!("Could not file this note: {err}"), "failed", Vec::new()),
        }
    }
    let mut lines = Vec::new();
    if !created_labels.is_empty() {
        let mut names: Vec<&str> = Vec::new();
        for (_, project, _, _) in &created_labels {
            if !names.contains(&project.as_str()) {
                names.push(project);
            }
        }
        lines.push(format!("Filed {} note{} to {}:", created_labels.len(), if created_labels.len() == 1 { "" } else { "s" }, names.join(", ")));
        for (label, project, id, existed) in &created_labels {
            lines.push(format!("- “{label}” → {project} ({id}){}", if *existed { " — already filed for this request" } else { "" }));
        }
    }
    if !failed_labels.is_empty() {
        let lead = if created_labels.is_empty() { "Filed no notes." } else { "Could not file" };
        lines.push(format!("{lead} {} note{}:", failed_labels.len(), if failed_labels.len() == 1 { "" } else { "s" }));
        for (label, error) in &failed_labels {
            lines.push(format!("- “{label}”: {error}"));
        }
    }
    let result = json!({
        "requestKey": input.request_key,
        "project": { "id": home.id, "name": home.name },
        "created": created,
        "failed": failed,
        "message": lines.join("\n"),
    });
    Ok(Ok((result, filed_projects)))
}
