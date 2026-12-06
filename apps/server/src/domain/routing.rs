//! Routing policies: authoring, validation, dry runs and the project's
//! selection. Port of `apps/plugin-host/src/domain/routing.ts`. The graph engine
//! (validation, evaluation, node kinds) is `autopilot_contracts::routing`;
//! this module reads and writes the rows around it, and applies the selected
//! policy to new work (`resolvePolicyRoute`). The TypeScript copy of that stays
//! for its in-process run starts (planning, the MCP endpoint).

use autopilot_contracts::js;
use autopilot_contracts::routing::{
    automatic_routing, config_record, dry_run_routing_policy, project_routing_selection, routing_catalog_from_entries,
    routing_node_registry, validate_routing_policy, with_project_routing_selection, RoutingCatalog,
    RoutingCatalogEntry, RoutingCatalogModel, RoutingDryRun, RoutingEdge, RoutingIssue, RoutingNode,
    RoutingPolicy, RoutingPolicyDefinition, RoutingPosition, RoutingSample, RoutingSelection,
    RoutingSelectionMode, RoutingValidationOptions, RoutingValidationReport,
};
use autopilot_contracts::views::project_harness_policy;
use serde_json::{json, Map, Value};
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::db::iso_opt;
use crate::domain::app_settings::effective_configuration;
use crate::domain::ids::new_id;
use crate::domain::model_selection::catalogs_from_runtimes;
use crate::plugins::refresh_harness_registry;

const MAX_NODES: usize = 200;
const MAX_EDGES: usize = 400;
const MAX_NAME: usize = 120;
const MAX_DESCRIPTION: usize = 2000;

/// `value.trim().slice(0, limit)` for a string, `""` for anything else.
fn text(value: Option<&Value>, limit: usize) -> String {
    value.and_then(Value::as_str).map(|s| js::truncate(js::trim(s), limit)).unwrap_or_default()
}

fn optional_text(value: Option<&Value>, limit: usize) -> Option<String> {
    Some(text(value, limit)).filter(|cleaned| !cleaned.is_empty())
}

fn finite(value: Option<&Value>, fallback: f64) -> f64 {
    value.and_then(Value::as_f64).filter(|n| n.is_finite()).unwrap_or(fallback)
}

/// `a ?? b`.
fn either<'a>(row: &'a Map<String, Value>, first: &str, second: &str) -> Option<&'a Value> {
    row.get(first).filter(|value| !value.is_null()).or_else(|| row.get(second))
}

/* ------------------------------------------------------------------ */
/* Node-kind registry and live catalog                                 */
/* ------------------------------------------------------------------ */

/// The live model catalog, aggregated from every online runtime. This is the
/// same catalog the harness/model picker uses; no second registry exists.
pub async fn load_routing_catalog(db: &PgPool) -> anyhow::Result<RoutingCatalog> {
    refresh_harness_registry(db).await?;
    let rows = sqlx::query("select capabilities from runtimes where status = 'online' order by last_seen desc")
        .fetch_all(db)
        .await?;
    let capabilities: Vec<Value> = rows.iter().map(|row| row.get::<Value, _>("capabilities")).collect();
    let entries: Vec<RoutingCatalogEntry> = catalogs_from_runtimes(&capabilities)
        .into_iter()
        .map(|(adapter, catalog)| RoutingCatalogEntry {
            adapter,
            status: catalog.status,
            models: catalog
                .models
                .into_iter()
                .map(|model| RoutingCatalogModel {
                    id: model.id,
                    label: Some(model.label),
                    default: model.default.filter(|on| *on),
                })
                .collect(),
            detail: Some(catalog.detail),
        })
        .collect();
    Ok(routing_catalog_from_entries(&entries))
}

fn allowed_harnesses(configuration: &Value) -> Option<Vec<String>> {
    project_harness_policy(configuration).allowed_harnesses
}

/// The project's configuration with its harness settings resolved against
/// the global defaults, or `None` when there is no such project.
pub async fn project_configuration(db: &PgPool, project_id: &str) -> anyhow::Result<Option<Value>> {
    let row = sqlx::query("select configuration from projects where id = $1").bind(project_id).fetch_optional(db).await?;
    match row {
        Some(row) => Ok(Some(Value::Object(effective_configuration(db, &row.get::<Value, _>("configuration")).await?))),
        None => Ok(None),
    }
}

