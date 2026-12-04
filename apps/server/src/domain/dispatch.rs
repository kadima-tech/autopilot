//! Dispatch with `AUTOPILOT_WORKER_HUB=rust`: which connected worker has a
//! free slot, which source's turn it gets next and, for workstream runs, which
//! queued run. Port of `WorkerHub.dispatch`, `claimFairly` and the candidate
//! selection of `WorkstreamTurnSource.claimNext`.
//!
//! With `AUTOPILOT_PLUGIN_HOST=rust` workstream runs and design turns are
//! granted here (`workstream_grant.rs`, `design_agent.rs`); the other
//! sources' grants are built by the TypeScript hub, which this asks over the
//! link (`grant`). A slot counts the connection's active `leases` rows, its
//! running design turns when they are granted here, and the turns the
//! TypeScript sources hold in memory, which the TypeScript hub reports at the
//! start of every pass (`dispatch-state`). See "Dispatch" in `docs/server.md`.
//! With the plugin host Rust too every source is granted and counted here
//! (node turns from `node_turns`, planning and supervisor turns from their
//! rows), in this module's own order (`SOURCES`), over the workspace mode the
//! hub keeps per connection, so nothing is asked of the TypeScript hub.

use std::collections::{HashMap, HashSet};

use anyhow::{anyhow, Result};
use autopilot_contracts::computers::agents_per_computer;
use serde_json::{json, Value};
use sqlx::Row;

use crate::domain::node_turns;
use crate::domain::project_task_start::{agent_capacity_refusal, Computer};
use crate::domain::design_agent::{self, DesignLeaseContext, DESIGN};
use crate::domain::runtime_capabilities::offered_capabilities;
use crate::domain::turn_store::running_per_runtime;
use crate::domain::worker_hub::{Answered, WorkerHub};
use crate::domain::workstream_grant::{self, ClaimOptions};
use crate::domain::planning_turns;
use crate::domain::supervisor_turns::{self, SUPERVISOR};

/// At most this many dispatch passes follow one wake, as `tick` drains.
pub const PASSES_PER_WAKE: usize = 10;
const WORKSTREAM: &str = "workstream";
const NODE: &str = "node";
const PLANNING: &str = "planning";
/// The turn sources in the order `claimFairly` takes them, as the TypeScript
/// hub lists them; with the run lifecycle here every one is granted here.
pub const SOURCES: [&str; 5] = [WORKSTREAM, NODE, PLANNING, DESIGN, SUPERVISOR];

/// The runs `WorkstreamTurnSource.claimNext` considers, oldest first.
const CANDIDATES: &str = "select r.id, r.workstream_id, r.adapter
   from runs r
   join workstreams w on w.id = r.workstream_id
   join tasks t on t.id = r.task_id
  where r.status in ('queued','recovering')
  order by r.created_at asc
  limit 50";

/// One connection that takes leases, as one pass sees it.
struct Slot {
    conn: u64,
    runtime_id: String,
    incarnation: Option<String>,
    git: bool,
    forge_workspace: bool,
    max: i64,
    active: i64,
    adapters: Vec<Value>,
    drained: bool,
}

/// The workspace modes some leasing connection takes.
struct Fleet {
    forge: bool,
    mirror: bool,
}

