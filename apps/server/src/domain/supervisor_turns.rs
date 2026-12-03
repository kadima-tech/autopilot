//! The supervisor surface's turns with `AUTOPILOT_WORKER_HUB=rust` and
//! `AUTOPILOT_PLUGIN_HOST=rust`: the Head of Product's and the voice agent's.
//! Sending (the request key is the chat engine's, `chat_engine.rs`), queuing
//! a turn, answering without an agent, routing an instruction to a PM, the
//! grant, the lease messages, the completion, a stop, expiry, recovery at
//! boot and the turn that reads a PM's reply. Port of `SupervisorService`
//! (`enqueue`, `existing`, `delegate`, `stop`) and `SupervisorAgent`
//! (`apps/api/src/domain/supervisor.ts`, `supervisor-agent.ts`).
//!
//! A voice message's fast tiers stay in the TypeScript API (`voice.answer`
//! over the link, `VoiceService.serverAnswer`), with the services their
//! actions call; so do the voice tools, which a turn granted here calls with
//! its token. The TypeScript copy keeps running the surface with either
//! switch at `typescript`.

use anyhow::{anyhow, Result};
use autopilot_contracts::agent_threads::AGENT_REPLY_EVENT;
use autopilot_contracts::chat::ChatSurface;
use autopilot_contracts::harnesses::harness_fallback_order;
use autopilot_contracts::js;
use autopilot_contracts::supervisor::{supervisor_status_text, SupervisorOverview, SUPERVISOR_ID};
use autopilot_contracts::tools::LeaseToolGrant;
use autopilot_contracts::views::{project_harness_account, project_harness_policy};
use autopilot_contracts::voice::VOICE_CHAT_ID;
use autopilot_contracts::worker_protocol::{lease_chat, LeaseChatOptions};
use axum::http::StatusCode;
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool};

use crate::db::stored_json;
use crate::domain::app_settings::{effective_configuration, load_app_settings};
use crate::domain::chat::ChatError;
use crate::domain::chat_engine::{self, Outgoing};
use crate::domain::credential_broker::{issue_turn_broker_capability, resolve_billing, ResolveBillingInput};
use crate::domain::harness_credentials::lease_credential_for;
use crate::domain::harness_resolver::{check_planning_access, harness_availability, resolve_planning_harness, HarnessAccounts, PlanningHarnessRequest};
use crate::domain::ids::new_id;
use crate::domain::lease_fence::Fence;
use crate::domain::planning_turns::{Handled, Slot};
use crate::domain::turn_store::{self, id, text, Finish, TurnRow as Row};
use crate::domain::worker_hub::WorkerHub;
use crate::domain::{accounts, agent_stream, agent_threads, store, supervisor, voice};

pub const SUPERVISOR: &str = "supervisor";
pub const BUSY: &str = "The supervisor is routing your message.";
const STOPPED: &str = "Stopped by user";
const RECOVERED: &str = "The platform restarted while the supervisor was responding. Ask again.";
const EXPIRED: &str = "Supervisor runtime stopped heartbeating. Ask again.";
const NO_AGENT: &str = "No usable supervisor agent is available. Showing the sourced portfolio report instead.";
const ACCESS_CHANGED_QUEUED: &str = "Project access changed while this question was queued. Ask again.";
const ACCESS_CHANGED_ANSWER: &str = "Project access changed while this answer was prepared. Ask again for a current report.";
/// `HEAD_OF_PRODUCT_REQUEST_PREFIX`: what makes an instruction to a PM the Head of Product's.
const HEAD_OF_PRODUCT_REQUEST_PREFIX: &str = "supervisor:";

fn refused(status: StatusCode, message: impl Into<String>) -> anyhow::Error {
    anyhow::Error::new(ChatError::new(status, message))
}

/// `supervisorBusyMessage`.
fn still_responding(voice: bool) -> String {
    format!("{} is still responding. Wait or stop this turn before sending.", if voice { "The voice agent" } else { "The Head of Product" })
}

fn project_ids(overview: &Value) -> Vec<String> {
    overview["projects"].as_array().into_iter().flatten().filter_map(|project| project["id"].as_str().map(str::to_string)).collect()
}

fn data_of(turn: &Row) -> Value {
    turn.get("data").map(stored_json).filter(Value::is_object).unwrap_or_else(|| json!({}))
}

async fn append(tx: &mut PgConnection, chat_id: &str, turn_id: Option<&str>, kind: &str, payload: Value) -> Result<()> {
    let payload = payload.as_object().cloned().unwrap_or_default();
    store::append_chat(tx, ChatSurface::Supervisor, chat_id, turn_id, kind, &payload, "local-user").await?;
    Ok(())
}