/* ------------------------------------------------------------------ */
/* Reading and writing policies                                        */
/* ------------------------------------------------------------------ */

fn node_of(value: &Value) -> Option<RoutingNode> {
    let row = value.as_object()?;
    let id = text(row.get("id"), 80);
    let kind = text(row.get("kind"), 80);
    if id.is_empty() || kind.is_empty() {
        return None;
    }
    let position = row.get("position").map(config_record).unwrap_or_default();
    let label = Some(text(row.get("label"), 120)).filter(|label| !label.is_empty()).unwrap_or_else(|| kind.clone());
    Some(RoutingNode {
        id,
        kind,
        label,
        config: row.get("config").map(config_record).unwrap_or_default(),
        position: RoutingPosition { x: finite(position.get("x"), 0.0), y: finite(position.get("y"), 0.0) },
    })
}

fn edge_of(value: &Value) -> Option<RoutingEdge> {
    let row = value.as_object()?;
    let edge = RoutingEdge {
        id: text(row.get("id"), 80),
        from_node: text(row.get("fromNode"), 80),
        from_port: text(row.get("fromPort"), 80),
        to_node: text(row.get("toNode"), 80),
        to_port: text(row.get("toPort"), 80),
    };
    let complete = [&edge.id, &edge.from_node, &edge.from_port, &edge.to_node, &edge.to_port]
        .iter()
        .all(|part| !part.is_empty());
    complete.then_some(edge)
}

fn graph_of(row: &Map<String, Value>) -> (Vec<RoutingNode>, Vec<RoutingEdge>) {
    let nodes = match row.get("nodes") {
        Some(Value::Array(items)) => items.iter().filter_map(node_of).take(MAX_NODES).collect(),
        _ => Vec::new(),
    };
    let edges = match row.get("edges") {
        Some(Value::Array(items)) => items.iter().filter_map(edge_of).take(MAX_EDGES).collect(),
        _ => Vec::new(),
    };
    (nodes, edges)
}

/// A stored definition (`jsonb`, or a string an old row double-encoded).
fn stored_definition(value: Value) -> Map<String, Value> {
    match value {
        Value::String(text) => serde_json::from_str::<Value>(&text).map(|v| config_record(&v)).unwrap_or_default(),
        other => config_record(&other),
    }
}

/// One `routing_policies` row as the API serves it.
pub fn policy_from_row(row: &PgRow) -> RoutingPolicy {
    let (nodes, edges) = graph_of(&stored_definition(row.get("definition")));
    let column = |name: &str| row.get::<Option<String>, _>(name).map(Value::String);
    let name = text(column("name").as_ref(), MAX_NAME);
    RoutingPolicy {
        definition: RoutingPolicyDefinition {
            name: if name.is_empty() { "Routing policy".to_string() } else { name },
            description: text(column("description").as_ref(), MAX_DESCRIPTION),
            scope_account_id: optional_text(column("scope_account_id").as_ref(), 80),
            position: f64::from(row.get::<i32, _>("position")),
            nodes,
            edges,
        },
        id: row.get("id"),
        project_id: row.get("project_id"),
        version: i64::from(row.get::<i32, _>("version")),
        created_at: Some(iso_opt(row.get("created_at"))),
        updated_at: Some(iso_opt(row.get("updated_at"))),
    }
}

pub async fn list_routing_policies(db: &PgPool, project_id: &str) -> sqlx::Result<Vec<RoutingPolicy>> {
    let rows = sqlx::query(
        "select * from routing_policies where project_id = $1 and archived_at is null order by position asc, created_at asc",
    )
    .bind(project_id)
    .fetch_all(db)
    .await?;
    Ok(rows.iter().map(policy_from_row).collect())
}

async fn live_row(db: &PgPool, id: &str) -> sqlx::Result<Option<PgRow>> {
    sqlx::query("select * from routing_policies where id = $1 and archived_at is null").bind(id).fetch_optional(db).await
}

pub async fn get_routing_policy(db: &PgPool, id: &str) -> sqlx::Result<Option<RoutingPolicy>> {
    Ok(live_row(db, id).await?.as_ref().map(policy_from_row))
}

