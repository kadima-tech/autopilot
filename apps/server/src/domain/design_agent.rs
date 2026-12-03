//! Design stage turns with `AUTOPILOT_WORKER_HUB=rust` and
//! `AUTOPILOT_PLUGIN_HOST=rust`: the grant, the fence of every lease message,
//! the events, the completion, expiry and the recovery at boot. Port of
//! `DesignAgentService` (`lease`, `handle`, `fail`, `expireTurns`, `recover`)
//! in `apps/api/src/domain/design-agent.ts`, over the `chat_turns` rows
//! (`turn_store.rs`). Dispatch counts these turns' slots from the rows; a
//! completion records what it means for the review through the stage engine
//! (`design_stage.rs`). See "A design turn's lifecycle" in `docs/server.md`.

use std::collections::HashSet;
use std::path::Path;

use anyhow::Result;
use autopilot_contracts::chat::{ChatSurface, CHAT_AGENT_STREAM_TYPES};
use autopilot_contracts::stream::{chat_hint, StreamHintKind};
use autopilot_contracts::views::{project_harness_account, project_harness_policy};
use autopilot_contracts::worker_protocol::{lease_chat, LeaseChatOptions};
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool};

use crate::domain::app_settings::effective_configuration;
use crate::domain::attachments::{attachment_payloads, attachment_refs_before_turn, attachment_refs_for_turn};
use crate::domain::credential_broker::{issue_turn_broker_capability, resolve_billing, ResolveBillingInput};
use crate::domain::design_artifact_errors::parse_harness_questions;
use crate::domain::design_grounding::{deliver_design_grounding, normalize_design_grounding};
use crate::domain::design_stage::{design_changed, record_design_questions, run_design_stage, Execution, StageRequest};
use autopilot_contracts::design_review::DesignStage;
use crate::domain::harness_credentials::lease_credential_for;
use crate::domain::harness_profiles::profile_payload;
use crate::domain::harness_resolver::{check_harness_access_for, DESIGN_ACCESS};
use crate::domain::ids::new_id;
use crate::domain::lease_fence::Fence;
use crate::domain::project_playbook::{playbook_prompt, project_playbook};
use crate::domain::store::append_chat;
use crate::domain::tools::TOOL_APPROVAL_PATH;
use crate::domain::turn_store::{self, claim_turn, fence_turn, finish_turn, note_waiting, Finish, TurnRow};
use crate::domain::worker_hub::WorkerHub;
use crate::stream::{publish, publish_hint};

pub const DESIGN: &str = "design";
/// Cap on earlier-turn images re-sent with a design turn, newest kept.
const MAX_EARLIER_IMAGES: usize = 8;
/// What `appendChat` records as the actor when none is given.
const CHAT_ACTOR: &str = "local-user";
const RESTARTED: &str = "The platform restarted during this design stage. Run another iteration to continue.";
const STOPPED_RESPONDING: &str = "The design runtime stopped responding. Run another iteration to continue.";

/// Where a design lease puts its scratch workspace and reaches its tools.
pub struct DesignLeaseContext<'a> {
    pub data_dir: &'a Path,
    pub public_url: &'a str,
}

fn text(row: &TurnRow, key: &str) -> String {
    row.get(key).and_then(Value::as_str).unwrap_or_default().to_string()
}

/// `JSON.parse` of a column read back as text, else the value.
fn object(value: Option<&Value>) -> Value {
    match value {
        Some(value) if !value.is_null() => crate::db::stored_json(value),
        _ => json!({}),
    }
}

/// `changed`: the design studio and the board re-read.
async fn changed(conn: &mut PgConnection) -> sqlx::Result<()> {
    publish_hint(conn, StreamHintKind::Design).await?;
    publish_hint(conn, StreamHintKind::Board).await
}

/// `fail`: end the turn and block its review with the reason.
pub async fn fail(conn: &mut PgConnection, turn_id: &str, reason: &str) -> Result<()> {
    let ended = finish_turn(conn, turn_id, &Finish { status: "failed", error: Some(reason), summary: None, progress: None }).await?;
    if let Some(turn) = ended {
        sqlx::query("update design_reviews set status = 'blocked', last_error = $2, updated_at = now() where id = $1")
            .bind(text(&turn, "chat_id"))
            .bind(reason)
            .execute(&mut *conn)
            .await?;
    }
    changed(conn).await?;
    Ok(())
}