/// `SupervisorAgent.event`: a row in the turn's chat, scoped to the projects the turn reads.
async fn event(db: &PgPool, turn_id: &str, kind: &str, mut payload: Value) -> Result<()> {
    let turn = turn_store::row(db, "select chat_id, data from chat_turns where id=$1 and surface='supervisor'", turn_id).await?;
    let chat_id = turn.as_ref().and_then(|turn| text(turn, "chat_id")).unwrap_or_else(|| SUPERVISOR_ID.to_string());
    let scope = turn.as_ref().map(data_of).and_then(|data| data.get("projectIds").cloned()).unwrap_or_else(|| json!([]));
    payload["projectIds"] = scope;
    let mut tx = db.begin().await?;
    append(&mut tx, &chat_id, Some(turn_id), kind, payload).await?;
    tx.commit().await?;
    Ok(())
}

/* Sending */

/// `SupervisorService.existing`: what a request key already produced.
pub async fn existing(db: &PgPool, chat_id: &str, request_key: &str) -> Result<Option<Value>> {
    let turn: Option<String> = sqlx::query_scalar("select id from chat_turns where surface='supervisor' and chat_id=$1 and request_key=$2")
        .bind(chat_id)
        .bind(request_key)
        .fetch_optional(db)
        .await?;
    if let Some(turn) = turn {
        return Ok(Some(json!({ "turnId": turn })));
    }
    let receipt: Option<Value> = sqlx::query_scalar(
        "select payload from events where chat_surface='supervisor' and chat_id=$1
           and type='supervisor.receipt' and payload->>'requestKey'=$2 order by seq limit 1",
    )
    .bind(chat_id)
    .bind(request_key)
    .fetch_optional(db)
    .await?;
    Ok(receipt.map(|payload| stored_json(&payload)).and_then(|payload| payload.get("result").cloned()).filter(|result| !result.is_null()))
}

/// `SupervisorService.enqueue`: a voice message's fast tiers first, then the
/// agent's turn; without an agent, or for an instruction to one project's
/// PM, the answer is written here at once.
pub async fn enqueue(hub: &WorkerHub, chat_id: &str, input: &Outgoing) -> Result<Value> {
    let db = hub.db();
    let mut escalated = Map::new();
    if input.supervisor_target.is_none() && chat_id == VOICE_CHAT_ID {
        let fast = hub
            .call_typescript("voice.answer", json!({ "text": input.text, "requestKey": input.request_key, "voice": input.voice.clone().unwrap_or_else(|| json!({ "origin": "user" })) }))
            .await?;
        if let Some(refusal) = fast.get("refused") {
            let status = refusal["status"].as_u64().and_then(|status| StatusCode::from_u16(status as u16).ok()).unwrap_or(StatusCode::BAD_REQUEST);
            return Err(refused(status, refusal["message"].as_str().unwrap_or_default()));
        }
        if fast.get("turnId").is_some() {
            return Ok(fast);
        }
        escalated = fast["escalated"].as_object().cloned().unwrap_or_default();
    }
    let overview = supervisor::overview(db).await?;
    if input.supervisor_target.is_none() {
        if let Some(queued) = queue_agent_turn(hub, chat_id, input, &overview, escalated).await? {
            return Ok(queued);
        }
    }
    let mut result = json!({});
    let mut said = format!("{NO_AGENT}\n\n{}", status_text(&overview));
    let mut delegated = None;
    if let Some((project_id, source_seq)) = &input.supervisor_target {
        let key = input.request_key.clone().unwrap_or_default();
        let routed = delegate(hub, project_id, &input.text, &key, *source_seq, Some(&overview)).await?;
        said = format!(
            "Queued for {} · Project manager. Awaiting PM acknowledgement. The project's condition and approval rules are unchanged. I will show the PM response separately; it does not mean the requested work is complete.",
            routed.project_name
        );
        result = routed.result;
        delegated = Some(routed.payload);
    }
    let provenance = match &delegated {
        Some(payload) => json!([payload["projectId"]]),
        None => json!(project_ids(&overview)),
    };
    let mut user = json!({ "text": input.text, "projectIds": provenance });
    if let Some(origin) = input.voice.as_ref().and_then(|voice| voice.get("origin")) {
        user["origin"] = origin.clone();
    }
    let mut receipt = json!({ "result": result, "projectIds": provenance });
    if let Some(key) = &input.request_key {
        receipt["requestKey"] = json!(key);
    }
    let mut tx = db.begin().await?;
    append(&mut tx, chat_id, None, "user.message", user).await?;
    append(&mut tx, chat_id, None, "agent.message", json!({ "text": said, "projectIds": provenance, "final": true })).await?;
    append(&mut tx, chat_id, None, "supervisor.receipt", receipt).await?;
    if let Some(payload) = delegated {
        append(&mut tx, chat_id, None, "supervisor.delegated", payload).await?;
    }
    tx.commit().await?;
    Ok(result)
}

