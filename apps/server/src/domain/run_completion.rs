use std::path::Path;
use std::sync::LazyLock;

use autopilot_contracts::attachments::parse_image_output;
use autopilot_contracts::delegations::DelegationOutcome;
use autopilot_contracts::js;
use autopilot_contracts::stream::StreamHintKind;
use autopilot_contracts::visual_evidence::{is_visual_path, screenshot_caption, visual_evidence_for, MAX_CAPTURE_NOTE};
use autopilot_contracts::worker_protocol::MAX_REPORTED_CHANGED_PATHS;
use base64::Engine;
use regex::Regex;
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool};
use tokio::sync::{Mutex, RwLock};

use crate::db::stored_json;
use crate::domain::agent_tools::{publish_run_image, ImageInput};
use crate::domain::app_settings::effective_configuration;
use crate::domain::approvals;
use crate::domain::board_start::{start_successor, Overrides};
use crate::domain::delegations;
use crate::domain::ids::new_id;
use crate::domain::forge_workspace::{unpushed_after_run, FinishedRunReport};
use crate::domain::hosted_commands::Reach;
use crate::domain::lease_fence::Lease;
use crate::domain::owed_starts;
use crate::domain::project_playbook::project_playbook;
use crate::domain::projector::lock_workstream;
use crate::domain::repeat_report::investigation_hands_off;
use crate::domain::repo_manager::{branch_diff_stat, check_merge, commit_all, diff_names, diff_stat, home_path, adopt_run_head, mirror_path, DiffStat, Mirrors, GIT_NETWORK_TIMEOUT_MS};
use crate::domain::repo_switch::{repo_switch_message, repo_switch_objective, repo_switch_of, RepoSwitchRequest};
use crate::domain::review_handoffs::{self, Moving};
use crate::domain::run_checkpoint::observe_checkpoint_event;
use crate::domain::store::append_workstream;
use crate::domain::tasks::{create_task_from, Origin};
use crate::domain::tool_approvals::Conversation;
use crate::domain::usage_limit::decide_run_pause;
use crate::domain::worker_hub::{ExecRequest, WorkerHub};
use crate::domain::workstream_grant::fail_run;
use crate::domain::workstream_lifecycle::{self as lifecycle, append, record_change_failure, record_unpushed_work, requested_change, row, text, unpushed_of, Row};
use crate::stream;

const AUTO_CAPTURE_TIMEOUT_MS: u64 = 3 * 60 * 1000;

pub(crate) fn forge_refused(error: &str) -> bool {
    static REFUSED: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)repository not found|authentication failed|could not read (username|password)|permission denied \(|access denied|error: 40[13]\b|invalid username or password")
            .expect("static pattern")
    });
    REFUSED.is_match(error)
}

pub struct Finished {
    pub status: String,
    pub summary: String,
    pub error: Option<String>,
    pub usage: Value,
    pub report: Value,
}

impl Finished {
    pub fn of(message: &Value, refused: Option<String>) -> Finished {
        let mut status = js::to_string(message.get("status")).unwrap_or_default();
        let mut error = message.get("error").and_then(Value::as_str).map(str::to_string);
        if let Some(refused) = refused {
            status = "failed".into();
            error = Some(match error.filter(|error| !error.is_empty()) {
                Some(error) => format!("{error}\n{refused}"),
                None => refused,
            });
        }
        Finished {
            status,
            summary: message.get("summary").and_then(Value::as_str).unwrap_or_default().to_string(),
            error,
            usage: message.get("usage").cloned().unwrap_or(Value::Null),
            report: message.clone(),
        }
    }
}

struct ForgeReport {
    head_sha: Option<String>,
    diff_stat: Option<DiffStat>,
    changed_paths: Option<Vec<String>>,
    merges_cleanly: Option<bool>,
}

fn forge_report(reported: &Value) -> ForgeReport {
    let count = |value: Option<&Value>| {
        let number = js::to_number(value);
        if number.is_finite() && number > 0.0 {
            number.floor() as u64
        } else {
            0
        }
    };
    let stat = reported.get("diffStat").filter(|stat| js::truthy(Some(stat)));
    ForgeReport {
        head_sha: reported.get("headSha").and_then(Value::as_str).map(js::trim).filter(|sha| !sha.is_empty()).map(str::to_string),
        diff_stat: stat.map(|stat| DiffStat { files: count(stat.get("files")), additions: count(stat.get("additions")), deletions: count(stat.get("deletions")) }),
        changed_paths: reported
            .get("changedPaths")
            .and_then(Value::as_array)
            .map(|paths| paths.iter().filter_map(Value::as_str).take(MAX_REPORTED_CHANGED_PATHS as usize).map(str::to_string).collect()),
        merges_cleanly: reported.get("mergesCleanly").and_then(Value::as_bool),
    }
}

fn amount(value: Option<&Value>) -> Option<f64> {
    let value = value.filter(|value| !value.is_null())?;
    let parsed = js::to_number(Some(value));
    (parsed.is_finite() && parsed >= 0.0).then_some(parsed)
}

async fn note_forge_auth_failure(reach: &Reach<'_>, project_id: &str, remote_url: Option<&str>, error: &str) -> Option<String> {
    let remote_url = remote_url.filter(|url| !url.is_empty())?;
    if !forge_refused(error) {
        return None;
    }
    let (forge, _) = reach.host.forge_for_remote(remote_url)?;
    let answer = reach.host.forge_call(&forge, "gitAuthFailure", json!([{ "projectId": project_id, "remoteUrl": remote_url, "error": error }])).await.ok()?;
    answer.as_str().filter(|message| !message.is_empty()).map(str::to_string)
}

async fn note_credential_outcome(db: &PgPool, profile_id: Option<&str>, status: &str, error: Option<&str>) -> sqlx::Result<()> {
    static REJECTED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)credential rejected:").expect("static pattern"));
    let Some(profile_id) = profile_id.filter(|id| !id.is_empty()) else { return Ok(()) };
    if status == "failed" && REJECTED.is_match(error.unwrap_or_default()) {
        sqlx::query("update harness_profiles set credential_rejected_at = now() where id = $1").bind(profile_id).execute(db).await?;
    } else if status == "completed" {
        sqlx::query("update harness_profiles set credential_rejected_at = null where id = $1 and credential_rejected_at is not null").bind(profile_id).execute(db).await?;
    }
    Ok(())
}