async fn fail_now(db: &PgPool, turn_id: &str, reason: &str) -> Result<()> {
    let mut tx = db.begin().await?;
    fail(&mut tx, turn_id, reason).await?;
    tx.commit().await?;
    Ok(())
}

/// `lease`: the oldest queued design turn this runtime's harnesses run, as
/// the lease frame to send, or `None`. A turn whose account this runtime
/// cannot open waits for one that can; one that cannot run at all fails.
pub async fn lease(db: &PgPool, context: &DesignLeaseContext<'_>, runtime_id: &str, adapters: &[Value]) -> Result<Option<Value>> {
    let queued = turn_store::queued_turns(db, DESIGN, 30).await?;
    if queued.is_empty() {
        return Ok(None);
    }
    let jobs: Vec<Value> = sqlx::query_scalar(
        "select to_jsonb(x) from (
           select t.*, t.chat_id as review_id, t.adapter as harness, t.data->>'stage' as stage, t.data->'request' as request,
                  r.project_id, r.grounding, pt.status as ticket_status
             from chat_turns t
             join design_reviews r on r.id = t.chat_id
             left join project_tasks pt on pt.id = r.project_task_id
            where t.id = any($1) order by t.created_at, t.id) x",
    )
    .bind(&queued)
    .fetch_all(db)
    .await?;
    for job in jobs {
        let Value::Object(job) = job else { continue };
        let harness = text(&job, "harness");
        if !adapters.iter().any(|adapter| adapter.as_str() == Some(harness.as_str())) {
            continue;
        }
        let turn_id = text(&job, "id");
        if matches!(job.get("ticket_status").and_then(Value::as_str), Some("cancelled" | "done")) {
            fail_now(db, &turn_id, "The design ticket was closed before this stage started.").await?;
            continue;
        }
        if let Some(lease) = claim(db, context, runtime_id, &job, &harness, &turn_id).await? {
            return Ok(Some(lease));
        }
    }
    Ok(None)
}

/// One candidate: its account, the claim and the frame.
async fn claim(db: &PgPool, context: &DesignLeaseContext<'_>, runtime_id: &str, job: &TurnRow, harness: &str, turn_id: &str) -> Result<Option<Value>> {
    let review_id = text(job, "review_id");
    let stored: Option<Option<Value>> =
        sqlx::query_scalar("select configuration from projects where id = $1").bind(text(job, "project_id")).fetch_optional(db).await?;
    let configuration = Value::Object(effective_configuration(db, &stored.flatten().unwrap_or(Value::Null)).await?);
    let policy = project_harness_policy(&configuration);
    let profile_id = job.get("profile_id").and_then(Value::as_str).filter(|id| !id.is_empty()).map(str::to_string);
    let profile_id = profile_id.or_else(|| project_harness_account(&policy, harness).map(str::to_string));
    let accounts = crate::domain::accounts::configured(db).await?;
    let account = match check_harness_access_for(&DESIGN_ACCESS, db, &policy, harness, profile_id.as_deref(), &accounts).await? {
        Ok(account) => account,
        Err(error) => {
            fail_now(db, turn_id, &error).await?;
            return Ok(None);
        }
    };
    let profile_id = account.profile_id;
    let profile = match &profile_id {
        Some(id) => profile_payload(db, id).await?,
        None => None,
    };
    let delivered = lease_credential_for(db, runtime_id, profile_id.as_deref()).await?;
    if !delivered.ok {
        let reason = format!("Waiting for a computer that can open this account's credential ({}).", delivered.error.unwrap_or_default());
        let mut tx = db.begin().await?;
        if note_waiting(&mut *tx, turn_id, &reason).await? {
            let mut status = Map::new();
            status.insert("status".into(), json!("queued"));
            status.insert("waiting".into(), json!(reason));
            append_chat(&mut tx, ChatSurface::Design, &review_id, Some(turn_id), "turn.status", &status, CHAT_ACTOR).await?;
        }
        tx.commit().await?;
        return Ok(None);
    }
    let lease_id = new_id("designlease");
    let mut secret = [0u8; 32];
    getrandom::getrandom(&mut secret)?;
    let token: String = secret.iter().map(|byte| format!("{byte:02x}")).collect();
    let Some(epoch) = claim_turn(db, turn_id, runtime_id, &lease_id, Some(&token), Some("Designing…")).await? else { return Ok(None) };
    match grant(db, context, job, &configuration, profile_id.as_deref(), profile, delivered.credential, (&lease_id, epoch, &token)).await {
        Ok(Ok(lease)) => Ok(Some(lease)),
        Ok(Err(refused)) => {
            fail_now(db, turn_id, &refused).await?;
            Ok(None)
        }
        Err(err) => {
            fail_now(db, turn_id, &format!("{err:#}")).await?;
            Ok(None)
        }
    }
}

