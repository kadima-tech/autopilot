//! MCP access used to list harnesses. This gives each such server to the roles that run on the harness.

use std::collections::{HashMap, HashSet};

use autopilot_contracts::agent_roles::{agent_role, agent_roles, AgentJob};
use autopilot_contracts::chat::ChatSurface;
use autopilot_contracts::harnesses::harness_definitions;
use autopilot_contracts::node_harness::{node_harness_choice, node_harness_default};
use autopilot_contracts::project_workflow::project_workflow;
use autopilot_contracts::views::{project_harness_policy, WorkstreamKind};
use autopilot_contracts::workflow_events::node_agent_ref;
use serde_json::{json, Value};
use sqlx::PgPool;

use crate::db::stored_json;
use crate::domain::app_settings::effective_configuration;
use crate::domain::project_mcps::strings;
use crate::domain::task_worker::planning_settings_from;

/// A role's harness by the project's settings; `None` when Autopilot picks one.
type SetHarnesses = HashMap<String, Vec<Option<String>>>;

fn set_harnesses(stored: &Value, effective: &Value) -> SetHarnesses {
    let role = |job| agent_role(job);
    let policy = project_harness_policy(effective);
    let present = |adapter: Option<String>| adapter.filter(|adapter| !adapter.trim().is_empty());
    let chat = present(planning_settings_from(stored).adapter).or_else(|| policy.default_harness.clone());
    let worker = node_harness_default(stored, &policy).map(|choice| choice.adapter);
    let mut set = SetHarnesses::new();
    for (job, adapter) in [
        (AgentJob::Chat(ChatSurface::Planning), &chat),
        (AgentJob::Chat(ChatSurface::Canvas), &chat),
        (AgentJob::Run(WorkstreamKind::Work), &worker),
        (AgentJob::Run(WorkstreamKind::Investigation), &worker),
    ] {
        set.entry(role(job).unwrap_or_default()).or_default().push(adapter.clone());
    }
    for node in &project_workflow(stored).workflow.nodes {
        let Some(role) = node_agent_ref(node).and_then(|agent| role(AgentJob::Step(agent))) else { continue };
        let chosen = node.harness.as_ref().and_then(|harness| node_harness_choice(Some(harness), stored, &policy)).map(|choice| choice.adapter);
        if chosen.is_some() || !set.contains_key(&role) {
            set.entry(role).or_default().push(chosen.or_else(|| worker.clone()));
        }
    }
    for role in agent_roles() {
        set.entry(role.key).or_insert_with(|| vec![worker.clone()]);
    }
    set
}

/// The roles that have had this harness in the project, and those its settings let have it.
fn roles_on(harness: &str, set: &SetHarnesses, ran: &HashSet<(String, String)>) -> Vec<String> {
    let design = agent_role(AgentJob::Chat(ChatSurface::Design));
    agent_roles()
        .into_iter()
        .map(|role| role.key)
        .filter(|role| Some(role) != design.as_ref())
        .filter(|role| {
            ran.contains(&(role.clone(), harness.to_string()))
                || set.get(role).is_some_and(|adapters| adapters.iter().any(|adapter| adapter.as_deref().is_none_or(|adapter| adapter == harness)))
        })
        .collect()
}

async fn ran_on(db: &PgPool, project_id: &str) -> sqlx::Result<HashSet<(String, String)>> {
    let rows: Vec<(String, String, String)> = sqlx::query_as(
        "select 'run', w.kind, r.adapter from runs r join workstreams w on w.id = r.workstream_id where w.project_id = $1
         union select 'run', 'work', worker_adapter from project_tasks where project_id = $1 and worker_adapter is not null
         union select 'step', agent, adapter from node_turns where project_id = $1
         union select 'chat', t.surface, t.adapter from chat_turns t join planning_conversations c on c.id = t.conversation_id where c.project_id = $1
         union select 'chat', h.surface, h.adapter from chat_harness_choices h join planning_conversations c on c.id = h.chat_id where c.project_id = $1",
    )
    .bind(project_id)
    .fetch_all(db)
    .await?;
    Ok(rows
        .into_iter()
        .filter_map(|(job, what, adapter)| {
            let role = match job.as_str() {
                "run" => agent_role(AgentJob::Run(WorkstreamKind::from_stored(Some(&what)))),
                "step" => agent_role(AgentJob::Step(&what)),
                _ => ChatSurface::from_wire(&what).and_then(|surface| agent_role(AgentJob::Chat(surface))),
            };
            Some((role?, adapter))
        })
        .collect())
}

fn converted(access: &[String], harnesses: &HashSet<String>, roles_of: impl Fn(&str) -> Vec<String>) -> Vec<String> {
    let mut roles: Vec<String> = Vec::new();
    for key in access {
        let given = if harnesses.contains(key) { roles_of(key) } else { vec![key.clone()] };
        for role in given {
            if !roles.contains(&role) {
                roles.push(role);
            }
        }
    }
    roles
}

/// Runs at every start; a server whose access names no harness is left as it is.
pub async fn convert_harness_access(db: &PgPool) -> anyhow::Result<usize> {
    crate::plugins::refresh_harness_registry(db).await?;
    let harnesses: HashSet<String> = harness_definitions().iter().map(|definition| definition.id().to_string()).collect();
    let rows: Vec<(String, String, Value)> = sqlx::query_as("select id, project_id, access from project_mcp_servers order by project_id, id").fetch_all(db).await?;
    let mut projects: HashMap<String, (SetHarnesses, HashSet<(String, String)>)> = HashMap::new();
    let mut count = 0;
    for (id, project_id, access) in rows {
        let access = strings(&access);
        if !access.iter().any(|key| harnesses.contains(key)) {
            continue;
        }
        if !projects.contains_key(&project_id) {
            let stored: Option<Value> = sqlx::query_scalar("select configuration from projects where id = $1").bind(&project_id).fetch_one(db).await?;
            let stored = stored.map_or(Value::Null, |stored| stored_json(&stored));
            let effective = crate::profile_scope::for_owner(db, &project_id, effective_configuration(db, &stored)).await??;
            let facts = (set_harnesses(&stored, &Value::Object(effective)), ran_on(db, &project_id).await?);
            projects.insert(project_id.clone(), facts);
        }
        let (set, ran) = &projects[&project_id];
        let roles = converted(&access, &harnesses, |harness| roles_on(harness, set, ran));
        sqlx::query("update project_mcp_servers set access = $2::jsonb where id = $1").bind(&id).bind(json!(roles)).execute(db).await?;
        println!("[db] MCP server {id}: access by harness ({}) is now by role ({})", access.join(", "), roles.join(", "));
        count += 1;
    }
    Ok(count)
}