async fn push_recorded(db: &PgPool, run_id: &str, sha: &str) -> sqlx::Result<bool> {
    sqlx::query_scalar("select exists (select 1 from events where run_id = $1 and type = 'git.pushed' and payload->>'sha' = $2)").bind(run_id).bind(sha).fetch_one(db).await
}

fn diff_value(stat: Option<DiffStat>) -> Option<Value> {
    stat.map(|stat| json!({ "files": stat.files, "additions": stat.additions, "deletions": stat.deletions }))
}

/// Ends a run as failed because how it really ended cannot be stored.
pub async fn give_up(db: &PgPool, lease: &Lease, reason: &str) -> anyhow::Result<()> {
    let Some(run) = row(db, "runs", &lease.run_id).await? else { return Ok(()) };
    let error = format!("The run finished, but Autopilot could not store how it ended: {reason}");
    fail_run(db, &run, &error, &error, None).await
}

pub async fn complete_run(hub: &WorkerHub, reach: &Reach<'_>, lease: &Lease, finished: Finished) -> anyhow::Result<()> {
    let db = reach.db;
    let run_id = lease.run_id.as_str();
    let Some(run) = row(db, "runs", run_id).await? else { return Ok(()) };
    let ws = row(db, "workstreams", &text(&run, "workstream_id")).await?;
    let workstream_id = text(&run, "workstream_id");
    let status = finished.status.as_str();
    let mut error = finished.error.clone();
    if let (Some(ws), Some(message)) = (&ws, error.clone().filter(|error| status == "failed" && !error.is_empty())) {
        if let Some(repo_id) = ws.get("repo_id").and_then(Value::as_str).filter(|id| !id.is_empty()) {
            let remote: Option<Option<String>> = sqlx::query_scalar("select remote_url from repos where id = $1").bind(repo_id).fetch_optional(db).await?;
            if let Some(reconnect) = note_forge_auth_failure(reach, &text(ws, "project_id"), remote.flatten().as_deref(), &message).await {
                error = Some(reconnect);
            }
        }
    }
    let forge = ws.as_ref().filter(|ws| ws.get("workspace_mode").and_then(Value::as_str) == Some("forge")).map(|_| forge_report(&finished.report));
    let pushed = match forge.as_ref().and_then(|forge| forge.head_sha.clone()) {
        Some(sha) if !push_recorded(db, run_id, &sha).await? => Some(sha),
        _ => None,
    };
    if let Some(sha) = pushed {
        let payload = json!({ "runId": run_id, "sha": sha });
        let mut tx = db.begin().await?;
        let seqs = append_workstream(&mut tx, &workstream_id, &[("git.pushed", payload.clone())], "worker").await?;
        tx.commit().await?;
        observe_checkpoint_event(&mut *db.acquire().await?, run_id, "git.pushed", &payload, seqs.first().copied()).await?;
    }
    if let Some(ws) = &ws {
        let report = &finished.report;
        let trimmed = |key: &str| report.get(key).and_then(Value::as_str).map(js::trim).filter(|sha| !sha.is_empty());
        let next = unpushed_after_run(
            unpushed_of(ws),
            &FinishedRunReport {
                runtime_id: run.get("runtime_id").and_then(Value::as_str),
                status,
                head_sha: trimmed("headSha"),
                unpushed_head: trimmed("unpushedHead"),
                push_refused: report.get("pushRefused").filter(|refused| !refused.is_null()),
            },
        );
        record_unpushed_work(db, ws, next, "worker").await?;
    }

    let usage = &finished.usage;
    let input_tokens = amount(usage.get("inputTokens"));
    let output_tokens = amount(usage.get("outputTokens"));
    let cost_usd = amount(usage.get("costUsd"));
    let mut duration_ms = amount(usage.get("durationMs"));
    if duration_ms.is_none() {
        if let Some(started) = run.get("started_at").and_then(Value::as_str).and_then(js::parse_date_ms) {
            duration_ms = Some((js::now_ms() - started).max(0.0));
        }
    }
    let has_tokens = input_tokens.is_some() || output_tokens.is_some();
    let has_cost = cost_usd.is_some();
    let usage_source = if has_tokens || has_cost { "harness" } else if duration_ms.is_some() { "platform" } else { "unavailable" };
    let reported_detail = usage.get("detail").and_then(Value::as_str).map(js::trim).filter(|detail| !detail.is_empty());
    let usage_detail = reported_detail.map(str::to_string).or_else(|| match (has_tokens, has_cost) {
        (false, false) => Some("This harness did not report token usage or cost for this run.".into()),
        (true, false) => Some("Cost is not reported by this harness and the model catalog has no price for this run.".into()),
        (false, true) => Some("The harness reported a cost but no token counts.".into()),
        (true, true) => None,
    });

    let was_interrupted: bool = sqlx::query_scalar("select exists (select 1 from run_steering_interrupts where run_id = $1)").bind(run_id).fetch_one(db).await?;
    let ws_head = ws.as_ref().and_then(|ws| ws.get("head_sha")).and_then(Value::as_str);
    let mut preserved_partial = was_interrupted && forge.as_ref().and_then(|forge| forge.head_sha.as_deref()).is_some_and(|sha| Some(sha) != ws_head);
    let branch = run.get("branch").and_then(Value::as_str).filter(|branch| !branch.is_empty()).map(str::to_string);
    let worktree = run.get("worktree_path").and_then(Value::as_str).filter(|path| !path.is_empty());
    if let (true, None, Some(ws), Some(worktree), Some(branch)) = (was_interrupted, &forge, &ws, worktree, &branch) {
        if js::truthy(ws.get("repo_id")) {
            let message = js::slice(&format!("Interrupted: {}", text(ws, "title")), 0, 120);
            if let Ok(Some(_)) = commit_all(Path::new(worktree), &message).await {
                if adopt_run_head(&home_path(reach.data_dir, &workstream_id), branch).await.is_ok() {
                    preserved_partial = true;
                }
            }
        }
    }

    let mut integrated = false;
    let mut integration_error: Option<String> = None;
    let mut diffstat: Option<DiffStat> = None;
    let mut branch_diffstat: Option<DiffStat> = None;
    let mut changed_paths: Option<Vec<String>> = None;
    let mut final_status = status.to_string();
    let repo_id = ws.as_ref().and_then(|ws| ws.get("repo_id")).and_then(Value::as_str).filter(|id| !id.is_empty()).map(str::to_string);
    let base_branch = ws.as_ref().map(|ws| text(ws, "base_branch")).unwrap_or_default();

    if let (true, true, Some(repo_id), Some(branch)) = (text(&run, "mode") == "conflict_fix", status == "completed", &repo_id, &branch) {
        let mut unresolved = |conflict: Option<bool>, detail: Option<String>| {
            if conflict == Some(false) {
                return;
            }
            final_status = "failed".into();
            integration_error = Some(match conflict {
                Some(true) => format!(
                    "The conflict-fix run finished without making {branch} mergeable: it still conflicts with origin/{base_branch}. The branch was not pushed; the worktree was left unchanged."
                ),
                _ => format!(
                    "Could not verify whether {branch} still conflicts with origin/{base_branch}; the branch was not pushed.{}",
                    detail.map(|detail| format!(" git said: {detail}")).unwrap_or_default()
                ),
            });
        };
        match &forge {
            Some(forge) => unresolved(forge.merges_cleanly.map(|clean| !clean), None),
            None => {
                let remote: Option<Option<String>> = sqlx::query_scalar("select remote_url from repos where id = $1").bind(repo_id).fetch_optional(db).await?;
                if let Some(remote_url) = remote.flatten().filter(|url| !url.is_empty()) {
                    let mirror = mirror_path(reach.data_dir, repo_id);
                    let mirrors = Mirrors { db, data_dir: reach.data_dir, hub: Some(hub), network_timeout_ms: GIT_NETWORK_TIMEOUT_MS };
                    let base = if base_branch.is_empty() { "main".to_string() } else { base_branch.clone() };
                    match mirrors.fetch_base(&mirror, &remote_url, &base).await {
                        Ok((_, base_ref)) => {
                            let check = check_merge(&mirror, &base_ref, branch).await;
                            unresolved(check.conflict, check.detail);
                        }
                        Err(err) => {
                            final_status = "failed".into();
                            integration_error = Some(format!("Could not verify the resolved branch against origin/{base_branch}: {}", err.message()));
                        }
                    }
                }
            }
        }
    }

    if let (Some(forge), true) = (&forge, final_status == "completed") {
        diffstat = forge.diff_stat;
        branch_diffstat = forge.diff_stat;
        changed_paths = forge.changed_paths.clone();
        integrated = forge.head_sha.is_some();
    } else if let (Some(repo_id), Some(branch), true) = (&repo_id, &branch, final_status == "completed") {
        let exists: Option<String> = sqlx::query_scalar("select id from repos where id = $1").bind(repo_id).fetch_optional(db).await?;
        if exists.is_some() {
            let mirror = mirror_path(reach.data_dir, repo_id);
            let base = run.get("base_sha").and_then(Value::as_str).map(str::to_string).unwrap_or_else(|| base_branch.clone());
            if let Ok(stat) = diff_stat(&mirror, &base, branch).await {
                diffstat = Some(stat);
                if let Ok(names) = diff_names(&mirror, &base, branch).await {
                    changed_paths = Some(names);
                    branch_diffstat = branch_diff_stat(&mirror, &base_branch, branch).await.ok();
                }
            }
            match adopt_run_head(&home_path(reach.data_dir, &workstream_id), branch).await {
                Ok(_) => integrated = true,
                Err(err) => integration_error = Some(err),
            }
        }
    }

    let pause = if final_status == "failed" && !was_interrupted {
        decide_run_pause(db, &run, ws.as_ref().and_then(|ws| ws.get("project_id")).and_then(Value::as_str), error.as_deref()).await?
    } else {
        None
    };
    note_credential_outcome(db, run.get("profile_id").and_then(Value::as_str), &final_status, error.as_deref()).await?;

    let stored_error = error.clone().or_else(|| integration_error.clone());
    sqlx::query(
        "update runs set summary = $2, error = $3, finished_at = now(),
                input_tokens = $4, output_tokens = $5, cost_usd = $6, duration_ms = $7,
                usage_source = $8, usage_detail = $9, usage_recorded_at = now(), paused_until = $10,
                touched = coalesce($11, touched)
          where id = $1",
    )
    .bind(run_id)
    .bind(&finished.summary)
    .bind(&stored_error)
    .bind(input_tokens)
    .bind(output_tokens)
    .bind(cost_usd)
    .bind(duration_ms)
    .bind(usage_source)
    .bind(&usage_detail)
    .bind(pause.as_ref().and_then(|pause| pause.paused_until))
    .bind(changed_paths.as_deref().map(|paths| json!(crate::domain::need_guesses::touched(paths))))
    .execute(db)
    .await?;
    let mut tx = db.begin().await?;
    crate::domain::device_permission::withdraw(&mut tx, run_id).await?;
    tx.commit().await?;

    let repo_switch = match (&ws, final_status != "cancelled" && pause.is_none()) {
        (Some(_), true) => repo_switch_of(&run),
        _ => None,
    };

    if final_status == "completed" && repo_switch.is_none() {
        if let Err(err) = capture_run_screenshot(hub, reach, &run, changed_paths.as_deref()).await {
            let reason = js::slice(&format!("The capture step failed: {err:#}"), 0, MAX_CAPTURE_NOTE);
            let _ = append(
                db,
                &workstream_id,
                &[
                    ("agent.image.missing", json!({ "runId": run_id, "reason": reason })),
                    ("run.progress", json!({ "runId": run_id, "message": format!("No screenshot attached: {reason}") })),
                ],
                "system",
            )
            .await;
        }
    }

    let image_payloads: Vec<Value> = sqlx::query_scalar("select payload from events where run_id = $1 and type = 'agent.image' order by seq asc").bind(run_id).fetch_all(db).await?;
    let mut seen = std::collections::HashSet::new();
    let published: Vec<Value> = image_payloads
        .iter()
        .filter_map(|payload| parse_image_output(stored_json(payload).get("image").unwrap_or(&Value::Null)))
        .filter(|image| seen.insert(image.attachment.id.clone()))
        .filter_map(|image| serde_json::to_value(image).ok())
        .collect();
    let (images, visual_evidence) = match &changed_paths {
        None => (published, None),
        Some(paths) => {
            let images = if paths.is_empty() { Vec::new() } else { published };
            let missing: Option<Value> =
                sqlx::query_scalar("select payload from events where run_id = $1 and type = 'agent.image.missing' order by seq desc limit 1").bind(run_id).fetch_optional(db).await?;
            let note = missing.map(|payload| stored_json(&payload)).and_then(|payload| payload.get("reason").and_then(Value::as_str).map(str::to_string));
            let evidence = visual_evidence_for(paths, images.len() as f64, note.as_deref());
            (images, serde_json::to_value(evidence).ok())
        }
    };
    let follow_ups = requested_change(db, run_id).await?.map(|(_, follow_ups)| follow_ups).unwrap_or_default();

    let event = if final_status == "completed" {
        let mut payload = Map::new();
        payload.insert("runId".into(), json!(run_id));
        payload.insert("summary".into(), json!(finished.summary));
        if let Some(stat) = diff_value(diffstat) {
            payload.insert("diffstat".into(), stat);
        }
        if let Some(stat) = diff_value(branch_diffstat) {
            payload.insert("branchDiffstat".into(), stat);
        }
        payload.insert("images".into(), json!(images));
        if let Some(evidence) = visual_evidence {
            payload.insert("visualEvidence".into(), evidence);
        }
        if !follow_ups.is_empty() {
            payload.insert("followUps".into(), json!(follow_ups));
        }
        ("run.completed", Value::Object(payload))
    } else if let Some(pause) = &pause {
        let mut payload = json!({ "runId": run_id });
        payload.as_object_mut().expect("an object").extend(pause.payload.as_object().cloned().unwrap_or_default());
        ("run.paused", payload)
    } else if final_status == "failed" {
        ("run.failed", json!({ "runId": run_id, "error": stored_error.clone().unwrap_or_else(|| "Unknown failure".into()) }))
    } else {
        let reason = match (was_interrupted, preserved_partial) {
            (true, true) => "interrupted for steering — partial work committed".to_string(),
            (true, false) => "interrupted for steering".to_string(),
            (false, _) => error.clone().unwrap_or_else(|| "cancelled".into()),
        };
        ("run.cancelled", json!({ "runId": run_id, "reason": reason }))
    };
    let ticket_id = ws.as_ref().and_then(|ws| ws.get("project_task_id")).and_then(Value::as_str);
    let hands_off = final_status == "completed" && repo_switch.is_none() && investigation_hands_off(db, ticket_id, &workstream_id).await?;
    let moves_on = repo_switch.is_some() || hands_off;
    let _starting = if moves_on { Some(HANDING_OFF.read().await) } else { None };
    let steered = was_interrupted && final_status != "completed";
    let changed = diffstat.is_some_and(|stat| stat.files > 0);
    let opens = final_status == "completed" && !moves_on && integrated && repo_id.is_some();
    let current = if opens { row(db, "workstreams", &workstream_id).await?.or_else(|| ws.clone()).unwrap_or_default() } else { Row::new() };
    let rounds = if opens && (changed || !text(&current, "pr_url").is_empty()) { review_handoffs::rounds_for(reach, &current).await? } else { None };
    let moving = rounds.map(|_| Moving::hold(&workstream_id));
    let mut tx = db.begin().await?;
    lock_workstream(&mut tx, &workstream_id).await?;
    if moves_on {
        owed_starts::owe(&mut tx, run_id).await?;
    }
    if let (Some(_), Some(ticket_id)) = (&repo_switch, ticket_id) {
        end_moved_discovery(&mut tx, ticket_id, &workstream_id).await?;
    }
    if moves_on || steered {
        delegations::hand_on(&mut tx, run_id).await?;
    }
    if let Some(rounds) = rounds {
        review_handoffs::begin(&mut tx, &workstream_id, run_id, rounds).await?;
    }
    sqlx::query("delete from run_steering_interrupts where run_id = $1").bind(run_id).execute(&mut *tx).await?;
    append_workstream(&mut tx, &workstream_id, &[event], "worker").await?;
    tx.commit().await?;
    if pause.is_none() && ws.as_ref().is_some_and(|ws| ws.get("kind").and_then(Value::as_str) == Some("investigation")) {
        if let Err(err) = crate::plugins::discovery::investigation_ended(reach, &workstream_id, run_id, stored_error.as_deref()).await {
            eprintln!("[server] discovery could not continue after investigation {workstream_id}: {err:#}");
        }
    }
    if let (true, Some(error), None) = (final_status == "failed", stored_error.as_deref(), pause.as_ref()) {
        crate::domain::commit_limit::open_approval(db, &run, &workstream_id, error).await?;
    }

    if let (true, Some(ws)) = (moves_on, &ws) {
        return start_next(reach, &run, ws).await;
    }

    if opens {
        let mut finished_run = run.clone();
        finished_run.insert("status".into(), json!(final_status));
        finished_run.insert("summary".into(), json!(finished.summary));
        finished_run.insert("error".into(), json!(stored_error));
        let current = row(db, "workstreams", &workstream_id).await?.unwrap_or(current);
        if rounds.is_some() {
            if let Err(err) = review_handoffs::open(reach, &finished_run, &current).await {
                eprintln!("[server] could not hand run {run_id} to review yet: {err:#}");
            }
        } else if let Err(err) = lifecycle::auto_open_change(reach, &finished_run, &current, changed).await {
            let _ = record_change_failure(db, run_id, &workstream_id, &format!("{err:#}"), true).await;
        }
    }

    drop(moving);

    apply_queued_messages(db, &run).await?;
    let _ = crate::domain::chat_engine::turn_ended(hub, autopilot_contracts::chat::ChatSurface::Workstream, &workstream_id, &final_status).await;
    if steered {
        let mut tx = db.begin().await?;
        delegations::not_handed_on(&mut tx, &workstream_id, DelegationOutcome::Cancelled, STEERED_AWAY).await?;
        tx.commit().await?;
    }
    if let Some(task_id) = ws.as_ref().and_then(|ws| ws.get("project_task_id")).and_then(Value::as_str).filter(|id| !id.is_empty()) {
        if let Err(err) = crate::plugins::discovery::settle_stopped(db, Some(task_id), 0.0).await {
            eprintln!("[server] could not settle the discovery of {task_id} after run {run_id}: {err:#}");
        }
    }
    Ok(())
}