/// Coerce a client-authored policy body. The graph is data; node behaviour
/// is resolved by the registry, so an unknown node kind is caught by
/// validation rather than being trusted here.
pub fn parse_policy_draft(value: &Value) -> RoutingPolicyDefinition {
    let row = config_record(value);
    let (nodes, edges) = graph_of(&row);
    RoutingPolicyDefinition {
        name: text(row.get("name"), MAX_NAME),
        description: text(row.get("description"), MAX_DESCRIPTION),
        scope_account_id: optional_text(either(&row, "scopeAccountId", "scope_account_id"), 80),
        position: finite(row.get("position"), 0.0),
        nodes,
        edges,
    }
}

/// A new policy starts as a valid graph, so "New policy" is immediately usable.
fn starter_graph(catalog: &RoutingCatalog, allowed: Option<&[String]>) -> (Vec<RoutingNode>, Vec<RoutingEdge>) {
    let first = catalog.values().find(|entry| {
        entry.status == autopilot_contracts::harness::HarnessModelStatus::Ok
            && !entry.models.is_empty()
            && allowed.is_none_or(|allowed| entry.adapter == "scripted" || allowed.contains(&entry.adapter))
    });
    let fallback_model = first.map_or_else(String::new, |entry| format!("{}/{}", entry.adapter, entry.models[0].id));
    let input = RoutingNode {
        id: new_id("rnode"),
        kind: "input.context".into(),
        label: "Context / input".into(),
        config: Map::new(),
        position: RoutingPosition { x: 40.0, y: 60.0 },
    };
    let fallback = RoutingNode {
        id: new_id("rnode"),
        kind: "model.fallback".into(),
        label: "Fallback".into(),
        config: config_record(&json!({ "model": fallback_model })),
        position: RoutingPosition { x: 380.0, y: 60.0 },
    };
    let edge = RoutingEdge {
        id: new_id("redge"),
        from_node: input.id.clone(),
        from_port: "next".into(),
        to_node: fallback.id.clone(),
        to_port: "in".into(),
    };
    (vec![input, fallback], vec![edge])
}

/// Why a write was refused; `report` when validation was what refused it.
#[derive(Debug)]
pub struct Refusal {
    pub error: String,
    pub report: Option<RoutingValidationReport>,
}

impl Refusal {
    fn new(error: impl Into<String>) -> Refusal {
        Refusal { error: error.into(), report: None }
    }
    fn invalid(report: RoutingValidationReport) -> Refusal {
        Refusal { error: readable_errors(&report), report: Some(report) }
    }
}

pub type Outcome<T> = anyhow::Result<Result<T, Refusal>>;

fn readable_errors(report: &RoutingValidationReport) -> String {
    report.errors.iter().map(|error| error.message.as_str()).collect::<Vec<_>>().join(" ")
}

fn options(catalog: RoutingCatalog, configuration: &Value, scope: Option<String>) -> RoutingValidationOptions {
    RoutingValidationOptions { catalog, allowed_harnesses: allowed_harnesses(configuration), scope_account_id: scope }
}

fn definition_json(definition: &RoutingPolicyDefinition) -> Value {
    serde_json::to_value(definition).expect("a policy definition serializes")
}

async fn read_back(db: &PgPool, id: &str) -> Outcome<RoutingPolicy> {
    Ok(get_routing_policy(db, id).await?.ok_or_else(|| Refusal::new("The policy could not be read back.")))
}

pub async fn create_routing_policy(db: &PgPool, project_id: &str, body: &Value) -> Outcome<RoutingPolicy> {
    let Some(configuration) = project_configuration(db, project_id).await? else {
        return Ok(Err(Refusal::new("Unknown project.")));
    };
    let mut seed = parse_policy_draft(body);
    let catalog = load_routing_catalog(db).await?;
    if seed.nodes.is_empty() {
        (seed.nodes, seed.edges) = starter_graph(&catalog, allowed_harnesses(&configuration).as_deref());
    }
    if seed.name.is_empty() {
        seed.name = "Routing policy".into();
    }
    if seed.nodes.is_empty() {
        return Ok(Err(Refusal::new(
            "No live model is available to start a routing policy. Refresh a harness and retry.",
        )));
    }
    if !js::truthy(Some(body)) || config_record(body).get("position").is_none() {
        let count: i32 =
            sqlx::query_scalar("select count(*)::int from routing_policies where project_id = $1 and archived_at is null")
                .bind(project_id)
                .fetch_one(db)
                .await?;
        seed.position = f64::from(count);
    }
    let report = validate_routing_policy(
        &seed,
        routing_node_registry(),
        &options(catalog, &configuration, seed.scope_account_id.clone()),
    );
    if !report.ok {
        return Ok(Err(Refusal::invalid(report)));
    }
    let id = new_id("rpol");
    sqlx::query(
        "insert into routing_policies (id, project_id, name, description, scope_account_id, position, version, definition)
         values ($1,$2,$3,$4,$5,$6,1,$7::jsonb)",
    )
    .bind(&id)
    .bind(project_id)
    .bind(&seed.name)
    .bind(&seed.description)
    .bind(&seed.scope_account_id)
    .bind(seed.position.trunc() as i32)
    .bind(definition_json(&seed))
    .execute(db)
    .await?;
    read_back(db, &id).await
}