/// `supervisorStatusText` over the overview read here.
fn status_text(overview: &Value) -> String {
    let mut typed = overview.clone();
    typed["delegations"] = json!([]);
    match serde_json::from_value::<SupervisorOverview>(typed) {
        Ok(overview) => supervisor_status_text(&overview),
        Err(_) => String::new(),
    }
}

/// An instruction routed to one project's PM: the project's name, the PM
/// engine's answer, and the `supervisor.delegated` receipt to record.
pub struct Delegated {
    pub project_name: String,
    pub result: Value,
    pub payload: Value,
}

/// `SupervisorService.delegate`: queue an instruction for one project's PM
/// under a key derived from the request's, so a retry after a crash never
/// queues a second turn.
pub async fn delegate(hub: &WorkerHub, project_id: &str, text: &str, request_key: &str, source_seq: Option<i64>, overview: Option<&Value>) -> Result<Delegated> {
    let db = hub.db();
    let read;
    let overview = match overview {
        Some(overview) => overview,
        None => {
            read = supervisor::overview(db).await?;
            &read
        }
    };
    let project = overview["projects"]
        .as_array()
        .into_iter()
        .flatten()
        .find(|project| project["id"].as_str() == Some(project_id))
        .ok_or_else(|| refused(StatusCode::NOT_FOUND, "Project is no longer available"))?;
    let pm_key = format!("{HEAD_OF_PRODUCT_REQUEST_PREFIX}{request_key}");
    let prior: Option<String> = sqlx::query_scalar(
        "select t.conversation_id from chat_turns t join planning_conversations c on c.id=t.conversation_id
          where t.request_key=$1 and c.project_id=$2 and c.kind='pm'",
    )
    .bind(&pm_key)
    .bind(project_id)
    .fetch_optional(db)
    .await?;
    let mut message = text.to_string();
    let conversation_id = match (prior, source_seq) {
        (Some(prior), _) => prior,
        (None, Some(seq)) => {
            let source = project["reports"].as_array().into_iter().flatten().find(|report| report["seq"].as_i64() == Some(seq));
            let Some(source) = source.filter(|source| source["unresolved"] == json!(true)) else {
                return Err(refused(StatusCode::CONFLICT, "This escalation has changed. Refresh its source report before replying."));
            };
            message = format!(
                "User reply to your escalation (source report {seq}):\n{}\n\n{text}",
                js::to_string(source.pointer("/report/text")).unwrap_or_else(|| "undefined".into())
            );
            source["conversationId"].as_str().unwrap_or_default().to_string()
        }
        (None, None) => agent_threads::ensure_pm_conversation(db, project_id).await?,
    };
    let outgoing = Outgoing { text: message, request_key: Some(pm_key), ..Outgoing::default() };
    // The PM service's own refusals were plain errors in TypeScript: only the engine's 404 and 409 keep their status here.
    let result = Box::pin(chat_engine::send_message(hub, ChatSurface::Planning, &conversation_id, outgoing)).await.map_err(|err| {
        match err.downcast_ref::<ChatError>() {
            Some(refusal) if refusal.status == StatusCode::BAD_REQUEST => anyhow!(refusal.message.clone()),
            _ => err,
        }
    })?;
    let mut payload = json!({ "projectId": project_id, "conversationId": conversation_id });
    if let Some(turn) = result.get("turnId").filter(|turn| !turn.is_null()) {
        payload["turnId"] = turn.clone();
    }
    payload["text"] = json!(text);
    payload["sourceSeq"] = json!(source_seq);
    Ok(Delegated { project_name: project["name"].as_str().unwrap_or_default().to_string(), result, payload })
}