async fn apply_queued_messages(db: &PgPool, run: &Row) -> anyhow::Result<()> {
    let since: Option<i64> = sqlx::query_scalar("select min(seq)::bigint from events where run_id = $1").bind(run.get("id").and_then(Value::as_str)).fetch_one(db).await?;
    let Some(since) = since.filter(|seq| *seq > 0) else { return Ok(()) };
    let workstream_id = text(run, "workstream_id");
    let pending: Vec<Value> =
        sqlx::query_scalar("select payload from events where workstream_id = $1 and type = 'user.message' and seq >= $2 order by seq asc").bind(&workstream_id).bind(since).fetch_all(db).await?;
    let mut texts = Vec::new();
    let mut attachments: Vec<(String, Value)> = Vec::new();
    for payload in pending.iter().map(stored_json) {
        let text = js::trim(&js::to_string(payload.get("text").filter(|text| !text.is_null())).unwrap_or_default()).to_string();
        if !text.is_empty() {
            texts.push(text);
        }
        for attachment in payload.get("attachments").and_then(Value::as_array).into_iter().flatten() {
            let Some(id) = attachment.get("id").filter(|id| js::truthy(Some(id))).and_then(|id| js::to_string(Some(id))) else { continue };
            let field = |key: &str, fallback: &str| js::to_string(attachment.get(key).filter(|value| !value.is_null())).unwrap_or_else(|| fallback.into());
            let reference = json!({
                "id": id,
                "name": field("name", "image"),
                "mimeType": field("mimeType", "image/png"),
                "size": js::to_number(attachment.get("size").filter(|size| !size.is_null()).or(Some(&json!(0)))),
            });
            match attachments.iter_mut().find(|(seen, _)| *seen == id) {
                Some(entry) => entry.1 = reference,
                None => attachments.push((id, reference)),
            }
        }
    }
    let text = texts.join("\n\n");
    if text.is_empty() && attachments.is_empty() {
        return Ok(());
    }
    let attachments: Vec<Value> = attachments.into_iter().map(|(_, reference)| reference).collect();
    if let Err(error) = crate::domain::tasks::start_continuation(db, &workstream_id, &text, "user", &attachments, "work").await? {
        eprintln!("[server] the messages queued during run {} could not start the next turn: {error}", lifecycle::text(run, "id"));
    }
    Ok(())
}

