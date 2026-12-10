//! `workstream.forkTranscript` (and the PM's `fork_workstream`): a new
//! workstream that starts from an old one's transcript, on its branch and
//! with its change request, and the old one archived. An investigation's
//! continuation or fork stays an investigation: no repository, branch,
//! checkout or change request. Port of
//! `forkTranscript` in `apps/api/src/domain/commands.ts`; runs here when this
//! server owns the run lifecycle, since it starts a task and archives.

use autopilot_contracts::commands::{ImageAttachmentInput, TaskCreate, WorkstreamForkTranscript};
use autopilot_contracts::domain::Risk;
use autopilot_contracts::js;
use serde_json::{json, Map, Value};

use crate::domain::attachments::{attachment_payloads, with_ticket_images, ImageInput};
use crate::domain::hosted_commands::Reach;
use crate::domain::tasks::{create_task_continuing, Continuing};
use crate::domain::views::parse_imported_session;
use crate::domain::workstream_lifecycle::{archive_keeping_change, row, text};

/// `String(value)` of a column, `"null"` for SQL null, as a template literal writes it.
fn written(row: &Map<String, Value>, key: &str) -> String {
    match row.get(key) {
        Some(Value::Null) => "null".into(),
        value => js::to_string(value).unwrap_or_else(|| "undefined".into()),
    }
}

fn optional(row: &Map<String, Value>, key: &str) -> Option<String> {
    row.get(key).and_then(Value::as_str).map(str::to_string)
}

fn truthy_text(payload: &Value, key: &str) -> Option<String> {
    payload.get(key).filter(|value| js::truthy(Some(value))).and_then(|value| js::to_string(Some(value)))
}

/// `continuationOf`: the branch, and the change request when the workstream has one.
fn continuation_of(ws: &Map<String, Value>) -> Continuing {
    let number = ws.get("pr_number").filter(|number| !number.is_null());
    let change = match (number, optional(ws, "pr_url").filter(|url| !url.is_empty())) {
        (Some(number), Some(url)) => Some(json!({
            "provider": optional(ws, "pr_provider").unwrap_or_else(|| "github".into()),
            "number": autopilot_contracts::schema::js_to_number(Some(number)),
            "url": url,
            "head": written(ws, "branch"),
            "base": written(ws, "base_branch"),
        })),
        _ => None,
    };
    Continuing { branch: written(ws, "branch"), change }
}