pub async fn update_routing_policy(db: &PgPool, id: &str, body: &Value) -> Outcome<RoutingPolicy> {
    let Some(existing) = live_row(db, id).await? else { return Ok(Err(Refusal::new("Unknown routing policy."))) };
    let project_id: String = existing.get("project_id");
    let Some(configuration) = project_configuration(db, &project_id).await? else {
        return Ok(Err(Refusal::new("Unknown project.")));
    };
    let stored = |name: &str| existing.get::<Option<String>, _>(name).map(Value::String);
    let mut draft = parse_policy_draft(body);
    if draft.name.is_empty() {
        draft.name = Some(text(stored("name").as_ref(), MAX_NAME))
            .filter(|name| !name.is_empty())
            .unwrap_or_else(|| "Routing policy".into());
    }
    if draft.scope_account_id.is_none() {
        draft.scope_account_id = optional_text(stored("scope_account_id").as_ref(), 80);
    }
    if draft.description.is_empty() {
        draft.description = text(stored("description").as_ref(), MAX_DESCRIPTION);
    }
    if config_record(body).get("position").is_none() {
        draft.position = f64::from(existing.get::<i32, _>("position"));
    }
    let catalog = load_routing_catalog(db).await?;
    let report = validate_routing_policy(
        &draft,
        routing_node_registry(),
        &options(catalog, &configuration, draft.scope_account_id.clone()),
    );
    if !report.ok {
        return Ok(Err(Refusal::invalid(report)));
    }
    let version = existing.get::<i32, _>("version") + 1;
    sqlx::query(
        "update routing_policies
            set name = $2, description = $3, scope_account_id = $4, position = $5,
                version = $6, definition = $7::jsonb, updated_at = now()
          where id = $1",
    )
    .bind(id)
    .bind(&draft.name)
    .bind(&draft.description)
    .bind(&draft.scope_account_id)
    .bind(draft.position.trunc() as i32)
    .bind(version)
    .bind(definition_json(&draft))
    .execute(db)
    .await?;
    read_back(db, id).await
}

pub async fn archive_routing_policy(db: &PgPool, id: &str) -> Outcome<()> {
    let Some(row) = live_row(db, id).await? else { return Ok(Err(Refusal::new("Unknown routing policy."))) };
    let configuration = project_configuration(db, &row.get::<String, _>("project_id")).await?.unwrap_or(Value::Null);
    let selection = project_routing_selection(&configuration);
    if selection.mode == RoutingSelectionMode::Policy && selection.policy_id.as_deref() == Some(id) {
        return Ok(Err(Refusal::new(
            "This policy is the project's selected route. Select automatic routing or another policy first.",
        )));
    }
    sqlx::query("update routing_policies set archived_at = now(), updated_at = now() where id = $1")
        .bind(id)
        .execute(db)
        .await?;
    Ok(Ok(()))
}

/* ------------------------------------------------------------------ */
/* Validation and dry run for a draft                                  */
/* ------------------------------------------------------------------ */