const STEERED_AWAY: &str = "Its run was interrupted, and no message to continue with followed.";

pub const HANDOFF_ACTION: &str = "handoff_start";

#[derive(Debug, Clone, PartialEq)]
pub struct Handoff {
    pub task_id: String,
    pub trigger: String,
    pub repo_id: Option<String>,
    pub objective: Option<String>,
    pub judged: bool,
    pub closed: String,
    pub title: String,
}

impl Handoff {
    fn overrides(&self) -> Overrides {
        Overrides { repo_id: self.repo_id.clone(), objective: self.objective.clone(), from_workflow: self.judged, replaces_worker: true, request: None }
    }

    fn scope(&self, error: &str) -> Value {
        json!({
            "taskId": self.task_id,
            "trigger": self.trigger,
            "repoId": self.repo_id,
            "objective": self.objective,
            "judged": self.judged,
            "closed": self.closed,
            "title": self.title,
            "error": error,
            "approveLabel": "Start it now",
            "declineLabel": "Leave it",
        })
    }

    pub fn from_scope(scope: &Value) -> Option<Handoff> {
        let text = |key: &str| scope.get(key).and_then(Value::as_str).filter(|text| !text.is_empty()).map(str::to_string);
        Some(Handoff {
            task_id: text("taskId")?,
            trigger: text("trigger").unwrap_or_else(|| "handoff".into()),
            repo_id: text("repoId"),
            objective: text("objective"),
            judged: scope.get("judged") == Some(&Value::Bool(true)),
            closed: text("closed").unwrap_or_else(|| "closed after its successor started".into()),
            title: text("title").unwrap_or_else(|| "Start the next step".into()),
        })
    }
}