/// The claimed turn's billing, images and frame.
#[allow(clippy::too_many_arguments)]
async fn grant(
    db: &PgPool,
    context: &DesignLeaseContext<'_>,
    job: &TurnRow,
    configuration: &Value,
    profile_id: Option<&str>,
    profile: Option<Value>,
    credential: Value,
    (lease_id, epoch, token): (&str, i64, &str),
) -> Result<Result<Value, String>> {
    let turn_id = text(job, "id");
    let review_id = text(job, "review_id");
    let harness = text(job, "harness");
    let settings = profile.as_ref().map_or(Value::Null, |profile| profile["settings"].clone());
    let billing_input = ResolveBillingInput { adapter: &harness, profile_id, profile_settings: &settings, project_configuration: configuration };
    let resolved = match resolve_billing(db, &billing_input).await? {
        Ok(resolved) => resolved,
        Err(error) => return Ok(Err(error)),
    };
    let broker = issue_turn_broker_capability(db, &turn_id, &resolved.billing, &resolved.account).await?;
    let mut tx = db.begin().await?;
    changed(&mut tx).await?;
    tx.commit().await?;

    let reviewer_refs = attachment_refs_for_turn(db, DESIGN, &review_id, &turn_id).await?;
    let reviewer_images = attachment_payloads(db, context.data_dir, &ids_of(&reviewer_refs)).await?;
    let reviewer_ids: HashSet<String> = reviewer_images.iter().map(id_of).collect();
    let grounding = job.get("grounding").and_then(normalize_design_grounding);
    let grounded = deliver_design_grounding(db, context.data_dir, grounding.as_ref(), &reviewer_ids).await?;
    let current: HashSet<String> = reviewer_images.iter().chain(&grounded.images).map(id_of).collect();
    let earlier: Vec<Value> =
        attachment_refs_before_turn(db, DESIGN, &review_id, &turn_id).await?.into_iter().filter(|reference| !current.contains(&id_of(reference))).collect();
    let earlier = &earlier[earlier.len().saturating_sub(MAX_EARLIER_IMAGES)..];
    let earlier_images = attachment_payloads(db, context.data_dir, &ids_of(earlier)).await?;
    let earlier_note = if earlier_images.is_empty() {
        String::new()
    } else {
        let names: Vec<String> = earlier_images.iter().map(|image| format!("\"{}\"", image["name"].as_str().unwrap_or_default())).collect();
        format!("\nImages the reviewer attached earlier in this conversation (still relevant to their feedback): {}.", names.join(", "))
    };
    let attachments: Vec<Value> = reviewer_images.into_iter().chain(earlier_images).chain(grounded.images).collect();

    let request = object(job.get("request"));
    let objective = match request.get("objective") {
        Some(Value::String(objective)) => objective.clone(),
        other => autopilot_contracts::js::to_string(other).unwrap_or_else(|| "undefined".into()),
    };
    let playbook = playbook_prompt(&project_playbook(configuration), &Map::new());
    let stage = job.get("stage").and_then(Value::as_str).unwrap_or("null");
    let billing = resolved.billing;
    let mut lease = json!({
        "type": "lease",
        "purpose": "design",
        "chat": serde_json::to_value(lease_chat(ChatSurface::Design, &LeaseChatOptions::default()))?,
        "runId": turn_id,
        "workstreamId": review_id,
        "leaseId": lease_id,
        "epoch": epoch,
        "adapter": harness,
        "model": autopilot_contracts::js::to_string(request.get("model")).unwrap_or_default(),
        "profile": profile.unwrap_or(Value::Null),
        "credential": if billing["mode"] == "subscription" { Value::Null } else { credential },
        "billing": billing,
    });
    if let Some(broker) = broker {
        lease["broker"] = broker;
    }
    lease["resumeSessionId"] = Value::Null;
    lease["tools"] = json!({
        "openChangeUrl": null,
        "imageUrl": "",
        "approvalUrl": format!("{}{TOOL_APPROVAL_PATH}", context.public_url),
        "token": token,
    });
    lease["task"] = json!({
        "title": format!("Design: {stage}"),
        "objective": format!("{objective}\n{}{earlier_note}{playbook}", grounded.note),
        "risk": "low",
        "attachments": attachments,
    });
    lease["workspace"] = json!({
        "path": context.data_dir.join("design").join(&review_id).join(&turn_id).display().to_string(),
        "branch": "",
        "baseBranch": "",
        "baseRef": "",
        "repoPath": "",
    });
    Ok(Ok(lease))
}