/// The report with the coerced draft beside it, as `{ ...report, policy }`.
pub async fn validate_policy_draft(db: &PgPool, project_id: &str, body: &Value) -> anyhow::Result<Value> {
    let policy = parse_policy_draft(body);
    let report = match project_configuration(db, project_id).await? {
        None => RoutingValidationReport {
            ok: false,
            errors: vec![RoutingIssue { code: "project".into(), message: "Unknown project.".into(), node_id: None, edge_id: None }],
            warnings: Vec::new(),
        },
        Some(configuration) => validate_routing_policy(
            &policy,
            routing_node_registry(),
            &options(load_routing_catalog(db).await?, &configuration, policy.scope_account_id.clone()),
        ),
    };
    let mut out = config_record(&serde_json::to_value(report)?);
    out.insert("policy".into(), serde_json::to_value(&policy)?);
    Ok(Value::Object(out))
}

pub async fn dry_run_policy_draft(
    db: &PgPool,
    project_id: &str,
    body: &Value,
    sample: &RoutingSample,
) -> anyhow::Result<RoutingDryRun> {
    let definition = parse_policy_draft(body);
    let persisted = config_record(body);
    let scope = definition.scope_account_id.clone();
    let draft = RoutingPolicy {
        id: Some(text(persisted.get("id"), 80)).filter(|id| !id.is_empty()).unwrap_or_else(|| "draft".into()),
        project_id: project_id.to_string(),
        version: finite(persisted.get("version"), 1.0).trunc().max(1.0) as i64,
        definition,
        created_at: None,
        updated_at: None,
    };
    let options = match project_configuration(db, project_id).await? {
        None => RoutingValidationOptions::default(),
        Some(configuration) => options(load_routing_catalog(db).await?, &configuration, scope),
    };
    Ok(dry_run_routing_policy(&draft, routing_node_registry(), sample, &options))
}

/* ------------------------------------------------------------------ */
/* Applying a policy to new work                                       */
/* ------------------------------------------------------------------ */

/// What a project's selected policy routes one new work item to.
pub struct PolicyRoute {
    pub adapter: String,
    pub model: String,
    pub policy_id: String,
    pub policy_name: String,
    pub policy_version: i64,
    pub node_path: Vec<String>,
    pub reasons: Vec<String>,
}

/// `resolvePolicyRoute`: the selected policy's route for a new work item;
/// `Ok(None)` with automatic routing, `Err` when the policy cannot route it.
pub async fn resolve_policy_route(db: &PgPool, project_id: &str, sample: &RoutingSample) -> anyhow::Result<Result<Option<PolicyRoute>, String>> {
    let Some(configuration) = project_configuration(db, project_id).await? else { return Ok(Err("Unknown project.".into())) };
    let selection = project_routing_selection(&configuration);
    let Some(policy_id) = selection.policy_id.filter(|id| selection.mode == RoutingSelectionMode::Policy && !id.is_empty()) else {
        return Ok(Ok(None));
    };
    let Some(policy) = get_routing_policy(db, &policy_id).await?.filter(|policy| policy.project_id == project_id) else {
        return Ok(Err("The project's selected routing policy no longer exists. Choose another policy or automatic routing.".into()));
    };
    let scope = policy.definition.scope_account_id.clone();
    let result = dry_run_routing_policy(&policy, routing_node_registry(), sample, &options(load_routing_catalog(db).await?, &configuration, scope));
    match (result.ok, result.adapter, result.model) {
        (true, Some(adapter), Some(model)) if !adapter.is_empty() && !model.is_empty() => Ok(Ok(Some(PolicyRoute {
            adapter,
            model,
            policy_id: policy.id.clone(),
            policy_name: policy.definition.name.clone(),
            policy_version: policy.version,
            node_path: result.path.iter().map(|step| step.node_id.clone()).collect(),
            reasons: result.path.iter().map(|step| format!("{}: {}", step.label, step.detail)).collect(),
        }))),
        _ => {
            let reasons = result.errors.iter().map(|error| error.message.as_str()).collect::<Vec<_>>().join(" ");
            let reasons = if reasons.is_empty() { "no model was resolved.".to_string() } else { reasons };
            Ok(Err(format!("The project's routing policy \"{}\" cannot route this task: {reasons}", policy.definition.name)))
        }
    }
}

/* ------------------------------------------------------------------ */
/* Project selection                                                   */
/* ------------------------------------------------------------------ */

pub async fn load_routing_selection(db: &PgPool, project_id: &str) -> anyhow::Result<RoutingSelection> {
    Ok(project_configuration(db, project_id).await?.map_or_else(automatic_routing, |c| project_routing_selection(&c)))
}