pub fn handoff_detail(handoff: &Handoff, error: &str) -> String {
    format!("{} could not start: {} Approve to start it now; this workstream closes once it has.", handoff.title, js::trim(error))
}

/// Ending runs share it until their start is settled, so the sweep leaves a start that is under way alone.
static HANDING_OFF: RwLock<()> = RwLock::const_new(());

/// Starts what ended runs still owe after the server stopped, or could not store how a start went.
pub async fn start_owed_runs(reach: &Reach<'_>) -> anyhow::Result<()> {
    let Ok(_alone) = HANDING_OFF.try_write() else { return Ok(()) };
    for (run_id, workstream_id) in owed_starts::all(reach.db).await? {
        let start = async {
            let (Some(run), Some(ws)) = (row(reach.db, "runs", &run_id).await?, row(reach.db, "workstreams", &workstream_id).await?) else { return Ok(()) };
            start_next(reach, &run, &ws).await
        };
        match crate::profile_scope::for_owner(reach.db, &workstream_id, start).await? {
            Ok(()) => println!("[server] settled the start that run {run_id} still owed"),
            Err(err) => eprintln!("[server] could not start what run {run_id} owes: {err:#}"),
        }
    }
    Ok(())
}

async fn start_next(reach: &Reach<'_>, run: &Row, ws: &Row) -> anyhow::Result<()> {
    match repo_switch_of(run) {
        Some(request) => apply_repo_switch(reach, run, ws, &request).await,
        None => hand_off_investigation(reach, run, ws).await,
    }
}

/// The run that moves its ticket was also its discovery, which is over with it.
async fn end_moved_discovery(tx: &mut PgConnection, ticket_id: &str, workstream_id: &str) -> sqlx::Result<()> {
    sqlx::query("update project_tasks set discovery = null where id = $1 and discovery->>'status' = 'discovering' and discovery->>'workstreamId' = $2")
        .bind(ticket_id)
        .bind(workstream_id)
        .execute(tx)
        .await?;
    Ok(())
}

/// Opens the workstream again because its next step could not start. False when that step was made after all.
async fn reopen(tx: &mut PgConnection, run: &Row, workstream_id: &str, actor: &str, reason: &str) -> anyhow::Result<bool> {
    lifecycle::restore_in(tx, workstream_id, actor).await?;
    delegations::not_handed_on(tx, workstream_id, DelegationOutcome::Stalled, reason).await?;
    Ok(owed_starts::settle(tx, &text(run, "id")).await?)
}

