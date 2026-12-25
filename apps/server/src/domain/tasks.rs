use crate::plugin_host::TrackerCall;
use autopilot_contracts::commands::TaskCreate;
use autopilot_contracts::harness::empty_harness_model_catalog;
use autopilot_contracts::harnesses::harness_fallback_order;
use autopilot_contracts::js;
use autopilot_contracts::routing::{routing_sample_from_task, RoutingTaskContext};
use autopilot_contracts::stream::StreamHintKind;
use autopilot_contracts::views::{project_allows_harness, project_harness_account, project_harness_policy, ProjectHarnessPolicy, WorkstreamKind};
use serde_json::{json, Map, Value};
use sqlx::{PgConnection, PgPool, Row};

use crate::domain::agent_threads::{self, Investigation};
use crate::domain::app_settings::{effective_configuration, load_app_settings};
use crate::domain::attachments::{insert_attachment, prepare_attachments, with_ticket_images, ImageInput, PreparedAttachment};
use crate::domain::delegations::{self, NewDelegation};
use crate::domain::harness_resolver::{
    check_harness_access, harness_availability, resolve_harness_account, resolve_workstream_harness, HarnessResolution,
    ModelSource,
};
use crate::domain::hosted_commands::Reach;
use crate::domain::ids::new_id;
use crate::domain::jev_routing::{choose_model_with_jev, load_jev_credential, JevChoice, JevChoiceInput};
use crate::domain::model_selection::validate_model_choice;
use crate::domain::routing::{resolve_policy_route, PolicyRoute};
use crate::domain::run_checkpoint::read_run_checkpoint;
use crate::domain::slug::slugify;
use crate::domain::store::append_workstream;
use crate::domain::task_worker::{planning_settings_from, stored_task_worker, task_worker_request, WorkerChoice, WorkerChoiceSource};
use crate::domain::{accounts, applications, approvals, job_needs, owed_messages, owed_starts};
use crate::stream;

const SUPERSEDED_PAUSE_REASON: &str = "Superseded by a later run on this workstream.";
const MAX_AUTO_CONTINUES: i64 = 3;

#[derive(Default)]
pub struct RoutingContext {
    pub project_id: String,
    pub title: String,
    pub objective: String,
    pub prompt: String,
    pub risk: String,
}

pub struct RoutingDecision {
    pub adapter: String,
    pub model: String,
    pub reason: String,
    pub model_reason: String,
    pub mode: &'static str,
    pub routed_by: &'static str,
    pub fallback: bool,
    pub fallback_reason: Option<String>,
    pub harness_fallback: Option<String>,
    pub confidence: Option<f64>,
}

impl RoutingDecision {
    fn via(resolved: &HarnessResolution, model_reason: String, mode: &'static str, routed_by: &'static str) -> RoutingDecision {
        RoutingDecision {
            adapter: resolved.adapter.clone(),
            model: resolved.model.clone(),
            reason: resolved.reason.clone(),
            model_reason,
            mode,
            routed_by,
            fallback: resolved.fell_back.is_some(),
            fallback_reason: resolved.fell_back.clone(),
            harness_fallback: resolved.fell_back.clone(),
            confidence: None,
        }
    }

    fn fell_back(resolved: &HarnessResolution, reason: String) -> RoutingDecision {
        let reason_shown = resolved
            .fell_back
            .iter()
            .cloned()
            .chain([reason.clone()])
            .collect::<Vec<_>>()
            .join(" ");
        RoutingDecision {
            fallback: true,
            fallback_reason: Some(reason_shown),
            ..RoutingDecision::via(resolved, reason, "fallback", "fallback")
        }
    }
}

async fn harness_fallback(db: &PgPool) -> sqlx::Result<Vec<String>> {
    Ok(load_app_settings(db).await?.harness_fallback_order.unwrap_or_else(harness_fallback_order))
}

async fn online_runtimes(db: &PgPool) -> sqlx::Result<Vec<(String, Value)>> {
    let rows = sqlx::query("select name, capabilities from runtimes where status = 'online' order by last_seen desc").fetch_all(db).await?;
    rows.iter()
        .map(|row| Ok((row.try_get::<Option<String>, _>("name")?.unwrap_or_default(), row.try_get::<Option<Value>, _>("capabilities")?.unwrap_or(Value::Null))))
        .collect()
}

pub async fn choose_routing(
    db: &PgPool,
    adapter: Option<&str>,
    model: Option<&str>,
    policy: &ProjectHarnessPolicy,
    context: &RoutingContext,
) -> anyhow::Result<Result<RoutingDecision, String>> {
    let runtimes = online_runtimes(db).await?;
    let availability = harness_availability(&runtimes, &accounts::configured(db).await?);
    let resolved = match resolve_workstream_harness(policy, adapter, model, &availability, &harness_fallback(db).await?) {
        Ok(resolved) => resolved,
        Err(error) => return Ok(Err(error)),
    };
    Ok(Ok(apply_model_routing(db, &resolved, policy, context).await))
}

async fn apply_model_routing(db: &PgPool, resolved: &HarnessResolution, policy: &ProjectHarnessPolicy, context: &RoutingContext) -> RoutingDecision {
    let adapter = resolved.adapter.as_str();
    let requested = resolved.model_source == ModelSource::Request;
    if adapter == "scripted" {
        let reason = "the scripted adapter is deterministic and does not use a model".to_string();
        return RoutingDecision::via(resolved, reason, if requested { "explicit" } else { "off" }, if requested { "explicit" } else { "default" });
    }
    match resolved.model_source {
        ModelSource::Request => return RoutingDecision::via(resolved, "requested model".into(), "explicit", "explicit"),
        ModelSource::Saved => return RoutingDecision::via(resolved, "model saved for this project".into(), "project", "project"),
        ModelSource::Default => {}
    }
    if !policy.auto_route_models {
        let reason = "automatic model routing is off for this project; using the harness default".to_string();
        return RoutingDecision::via(resolved, reason, "off", "off");
    }
    let catalog = resolved
        .catalog
        .clone()
        .unwrap_or_else(|| empty_harness_model_catalog(Some(&format!("No live model list has been reported for \"{adapter}\".")), None));
    let credential = load_jev_credential(db, &context.project_id).await;
    let choice = choose_model_with_jev(&JevChoiceInput {
        credential: credential.as_ref(),
        adapter,
        harness_name: adapter,
        title: &context.title,
        objective: &context.objective,
        prompt: &context.prompt,
        risk: &context.risk,
        models: &catalog.models,
        stale: catalog.stale,
    })
    .await;
    match choice {
        JevChoice::Chosen { model, confidence, reason } => match validate_model_choice(adapter, Some(&model), &catalog) {
            Ok(Some(model)) => RoutingDecision { model, confidence, ..RoutingDecision::via(resolved, reason, "auto", "jev") },
            _ => RoutingDecision::fell_back(resolved, format!("Jev chose a model {adapter} does not currently support; using the harness default.")),
        },
        JevChoice::Failed { reason } => RoutingDecision::fell_back(resolved, reason),
    }
}