fn id_of(value: &Value) -> String {
    value["id"].as_str().unwrap_or_default().to_string()
}

fn ids_of(values: &[Value]) -> Vec<String> {
    values.iter().map(id_of).collect()
}

/// Announce a granted design turn's chat, as the hub's `announceLease` did.
pub async fn announce_lease(db: &PgPool, lease: &Value) -> Result<()> {
    let mut conn = db.acquire().await?;
    publish(&mut conn, &chat_hint(DESIGN, lease["workstreamId"].as_str().unwrap_or_default())).await?;
    Ok(())
}

/// A heartbeat or an event, fenced; `false` when it was stale.
pub async fn on_message(db: &PgPool, runtime_id: &str, message: &Value) -> Result<bool> {
    let mut tx = db.begin().await?;
    let Some(turn) = fence_turn(&mut tx, DESIGN, runtime_id, &Fence::of(message)).await? else { return Ok(false) };
    if let Some(event) = message.get("event") {
        let kind = event.get("type").and_then(Value::as_str).unwrap_or_default();
        let payload = object(event.get("payload"));
        let turn_id = text(&turn, "id");
        if CHAT_AGENT_STREAM_TYPES.contains(&kind) {
            let map = payload.as_object().cloned().unwrap_or_default();
            append_chat(&mut tx, ChatSurface::Design, &text(&turn, "chat_id"), Some(&turn_id), kind, &map, CHAT_ACTOR).await?;
        }
        if let ("run.progress", Some(progress)) = (kind, payload.get("message").and_then(Value::as_str)) {
            sqlx::query("update chat_turns set progress = $2 where id = $1")
                .bind(&turn_id)
                .bind(autopilot_contracts::js::slice(progress, 0, 500))
                .execute(&mut *tx)
                .await?;
        }
    }
    tx.commit().await?;
    Ok(true)
}