/// Every connection that takes leases, with what it holds, and the fleet's workspace modes.
async fn leasing_slots(hub: &WorkerHub) -> Result<(Vec<Slot>, Fleet)> {
    let leasable = |mode: &str| mode == "shared" || mode == "git";
    let connections: Vec<(u64, String, Option<String>, String, i64)> = if hub.run_context().is_some() {
        // Every turn is counted from its rows here, and the hub keeps each connection's workspace mode.
        hub.leasing_connections()
            .into_iter()
            .filter_map(|(conn, runtime_id, incarnation, mode)| mode.filter(|mode| leasable(mode)).map(|mode| (conn, runtime_id, incarnation, mode, 0)))
            .collect()
    } else {
        let reported = hub.ask(json!({ "type": "dispatch-state" })).await?;
        let held: HashMap<String, (u64, String, i64)> = reported["runtimes"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|state| {
                let runtime = state["runtimeId"].as_str()?.to_string();
                let mode = state["mode"].as_str().unwrap_or_default().to_string();
                Some((runtime, (state["conn"].as_u64()?, mode, state["turns"].as_i64().unwrap_or(0))))
            })
            .collect();
        hub.leasing_connections()
            .into_iter()
            .filter_map(|(conn, runtime_id, incarnation, _)| {
                let (held_conn, mode, turns) = held.get(&runtime_id)?;
                (*held_conn == conn && leasable(mode)).then(|| (conn, runtime_id, incarnation, mode.clone(), *turns))
            })
            .collect()
    };
    if connections.is_empty() {
        return Ok((Vec::new(), Fleet { forge: false, mirror: false }));
    }

    let db = hub.db();
    crate::plugins::refresh_harness_registry(db).await?;
    let ids: Vec<&str> = connections.iter().map(|(_, id, ..)| id.as_str()).collect();
    let rows = sqlx::query("select id, max_concurrent, capabilities from runtimes where id = any($1)").bind(&ids).fetch_all(db).await?;
    let mut runtimes: HashMap<String, (Option<i32>, Value)> = HashMap::new();
    for row in rows {
        runtimes.insert(row.try_get("id")?, (row.try_get("max_concurrent")?, row.try_get::<Option<Value>, _>("capabilities")?.unwrap_or(Value::Null)));
    }
    let leases: HashMap<String, i64> = sqlx::query_as(
        "select runtime_id, count(*)::bigint from leases where status = 'active' and runtime_id = any($1) group by runtime_id",
    )
    .bind(&ids)
    .fetch_all(db)
    .await?
    .into_iter()
    .collect();
    let nodes: HashMap<String, i64> = if hub.run_context().is_some() { node_turns::running_on(db, &ids).await? } else { HashMap::new() };
    let turns_here: HashMap<String, i64> = if hub.run_context().is_some() {
        let surfaces: Vec<&str> = [DESIGN, SUPERVISOR].into_iter().chain(planning_turns::SURFACES.iter().copied()).collect();
        running_per_runtime(db, &surfaces).await?.into_iter().collect()
    } else {
        HashMap::new()
    };
    let deployment_default = std::env::var("AUTOPILOT_MAX_CONCURRENT_RUNS").ok().map(Value::String);

    let slots: Vec<Slot> = connections
        .into_iter()
        .map(|(conn, runtime_id, incarnation, mode, turns)| {
            let (setting, reported) = runtimes.get(&runtime_id).cloned().unwrap_or((None, Value::Null));
            let capabilities = crate::db::stored_json(&reported);
            let offered = offered_capabilities(&capabilities);
            Slot {
                max: agents_per_computer(setting.map(Value::from).as_ref(), Some(&capabilities), deployment_default.as_ref()),
                active: leases.get(&runtime_id).copied().unwrap_or(0)
                    + turns
                    + turns_here.get(&runtime_id).copied().unwrap_or(0)
                    + nodes.get(&runtime_id).copied().unwrap_or(0),
                adapters: offered.get("adapters").and_then(Value::as_array).cloned().unwrap_or_default(),
                forge_workspace: capabilities.get("forgeWorkspace") == Some(&Value::Bool(true)),
                git: mode == "git",
                conn,
                runtime_id,
                incarnation,
                drained: false,
            }
        })
        .collect();
    let pushes_to_forge = |slot: &Slot| slot.git && slot.forge_workspace;
    let fleet = Fleet { forge: slots.iter().any(pushes_to_forge), mirror: slots.iter().any(|slot| !pushes_to_forge(slot)) };
    Ok((slots, fleet))
}

/// The connected computers' agent slots and the work queued for them, as
/// `capacityRefusal` reads them (`agentSlots`, `agentCapacity`): the answer
/// to whether a board start may add another worker now.
pub async fn capacity_refusal(hub: &WorkerHub) -> Result<Option<String>> {
    let (slots, _) = leasing_slots(hub).await?;
    if slots.is_empty() {
        return Ok(None);
    }
    let db = hub.db();
    let ids: Vec<&str> = slots.iter().map(|slot| slot.runtime_id.as_str()).collect();
    let names: HashMap<String, Option<String>> =
        sqlx::query_as("select id, name from runtimes where id = any($1)").bind(&ids).fetch_all(db).await?.into_iter().collect();
    let mut adapters: Vec<&str> = Vec::new();
    for adapter in slots.iter().flat_map(|slot| slot.adapters.iter().filter_map(Value::as_str)) {
        if !adapters.contains(&adapter) {
            adapters.push(adapter);
        }
    }
    let queued: i64 = sqlx::query_scalar(
        "select (select count(*) from runs where status in ('queued','recovering') and waiting is null and adapter = any($1::text[]))::bigint
              + (select count(*) from chat_turns where status = 'queued' and waiting is null and adapter = any($1::text[]))::bigint",
    )
    .bind(&adapters)
    .fetch_one(db)
    .await?;
    let computers: Vec<Computer> = slots
        .iter()
        .map(|slot| Computer {
            name: names.get(&slot.runtime_id).cloned().flatten().filter(|name| !name.is_empty()).unwrap_or_else(|| slot.runtime_id.clone()),
            max: slot.max,
            active: slot.active,
        })
        .collect();
    Ok(agent_capacity_refusal(&computers, queued))
}