/// Starts the ticket's next workstream and returns it, or asks with a card when that fails.
async fn hand_off(reach: &Reach<'_>, run: &Row, workstream_id: &str, actor: &str, handoff: &Handoff) -> anyhow::Result<Result<Option<String>, String>> {
    let db = reach.db;
    let start = async {
        lifecycle::archive(reach, workstream_id, actor, &handoff.closed, None).await?.ok();
        start_successor(reach, &handoff.task_id, actor, &handoff.trigger, handoff.overrides()).await
    };
    let error = match start.await.unwrap_or_else(|err| Err(format!("{err:#}"))) {
        Ok(outcome) => {
            owed_starts::settle(db, &text(run, "id")).await?;
            return Ok(Ok(outcome.workstream_id));
        }
        Err(error) => error,
    };
    let id = |key: &str| run.get(key).and_then(Value::as_str);
    let mut tx = db.begin().await?;
    ask_to_start(&mut tx, workstream_id, id("task_id"), id("id"), handoff, &error, actor).await?;
    if !owed_starts::settle(&mut *tx, &text(run, "id")).await? {
        return Ok(Ok(None));
    }
    tx.commit().await?;
    Ok(Err(error))
}

/// Opens the workstream again with a card that starts the next step.
async fn ask_to_start(tx: &mut PgConnection, workstream_id: &str, task_id: Option<&str>, run_id: Option<&str>, handoff: &Handoff, error: &str, actor: &str) -> anyhow::Result<()> {
    let detail = handoff_detail(handoff, error);
    let request =
        approvals::Request { workstream_id, task_id, run_id, action: HANDOFF_ACTION, title: &handoff.title, detail: &detail, severity: "urgent", scope: handoff.scope(error) };
    lifecycle::restore_in(tx, workstream_id, actor).await?;
    delegations::not_handed_on(tx, workstream_id, DelegationOutcome::Stalled, request.detail).await?;
    approvals::request(tx, &new_id("apv"), &request, "system").await
}

/// Held from the answer until its start is settled, so the sweep leaves a start that is under way alone.
static STARTING: Mutex<()> = Mutex::const_new(());

pub async fn resolve_handoff(reach: &Reach<'_>, approval_id: &str, approved: bool, note: Option<&str>, actor_id: &str) -> anyhow::Result<Result<(), String>> {
    let _one = STARTING.lock().await;
    let Some(approval) = row(reach.db, "approvals", approval_id).await?.filter(|approval| text(approval, "status") == "pending") else {
        return Ok(Err("Approval already resolved".into()));
    };
    if approved && handoff_of(&approval).is_none() {
        return Ok(Err("This card does not say what to start.".into()));
    }
    let conversation = Conversation::Workstream(text(&approval, "workstream_id"));
    let answer = approvals::Answer { approval_id, run_id: approval.get("run_id").and_then(Value::as_str), approved, note, details: Vec::new(), actor_id };
    let mut tx = reach.db.begin().await?;
    approvals::answer(&mut tx, Some(&conversation), answer, Vec::new()).await?;
    if approved {
        approvals::owe_start(&mut tx, approval_id).await?;
    }
    stream::publish_hint(&mut tx, StreamHintKind::Board).await?;
    tx.commit().await?;
    if approved { start_owed(reach, approval_id).await } else { Ok(Ok(())) }
}

fn handoff_of(approval: &Row) -> Option<Handoff> {
    Handoff::from_scope(&stored_json(approval.get("scope").unwrap_or(&Value::Null)))
}

/// Starts what an approved card still owes. A start that fails becomes a new card.
async fn start_owed(reach: &Reach<'_>, approval_id: &str) -> anyhow::Result<Result<(), String>> {
    let db = reach.db;
    let Some(approval) = row(db, "approvals", approval_id).await? else { return Ok(Ok(())) };
    let handoff = handoff_of(&approval).ok_or_else(|| anyhow::anyhow!("approval {approval_id} does not say what to start"))?;
    let (workstream_id, actor) = (text(&approval, "workstream_id"), text(&approval, "resolved_by"));
    let start = async {
        lifecycle::archive(reach, &workstream_id, &actor, &handoff.closed, None).await?.ok();
        start_successor(reach, &handoff.task_id, &actor, &handoff.trigger, handoff.overrides()).await
    };
    let started = start.await.unwrap_or_else(|err| Err(format!("{err:#}")));
    let mut tx = db.begin().await?;
    let Err(error) = started else {
        approvals::settle_start(&mut tx, approval_id).await?;
        tx.commit().await?;
        return Ok(Ok(()));
    };
    let id = |key: &str| approval.get(key).and_then(Value::as_str);
    ask_to_start(&mut tx, &workstream_id, id("task_id"), id("run_id"), &handoff, &error, &actor).await?;
    if !approvals::settle_start(&mut tx, approval_id).await? {
        // The error came after the next workstream was made, so nothing is left to ask.
        tx.rollback().await?;
        return Ok(Ok(()));
    }
    stream::publish_hint(&mut tx, StreamHintKind::Board).await?;
    tx.commit().await?;
    Ok(Err(format!("{} still could not start: {error}", handoff.title)))
}

/// Starts the next steps still owed after the server stopped, or could not store how a start went.
pub async fn start_owed_handoffs(reach: &Reach<'_>) -> anyhow::Result<()> {
    let Ok(_one) = STARTING.try_lock() else { return Ok(()) };
    for (approval_id, workstream_id) in approvals::owed_starts(reach.db).await? {
        match crate::profile_scope::for_owner(reach.db, &workstream_id, start_owed(reach, &approval_id)).await? {
            Ok(Ok(())) => println!("[server] settled the start that approval {approval_id} still owed"),
            Ok(Err(error)) => println!("[server] the start that approval {approval_id} owed is a card again: {error}"),
            Err(err) => eprintln!("[server] could not start what approval {approval_id} owes: {err:#}"),
        }
    }
    Ok(())
}