/// `SupervisorAgent.enqueue`: the agent's turn for a message, on the harness
/// the composer chose or the planning routing; `None` when no agent can
/// take it, so the caller answers from the sourced report instead.
async fn queue_agent_turn(hub: &WorkerHub, chat_id: &str, input: &Outgoing, overview: &Value, turn_data: Map<String, Value>) -> Result<Option<Value>> {
    let db = hub.db();
    let voice = chat_id == VOICE_CHAT_ID;
    let runtimes: Vec<(String, Value)> = sqlx::query_as::<_, (String, Option<Value>)>(
        "select name, capabilities from runtimes where status='online' and capabilities->>'supervisorChat'='true'
           and (not $1::boolean or capabilities->>'voiceChat'='true') order by last_seen desc",
    )
    .bind(voice)
    .fetch_all(db)
    .await?
    .into_iter()
    .map(|(name, capabilities)| (name, capabilities.map(|caps| stored_json(&caps)).unwrap_or(Value::Null)))
    .collect();
    let fallback = load_app_settings(db).await?.harness_fallback_order.unwrap_or_else(harness_fallback_order);
    let policy = project_harness_policy(&Value::Object(effective_configuration(db, &json!({})).await?));
    let configured = accounts::configured(db).await?;
    let request = PlanningHarnessRequest { adapter: input.adapter.as_deref(), model: input.model.as_deref(), surface_adapter: None, surface_model: None };
    let resolve = |usable: &HarnessAccounts| resolve_planning_harness(&policy, &request, &harness_availability(&runtimes, usable), &fallback);
    let resolved = match resolve(&accounts::without_rejected(&configured, &accounts::rejected(db).await?)) {
        Ok(resolved) => Ok(resolved),
        Err(_) => resolve(&configured),
    };
    let (adapter, model) = match resolved {
        Ok(resolved) => resolved,
        Err(error) if input.adapter.is_some() => return Err(refused(StatusCode::BAD_REQUEST, error)),
        Err(_) => return Ok(None),
    };
    let profile_id = input.profile_id.clone();
    if let Some(profile) = &profile_id {
        if input.adapter.as_deref() != Some(adapter.as_str()) {
            return Err(refused(StatusCode::BAD_REQUEST, "Choose the harness for this account before sending."));
        }
        if let Err(error) = check_planning_access(db, &policy, &adapter, Some(profile), &configured).await? {
            return Err(refused(StatusCode::BAD_REQUEST, error));
        }
    }
    let turn_id = new_id("sturn");
    let ids = project_ids(overview);
    let mut data = Map::new();
    data.insert("projectIds".into(), json!(ids));
    if let Some(voice) = &input.voice {
        data.insert("voice".into(), voice.clone());
    }
    data.extend(turn_data.clone());
    let mut tx = db.begin().await?;
    let inserted: Option<String> = sqlx::query_scalar(
        "insert into chat_turns(id,surface,chat_id,request_key,adapter,model,profile_id,data)
         values($1,'supervisor',$2,$3,$4,$5,$6,$7::jsonb) on conflict do nothing returning id",
    )
    .bind(&turn_id)
    .bind(chat_id)
    .bind(&input.request_key)
    .bind(&adapter)
    .bind(&model)
    .bind(&profile_id)
    .bind(Value::Object(data))
    .fetch_optional(&mut *tx)
    .await?;
    if inserted.is_none() {
        return Err(refused(StatusCode::CONFLICT, still_responding(voice)));
    }
    let mut user = json!({ "text": input.text, "projectIds": ids });
    if let Some(origin) = input.voice.as_ref().and_then(|voice| voice.get("origin")) {
        user["origin"] = origin.clone();
    }
    append(&mut tx, chat_id, Some(&turn_id), "user.message", user).await?;
    if voice {
        let mut route = json!({ "tier": 2 });
        route.as_object_mut().into_iter().for_each(|map| map.extend(voice::voice_route(&Value::Object(turn_data.clone())).as_object().cloned().unwrap_or_default()));
        route["projectIds"] = json!(ids);
        append(&mut tx, chat_id, Some(&turn_id), "voice.route", route).await?;
    }
    append(&mut tx, chat_id, Some(&turn_id), "turn.status", json!({ "status": "queued", "projectIds": ids })).await?;
    tx.commit().await?;
    Ok(Some(json!({ "turnId": turn_id })))
}