pub async fn fork_transcript(reach: &Reach<'_>, payload: &WorkstreamForkTranscript, actor_id: &str) -> anyhow::Result<Result<Value, String>> {
    let db = reach.db;
    let workstream_id = payload.workstream_id.as_str();
    let archive_source = payload.archive_source;
    let Some(ws) = row(db, "workstreams", workstream_id).await? else { return Ok(Err("Unknown workstream".into())) };
    let investigation = optional(&ws, "kind").as_deref() == Some("investigation");

    let events: Vec<(String, Value)> = sqlx::query_as("select type, payload from events where workstream_id = $1 order by seq asc").bind(workstream_id).fetch_all(db).await?;
    let (mut messages, mut summaries, mut commits) = (Vec::new(), Vec::new(), Vec::new());
    for (kind, payload) in &events {
        let payload = crate::db::stored_json(payload);
        match kind.as_str() {
            "user.message" => messages.extend(truthy_text(&payload, "text")),
            "run.completed" => summaries.extend(truthy_text(&payload, "summary")),
            "git.commit" => {
                if let Some(sha) = truthy_text(&payload, "sha") {
                    let subject = js::to_string(payload.get("subject").filter(|subject| !subject.is_null())).unwrap_or_default();
                    commits.push(js::trim(&format!("{} {subject}", js::truncate(&sha, 7))).to_string());
                }
            }
            _ => {}
        }
    }

    let last_run: Option<(Option<String>, Option<String>, Option<String>)> =
        sqlx::query_as("select adapter, model, profile_id from runs where workstream_id = $1 order by created_at desc limit 1").bind(workstream_id).fetch_optional(db).await?;
    let imported = parse_imported_session(ws.get("imported_session").cloned());
    let attachment_ids: Vec<String> =
        sqlx::query_scalar("select id from attachments where workstream_id = $1 order by created_at asc").bind(workstream_id).fetch_all(db).await?;
    let source_images: Vec<ImageInput> = attachment_payloads(db, reach.data_dir, &attachment_ids)
        .await?
        .iter()
        .map(|image| ImageInput { name: text_of(image, "name"), mime_type: text_of(image, "mimeType"), data: text_of(image, "data") })
        .collect();

    let pr_url = optional(&ws, "pr_url").filter(|url| !url.is_empty());
    let tail = |items: &[String], count: usize| items[items.len().saturating_sub(count)..].to_vec();
    let mut lines: Vec<String> = vec![
        format!("# Continuing from \"{}\"", written(&ws, "title")),
        String::new(),
        format!("This continues workstream `{workstream_id}`{}. It was closed", pr_url.as_ref().map(|url| format!(" (pull request {url})")).unwrap_or_default()),
        "without a resumable harness session. This is what happened there, so you do not have to".into(),
        "rediscover it.".into(),
        String::new(),
        "## Original objective".into(),
        optional(&ws, "objective").filter(|objective| !objective.is_empty()).unwrap_or_else(|| "(none recorded)".into()),
        String::new(),
        if messages.is_empty() { String::new() } else { "## Conversation".into() },
    ];
    lines.extend(tail(&messages, 20).into_iter().map(|text| format!("- User: {text}")));
    lines.push(String::new());
    lines.push(if summaries.is_empty() { String::new() } else { "## What the agent reported".into() });
    lines.extend(tail(&summaries, 10).into_iter().map(|text| format!("- {text}")));
    lines.push(String::new());
    lines.push(if commits.is_empty() { String::new() } else { "## Commits on the branch".into() });
    lines.extend(tail(&commits, 20).into_iter().map(|line| format!("- {line}")));
    lines.push(String::new());
    lines.push(if investigation {
        // An investigation has no branch or checkout: its continuation stays read-only too.
        "This continues the investigation: read and report as before, with no branch, checkout or change request.".into()
    } else {
        format!(
            "This workstream continues on the same branch, `{}` (targeting `{}`): your checkout starts from everything pushed there{}.",
            written(&ws, "branch"),
            written(&ws, "base_branch"),
            pr_url.as_ref().map(|url| format!(", and its pull request ({url}) stays this workstream's")).unwrap_or_default()
        )
    });
    lines.push("Continue the work from here.".into());
    let transcript = lines.into_iter().filter(|line| !line.is_empty()).collect::<Vec<_>>().join("\n");

    // The previous run, else an imported Conductor session, is what the continuation keeps unless the payload overrides it.
    let (previous_adapter, previous_model) = match &last_run {
        Some((adapter, model, _)) => (adapter.clone(), model.clone()),
        None => (imported.get("adapter").and_then(Value::as_str).map(str::to_string), imported.get("model").and_then(Value::as_str).map(str::to_string)),
    };
    let adapter = payload.adapter.clone().or(previous_adapter.clone());
    let same_harness = |other: &Option<String>| adapter.is_some() && &adapter == other;
    let model = payload.model.clone().or(if same_harness(&previous_adapter) { previous_model } else { None });
    let (last_adapter, last_profile) = last_run.map(|(adapter, _, profile)| (adapter, profile)).unwrap_or_default();
    let profile_id = payload.profile_id.clone().or(if same_harness(&last_adapter) { last_profile } else { None });

    let attachments = with_ticket_images(&[], &source_images)
        .into_iter()
        .map(|image| ImageAttachmentInput { name: image.name, mime_type: image.mime_type, data: image.data })
        .collect();
    let create = TaskCreate {
        project_id: text(&ws, "project_id"),
        repo_id: if investigation { None } else { optional(&ws, "repo_id") },
        title: format!("Continue: {}", js::truncate(&written(&ws, "title"), 50)),
        objective: transcript,
        risk: Risk::Low,
        adapter,
        model,
        profile_id,
        requires_approval: None,
        attachments,
        project_task_id: if investigation { None } else { optional(&ws, "project_task_id") },
        investigation,
        // An investigation reads on the computer it was pinned to; its continuation stays there.
        runtime_id: if investigation { optional(&ws, "required_runtime_id") } else { None },
        ticket: false,
    };
    let continuing = (archive_source && !investigation).then(|| continuation_of(&ws));
    let created = match create_task_continuing(reach, &create, actor_id, continuing.as_ref()).await? {
        Ok(created) => created,
        Err(error) => return Ok(Err(error)),
    };
    if let Some(forked) = created.get("workstreamId").and_then(Value::as_str) {
        let mut tx = reach.db.begin().await?;
        crate::domain::workstream_steps::link(&mut tx, workstream_id, forked, autopilot_contracts::views::WorkstreamLinkRelation::Continue).await?;
        tx.commit().await?;
    }
    if archive_source {
        let _ = archive_keeping_change(reach, workstream_id, actor_id, "archived by user").await?;
    }
    let mut result = created;
    result["from"] = json!(workstream_id);
    result["archivedSource"] = json!(archive_source);
    Ok(Ok(result))
}

fn text_of(value: &Value, key: &str) -> String {
    value.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
}