fn requires_execution_approval(risk: &str, requested: Option<bool>) -> bool {
    requested == Some(true) || risk == "high" || risk == "critical"
}

async fn request_execution_approval(
    tx: &mut PgConnection,
    workstream_id: &str,
    task_id: &str,
    run_id: &str,
    risk: &str,
    title: &str,
    objective: &str,
) -> sqlx::Result<Value> {
    let approval_id = new_id("apv");
    let scope = json!({ "risk": risk, "objective": objective });
    sqlx::query("insert into approvals (id, workstream_id, task_id, run_id, action, scope, status) values ($1,$2,$3,$4,'execute',$5::jsonb,'pending')")
        .bind(&approval_id)
        .bind(workstream_id)
        .bind(task_id)
        .bind(run_id)
        .bind(&scope)
        .execute(&mut *tx)
        .await?;
    let critical = risk == "critical";
    Ok(json!({
        "approvalId": approval_id,
        "runId": run_id,
        "action": "execute",
        "title": format!("Approve execution: {title}"),
        "detail": if critical { "Production-impacting work requires a human gate." } else { "High-risk task requires a human gate." },
        "severity": if critical { "urgent" } else { "normal" },
        "scope": scope,
    }))
}

async fn row_json(db: &PgPool, table: &str, id: &str) -> sqlx::Result<Option<Map<String, Value>>> {
    let value: Option<Value> = sqlx::query_scalar(&format!("select to_jsonb(t) from {table} t where id = $1")).bind(id).fetch_optional(db).await?;
    Ok(value.and_then(|value| value.as_object().cloned()))
}

fn text(row: &Map<String, Value>, key: &str) -> String {
    js::to_string(row.get(key).filter(|value| !value.is_null())).unwrap_or_default()
}

fn present(value: Option<&str>) -> Option<String> {
    value.map(js::trim).filter(|text| !text.is_empty()).map(str::to_string)
}

pub(crate) async fn repo_for(db: &PgPool, project_id: &str, repo_id: Option<&str>) -> sqlx::Result<Result<Map<String, Value>, String>> {
    let repo: Option<Value> = match repo_id {
        Some(repo_id) => {
            sqlx::query_scalar("select to_jsonb(r) from repos r where id = $1 and project_id = $2").bind(repo_id).bind(project_id).fetch_optional(db).await?
        }
        None => {
            sqlx::query_scalar("select to_jsonb(r) from repos r where project_id = $1 order by sort_order asc, created_at asc limit 1")
                .bind(project_id)
                .fetch_optional(db)
                .await?
        }
    };
    Ok(match (repo.and_then(|repo| repo.as_object().cloned()), repo_id) {
        (Some(repo), _) => Ok(repo),
        (None, Some(_)) => Err("The selected repository does not belong to this project".into()),
        (None, None) => Err("This project has no repository yet. Add one before creating a task.".into()),
    })
}

async fn ticket_images(reach: &Reach<'_>, ticket: &Map<String, Value>, objective: &str) -> Vec<ImageInput> {
    let provider = text(ticket, "external_source");
    if provider.is_empty() {
        return Vec::new();
    }
    let markdown = format!("{objective}\n\n{}", text(ticket, "objective"));
    let Ok(Value::Array(images)) = reach.host.tracker_call(&provider, "ticketImages", vec![Value::Object(ticket.clone()), json!(markdown)], TrackerCall { notify: false }).await else {
        return Vec::new();
    };
    images
        .iter()
        .map(|image| ImageInput {
            name: js::to_string(image.get("name")).unwrap_or_default(),
            mime_type: js::to_string(image.get("mimeType")).unwrap_or_default(),
            data: js::to_string(image.get("data")).unwrap_or_default(),
        })
        .collect()
}

async fn work_link(reach: &Reach<'_>, ticket: &Map<String, Value>, title: &str, workstream_id: &str) -> Option<(String, Option<String>, String)> {
    let provider = text(ticket, "external_source");
    if provider.is_empty() {
        return None;
    }
    let link = reach.host.tracker_call(&provider, "workLink", vec![Value::Object(ticket.clone()), json!(title), json!(workstream_id)], TrackerCall::default()).await.ok()?;
    let link = link.as_object()?;
    Some((js::to_string(link.get("branch")).unwrap_or_default(), js::to_string(link.get("externalId").filter(|id| !id.is_null())), provider))
}

pub struct Continuing {
    pub branch: String,
    pub change: Option<Value>,
}

/// What a new workstream comes from, beyond its own description.
#[derive(Default)]
pub struct Origin<'a> {
    pub continuing: Option<&'a Continuing>,
    pub kind: Option<WorkstreamKind>,
    /// The workstream whose delegation the new one takes over.
    pub succeeds: Option<&'a str>,
    pub delegation: Option<&'a NewDelegation>,
    /// The question it answers, when it is an investigation an agent asked for.
    pub answers: Option<&'a Investigation<'a>>,
}

pub async fn create_task(reach: &Reach<'_>, payload: &TaskCreate, actor_id: &str) -> anyhow::Result<Result<Value, String>> {
    create_task_from(reach, payload, actor_id, &Origin::default()).await
}

/// With a delegation whose request was made before, returns what that request made and creates nothing.
pub async fn create_task_from(reach: &Reach<'_>, payload: &TaskCreate, actor_id: &str, origin: &Origin<'_>) -> anyhow::Result<Result<Value, String>> {
    if let Some(delegation) = origin.delegation {
        if let Some(made) = delegations::made_for(reach.db, &delegation.request_key).await? {
            return Ok(Ok(made));
        }
    }
    crate::profile_scope::for_owner(reach.db, &payload.project_id, Box::pin(create_workstream_task_as_owner(reach, payload, actor_id, origin))).await?
}