/// `continueWithReplies`: a Head of Product turn for the PMs' replies it has
/// not read, on the harness of its latest turn, unless one is running.
pub async fn continue_with_replies(hub: &WorkerHub, chat_id: &str) -> Result<()> {
    if chat_id != SUPERVISOR_ID {
        return Ok(());
    }
    let db = hub.db();
    let Some(reply) = agent_threads::unread(db, SUPERVISOR, chat_id).await? else { return Ok(()) };
    let latest =
        turn_store::row(db, "select adapter,model,profile_id from chat_turns where surface='supervisor' and chat_id=$1 order by created_at desc, id desc limit 1", chat_id).await?;
    let Some(latest) = latest else { return Ok(()) };
    let ids = project_ids(&supervisor::overview(db).await?);
    let turn_id = new_id("sturn");
    let mut tx = db.begin().await?;
    let inserted: Option<String> = sqlx::query_scalar(
        "insert into chat_turns(id,surface,chat_id,request_key,adapter,model,profile_id,data)
         values($1,'supervisor',$2,$3,$4,$5,$6,$7::jsonb) on conflict do nothing returning id",
    )
    .bind(&turn_id)
    .bind(chat_id)
    .bind(format!("agent-reply:{reply}"))
    .bind(text(&latest, "adapter"))
    .bind(text(&latest, "model").unwrap_or_default())
    .bind(id(&latest, "profile_id"))
    .bind(json!({ "projectIds": ids, "continuation": "agent_reply" }))
    .fetch_optional(&mut *tx)
    .await?;
    if inserted.is_some() {
        append(&mut tx, chat_id, Some(&turn_id), "turn.status", json!({ "status": "queued", "projectIds": ids })).await?;
    }
    tx.commit().await?;
    if inserted.is_some() {
        hub.wake();
    }
    Ok(())
}

/* The grant */

/// `SupervisorAgent.claimNext`: lease the oldest queued supervisor turn
/// this runtime runs. A turn whose account cannot travel here waits for
/// another runtime; one that cannot run at all fails.
pub async fn claim(hub: &WorkerHub, slot: &Slot<'_>) -> Result<Option<Value>> {
    let db = hub.db();
    let capabilities: Option<Value> = sqlx::query_scalar::<_, Option<Value>>("select capabilities from runtimes where id=$1")
        .bind(slot.runtime_id)
        .fetch_optional(db)
        .await?
        .flatten()
        .map(|caps| stored_json(&caps));
    let capabilities = capabilities.unwrap_or(Value::Null);
    if capabilities.get("supervisorChat") != Some(&Value::Bool(true)) {
        return Ok(None);
    }
    for turn in turn_store::queued_turn_rows(db, &[SUPERVISOR], 30).await? {
        let adapter = text(&turn, "adapter").unwrap_or_default();
        if !slot.adapters.iter().any(|offered| offered.as_str() == Some(adapter.as_str())) {
            continue;
        }
        let chat_id = text(&turn, "chat_id").unwrap_or_default();
        let voice = chat_id == VOICE_CHAT_ID;
        if voice && capabilities.get("voiceChat") != Some(&Value::Bool(true)) {
            continue;
        }
        let turn_id = text(&turn, "id").unwrap_or_default();
        let configuration = Value::Object(effective_configuration(db, &json!({})).await?);
        let policy = project_harness_policy(&configuration);
        let configured = accounts::configured(db).await?;
        let account = match id(&turn, "profile_id") {
            Some(profile) => Some(profile),
            None => {
                let pinned = project_harness_account(&policy, &adapter);
                let listed = configured.get(&adapter).cloned().unwrap_or_default();
                accounts::usable_account(pinned, &listed, &accounts::rejected(db).await?)
            }
        };
        let (profile_id, profile) = match check_planning_access(db, &policy, &adapter, account.as_deref(), &configured).await? {
            Ok(found) => found,
            Err(error) => {
                finish(hub, &turn_id, "failed", "", Some(&error)).await?;
                continue;
            }
        };
        let delivered = lease_credential_for(db, slot.runtime_id, profile_id.as_deref()).await?;
        if !delivered.ok {
            let reason = format!("Waiting for a computer that can open this account's credential ({}).", delivered.error.unwrap_or_default());
            if turn_store::note_waiting(db, &turn_id, &reason).await? {
                event(db, &turn_id, "turn.status", json!({ "status": "queued", "waiting": reason })).await?;
            }
            continue;
        }
        let lease_id = new_id("slease");
        let context = hub.run_context().ok_or_else(|| anyhow!("supervisor turns run here only with the plugin host"))?;
        let grants = voice::grants(&context.public_url, &chat_id);
        let token = (!grants.is_empty()).then(|| {
            let mut secret = [0u8; 32];
            getrandom::getrandom(&mut secret).expect("the OS random source is available");
            secret.iter().map(|byte| format!("{byte:02x}")).collect::<String>()
        });
        let Some(epoch) = turn_store::claim_turn(db, &turn_id, slot.runtime_id, &lease_id, token.as_deref(), None).await? else { continue };
        let granted = Granted { turn: &turn, chat_id: &chat_id, lease_id: &lease_id, epoch, token: token.as_deref(), grants };
        let leased = async {
            sqlx::query("update chat_turns set profile_id=$2 where id=$1").bind(&turn_id).bind(&profile_id).execute(db).await?;
            let settings = profile.as_ref().and_then(|profile| profile.get("settings")).cloned().unwrap_or(Value::Null);
            let billing_input = ResolveBillingInput { adapter: &adapter, profile_id: profile_id.as_deref(), profile_settings: &settings, project_configuration: &configuration };
            let resolved = resolve_billing(db, &billing_input).await?.map_err(|error| anyhow!(error))?;
            let broker = issue_turn_broker_capability(db, &turn_id, &resolved.billing, &resolved.account).await?;
            let credential = if resolved.billing["mode"] == "subscription" { Value::Null } else { delivered.credential.clone() };
            lease(hub, &granted, profile.clone(), credential, resolved.billing, broker).await
        };
        match leased.await {
            Ok(lease) => return Ok(Some(lease)),
            Err(err) => {
                finish(hub, &turn_id, "failed", "", Some(&format!("Error: {err}"))).await?;
                return Err(err);
            }
        }
    }
    Ok(None)
}