/// `handle` for a completion: `None` when its fence was stale, else the
/// review whose turn ended. The questions it asks or the artifact it wrote
/// are recorded (`run_design_stage`), and a Critique that needs no gate
/// continues with Directions. The turn's row stays locked by the fence until
/// the turn is finished, so a stop or an expiry meanwhile waits for it.
pub async fn complete(db: &PgPool, data_dir: &Path, runtime_id: &str, message: &Value) -> Result<Option<String>> {
    let mut tx = db.begin().await?;
    let Some(turn) = fence_turn(&mut tx, DESIGN, runtime_id, &Fence::of(message)).await? else { return Ok(None) };
    let turn_id = text(&turn, "id");
    let review_id = text(&turn, "chat_id");
    let data = object(turn.get("data"));
    let stage = data["stage"].as_str().and_then(|stage| DesignStage::ALL.iter().copied().find(|own| own.as_str() == stage));
    let request = object(data.get("request"));
    let mut continuation = false;
    if message.get("status").and_then(Value::as_str) != Some("completed") {
        let reason = message.get("error").and_then(Value::as_str).unwrap_or("The design agent stopped before producing an artifact.");
        fail(&mut tx, &turn_id, reason).await?;
    } else {
        let output = message.get("output").filter(|output| !output.is_null()).or_else(|| message.get("artifact"));
        match parse_harness_questions(output, message.get("summary").and_then(Value::as_str)) {
            Err(reason) => fail(&mut tx, &turn_id, &reason).await?,
            Ok(Some(questions)) => record_design_questions(&mut tx, &turn_id, &review_id, &questions).await?,
            Ok(None) => match output.filter(|output| !output.is_null()) {
                None => {
                    fail(&mut tx, &turn_id, "The design agent stopped without writing design-artifact.json or asking a question. Reply to run the stage again.").await?;
                }
                Some(artifact) => {
                    let mut payload = StageRequest {
                        review_id: review_id.clone(),
                        stage,
                        harness: Some(text(&turn, "adapter")),
                        notes: autopilot_contracts::js::to_string(data.get("notes")).unwrap_or_default(),
                        ..StageRequest::default()
                    };
                    payload.profile_id = request["profileId"].as_str().filter(|id| !id.is_empty()).map(str::to_string);
                    payload.model = request["model"].as_str().filter(|model| !model.is_empty()).map(str::to_string);
                    let execution = Execution::Artifact { artifact, expected_version: request["expectedVersion"].as_i64() };
                    match run_design_stage(db, payload, execution).await? {
                        Err(reason) => fail(&mut tx, &turn_id, &reason).await?,
                        Ok(outcome) => {
                            finish_turn(&mut tx, &turn_id, &Finish { status: "completed", error: None, summary: None, progress: Some("Output ready") }).await?;
                            let awaiting = outcome.review.as_ref().is_some_and(|review| !review["awaitingGate"].is_null());
                            continuation = stage == Some(DesignStage::Critique) && !awaiting;
                        }
                    }
                }
            },
        }
    }
    tx.commit().await?;
    if continuation {
        let execution = Execution::Enqueue { collector: None, data_dir };
        run_design_stage(db, StageRequest::new(&review_id, DesignStage::Directions), execution).await?.ok();
    }
    design_changed(db).await?;
    Ok(Some(review_id))
}

/// A design turn whose lease ran out: the runtime whose slot it freed and its review.
pub struct Ended {
    pub runtime_id: Option<String>,
    pub review_id: String,
}

/// `expireTurns`: fail every running design turn whose lease ran out.
pub async fn expire(db: &PgPool) -> Result<Vec<Ended>> {
    let mut ended = Vec::new();
    for turn in turn_store::expired_turns(db, DESIGN).await? {
        fail_now(db, &turn.id, STOPPED_RESPONDING).await?;
        ended.push(Ended { runtime_id: turn.runtime_id, review_id: turn.chat_id });
    }
    Ok(ended)
}

/// `recover`: at boot no worker can still be running a design turn this process leased.
pub async fn recover(db: &PgPool) -> Result<usize> {
    let running = turn_store::running_turns(db, DESIGN).await?;
    for turn in &running {
        fail_now(db, &turn.id, RESTARTED).await?;
    }
    Ok(running.len())
}

/// `chat.stop` on a design review: the engine's `stop` with the design
/// handler's `cancelTurn`. The review stays where it was so the next message
/// can continue it. `Ok(Err)` is the engine's refusal.
pub async fn stop(db: &PgPool, hub: &WorkerHub, review_id: &str) -> Result<Result<Value, String>> {
    let exists: Option<String> = sqlx::query_scalar("select id from design_reviews where id = $1").bind(review_id).fetch_optional(db).await?;
    if exists.is_none() {
        return Ok(Err("Unknown design review".into()));
    }
    let active: Option<String> = sqlx::query_scalar(
        "select id from chat_turns_all where surface = 'design' and chat_id = $1
            and status in ('queued','leased','running','pending_approval') order by created_at desc, id desc limit 1",
    )
    .bind(review_id)
    .fetch_optional(db)
    .await?;
    let Some(turn_id) = active else { return Ok(Ok(json!({ "stopped": false }))) };
    let mut tx = db.begin().await?;
    let ended = finish_turn(&mut tx, &turn_id, &Finish { status: "cancelled", error: Some("Stopped by user"), summary: None, progress: None }).await?;
    if ended.is_some() {
        changed(&mut tx).await?;
    }
    publish(&mut tx, &chat_hint(DESIGN, review_id)).await?;
    tx.commit().await?;
    if let Some(runtime_id) = ended.as_ref().and_then(|turn| turn.get("runtime_id")).and_then(Value::as_str) {
        hub.cancel_turn(runtime_id, &turn_id);
    }
    hub.wake();
    Ok(Ok(json!({ "stopped": true, "turnId": turn_id })))
}