async fn apply_repo_switch(reach: &Reach<'_>, run: &Row, ws: &Row, request: &RepoSwitchRequest) -> anyhow::Result<()> {
    let db = reach.db;
    let actor_id = "system:repo-switch";
    let workstream_id = text(ws, "id");
    let started: Result<Option<String>, String> = match ws.get("project_task_id").and_then(Value::as_str).filter(|id| !id.is_empty()) {
        Some(task_id) => {
            let objective: Option<Option<String>> = sqlx::query_scalar("select objective from project_tasks where id = $1").bind(task_id).fetch_optional(db).await?;
            let handoff = Handoff {
                task_id: task_id.to_string(),
                trigger: "repo_switch".into(),
                repo_id: Some(request.repo_id.clone()),
                objective: Some(repo_switch_objective(&objective.flatten().unwrap_or_default(), request)),
                judged: true,
                closed: format!("moved to {}", request.repo_name),
                title: format!("Start this ticket in {}", request.repo_name),
            };
            hand_off(reach, run, &workstream_id, actor_id, &handoff).await?
        }
        None => {
            let started = start_elsewhere(reach, run, ws, request, actor_id).await.unwrap_or_else(|err| Err(format!("{err:#}")));
            if let Err(error) = &started {
                let reason = repo_switch_message(request, Err(error.as_str()));
                let mut tx = db.begin().await?;
                if reopen(&mut tx, run, &workstream_id, actor_id, &reason).await? {
                    append_workstream(&mut tx, &workstream_id, &[progress(run, &reason)], "system").await?;
                    stream::publish_hint(&mut tx, StreamHintKind::Board).await?;
                    tx.commit().await?;
                }
                return Ok(());
            }
            started
        }
    };
    say(db, run, &workstream_id, &repo_switch_message(request, started.as_ref().map(|id| id.as_deref()).map_err(String::as_str))).await
}

/// Goes on with work that has no ticket in the repository the run named. Creating it settles what the run owes.
async fn start_elsewhere(reach: &Reach<'_>, run: &Row, ws: &Row, request: &RepoSwitchRequest, actor_id: &str) -> anyhow::Result<Result<Option<String>, String>> {
    let db = reach.db;
    let workstream_id = text(ws, "id");
    lifecycle::archive(reach, &workstream_id, actor_id, &format!("moved to {}", request.repo_name), None).await?.ok();
    let objective: Option<Option<String>> = sqlx::query_scalar("select objective from tasks where id = $1").bind(text(run, "task_id")).fetch_optional(db).await?;
    let objective = objective.flatten().or_else(|| ws.get("objective").and_then(Value::as_str).map(str::to_string)).unwrap_or_default();
    let mut payload = json!({
        "projectId": text(ws, "project_id"),
        "title": text(ws, "title"),
        "objective": repo_switch_objective(&objective, request),
        "repoId": request.repo_id,
        "needs": crate::domain::job_needs::stated_for(db, &workstream_id).await?,
    });
    for (key, column) in [("adapter", "adapter"), ("model", "model"), ("profileId", "profile_id")] {
        if let Some(value) = run.get(column).filter(|value| js::truthy(Some(value))) {
            payload[key] = value.clone();
        }
    }
    Ok(match autopilot_contracts::commands::parse_command("task.create", Some(&payload)) {
        Ok(autopilot_contracts::commands::CommandInput::TaskCreate(input)) => {
            match create_task_from(reach, &input, actor_id, &Origin { succeeds: Some(&workstream_id), ..Origin::default() }).await? {
                Ok(result) => match result.get("workstreamId").and_then(Value::as_str) {
                    Some(id) => Ok(Some(id.to_string())),
                    None => Err("no workstream was created".into()),
                },
                Err(error) => Err(error),
            }
        }
        Ok(_) => Err("the work could not be started".into()),
        Err(error) => Err(error.message().to_string()),
    })
}

fn progress(run: &Row, message: &str) -> (&'static str, Value) {
    ("run.progress", json!({ "runId": run.get("id"), "message": message }))
}

async fn say(db: &PgPool, run: &Row, workstream_id: &str, message: &str) -> anyhow::Result<()> {
    let mut tx = db.begin().await?;
    append_workstream(&mut tx, workstream_id, &[progress(run, message)], "system").await?;
    stream::publish_hint(&mut tx, StreamHintKind::Board).await?;
    Ok(tx.commit().await?)
}

async fn hand_off_investigation(reach: &Reach<'_>, run: &Row, ws: &Row) -> anyhow::Result<()> {
    let db = reach.db;
    let workstream_id = text(ws, "id");
    let handoff = Handoff {
        task_id: text(ws, "project_task_id"),
        trigger: "investigation".into(),
        repo_id: None,
        objective: None,
        judged: false,
        closed: "closed after its investigation".into(),
        title: "Start the engineering run".into(),
    };
    let message = match hand_off(reach, run, &workstream_id, "system:investigation", &handoff).await? {
        Err(error) => format!("The investigation is on the ticket, but the engineering run could not start: {error}"),
        Ok(_) => "The investigation is on the ticket. The engineering run starts from it.".to_string(),
    };
    say(db, run, &workstream_id, &message).await
}

fn surface_from_paths(paths: &[String]) -> String {
    let Some(first) = paths.iter().map(|path| js::trim(path)).find(|path| !path.is_empty()) else { return "the changed surface".into() };
    let normalized = first.replace('\\', "/");
    let parts: Vec<&str> = normalized.split('/').filter(|part| !part.is_empty()).collect();
    let directory = parts[..parts.len().saturating_sub(1)].join("/");
    if directory.is_empty() {
        "the changed surface".into()
    } else {
        format!("the surface changed in {directory}")
    }
}