struct Granted<'a> {
    turn: &'a Row,
    chat_id: &'a str,
    lease_id: &'a str,
    epoch: i64,
    token: Option<&'a str>,
    grants: Vec<Value>,
}

/// The rest of `claimNext` once the turn is claimed: the portfolio and the
/// conversation as they are now, and the lease frame.
async fn lease(hub: &WorkerHub, granted: &Granted<'_>, profile: Option<Value>, credential: Value, billing: Value, broker: Option<Value>) -> Result<Value> {
    let db = hub.db();
    let context = hub.run_context().ok_or_else(|| anyhow!("supervisor turns run here only with the plugin host"))?;
    let turn_id = text(granted.turn, "id").unwrap_or_default();
    let overview = supervisor::overview(db).await?;
    let ids = project_ids(&overview);
    let data = data_of(granted.turn);
    let queued_for: Vec<String> = data["projectIds"].as_array().into_iter().flatten().filter_map(|id| id.as_str().map(str::to_string)).collect();
    if queued_for.iter().any(|id| !ids.contains(id)) {
        return Err(anyhow!(ACCESS_CHANGED_QUEUED));
    }
    agent_threads::mark_read(db, ChatSurface::Supervisor, granted.chat_id).await?;
    let rows: Vec<(String, Option<String>, Option<String>)> = sqlx::query_as(&format!(
        "select type,payload->>'text' as text,payload->>'origin' as origin from events e
          where e.chat_surface='supervisor' and e.chat_id=$1 and e.type in ('user.message','agent.message','{AGENT_REPLY_EVENT}')
            and coalesce(e.payload->>'final','true')<>'false'
            and not exists(select 1 from jsonb_array_elements_text(e.payload->'projectIds') as scope(id) where not (scope.id=any($2::text[])))
          order by e.seq desc limit 80"
    ))
    .bind(granted.chat_id)
    .bind(&ids)
    .fetch_all(db)
    .await?;
    let transcript: Vec<voice::Said> = rows.into_iter().rev().map(|(kind, text, origin)| voice::Said { kind, text, origin }).collect();
    sqlx::query("update chat_turns set data=data||$2::jsonb where id=$1").bind(&turn_id).bind(json!({ "projectIds": ids })).execute(db).await?;
    event(db, &turn_id, "turn.status", json!({ "status": "running" })).await?;

    let tool_grants: Vec<LeaseToolGrant> = granted.grants.iter().filter_map(|grant| serde_json::from_value(grant.clone()).ok()).collect();
    let tools = granted.token.map(|token| json!({ "openChangeUrl": null, "imageUrl": "", "token": token })).unwrap_or(Value::Null);
    let voice_turn = granted.chat_id == VOICE_CHAT_ID && granted.token.is_some();
    let (chat, task) = if voice_turn {
        let options = LeaseChatOptions { voice: true, tool_grants: Some(tool_grants), ..LeaseChatOptions::default() };
        let objective = voice::objective(db, &data, &transcript, &overview).await?;
        (serde_json::to_value(lease_chat(ChatSurface::Supervisor, &options))?, json!({ "title": "Voice", "risk": "low", "objective": objective }))
    } else {
        let options = LeaseChatOptions { tool_grants: (!tool_grants.is_empty()).then_some(tool_grants), ..LeaseChatOptions::default() };
        let said: Vec<Value> = transcript.iter().map(|said| json!({ "type": said.kind, "text": said.text })).collect();
        let mut task = json!({ "title": "Head of Product", "risk": "low", "objective": js::stringify(&json!({ "portfolio": overview, "transcript": said })) });
        if let Some(message) = head_of_product_message(&transcript) {
            task["message"] = json!(message);
        }
        (serde_json::to_value(lease_chat(ChatSurface::Supervisor, &options))?, task)
    };
    let mut lease = json!({
        "type": "lease",
        "purpose": SUPERVISOR,
        "runId": turn_id,
        "workstreamId": granted.chat_id,
        "leaseId": granted.lease_id,
        "epoch": granted.epoch,
        "adapter": granted.turn.get("adapter").cloned().unwrap_or(Value::Null),
        "model": granted.turn.get("model").cloned().unwrap_or(Value::Null),
        "resumeSessionId": null,
        "profile": profile.unwrap_or(Value::Null),
        "credential": credential,
        "billing": billing,
    });
    if let Some(broker) = broker {
        lease["broker"] = broker;
    }
    lease["chat"] = chat;
    lease["tools"] = tools;
    lease["task"] = task;
    lease["workspace"] = json!({
        "path": context.data_dir.join(SUPERVISOR).join(&turn_id).display().to_string(),
        "branch": "", "baseBranch": "", "baseRef": "", "repoPath": "",
    });
    Ok(lease)
}