/// One pass over every connection with a free slot; true when it granted anything.
pub async fn pass(hub: &WorkerHub) -> Result<bool> {
    let (mut slots, fleet) = leasing_slots(hub).await?;
    slots.retain(|slot| slot.active < slot.max);
    if slots.is_empty() {
        return Ok(false);
    }

    let mut granted = false;
    let mut progress = true;
    while progress {
        progress = false;
        for slot in slots.iter_mut() {
            if slot.drained || slot.active >= slot.max {
                continue;
            }
            match claim_fairly(hub, slot, &fleet).await {
                Some(lease) => {
                    hub.send_text(slot.conn, lease.to_string());
                    if lease["purpose"] == DESIGN && hub.run_context().is_some() {
                        hub.leased(&slot.runtime_id, lease["workstreamId"].as_str().unwrap_or_default());
                        design_agent::announce_lease(hub.db(), &lease).await?;
                    }
                    slot.active += 1;
                    granted = true;
                    progress = true;
                }
                None => slot.drained = true,
            }
        }
    }
    Ok(granted)
}

/// `claimFairly`: the sources round-robin from the hub's cursor; the first
/// that grants wins and the next claim starts after it. A source that fails
/// is skipped for this claim.
async fn claim_fairly(hub: &WorkerHub, slot: &Slot, fleet: &Fleet) -> Option<Value> {
    let sources = if hub.run_context().is_some() { SOURCES.iter().map(|source| source.to_string()).collect() } else { hub.sources() };
    let cursor = hub.cursor();
    for offset in 0..sources.len() {
        let index = (cursor + offset) % sources.len();
        let source = &sources[index];
        let claimed = match (source.as_str(), hub.run_context()) {
            (WORKSTREAM, _) => claim_workstream(hub, slot, fleet).await,
            (DESIGN, Some(context)) => claim_design(hub, slot, context).await,
            (NODE, Some(_)) => claim_node(hub, slot).await,
            (PLANNING, Some(_)) => claim_planning(hub, slot).await,
            (SUPERVISOR, Some(_)) => claim_supervisor(hub, slot).await,
            _ => grant(hub, slot, fleet, source, None).await,
        };
        match claimed {
            Ok(Some(lease)) => {
                hub.set_cursor((index + 1) % sources.len());
                return Some(lease);
            }
            Ok(None) => {}
            Err(err) if err.is::<Answered>() => {}
            Err(err) => eprintln!("[server] could not lease a {source} turn: {err:#}"),
        }
    }
    None
}

/// The workstream half of `claimNext`: the oldest queued run this runtime's
/// adapters run whose workstream has no run in flight, granted by the TypeScript hub.
async fn claim_workstream(hub: &WorkerHub, slot: &Slot, fleet: &Fleet) -> Result<Option<Value>> {
    let db = hub.db();
    let candidates: Vec<(String, String, Option<String>)> = sqlx::query_as(CANDIDATES).fetch_all(db).await?;
    if candidates.is_empty() {
        return Ok(None);
    }
    // One run per workstream: two runs on one branch would race the fast-forward into its home.
    let busy: HashSet<String> =
        sqlx::query_scalar("select distinct workstream_id from runs where status in ('leased','running')").fetch_all(db).await?.into_iter().collect();
    for (run_id, workstream_id, adapter) in candidates {
        if busy.contains(&workstream_id) {
            continue;
        }
        if !slot.adapters.is_empty() && !adapter.is_some_and(|adapter| slot.adapters.contains(&Value::String(adapter))) {
            continue;
        }
        let lease = if hub.run_context().is_some() {
            let options = ClaimOptions {
                runtime_id: &slot.runtime_id,
                git: slot.git,
                forge_workspace: slot.forge_workspace,
                fleet_forge: fleet.forge,
                fleet_mirror: fleet.mirror,
                incarnation: slot.incarnation.as_deref(),
            };
            workstream_grant::claim_run(hub, &options, &run_id).await?
        } else {
            grant(hub, slot, fleet, WORKSTREAM, Some(&run_id)).await?
        };
        if let Some(lease) = lease {
            return Ok(Some(lease));
        }
    }
    Ok(None)
}