pub async fn save_routing_selection(
    db: &PgPool,
    project_id: &str,
    selection: &RoutingSelection,
) -> Outcome<RoutingSelection> {
    let Some(configuration) = project_configuration(db, project_id).await? else {
        return Ok(Err(Refusal::new("Unknown project.")));
    };
    let is_policy = selection.mode == RoutingSelectionMode::Policy;
    let chosen = if is_policy {
        optional_text(selection.policy_id.as_ref().map(|id| Value::String(id.clone())).as_ref(), 80)
    } else {
        None
    };
    if is_policy && chosen.is_none() {
        return Ok(Err(Refusal::new("Choose a policy or select automatic routing.")));
    }
    if let Some(chosen) = &chosen {
        let policy = get_routing_policy(db, chosen).await?.filter(|policy| policy.project_id == project_id);
        let Some(policy) = policy else {
            return Ok(Err(Refusal::new("That policy does not belong to this project.")));
        };
        let report = validate_routing_policy(
            &policy.definition,
            routing_node_registry(),
            &options(load_routing_catalog(db).await?, &configuration, policy.definition.scope_account_id.clone()),
        );
        if !report.ok {
            return Ok(Err(Refusal::new(format!("This policy cannot be selected yet: {}", readable_errors(&report)))));
        }
    }
    let account = selection
        .account_id
        .clone()
        .flatten()
        .and_then(|account| optional_text(Some(&Value::String(account)), 80));
    // As the TypeScript API did: the configuration written back is the
    // effective one, with the global harness defaults resolved into it.
    let next = with_project_routing_selection(
        &configuration,
        &RoutingSelection { mode: selection.mode, policy_id: chosen, account_id: account.map(Some) },
    );
    let next = Value::Object(next);
    sqlx::query("update projects set configuration = $2::jsonb, updated_at = now() where id = $1")
        .bind(project_id)
        .bind(&next)
        .execute(db)
        .await?;
    Ok(Ok(project_routing_selection(&next)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drafts_are_coerced_and_capped() {
        let long = "x".repeat(500);
        let draft = parse_policy_draft(&json!({
            "name": format!("  {long}  "),
            "scope_account_id": " acct ",
            "position": 3.5,
            "nodes": [
                { "id": "a", "kind": "input.context", "position": { "x": 1, "y": "bad" } },
                { "id": "", "kind": "model.target" },
                "not a node",
            ],
            "edges": [
                { "id": "e", "fromNode": "a", "fromPort": "next", "toNode": "b", "toPort": "in" },
                { "id": "f", "fromNode": "a" },
            ],
        }));
        assert_eq!(js::length(&draft.name), MAX_NAME);
        assert_eq!(draft.scope_account_id.as_deref(), Some("acct"), "the snake-case key is accepted too");
        assert_eq!(draft.position, 3.5);
        assert_eq!(draft.nodes.len(), 1);
        assert_eq!(draft.nodes[0].label, "input.context", "an unlabelled node is named after its kind");
        assert_eq!((draft.nodes[0].position.x, draft.nodes[0].position.y), (1.0, 0.0));
        assert_eq!(draft.edges.len(), 1);
        let empty = parse_policy_draft(&Value::Null);
        assert!(empty.name.is_empty() && empty.nodes.is_empty() && empty.scope_account_id.is_none());
    }

    #[test]
    fn the_starter_graph_targets_the_first_allowed_live_model() {
        let entry = |adapter: &str, model: &str| RoutingCatalogEntry {
            adapter: adapter.into(),
            status: autopilot_contracts::harness::HarnessModelStatus::Ok,
            models: vec![RoutingCatalogModel { id: model.into(), label: None, default: None }],
            detail: None,
        };
        let catalog = routing_catalog_from_entries(&[entry("claude", "sonnet"), entry("codex", "gpt-5")]);
        let (nodes, edges) = starter_graph(&catalog, Some(&["codex".to_string()]));
        assert_eq!(nodes[1].config.get("model"), Some(&json!("codex/gpt-5")));
        assert_eq!((edges[0].from_node.as_str(), edges[0].to_node.as_str()), (nodes[0].id.as_str(), nodes[1].id.as_str()));
        let (nodes, _) = starter_graph(&RoutingCatalog::new(), None);
        assert_eq!(nodes[1].config.get("model"), Some(&json!("")));
    }
}