async fn create_workstream_task_as_owner(
    reach: &Reach<'_>,
    payload: &TaskCreate,
    actor_id: &str,
    origin: &Origin<'_>,
) -> anyhow::Result<Result<Value, String>> {
    let db = reach.db;
    let continuing = origin.continuing;
    let project_id = payload.project_id.clone();
    let mut title = payload.title.clone();
    let mut objective = payload.objective.clone();
    let project_task_id = payload.project_task_id.clone().filter(|id| !id.is_empty());
    let investigation = payload.investigation;
    let stated = match job_needs::stated(payload.needs.as_deref(), actor_id) {
        Ok(stated) => stated,
        Err(error) => return Ok(Err(error)),
    };
    if investigation && (project_task_id.is_some() || continuing.is_some()) {
        return Ok(Err("An investigation answers a question; it is not tied to a ticket or another workstream's branch.".into()));
    }

    let mut linked: Option<Map<String, Value>> = None;
    if let Some(task_id) = &project_task_id {
        let Some(ticket) = row_json(db, "project_tasks", task_id).await? else { return Ok(Err("Unknown planning task".into())) };
        if ticket.get("kind").and_then(Value::as_str).unwrap_or("feature") == "design" {
            return Ok(Err("Design tickets run the design loop and never start a worker. Use Start design on the ticket.".into()));
        }
        if text(&ticket, "status") == "cancelled" {
            return Ok(Err("Reopen this cancelled planning task before starting a worker".into()));
        }
        if text(&ticket, "project_id") != project_id {
            return Ok(Err("The planning task belongs to a different project".into()));
        }
        title = present(Some(&title)).unwrap_or_else(|| text(&ticket, "title"));
        objective = present(Some(&objective)).unwrap_or_else(|| text(&ticket, "objective"));
        linked = Some(ticket);
    }

    let configuration: Option<Value> = sqlx::query_scalar("select configuration from projects where id = $1").bind(&project_id).fetch_optional(db).await?;
    let Some(configuration) = configuration else { return Ok(Err("Unknown project".into())) };
    let risk = serde_json::to_value(payload.risk)?.as_str().unwrap_or("low").to_string();
    let context = RoutingContext {
        project_id: project_id.clone(),
        title: title.clone(),
        objective: objective.clone(),
        prompt: if objective.is_empty() { title.clone() } else { objective.clone() },
        risk: risk.clone(),
    };

    let harness_policy = project_harness_policy(&Value::Object(effective_configuration(db, &configuration).await?));
    let planning = planning_settings_from(&configuration);
    let requested_adapter = present(payload.adapter.as_deref());
    let requested_model = present(payload.model.as_deref());
    let requested_profile = present(payload.profile_id.as_deref());
    let stored_choice = linked.as_ref().and_then(stored_task_worker);
    let task_choice = task_worker_request(linked.as_ref(), &planning);
    let project_default_adapter = present(planning.worker_adapter.as_deref());
    let project_default_model = present(planning.worker_model.as_deref());
    let requested_is_project_default = requested_adapter.is_some()
        && requested_adapter == project_default_adapter
        && requested_model == project_default_model
        && requested_profile.is_none();
    let pinned: Option<WorkerChoice> = match &requested_adapter {
        Some(adapter) => Some(WorkerChoice {
            adapter: adapter.clone(),
            model: requested_model.clone(),
            profile_id: requested_profile.clone(),
            source: if requested_is_project_default { WorkerChoiceSource::Project } else { WorkerChoiceSource::Request },
        }),
        None => task_choice,
    };
    let requires_approval = requires_execution_approval(&risk, payload.requires_approval);

    let requested_model_only = requested_adapter.is_none() && (requested_model.is_some() || requested_profile.is_some());
    let explicit_choice = pinned.is_some() || requested_model_only;
    let policy_route: Option<PolicyRoute> = if explicit_choice {
        None
    } else {
        let prompt = if objective.is_empty() { &title } else { &objective };
        let sample = routing_sample_from_task(
            prompt,
            RoutingTaskContext { title: title.clone(), objective: objective.clone(), risk: risk.clone(), project_id: Some(project_id.clone()), tags: None },
        );
        match resolve_policy_route(db, &project_id, &sample).await? {
            Ok(route) => route,
            Err(error) => return Ok(Err(error)),
        }
    };

    let inputs: Vec<ImageInput> = payload
        .attachments
        .iter()
        .map(|image| ImageInput { name: image.name.clone(), mime_type: image.mime_type.clone(), data: image.data.clone() })
        .collect();
    let mut prepared: Vec<PreparedAttachment> = match prepare_attachments(&inputs) {
        Ok(prepared) => prepared,
        Err(error) => return Ok(Err(error)),
    };
    if let Some(ticket) = &linked {
        let images = ticket_images(reach, ticket, &objective).await;
        if !images.is_empty() {
            prepared = match prepare_attachments(&with_ticket_images(&prepared, &images)) {
                Ok(prepared) => prepared,
                Err(error) => return Ok(Err(error)),
            };
        }
    }
    let references: Vec<Value> = prepared.iter().map(PreparedAttachment::reference).collect();

    let application_repo = match (&payload.repo_id, &linked) {
        (None, Some(ticket)) => applications::ticket_application_repo(db, &text(ticket, "id")).await?,
        _ => None,
    };
    let repo = if investigation {
        Map::new()
    } else {
        match repo_for(db, &project_id, payload.repo_id.as_deref().or(application_repo.as_deref())).await? {
            Ok(repo) => repo,
            Err(error) => return Ok(Err(error)),
        }
    };
    let repo_id = Some(text(&repo, "id")).filter(|id| !id.is_empty());
    let needs = {
        let ticket = |key: &str| linked.as_ref().map(|ticket| text(ticket, key)).unwrap_or_default();
        let work = job_needs::Work {
            configuration: &configuration,
            repo: repo_id.as_ref().map(|_| &repo),
            text: [title.as_str(), &objective, &ticket("title"), &ticket("objective")].join("\n"),
            stated: job_needs::with_ticket(linked.as_ref(), stated),
        };
        job_needs::anticipate(reach, &work).await
    };
    let workstream_id = new_id("ws");
    let task_id = new_id("task");
    let run_id = new_id("run");
    let link = match &linked {
        Some(ticket) => work_link(reach, ticket, &title, &workstream_id).await,
        None => None,
    };
    let branch = if investigation {
        String::new()
    } else {
        continuing.map(|continuing| continuing.branch.clone()).or_else(|| link.as_ref().map(|(branch, _, _)| branch.clone())).unwrap_or_else(|| {
            let tail: String = workstream_id.chars().rev().take(5).collect::<Vec<_>>().into_iter().rev().collect();
            format!("agent/{}-{tail}", slugify(&title))
        })
    };
    let base_branch = repo.get("default_branch").and_then(Value::as_str).unwrap_or("main").to_string();

    let routing = match &policy_route {
        Some(route) => choose_routing(db, Some(&route.adapter), Some(&route.model), &harness_policy, &context).await?,
        None => {
            let model = requested_model.clone().or_else(|| pinned.as_ref().and_then(|choice| choice.model.clone()));
            choose_routing(db, pinned.as_ref().map(|choice| choice.adapter.as_str()), model.as_deref(), &harness_policy, &context).await?
        }
    };
    let routing = match routing {
        Ok(routing) => routing,
        Err(error) => return Ok(Err(error)),
    };
    let adapter = routing.adapter.clone();
    let model = routing.model.clone();
    let pinned_source = pinned.as_ref().map(|choice| choice.source);
    let choice_reason = match pinned_source {
        Some(WorkerChoiceSource::Task) => "the ticket's saved harness/model choice",
        Some(WorkerChoiceSource::Project) => "the project worker default",
        _ => "explicit per-item harness/model choice",
    };
    let gate: Vec<String> = if requires_approval { vec!["risk gate requires approval".into()] } else { Vec::new() };
    let mut record = Map::new();
    record.insert("adapter".into(), json!(adapter));
    record.insert("model".into(), json!(model));
    match &policy_route {
        Some(route) => {
            record.insert("policy".into(), json!("project-policy"));
            record.insert("policyId".into(), json!(route.policy_id));
            record.insert("policyName".into(), json!(route.policy_name));
            record.insert("policyVersion".into(), json!(route.policy_version));
            record.insert("nodePath".into(), json!(route.node_path));
            record.insert("overridden".into(), json!(false));
            record.insert("reasons".into(), json!(gate.iter().cloned().chain(route.reasons.iter().cloned()).collect::<Vec<_>>()));
        }
        None => {
            let policy = match pinned_source {
                Some(WorkerChoiceSource::Task) => "task",
                Some(WorkerChoiceSource::Project) => "project-worker",
                _ if explicit_choice => "explicit",
                _ => "default",
            };
            record.insert("policy".into(), json!(policy));
            record.insert("policyId".into(), Value::Null);
            record.insert("policyName".into(), Value::Null);
            record.insert("policyVersion".into(), Value::Null);
            record.insert("nodePath".into(), json!([]));
            record.insert("overridden".into(), json!(explicit_choice));
            let why = match (&routing.harness_fallback, explicit_choice) {
                (Some(note), true) => format!("{choice_reason}; {note}"),
                (None, true) => choice_reason.to_string(),
                _ => routing.reason.clone(),
            };
            let reasons: Vec<String> = gate
                .iter()
                .cloned()
                .chain([why, routing.model_reason.clone()])
                .filter(|reason| !reason.is_empty())
                .collect();
            record.insert("reasons".into(), json!(reasons));
        }
    }

    let explicit_profile = if requested_is_project_default || routing.harness_fallback.is_some() {
        None
    } else {
        requested_profile
            .clone()
            .or_else(|| stored_choice.as_ref().filter(|stored| stored.adapter == adapter).and_then(|stored| stored.profile_id.clone()))
            .or_else(|| pinned.as_ref().filter(|choice| choice.source == WorkerChoiceSource::Task).and_then(|choice| choice.profile_id.clone()))
    };
    let configured = accounts::configured(db).await?;
    let account =
        match resolve_harness_account(db, &adapter, explicit_profile.as_deref(), project_harness_account(&harness_policy, &adapter), &configured).await? {
            Ok(account) => account,
            Err(error) => return Ok(Err(error)),
        };
    let profile_id = account.profile_id;

    let (model_reason, mode, routed_by, fallback, fallback_reason, confidence) = match &policy_route {
        Some(route) => (
            route.reasons.last().cloned().unwrap_or_else(|| "the project routing policy selected this model".into()),
            "policy",
            "project",
            routing.fallback,
            routing.fallback_reason.clone(),
            None,
        ),
        None => (routing.model_reason.clone(), routing.mode, routing.routed_by, routing.fallback, routing.fallback_reason.clone(), routing.confidence),
    };
    record.insert("modelReason".into(), json!(model_reason));
    record.insert("mode".into(), json!(mode));
    record.insert("routedBy".into(), json!(routed_by));
    record.insert("fallback".into(), json!(fallback));
    record.insert("fallbackReason".into(), json!(fallback_reason));
    record.insert("confidence".into(), json!(confidence));

    let mut tx = db.begin().await?;
    let mut delegation_id = None;
    if let Some(delegation) = origin.delegation {
        delegation_id = delegations::open(&mut tx, delegation).await?;
        if delegation_id.is_none() {
            tx.rollback().await?;
            return Ok(delegations::made_for(db, &delegation.request_key).await?.ok_or_else(|| "This work was already delegated.".into()));
        }
    }
    let (provider, external_id) = match &link {
        Some((_, external_id, provider)) => (Some(provider.clone()), external_id.clone()),
        None => (None, None),
    };
    sqlx::query(
        "insert into workstreams
           (id, project_id, project_task_id, repo_id, title, objective, status, branch, base_branch, external_source, external_id, repo_ready, kind, required_runtime_id)
         values ($1,$2,$3,$4,$5,$6,'queued',$7,$8,$9,$10,$11,$12,$13)",
    )
    .bind(&workstream_id)
    .bind(&project_id)
    .bind(&project_task_id)
    .bind(&repo_id)
    .bind(&title)
    .bind(&objective)
    .bind(&branch)
    .bind(&base_branch)
    .bind(&provider)
    .bind(&external_id)
    .bind(investigation)
    .bind(match origin.kind {
        Some(kind) => kind.as_str(),
        None if investigation => "investigation",
        None => "work",
    })
    .bind(payload.runtime_id.as_deref().filter(|id| !id.is_empty()))
    .execute(&mut *tx)
    .await?;
    if let Some(ticket) = &project_task_id {
        crate::domain::workstream_steps::link_engineering_start(&mut tx, ticket, &workstream_id).await?;
    }
    if let (Some(ticket), Some(adapter), false) = (&linked, &requested_adapter, requested_is_project_default) {
        sqlx::query("update project_tasks set worker_adapter = $2, worker_model = $3, worker_profile_id = $4, updated_at = now() where id = $1")
            .bind(text(ticket, "id"))
            .bind(adapter)
            .bind(&requested_model)
            .bind(&requested_profile)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("insert into tasks (id, workstream_id, title, objective, risk, status, requires_approval, routing) values ($1,$2,$3,$4,$5,'queued',$6,$7::jsonb)")
        .bind(&task_id)
        .bind(&workstream_id)
        .bind(&title)
        .bind(&objective)
        .bind(&risk)
        .bind(requires_approval)
        .bind(Value::Object(record.clone()))
        .execute(&mut *tx)
        .await?;
    sqlx::query("insert into runs (id, task_id, workstream_id, attempt, status, adapter, model, profile_id, needs) values ($1,$2,$3,1,$4,$5,$6,$7,$8)")
        .bind(&run_id)
        .bind(&task_id)
        .bind(&workstream_id)
        .bind(if requires_approval { "pending_approval" } else { "queued" })
        .bind(&adapter)
        .bind(&model)
        .bind(&profile_id)
        .bind(json!(needs))
        .execute(&mut *tx)
        .await?;
    if let Some(ticket_id) = &project_task_id {
        sqlx::query(
            "update project_tasks set status = case when status in ('backlog','planned') then 'in_progress' else status end, updated_at = now() where id = $1",
        )
        .bind(ticket_id)
        .execute(&mut *tx)
        .await?;
    }
    for attachment in &prepared {
        insert_attachment(&mut tx, reach.data_dir, attachment, &workstream_id, Some(&task_id), Some(&run_id)).await?;
    }

    let mut routed = json!({
        "taskId": task_id,
        "modelReason": model_reason,
        "mode": mode,
        "routedBy": routed_by,
        "fallback": fallback,
        "fallbackReason": fallback_reason,
        "confidence": confidence,
        "adapter": adapter,
        "model": model,
        "policy": record["policy"],
        "reasons": record["reasons"],
        "overridden": record["overridden"],
    });
    if let Some(note) = &routing.harness_fallback {
        routed["harnessFallback"] = json!(note);
    }
    if let Some(route) = &policy_route {
        routed["policyId"] = json!(route.policy_id);
        routed["policyName"] = json!(route.policy_name);
        routed["policyVersion"] = json!(route.policy_version);
        routed["nodePath"] = json!(route.node_path);
    }
    let mut created_payload = json!({ "projectId": project_id, "title": title, "goal": objective, "branch": branch, "baseBranch": base_branch });
    if let Some(repo_id) = &repo_id {
        created_payload["repoId"] = json!(repo_id);
    }
    let mut events: Vec<(&str, Value)> = vec![("workstream.created", created_payload)];
    if let Some(change) = continuing.and_then(|continuing| continuing.change.clone()) {
        events.push(("change.opened", change));
    }
    events.extend([
        (
            "task.created",
            json!({ "taskId": task_id, "title": title, "objective": objective, "risk": risk, "requiresApproval": requires_approval, "attachments": references }),
        ),
        ("routing.decided", routed),
    ]);
    if requires_approval {
        events.push(("approval.requested", request_execution_approval(&mut tx, &workstream_id, &task_id, &run_id, &risk, &title, &objective).await?));
    } else {
        events.push(("run.queued", json!({ "runId": run_id, "taskId": task_id, "attempt": 1, "adapter": adapter, "model": model })));
    }
    delegations::bind(&mut tx, &workstream_id, delegation_id.as_deref(), project_task_id.as_deref(), origin.succeeds).await?;
    owed_starts::settle_with(&mut tx, project_task_id.as_deref(), origin.succeeds).await?;
    if let Some(ticket_id) = &project_task_id {
        approvals::settle_ticket_starts(&mut tx, ticket_id).await?;
    }
    if let Some(asked) = origin.answers {
        agent_threads::open_investigation(&mut tx, &project_id, asked, &workstream_id, &run_id).await?;
    }
    append_workstream(&mut tx, &workstream_id, &events, actor_id).await?;
    owed_messages::move_to(&mut tx, &workstream_id, project_task_id.as_deref(), origin.succeeds).await?;
    if project_task_id.is_some() {
        stream::publish_hint(&mut tx, StreamHintKind::Board).await?;
    }
    tx.commit().await?;

    let mut created = json!({
        "workstreamId": workstream_id,
        "taskId": task_id,
        "runId": run_id,
        "projectTaskId": project_task_id,
        "repoId": repo_id,
        "requiresApproval": requires_approval,
        "branch": branch,
        "adapter": adapter,
        "model": model,
        "profileId": profile_id,
    });
    if let Some(delegation) = delegation_id {
        created["delegationId"] = json!(delegation);
    }
    Ok(Ok(created))
}

async fn superseded_pause_events(tx: &mut PgConnection, workstream_id: &str) -> sqlx::Result<Vec<(&'static str, Value)>> {
    let closed: Vec<String> = sqlx::query_scalar(
        "update runs r set paused_until = null
          where r.status = 'paused' and r.workstream_id = $1
            and not exists (select 1 from runs n where n.task_id = r.task_id and n.attempt > r.attempt)
            and exists (select 1 from runs n where n.workstream_id = r.workstream_id and n.created_at > r.created_at)
            and not exists (select 1 from events e where e.run_id = r.id and e.type = 'run.cancelled')
          returning r.id",
    )
    .bind(workstream_id)
    .fetch_all(&mut *tx)
    .await?;
    Ok(closed.into_iter().map(|run_id| ("run.cancelled", json!({ "runId": run_id, "reason": SUPERSEDED_PAUSE_REASON }))).collect())
}

/// The next run of a workstream, chosen and not stored yet.
pub struct Continuation {
    /// The workstream's latest run when this was chosen.
    pub after: Option<String>,
    workstream_id: String,
    text: String,
    title: String,
    mode: String,
    risk: String,
    requires_approval: bool,
    routing: RoutingDecision,
    policy_name: &'static str,
    reasons: Vec<String>,
    notice: Option<String>,
    profile_id: Option<String>,
    needs: Value,
}

pub async fn start_continuation(db: &PgPool, workstream_id: &str, text: &str, actor_id: &str, attachments: &[Value], mode: &str) -> anyhow::Result<Result<Value, String>> {
    let next = match prepare_continuation(db, workstream_id, text, attachments.len(), mode).await? {
        Ok(next) => next,
        Err(error) => return Ok(Err(error)),
    };
    let mut tx = db.begin().await?;
    let started = next.start(&mut tx, actor_id, attachments).await?;
    tx.commit().await?;
    Ok(Ok(started))
}

/// Chooses how the workstream's next run works, or says why it cannot start.
pub async fn prepare_continuation(db: &PgPool, workstream_id: &str, text: &str, images: usize, mode: &str) -> anyhow::Result<Result<Continuation, String>> {
    crate::profile_scope::for_owner(db, workstream_id, Box::pin(prepare_continuation_as_owner(db, workstream_id, text, images, mode))).await?
}

async fn prepare_continuation_as_owner(db: &PgPool, workstream_id: &str, text: &str, images: usize, mode: &str) -> anyhow::Result<Result<Continuation, String>> {
    let Some(ws) = row_json(db, "workstreams", workstream_id).await? else { return Ok(Err("Unknown workstream".into())) };
    let previous: Option<Value> =
        sqlx::query_scalar("select to_jsonb(r) from runs r where workstream_id = $1 order by created_at desc limit 1").bind(workstream_id).fetch_optional(db).await?;
    let previous = previous.and_then(|run| run.as_object().cloned());
    let previous_task = match &previous {
        Some(run) => row_json(db, "tasks", &self::text(run, "task_id")).await?,
        None => None,
    };
    let imported = crate::domain::views::parse_imported_session(ws.get("imported_session").cloned());
    let project_id = self::text(&ws, "project_id");
    let configuration: Option<Value> = sqlx::query_scalar("select configuration from projects where id = $1").bind(&project_id).fetch_optional(db).await?.flatten();
    let policy = project_harness_policy(&Value::Object(effective_configuration(db, &configuration.unwrap_or(Value::Null)).await?));
    let ticket = match ws.get("project_task_id").and_then(Value::as_str).filter(|id| !id.is_empty()) {
        Some(ticket_id) => row_json(db, "project_tasks", ticket_id).await?,
        None => None,
    };
    let stored = ticket.as_ref().and_then(stored_task_worker);
    let risk = previous_task.as_ref().and_then(|task| task.get("risk")).filter(|risk| !risk.is_null()).and_then(|risk| js::to_string(Some(risk))).unwrap_or_else(|| "low".into());
    let requires_approval = requires_execution_approval(&risk, previous_task.as_ref().and_then(|task| task.get("requires_approval")).and_then(Value::as_bool).filter(|gate| *gate));
    let context = RoutingContext { project_id: project_id.clone(), title: js::slice(text, 0, 200), objective: text.into(), prompt: text.into(), risk: risk.clone() };

    let mut notice: Option<String> = None;
    let routing = match &stored {
        Some(stored) => choose_routing(db, Some(&stored.adapter), stored.model.as_deref(), &policy, &context).await?,
        None => {
            let previous_adapter = previous.as_ref().map_or_else(|| imported.get("adapter").and_then(Value::as_str).map(str::to_string), |run| run.get("adapter").and_then(Value::as_str).map(str::to_string));
            let previous_model = match &previous {
                Some(run) => run.get("model").and_then(Value::as_str).map(str::to_string),
                None => imported.get("model").and_then(Value::as_str).map(str::to_string),
            }
            .filter(|model| !model.is_empty());
            let adapter = previous_adapter.unwrap_or_else(|| "scripted".into());
            if project_allows_harness(&policy, &adapter) {
                let scripted = adapter == "scripted";
                let model = previous_model.or_else(|| scripted.then(|| "scripted/deterministic".to_string()));
                let (model_reason, mode) = if scripted {
                    ("the scripted adapter is deterministic and does not use a model", "off")
                } else {
                    ("inherited from the previous turn", "inherited")
                };
                Ok(RoutingDecision {
                    adapter,
                    model: model.unwrap_or_default(),
                    reason: "follow-up message".into(),
                    model_reason: model_reason.into(),
                    mode,
                    routed_by: if scripted { "default" } else { "project" },
                    fallback: false,
                    fallback_reason: None,
                    harness_fallback: None,
                    confidence: None,
                })
            } else {
                let fresh = choose_routing(db, None, None, &policy, &context).await?;
                if let Ok(fresh) = &fresh {
                    notice = Some(format!("\"{adapter}\" is no longer assigned to this project, so this follow-up runs on \"{}\" instead.", fresh.adapter));
                }
                fresh
            }
        }
    };
    let routing = match routing {
        Ok(routing) => routing,
        Err(error) => return Ok(Err(error)),
    };
    let adapter = routing.adapter.clone();
    let preferred_profile = match (&stored, &notice) {
        (Some(stored), _) => stored.profile_id.clone().filter(|_| routing.harness_fallback.is_none()),
        (None, Some(_)) => project_harness_account(&policy, &adapter).map(str::to_string),
        (None, None) => previous.as_ref().and_then(|run| run.get("profile_id")).and_then(Value::as_str).map(str::to_string),
    };
    let account = match check_harness_access(db, &policy, &adapter, preferred_profile.as_deref(), &accounts::configured(db).await?).await? {
        Ok(account) => account,
        Err(error) => return Ok(Err(error)),
    };
    let label = if text.is_empty() { format!("{images} attached image{}", if images == 1 { "" } else { "s" }) } else { text.to_string() };
    let title = if label.encode_utf16().count() > 70 { format!("{}…", js::slice(&label, 0, 67)) } else { label };
    let mut reasons = vec!["follow-up message".to_string()];
    if stored.is_some() {
        reasons.push("the ticket's saved harness/model choice".into());
    }
    reasons.extend(notice.clone());
    reasons.extend(routing.harness_fallback.clone());
    if !routing.model_reason.is_empty() {
        reasons.push(routing.model_reason.clone());
    }
    Ok(Ok(Continuation {
        after: previous.as_ref().map(|run| self::text(run, "id")),
        workstream_id: workstream_id.into(),
        text: text.into(),
        title,
        mode: mode.into(),
        risk,
        requires_approval,
        routing,
        policy_name: if stored.is_some() { "task" } else { "continuation" },
        reasons,
        notice,
        profile_id: account.profile_id,
        needs: json!(job_needs::carried(db, workstream_id).await?),
    }))
}

impl Continuation {
    /// Stores the run as the workstream's next one, with the images its message brought.
    pub async fn start(self, tx: &mut PgConnection, actor_id: &str, attachments: &[Value]) -> anyhow::Result<Value> {
        let Continuation { workstream_id, text, title, risk, requires_approval, routing, policy_name, reasons, .. } = &self;
        let adapter = &routing.adapter;
        let model = Some(&routing.model).filter(|model| !model.is_empty());
        let task_id = new_id("task");
        let run_id = new_id("run");
        let task_routing = json!({
            "adapter": adapter, "model": model, "policy": policy_name, "reasons": reasons, "mode": routing.mode, "routedBy": routing.routed_by,
            "fallback": routing.fallback, "fallbackReason": routing.fallback_reason, "confidence": routing.confidence,
        });
        sqlx::query("insert into tasks (id, workstream_id, title, objective, risk, status, requires_approval, routing) values ($1,$2,$3,$4,$5,'queued',$6,$7::jsonb)")
            .bind(&task_id)
            .bind(workstream_id)
            .bind(title)
            .bind(text)
            .bind(risk)
            .bind(requires_approval)
            .bind(&task_routing)
            .execute(&mut *tx)
            .await?;
        sqlx::query("insert into runs (id, task_id, workstream_id, attempt, status, mode, adapter, model, profile_id, needs) values ($1,$2,$3,1,$4,$5,$6,$7,$8,$9)")
            .bind(&run_id)
            .bind(&task_id)
            .bind(workstream_id)
            .bind(if *requires_approval { "pending_approval" } else { "queued" })
            .bind(&self.mode)
            .bind(adapter)
            .bind(model)
            .bind(&self.profile_id)
            .bind(&self.needs)
            .execute(&mut *tx)
            .await?;
        for attachment in attachments {
            sqlx::query("update attachments set task_id = $2, run_id = $3 where id = $1 and workstream_id = $4")
                .bind(attachment.get("id").and_then(Value::as_str).unwrap_or_default())
                .bind(&task_id)
                .bind(&run_id)
                .bind(workstream_id)
                .execute(&mut *tx)
                .await?;
        }
        let shown_model = model.cloned().unwrap_or_default();
        let mut routed = json!({
            "taskId": task_id, "adapter": adapter, "model": shown_model, "policy": policy_name, "reasons": reasons,
            "overridden": routing.mode == "explicit", "modelReason": routing.model_reason, "mode": routing.mode, "routedBy": routing.routed_by,
            "fallback": routing.fallback, "fallbackReason": routing.fallback_reason, "confidence": routing.confidence,
        });
        if let Some(note) = &routing.harness_fallback {
            routed["harnessFallback"] = json!(note);
        }
        let mut events: Vec<(&str, Value)> = vec![
            ("task.created", json!({ "taskId": task_id, "title": title, "objective": text, "risk": risk, "requiresApproval": requires_approval, "attachments": [] })),
            ("routing.decided", routed),
        ];
        events.extend(superseded_pause_events(tx, workstream_id).await?);
        if let Some(notice) = &self.notice {
            events.push(("run.progress", json!({ "runId": run_id, "message": notice })));
        }
        if *requires_approval {
            let approval = request_execution_approval(tx, workstream_id, &task_id, &run_id, risk, title, text).await?;
            events.push(("approval.requested", approval));
        } else {
            events.push(("run.queued", json!({ "runId": run_id, "taskId": task_id, "attempt": 1, "adapter": adapter, "model": shown_model })));
        }
        append_workstream(tx, workstream_id, &events, actor_id).await?;
        Ok(json!({ "workstreamId": workstream_id, "taskId": task_id, "runId": run_id, "requiresApproval": requires_approval }))
    }
}

pub async fn retry_task(db: &PgPool, run_id: &str, actor_id: &str) -> anyhow::Result<Result<Value, String>> {
    crate::profile_scope::for_owner(db, run_id, Box::pin(retry_task_as_owner(db, run_id, actor_id, false))).await?
}

/// Continues a run whose usage limit reset, which happens a limited number of times in a row.
pub async fn continue_paused_run(db: &PgPool, run_id: &str) -> anyhow::Result<Result<Value, String>> {
    crate::profile_scope::for_owner(db, run_id, Box::pin(retry_task_as_owner(db, run_id, "system", true))).await?
}

async fn retry_task_as_owner(db: &PgPool, run_id: &str, actor_id: &str, automatic: bool) -> anyhow::Result<Result<Value, String>> {
    let Some(run) = row_json(db, "runs", run_id).await? else { return Ok(Err("Unknown run".into())) };
    let Some(task) = row_json(db, "tasks", &text(&run, "task_id")).await? else { return Ok(Err("Unknown task".into())) };
    let workstream_id = text(&run, "workstream_id");
    let task_id = text(&task, "id");
    let attempt = run.get("attempt").and_then(Value::as_i64).unwrap_or(1);
    let status = text(&run, "status");

    if status == "stalled" {
        let mut conn = db.acquire().await?;
        let parked = read_run_checkpoint(&mut conn, run_id).await?.and_then(|checkpoint| checkpoint.parked_reason).is_some_and(|reason| !reason.is_empty());
        drop(conn);
        if parked {
            let mut tx = db.begin().await?;
            crate::domain::projector::lock_workstream(&mut tx, &workstream_id).await?;
            let reopened: Option<String> = sqlx::query_scalar(
                "update runs set runtime_id = null, error = null, waiting = null, finished_at = null where id = $1 and status = 'stalled' returning id",
            )
            .bind(run_id)
            .fetch_optional(&mut *tx)
            .await?;
            if reopened.is_none() {
                return Ok(Err("This run is no longer parked.".into()));
            }
            sqlx::query("update run_checkpoints set parked_reason = null, recoveries = 0, updated_at = now() where run_id = $1")
                .bind(run_id)
                .execute(&mut *tx)
                .await?;
            let events = [
                ("attention.resolved", json!({ "dedupeKey": format!("run-failed:{run_id}"), "by": actor_id })),
                ("run.queued", json!({ "runId": run_id, "taskId": task_id, "attempt": attempt, "adapter": run["adapter"], "model": text(&run, "model") })),
            ];
            append_workstream(&mut tx, &workstream_id, &events, actor_id).await?;
            tx.commit().await?;
            return Ok(Ok(json!({ "runId": run_id })));
        }
    }

    let paused = status == "paused";
    if paused {
        let claimed: Option<String> = sqlx::query_scalar(
            "update runs set paused_until = null where id = $1 and status = 'paused'
                and not exists (select 1 from runs n where n.task_id = $2 and n.attempt > $3) returning id",
        )
        .bind(run_id)
        .bind(&task_id)
        .bind(attempt as i32)
        .fetch_optional(db)
        .await?;
        if claimed.is_none() {
            return Ok(Err("This run was already continued.".into()));
        }
    } else if status == "cancelled" {
        let superseded: Option<i32> = sqlx::query_scalar(
            "select 1 from events where run_id = $1 and type = 'run.cancelled' and payload->>'reason' = $2 limit 1",
        )
        .bind(run_id)
        .bind(SUPERSEDED_PAUSE_REASON)
        .fetch_optional(db)
        .await?;
        if superseded.is_some() {
            return Ok(Err("This paused run was superseded by a later run on the same workstream, so there is nothing left to resume. Retry the latest run or send a message instead.".into()));
        }
    }

    let workstream: Option<(String, Option<String>, Value)> = sqlx::query_as(
        "select w.project_id, w.project_task_id, p.configuration from workstreams w join projects p on p.id = w.project_id where w.id = $1",
    )
    .bind(&workstream_id)
    .fetch_optional(db)
    .await?;
    let ticket = match workstream.as_ref().and_then(|(_, ticket_id, _)| ticket_id.clone()) {
        Some(ticket_id) => row_json(db, "project_tasks", &ticket_id).await?,
        None => None,
    };
    let stored = ticket.as_ref().and_then(stored_task_worker);
    let run_adapter = text(&run, "adapter");
    let run_model = run.get("model").and_then(Value::as_str).map(str::to_string);
    let run_profile = run.get("profile_id").and_then(Value::as_str).map(str::to_string);
    let mut retry_adapter = run_adapter.clone();
    let mut retry_model = run_model.clone();
    let mut retry_profile = run_profile.clone();
    let mut retry_routing: Option<(String, &'static str)> = None;
    let configuration = workstream.as_ref().map(|(_, _, configuration)| configuration.clone()).unwrap_or(Value::Null);
    let policy = project_harness_policy(&Value::Object(effective_configuration(db, &configuration).await?));
    let configured = accounts::configured(db).await?;
    if let Some(stored) = &stored {
        let routing = match choose_routing(db, Some(&stored.adapter), stored.model.as_deref(), &policy, &RoutingContext::default()).await? {
            Ok(routing) => routing,
            Err(error) => return Ok(Err(error)),
        };
        let profile = stored.profile_id.clone().or_else(|| if stored.adapter == run_adapter { run_profile.clone() } else { None });
        let account = match check_harness_access(db, &policy, &routing.adapter, profile.as_deref(), &configured).await? {
            Ok(account) => account,
            Err(error) => return Ok(Err(error)),
        };
        let reason = if routing.adapter == run_adapter && Some(&routing.model) == run_model.as_ref() {
            "the ticket's saved harness/model choice"
        } else {
            "the ticket's harness/model choice changed since the previous run"
        };
        retry_routing = Some((reason.to_string(), routing.mode));
        retry_adapter = routing.adapter;
        retry_model = Some(routing.model);
        retry_profile = account.profile_id;
    } else if !project_allows_harness(&policy, &retry_adapter) {
        let project_id = workstream.as_ref().map(|(project_id, _, _)| project_id.clone()).unwrap_or_default();
        let context = RoutingContext { project_id, ..RoutingContext::default() };
        let routing = match choose_routing(db, None, None, &policy, &context).await? {
            Ok(routing) => routing,
            Err(error) => return Ok(Err(error)),
        };
        let account = match check_harness_access(db, &policy, &routing.adapter, None, &configured).await? {
            Ok(account) => account,
            Err(error) => return Ok(Err(error)),
        };
        retry_routing = Some((format!("\"{retry_adapter}\" is no longer allowed by this project, so the retry was routed again"), routing.mode));
        retry_adapter = routing.adapter;
        retry_model = Some(routing.model);
        retry_profile = account.profile_id;
    }

    let continues = if paused && automatic { run.get("continues").and_then(Value::as_i64).unwrap_or(0) + 1 } else { 0 };
    if paused && automatic && continues > MAX_AUTO_CONTINUES {
        return Ok(Err("Automatic continues are used up.".into()));
    }
    let next_run_id = new_id("run");
    let next_attempt = attempt + 1;
    let risk = js::to_string(task.get("risk").filter(|risk| !risk.is_null())).unwrap_or_else(|| "low".into());
    let requires_approval = requires_execution_approval(&risk, task.get("requires_approval").and_then(Value::as_bool).filter(|gate| *gate));

    let needs = job_needs::carried(db, &workstream_id).await?;
    let mut tx = db.begin().await?;
    sqlx::query(
        "insert into runs (id, task_id, workstream_id, attempt, status, adapter, model, profile_id, continues, needs, mode) values ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11)",
    )
    .bind(&next_run_id)
    .bind(&task_id)
    .bind(&workstream_id)
    .bind(next_attempt as i32)
    .bind(if requires_approval { "pending_approval" } else { "queued" })
    .bind(&retry_adapter)
    .bind(&retry_model)
    .bind(&retry_profile)
    .bind(continues as i32)
    .bind(json!(needs))
    .bind(run.get("mode").and_then(Value::as_str).filter(|_| paused).unwrap_or("work"))
    .execute(&mut *tx)
    .await?;
    if paused {
        sqlx::query("update agent_exchanges set answer_turn_id = $2 where answer_turn_id = $1 and status in ('asked','failed')").bind(run_id).bind(&next_run_id).execute(&mut *tx).await?;
    }
    let mut events: Vec<(&str, Value)> = vec![("attention.resolved", json!({ "dedupeKey": format!("run-failed:{run_id}"), "by": actor_id }))];
    events.extend(superseded_pause_events(&mut tx, &workstream_id).await?);
    if let Some((reason, mode)) = &retry_routing {
        events.push((
            "routing.decided",
            json!({
                "taskId": task_id,
                "adapter": retry_adapter,
                "model": retry_model.clone().unwrap_or_default(),
                "policy": "task",
                "reasons": [reason],
                "overridden": true,
                "modelReason": reason,
                "mode": mode,
                "routedBy": "project",
                "fallback": false,
                "fallbackReason": null,
                "confidence": null,
            }),
        ));
    }
    if paused {
        let reason = if automatic { format!("The usage limit reset, so the run continued by itself (continue {continues} of {MAX_AUTO_CONTINUES}).") } else { "Resumed by the user.".into() };
        events.push(("run.continued", json!({ "runId": run_id, "nextRunId": next_run_id, "automatic": automatic, "reason": reason })));
    }
    if requires_approval {
        let approval =
            request_execution_approval(&mut tx, &workstream_id, &task_id, &next_run_id, &risk, &text(&task, "title"), &text(&task, "objective")).await?;
        events.push(("approval.requested", approval));
    } else {
        events.push((
            "run.queued",
            json!({ "runId": next_run_id, "taskId": task_id, "attempt": next_attempt, "adapter": retry_adapter, "model": retry_model.clone().unwrap_or_default() }),
        ));
    }
    append_workstream(&mut tx, &workstream_id, &events, actor_id).await?;
    tx.commit().await?;
    Ok(Ok(json!({ "runId": next_run_id })))
}

#[cfg(test)]
mod tests {
    use super::requires_execution_approval;

    #[test]
    fn the_high_risk_gate_cannot_be_switched_off() {
        assert!(requires_execution_approval("high", Some(false)));
        assert!(requires_execution_approval("critical", None));
        assert!(requires_execution_approval("low", Some(true)));
        assert!(!requires_execution_approval("medium", None));
    }
}