/// The node half of `claimNext`: the oldest queued turn this runtime's
/// adapters run, whose container a plugin in effect handles and whose
/// workstream has no turn in flight, granted here (`node_turns::claim_turn`).
async fn claim_node(hub: &WorkerHub, slot: &Slot) -> Result<Option<Value>> {
    let Some(context) = hub.run_context() else { return Ok(None) };
    let (candidates, mut busy) = node_turns::candidates(hub.db()).await?;
    for turn in candidates {
        if !slot.adapters.contains(&Value::String(turn.adapter.clone())) || !context.plugin_host.handles_turns(&turn.agent) {
            continue;
        }
        if turn.workstream_id.as_ref().is_some_and(|id| busy.contains(id)) {
            continue;
        }
        if let Some(mut lease) = node_turns::claim_turn(hub.db(), &context.plugin_host, &context.data_dir, &slot.runtime_id, &turn.id).await? {
            if slot.git {
                lease["workspace"]["transport"] = json!("git");
            }
            hub.leased(&slot.runtime_id, lease["workstreamId"].as_str().unwrap_or_default());
            return Ok(Some(lease));
        }
        // A turn claimed and then failed still holds its workstream for this pass, as in `claimNext`.
        if let Some(id) = turn.workstream_id {
            if node_turns::was_claimed(hub.db(), &turn.id).await? {
                busy.insert(id);
            }
        }
    }
    Ok(None)
}

/// A planning, breakout or canvas turn leased here (`planning_turns::claim`),
/// put the way this runtime reaches its workspace (`leaseFrame`).
async fn claim_planning(hub: &WorkerHub, slot: &Slot) -> Result<Option<Value>> {
    let planning = planning_turns::Slot { runtime_id: &slot.runtime_id, adapters: &slot.adapters, git: slot.git, forge_workspace: slot.forge_workspace };
    let Some(mut lease) = planning_turns::claim(hub, &planning).await? else { return Ok(None) };
    if slot.git {
        lease["workspace"]["transport"] = json!("git");
    }
    let surface = lease.pointer("/chat/surface").and_then(Value::as_str).unwrap_or("planning").to_string();
    let chat = lease["workstreamId"].as_str().unwrap_or_default().to_string();
    hub.chat_turn_leased(&slot.runtime_id, &surface, &chat).await;
    Ok(Some(lease))
}

/// A Head of Product or voice turn leased here (`supervisor_turns::claim`), put the way this runtime reaches its workspace.
async fn claim_supervisor(hub: &WorkerHub, slot: &Slot) -> Result<Option<Value>> {
    let supervisor = planning_turns::Slot { runtime_id: &slot.runtime_id, adapters: &slot.adapters, git: slot.git, forge_workspace: slot.forge_workspace };
    let Some(mut lease) = supervisor_turns::claim(hub, &supervisor).await? else { return Ok(None) };
    if slot.git {
        lease["workspace"]["transport"] = json!("git");
    }
    let chat = lease["workstreamId"].as_str().unwrap_or_default().to_string();
    hub.chat_turn_leased(&slot.runtime_id, SUPERVISOR, &chat).await;
    Ok(Some(lease))
}

/// A design turn granted here, put the way this connection reaches the workspace.
async fn claim_design(hub: &WorkerHub, slot: &Slot, context: &crate::domain::worker_hub::RunContext) -> Result<Option<Value>> {
    let lease_context = DesignLeaseContext { data_dir: &context.data_dir, public_url: &context.public_url };
    let mut lease = design_agent::lease(hub.db(), &lease_context, &slot.runtime_id, &slot.adapters).await?;
    if let (Some(lease), true) = (&mut lease, slot.git) {
        lease["workspace"]["transport"] = json!("git");
    }
    Ok(lease)
}

/// Ask the TypeScript hub to lease one turn to this connection (a workstream
/// run or a node turn by its id): the frame to send, or none.
async fn grant(hub: &WorkerHub, slot: &Slot, fleet: &Fleet, source: &str, id: Option<&str>) -> Result<Option<Value>> {
    let mut request = json!({
        "type": "grant",
        "conn": slot.conn,
        "runtimeId": slot.runtime_id,
        "source": source,
        "adapters": slot.adapters,
        "transport": if slot.git { "git" } else { "shared" },
        "forgeWorkspace": slot.forge_workspace,
        "fleet": { "forge": fleet.forge, "mirror": fleet.mirror },
    });
    if let Some(id) = id {
        request[if source == NODE { "turnId" } else { "runId" }] = json!(id);
    }
    if let Some(incarnation) = &slot.incarnation {
        request["incarnation"] = json!(incarnation);
    }
    let answer = hub.ask(request).await?;
    match answer.get("lease") {
        Some(Value::Object(_)) => Ok(answer.get("lease").cloned()),
        Some(Value::Null) | None => Ok(None),
        Some(other) => Err(anyhow!("the TypeScript hub answered a grant with {other}")),
    }
}