async fn capture_run_screenshot(hub: &WorkerHub, reach: &Reach<'_>, run: &Row, changed_paths: Option<&[String]>) -> anyhow::Result<()> {
    let db = reach.db;
    let Some(changed) = changed_paths.filter(|paths| !paths.is_empty()) else { return Ok(()) };
    let visual: Vec<String> = changed.iter().filter(|path| is_visual_path(path)).cloned().collect();
    if visual.is_empty() {
        return Ok(());
    }
    let run_id = text(run, "id");
    let workstream_id = text(run, "workstream_id");
    let published: i64 = sqlx::query_scalar("select count(*) from events where run_id = $1 and type = 'agent.image'").bind(&run_id).fetch_one(db).await?;
    if published > 0 {
        return Ok(());
    }
    let configuration: Option<Value> = sqlx::query_scalar("select p.configuration from workstreams w join projects p on p.id = w.project_id where w.id = $1")
        .bind(&workstream_id)
        .fetch_optional(db)
        .await?
        .flatten();
    let playbook = project_playbook(&Value::Object(effective_configuration(db, &configuration.unwrap_or(Value::Null)).await?));
    let mut attempts: Vec<(&str, String)> = Vec::new();
    if let Some(command) = playbook.get("capture") {
        attempts.push(("project capture command", command.clone()));
    }
    if let Some(command) = playbook.get("captureFallback") {
        attempts.push(("fixture/render fallback", command.clone()));
    }
    let surface = playbook.get("captureSurface").cloned().unwrap_or_else(|| surface_from_paths(&visual));
    let route = playbook.get("captureRoute").cloned().unwrap_or_default();
    let checkout = run.get("worktree_path").and_then(Value::as_str).filter(|path| !path.is_empty()).map(str::to_string).unwrap_or_else(|| home_path(reach.data_dir, &workstream_id).to_string_lossy().into_owned());
    let progress = |message: String| {
        let (db, workstream_id, run_id) = (db, workstream_id.clone(), run_id.clone());
        async move { append(db, &workstream_id, &[("run.progress", json!({ "runId": run_id, "message": message }))], "system").await }
    };
    if !attempts.is_empty() {
        progress("Capturing the visual result".into()).await?;
    }
    let mut failures: Vec<String> = Vec::new();
    for (label, command) in &attempts {
        let result = hub
            .exec_in_workspace(ExecRequest {
                runtime_id: run.get("runtime_id").and_then(Value::as_str),
                workstream_id: &workstream_id,
                action: "capture",
                command,
                workspace: Some(&checkout),
                workspace_on_runtime: false,
                route: Some(&route),
                timeout_ms: AUTO_CAPTURE_TIMEOUT_MS,
                checkout: None,
                on_progress: None,
            })
            .await;
        if !result.ok {
            let output = result.output.unwrap_or_default();
            let lines: Vec<&str> = js::trim(&output).split('\n').filter(|line| !line.is_empty()).collect();
            let tail = lines[lines.len().saturating_sub(3)..].join(" ");
            let words: Vec<&str> = [result.detail.as_str(), tail.as_str()].into_iter().filter(|part| !part.is_empty()).collect();
            failures.push(format!("{label}: {}", words.join(" ")));
            continue;
        }
        let Some(shot) = result.screenshot.filter(|shot| js::truthy(shot.get("data"))) else {
            failures.push(format!("{label}: finished without writing a PNG"));
            continue;
        };
        let data = js::to_string(shot.get("data")).unwrap_or_default();
        let bytes = base64::engine::general_purpose::STANDARD.decode(data.as_bytes()).unwrap_or_default();
        if let Some(problem) = crate::domain::png_evidence::png_problem(&bytes) {
            failures.push(format!("{label}: {problem}"));
            continue;
        }
        if let Some(blank) = crate::domain::png_evidence::blank_png_reason(&bytes) {
            failures.push(format!("{label}: {blank}"));
            continue;
        }
        let (width, height) = crate::domain::png_evidence::png_size(&bytes).unwrap_or_default();
        let viewport = format!("{width}×{height}");
        let caption = screenshot_caption(&[&surface, &viewport, label]);
        let field = |key: &str, fallback: &str| shot.get(key).filter(|value| js::truthy(Some(value))).and_then(|value| js::to_string(Some(value))).unwrap_or_else(|| fallback.into());
        let input = ImageInput {
            name: Some(field("name", "screenshot.png")),
            mime_type: Some(field("mimeType", "image/png")),
            data: Some(data),
            caption: Some(caption),
            source: Some("run".into()),
        };
        match publish_run_image(db, reach.data_dir, &run_id, &workstream_id, &input).await? {
            Ok(_) => {
                progress(format!("Captured {surface} at {width}×{height} ({label})")).await?;
                return Ok(());
            }
            Err(refusal) => failures.push(format!("{label}: could not publish ({})", refusal.error)),
        }
    }
    let reported: Option<i32> = sqlx::query_scalar("select 1 from events where run_id = $1 and type = 'agent.image.missing' limit 1").bind(&run_id).fetch_optional(db).await?;
    if reported.is_some() {
        return Ok(());
    }
    let has_fallback = playbook.contains_key("captureFallback");
    let tried: Vec<String> = failures.iter().map(|failure| js::slice(js::trim(&WHITESPACE.replace_all(failure, " ")), 0, 150)).collect();
    let tried = if !tried.is_empty() {
        tried.join("; ")
    } else if has_fallback {
        "no capture command ran".into()
    } else {
        "the project playbook has no capture command".into()
    };
    let fallback = if has_fallback { "" } else { " No fixture/render fallback is configured." };
    let note = js::slice(js::trim(&format!("{tried}.{fallback}")), 0, MAX_CAPTURE_NOTE);
    append(
        db,
        &workstream_id,
        &[
            ("agent.image.missing", json!({ "runId": run_id, "reason": note })),
            ("run.progress", json!({ "runId": run_id, "message": format!("No screenshot attached: {note}") })),
        ],
        "system",
    )
    .await?;
    Ok(())
}

static WHITESPACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\s+").expect("static pattern"));

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_forge_credential_is_told_apart() {
        assert!(forge_refused("remote: Repository not found.\nfatal: repository 'x' not found"));
        assert!(forge_refused("fatal: Authentication failed for 'https://x'"));
        assert!(!forge_refused("error: failed to push some refs"));
    }

    #[test]
    fn a_caption_names_the_changed_directory() {
        assert_eq!(surface_from_paths(&["apps/web/src/page.tsx".into()]), "the surface changed in apps/web/src");
        assert_eq!(surface_from_paths(&["page.tsx".into()]), "the changed surface");
        assert_eq!(surface_from_paths(&[" ".into()]), "the changed surface");
    }

    #[test]
    fn a_forge_report_takes_nothing_on_trust() {
        let report = forge_report(&json!({ "headSha": " abc ", "diffStat": { "files": "2", "additions": -1, "deletions": 3.7 }, "changedPaths": ["a", 1], "mergesCleanly": "yes" }));
        assert_eq!(report.head_sha.as_deref(), Some("abc"));
        let stat = report.diff_stat.unwrap();
        assert_eq!((stat.files, stat.additions, stat.deletions), (2, 0, 3));
        assert_eq!(report.changed_paths, Some(vec!["a".to_string()]));
        assert_eq!(report.merges_cleanly, None);
    }
}