/// `headOfProductMessage`: the latest message, for the prompt beside the context file.
fn head_of_product_message(transcript: &[voice::Said]) -> Option<String> {
    let latest = transcript.last()?;
    let text = latest.text.as_deref().filter(|text| !text.is_empty())?;
    match latest.kind.as_str() {
        "user.message" => Some(format!("The user's message:\n{text}")),
        AGENT_REPLY_EVENT => Some(format!(
            "A reply to a question you asked (from an agent, not the user):\n{text}\n\nCarry on with what you asked it for, and tell the user what it means for them."
        )),
        _ => None,
    }
}

/* A worker's lease messages */

/// `onHeartbeat`, `onEvent` and `onComplete`, fenced first.
pub async fn handle(hub: &WorkerHub, runtime_id: &str, kind: &str, message: &Value) -> Result<Handled> {
    let db = hub.db();
    let fenced = turn_store::fence_turn(&mut *db.acquire().await?, SUPERVISOR, runtime_id, &Fence::of(message)).await?;
    let Some(turn) = fenced else { return Ok(Handled::Stale) };
    let turn_id = text(&turn, "id").unwrap_or_default();
    let chat_id = text(&turn, "chat_id").unwrap_or_default();
    match kind {
        "complete" => {
            let visible: Vec<String> = sqlx::query_scalar("select id from projects").fetch_all(db).await?;
            let scoped = data_of(&turn)["projectIds"].as_array().cloned().unwrap_or_default();
            if scoped.iter().any(|id| !id.as_str().is_some_and(|id| visible.iter().any(|known| known == id))) {
                finish(hub, &turn_id, "failed", "", Some(ACCESS_CHANGED_ANSWER)).await?;
            } else {
                let status = js::to_string(message.get("status")).unwrap_or_default();
                let summary = js::to_string(message.get("summary")).unwrap_or_default();
                finish(hub, &turn_id, &status, &summary, js::to_string(message.get("error")).as_deref()).await?;
            }
            Ok(Handled::Completed(ChatSurface::Supervisor, chat_id))
        }
        "event" => {
            let event_kind = js::to_string(message.pointer("/event/type")).unwrap_or_default();
            let payload = message.pointer("/event/payload").cloned().unwrap_or(Value::Null);
            if chat_id == VOICE_CHAT_ID && event_kind == "agent.message" {
                if let Some(said) = payload.get("text").and_then(Value::as_str).filter(|text| !text.is_empty()) {
                    event(db, &turn_id, "agent.message", json!({ "text": js::truncate(said, 100000), "final": false })).await?;
                }
            }
            for (row_kind, row) in agent_stream::agent_stream_rows(&event_kind, &payload) {
                event(db, &turn_id, &row_kind, Value::Object(row)).await?;
            }
            Ok(Handled::Continued)
        }
        _ => Ok(Handled::Continued),
    }
}

/* Ending a turn */

/// `SupervisorAgent.finish`: end a turn, say what it answered (or, for a
/// voice turn the user can fix, why it failed), and start the turn for a
/// PM's reply that arrived meanwhile.
pub async fn finish(hub: &WorkerHub, turn_id: &str, status: &str, summary: &str, error: Option<&str>) -> Result<()> {
    let db = hub.db();
    let ending = Finish { status, error, summary: Some(summary).filter(|summary| !summary.is_empty()), progress: None };
    let Some(turn) = turn_store::finish_turn(&mut *db.acquire().await?, turn_id, &ending).await? else { return Ok(()) };
    let chat_id = text(&turn, "chat_id").unwrap_or_default();
    let mut via = None;
    if chat_id == VOICE_CHAT_ID && status != "cancelled" {
        let agent: f64 = sqlx::query_scalar(
            "select (floor(extract(epoch from finished_at) * 1000) - floor(extract(epoch from created_at) * 1000))::float8 from chat_turns where id=$1",
        )
        .bind(turn_id)
        .fetch_one(db)
        .await?;
        let data = data_of(&turn);
        let fast = data.pointer("/timings/fast").and_then(Value::as_f64).unwrap_or(0.0);
        let ms = (fast + agent).round().max(0.0);
        let mut said = json!({ "tier": 2, "ms": ms as i64 });
        if let (Some(said), Some(route)) = (said.as_object_mut(), voice::voice_route(&data).as_object()) {
            said.extend(route.clone());
        }
        sqlx::query("update chat_turns set data=jsonb_set(data,'{timings}',coalesce(data->'timings','{}'::jsonb)||$2::jsonb) where id=$1")
            .bind(turn_id)
            .bind(json!({ "agent": agent as i64, "total": ms as i64 }))
            .execute(db)
            .await?;
        via = Some(said);
    }
    let said = match status {
        "completed" => Some(summary.to_string()).filter(|summary| !summary.is_empty()),
        "failed" if via.is_some() => voice::spoken_turn_failure(&text(&turn, "adapter").unwrap_or_default(), error),
        _ => None,
    };
    if let Some(said) = said {
        let mut payload = json!({ "text": said, "final": true });
        if let Some(via) = &via {
            payload["via"] = via.clone();
        }
        event(db, turn_id, "agent.message", payload).await?;
    }
    event(db, turn_id, "turn.status", json!({ "status": status, "error": error })).await?;
    if let Err(err) = continue_with_replies(hub, &chat_id).await {
        eprintln!("[server] could not start a turn for a reply in supervisor {chat_id}: {err:#}");
    }
    Ok(())
}

/// `SupervisorAgent.cancel`: stop a chat's turn; the turn and the runtime that held it.
pub async fn cancel(hub: &WorkerHub, turn_id: &str) -> Result<Option<(String, Option<String>)>> {
    let runtime: Option<Option<String>> =
        sqlx::query_scalar("select runtime_id from chat_turns where id=$1 and surface='supervisor' and status in ('queued','running')").bind(turn_id).fetch_optional(hub.db()).await?;
    let Some(runtime) = runtime else { return Ok(None) };
    finish(hub, turn_id, "cancelled", "", Some(STOPPED)).await?;
    Ok(Some((turn_id.to_string(), runtime)))
}

/// At boot: end the turns no worker can still be running (`recover`).
pub async fn recover(hub: &WorkerHub) -> Result<usize> {
    let running = turn_store::running_turns(hub.db(), SUPERVISOR).await?;
    for turn in &running {
        finish(hub, &turn.id, "failed", "", Some(RECOVERED)).await?;
    }
    Ok(running.len())
}

/// End the turns whose lease ran out (`expire`): each runtime that freed a slot, and its chat.
pub async fn expire(hub: &WorkerHub) -> Result<Vec<(String, String)>> {
    let mut ended = Vec::new();
    for turn in turn_store::expired_turns(hub.db(), SUPERVISOR).await? {
        finish(hub, &turn.id, "failed", "", Some(EXPIRED)).await?;
        ended.push((turn.runtime_id.unwrap_or_default(), turn.chat_id));
    }
    Ok(ended)
}


#[cfg(test)]
mod tests {
    use super::*;

    fn said(kind: &str, text: &str) -> voice::Said {
        voice::Said { kind: kind.into(), text: Some(text.into()), origin: None }
    }

    #[test]
    fn the_prompt_carries_the_latest_message_or_reply() {
        assert_eq!(head_of_product_message(&[said("user.message", "Hi")]).as_deref(), Some("The user's message:\nHi"));
        assert!(head_of_product_message(&[said(AGENT_REPLY_EVENT, "Done")]).unwrap().starts_with("A reply to a question you asked"));
        assert_eq!(head_of_product_message(&[said("agent.message", "Hello")]), None);
        assert_eq!(head_of_product_message(&[]), None);
    }

    #[test]
    fn the_busy_message_names_the_chat() {
        assert_eq!(still_responding(true), "The voice agent is still responding. Wait or stop this turn before sending.");
        assert_eq!(still_responding(false), "The Head of Product is still responding. Wait or stop this turn before sending.");
    }
}
