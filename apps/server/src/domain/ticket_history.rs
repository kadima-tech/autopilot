//! A ticket's history across workstreams, harnesses and continuations, as the
//! PM reads it before judging whether work was done.
//!
//! A ticket can outlive one workstream: `workstream.forkTranscript` (the
//! user's "continue" and the PM's `fork_workstream`) carries a workstream on
//! in a new one, often on another harness or model, and archives the source;
//! a later delegate on the same ticket is a successor too. The source's last
//! run may have been cancelled (a spend limit, a stop) while its continuation
//! finished the work, so a workstream's own latest run says nothing about the
//! ticket. This module reads the whole chain and says what it came to.

use std::collections::HashMap;

use anyhow::Result;
use autopilot_contracts::js;
use autopilot_contracts::views::WorkstreamLinkRelation;
use serde_json::{json, Map, Value};
use sqlx::{PgPool, Row};

use crate::db::iso_opt;
use crate::domain::views::parse_stored_change;
use crate::domain::workstream_steps;

/// Runs still under way (or waiting to start): the chain is still working.
pub const IN_PROGRESS_RUN_STATUSES: [&str; 5] = ["queued", "leased", "running", "recovering", "pending_approval"];
const ERROR_EXCERPT: usize = 600;
const REPLY_EXCERPT: usize = 2000;
/// How far a continuation chain is followed; a cycle is impossible through
/// `forkTranscript`, this only bounds a hand-edited row.
const MAX_CHAIN_DEPTH: i32 = 20;

#[derive(Clone, Debug, PartialEq)]
pub struct ChainRun {
    pub id: String,
    pub adapter: Option<String>,
    pub model: Option<String>,
    pub status: String,
    pub error: Option<String>,
    pub summary: Option<String>,
    pub created_at: Option<String>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ChainWorkstream {
    pub id: String,
    pub title: String,
    pub status: String,
    pub archived: bool,
    pub continued_from: Option<String>,
    pub created_at: Option<String>,
    pub pr_number: Option<i64>,
    pub pr_url: Option<String>,
    /// The change request as the forge last reported it (`pr_status`).
    pub change: Option<Map<String, Value>>,
    /// Oldest first.
    pub runs: Vec<ChainRun>,
}

impl ChainWorkstream {
    fn latest_run(&self) -> Option<&ChainRun> {
        self.runs.last()
    }

    fn merged(&self) -> bool {
        self.status == "done" || self.change.as_ref().is_some_and(|change| change.get("merged") == Some(&Value::Bool(true)))
    }
}

/// `adapter/model` (or just the adapter) a run ran on.
fn harness_label(run: &ChainRun) -> Option<String> {
    match (run.adapter.as_deref(), run.model.as_deref().filter(|model| !model.is_empty())) {
        (Some(adapter), Some(model)) => Some(format!("{adapter}/{model}")),
        (Some(adapter), None) => Some(adapter.to_string()),
        _ => None,
    }
}

/// The workstreams of one ticket (oldest first) with their continuation links.
pub struct TicketChain<'a> {
    workstreams: &'a [ChainWorkstream],
}

impl<'a> TicketChain<'a> {
    pub fn new(workstreams: &'a [ChainWorkstream]) -> Self {
        Self { workstreams }
    }

    fn continued_by(&self, id: &str) -> Vec<&'a ChainWorkstream> {
        self.workstreams.iter().filter(|ws| ws.continued_from.as_deref() == Some(id)).collect()
    }

    /// The workstreams nothing continues: where the ticket's work stands now.
    /// Live ones win over archived ones, so an archived source superseded by a
    /// newer workstream on the ticket (linked or not) is not the ticket's state.
    fn heads(&self) -> Vec<&'a ChainWorkstream> {
        let ends: Vec<&ChainWorkstream> = self.workstreams.iter().filter(|ws| self.continued_by(&ws.id).is_empty()).collect();
        let live: Vec<&ChainWorkstream> = ends.iter().copied().filter(|ws| !ws.archived).collect();
        if live.is_empty() {
            ends
        } else {
            live
        }
    }

    /// The newest workstream on the ticket that is not archived: where a
    /// question or a message reaches the ticket's worker.
    pub fn live_workstream(&self) -> Option<&'a ChainWorkstream> {
        self.workstreams.iter().rev().find(|ws| !ws.archived)
    }

    /// What the chain came to, read from every workstream rather than one
    /// workstream's latest run: `finished` (merged, or a head's latest run
    /// completed), `working`, `stopped` (a head's latest run failed or was
    /// cancelled and nothing after it finished) or `not_started`.
    pub fn outcome(&self) -> Value {
        let described = |ws: &ChainWorkstream| {
            let run = ws.latest_run();
            let on = run.and_then(harness_label).map(|label| format!(" on {label}")).unwrap_or_default();
            (format!("workstream {} ({})", ws.id, ws.title), on)
        };
        let earlier_failures = |head: &ChainWorkstream| -> Vec<String> {
            self.workstreams
                .iter()
                .filter(|ws| ws.id != head.id)
                .filter_map(|ws| {
                    let run = ws.latest_run()?;
                    matches!(run.status.as_str(), "failed" | "cancelled" | "stalled" | "paused").then(|| {
                        let on = harness_label(run).map(|label| format!(" on {label}")).unwrap_or_default();
                        format!("{}'s run{on} was {}", ws.id, run.status)
                    })
                })
                .collect()
        };
        let finished = |head: &ChainWorkstream, detail: String| {
            let failures = earlier_failures(head);
            let detail = if failures.is_empty() {
                detail
            } else {
                format!("{detail}; earlier in the chain {}, and that does not mean the ticket saw no work", failures.join(", "))
            };
            json!({ "state": "finished", "workstreamId": head.id, "detail": detail })
        };
        if let Some(ws) = self.workstreams.iter().rev().find(|ws| ws.merged()) {
            let (name, _) = described(ws);
            return finished(ws, format!("{name} was merged"));
        }
        let heads = self.heads();
        if let Some(ws) = heads.iter().find(|ws| ws.latest_run().is_some_and(|run| IN_PROGRESS_RUN_STATUSES.contains(&run.status.as_str()))) {
            let (name, on) = described(ws);
            let status = ws.latest_run().map(|run| run.status.as_str()).unwrap_or_default();
            return json!({ "state": "working", "workstreamId": ws.id, "detail": format!("{name} has a run {status}{on}") });
        }
        if let Some(ws) = heads.iter().rev().find(|ws| ws.latest_run().is_some_and(|run| run.status == "completed")) {
            let (name, on) = described(ws);
            let change = ws.pr_url.as_ref().map(|url| format!(", change request {url}")).unwrap_or_default();
            return finished(ws, format!("{name} finished its latest run{on}{change}"));
        }
        if let Some(ws) = heads.iter().rev().find(|ws| ws.latest_run().is_some()) {
            let (name, on) = described(ws);
            let run = ws.latest_run().expect("found with a run");
            let error = run.error.as_deref().map(|error| format!(": {}", js::truncate(error, 300))).unwrap_or_default();
            let completed_before = self.workstreams.iter().flat_map(|ws| &ws.runs).any(|run| run.status == "completed");
            let earlier = if completed_before { "; an earlier run in the chain completed, so read its reply before saying no work was done" } else { "" };
            return json!({ "state": "stopped", "workstreamId": ws.id, "detail": format!("{name}'s latest run{on} was {}{error}{earlier}", run.status) });
        }
        json!({ "state": "not_started", "workstreamId": Value::Null, "detail": "no run has started on this ticket" })
    }

    fn workstream_entry(&self, ws: &ChainWorkstream, full: bool, replies: &HashMap<String, String>) -> Value {
        let mut harnesses: Vec<String> = Vec::new();
        for label in ws.runs.iter().filter_map(harness_label) {
            if !harnesses.contains(&label) {
                harnesses.push(label);
            }
        }
        let mut out = Map::new();
        out.insert("id".into(), json!(ws.id));
        out.insert("title".into(), json!(ws.title));
        out.insert("status".into(), json!(ws.status));
        out.insert("archived".into(), json!(ws.archived));
        out.insert("continuedFrom".into(), json!(ws.continued_from));
        out.insert("continuedBy".into(), json!(self.continued_by(&ws.id).iter().map(|next| next.id.clone()).collect::<Vec<_>>()));
        out.insert("createdAt".into(), json!(ws.created_at));
        out.insert("harnesses".into(), json!(harnesses));
        out.insert("runCount".into(), json!(ws.runs.len()));
        out.insert("latestRun".into(), ws.latest_run().map_or(Value::Null, |run| run_entry(run, false)));
        out.insert("changeRequest".into(), change_entry(ws));
        if full {
            out.insert("runs".into(), Value::Array(ws.runs.iter().map(|run| run_entry(run, true)).collect()));
            out.insert("reply".into(), replies.get(&ws.id).map_or(Value::Null, |reply| json!(js::truncate(reply, REPLY_EXCERPT))));
        }
        Value::Object(out)
    }

    /// The chain as context shows it: each workstream with its links and the
    /// harnesses it ran on, and the outcome. `full` adds every run and each
    /// workstream's latest reply (the ticket read).
    pub fn view(&self, full: bool, replies: &HashMap<String, String>) -> Value {
        json!({
            "outcome": self.outcome(),
            "liveWorkstreamId": self.live_workstream().map(|ws| ws.id.clone()),
            "workstreams": self.workstreams.iter().map(|ws| self.workstream_entry(ws, full, replies)).collect::<Vec<_>>(),
        })
    }
}

fn run_entry(run: &ChainRun, full: bool) -> Value {
    let mut out = Map::new();
    if full {
        out.insert("id".into(), json!(run.id));
        out.insert("createdAt".into(), json!(run.created_at));
        out.insert("summary".into(), run.summary.as_deref().map_or(Value::Null, |summary| json!(js::truncate(summary, ERROR_EXCERPT))));
    }
    out.insert("status".into(), json!(run.status));
    out.insert("adapter".into(), json!(run.adapter));
    out.insert("model".into(), json!(run.model));
    out.insert("error".into(), run.error.as_deref().map_or(Value::Null, |error| json!(js::truncate(error, ERROR_EXCERPT))));
    Value::Object(out)
}

fn change_entry(ws: &ChainWorkstream) -> Value {
    match (&ws.change, ws.pr_number, &ws.pr_url) {
        (Some(change), _, _) => json!({
            "number": change.get("number"),
            "url": change.get("url").cloned().or_else(|| ws.pr_url.clone().map(Value::String)),
            "state": change.get("state"),
            "merged": change.get("merged"),
        }),
        (None, None, None) => Value::Null,
        (None, number, url) => json!({ "number": number, "url": url, "state": "not read yet" }),
    }
}

/// Every workstream on these tickets, archived ones too, with their runs, by
/// ticket id; oldest workstream and run first.
pub async fn load_chains(db: &PgPool, task_ids: &[String]) -> Result<HashMap<String, Vec<ChainWorkstream>>> {
    if task_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query(
        "select id, project_task_id, title, status, archived, created_at, pr_number, pr_url, pr_status
           from workstreams where project_task_id = any($1) order by created_at asc, id asc",
    )
    .bind(task_ids)
    .fetch_all(db)
    .await?;
    let ids: Vec<String> = rows.iter().map(|row| row.try_get("id")).collect::<sqlx::Result<_>>()?;
    let mut links = links(db, &ids).await?;
    let mut runs: HashMap<String, Vec<ChainRun>> = HashMap::new();
    if !ids.is_empty() {
        let found = sqlx::query(
            "select id, workstream_id, adapter, model, status, error, summary, created_at from runs
              where workstream_id = any($1) order by created_at asc, id asc",
        )
        .bind(&ids)
        .fetch_all(db)
        .await?;
        for row in found {
            runs.entry(row.try_get("workstream_id")?).or_default().push(ChainRun {
                id: row.try_get("id")?,
                adapter: row.try_get("adapter")?,
                model: row.try_get("model")?,
                status: row.try_get("status")?,
                error: row.try_get::<Option<String>, _>("error")?.filter(|error| !js::trim(error).is_empty()),
                summary: row.try_get::<Option<String>, _>("summary")?.filter(|summary| !js::trim(summary).is_empty()),
                created_at: iso_opt(row.try_get("created_at")?),
            });
        }
    }
    let mut chains: HashMap<String, Vec<ChainWorkstream>> = HashMap::new();
    for row in rows {
        let id: String = row.try_get("id")?;
        let task: String = row.try_get("project_task_id")?;
        chains.entry(task).or_default().push(ChainWorkstream {
            runs: runs.remove(&id).unwrap_or_default(),
            continued_from: links.remove(&id).and_then(|(from, _)| from),
            id,
            title: row.try_get("title")?,
            status: row.try_get("status")?,
            archived: row.try_get("archived")?,
            created_at: iso_opt(row.try_get("created_at")?),
            pr_number: row.try_get::<Option<i32>, _>("pr_number")?.map(i64::from),
            pr_url: row.try_get("pr_url")?,
            change: parse_stored_change(row.try_get("pr_status")?),
        });
    }
    Ok(chains)
}

/// Each workstream's continuation links among `ids` (`continue` in
/// `workstream_links`, see `workstream_steps`): what it continues and what
/// continues it.
pub async fn links(db: &PgPool, ids: &[String]) -> Result<HashMap<String, (Option<String>, Vec<String>)>> {
    let continued = |ends: Vec<Value>| -> Vec<String> {
        ends.into_iter()
            .filter(|end| end.get("relation").and_then(Value::as_str) == Some(WorkstreamLinkRelation::Continue.as_str()))
            .filter_map(|end| end.get("workstreamId").and_then(Value::as_str).map(str::to_string))
            .collect()
    };
    Ok(workstream_steps::links_of(db, ids)
        .await?
        .into_iter()
        .map(|(id, (previous, next))| (id, (continued(previous).pop(), continued(next))))
        .filter(|(_, (from, by))| from.is_some() || !by.is_empty())
        .collect())
}

/// Put `continuedFrom` and `continuedBy` on a workstream entry when it has either.
pub fn put_links(entry: &mut Value, links: Option<&(Option<String>, Vec<String>)>) {
    let Some((from, by)) = links else { return };
    if let Some(from) = from {
        entry["continuedFrom"] = json!(from);
    }
    if !by.is_empty() {
        entry["continuedBy"] = json!(by);
    }
}

/// The newest workstream that is not archived among those continuing this
/// one (directly or through further continuations): where a question or
/// message for an archived workstream reaches its worker now.
pub async fn live_successor(db: &PgPool, workstream_id: &str) -> Result<Option<String>> {
    Ok(sqlx::query_scalar(
        "with recursive chain(id, depth) as (
            select to_workstream_id, 1 from workstream_links where from_workstream_id = $1 and relation = $3
            union all
            select l.to_workstream_id, c.depth + 1 from workstream_links l join chain c on l.from_workstream_id = c.id
             where l.relation = $3 and c.depth < $2
          )
          select w.id from chain c join workstreams w on w.id = c.id where not w.archived
           order by c.depth desc, w.created_at desc limit 1",
    )
    .bind(workstream_id)
    .bind(MAX_CHAIN_DEPTH)
    .bind(WorkstreamLinkRelation::Continue.as_str())
    .fetch_optional(db)
    .await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(id: &str, adapter: &str, model: &str, status: &str, error: Option<&str>) -> ChainRun {
        ChainRun {
            id: id.into(),
            adapter: Some(adapter.into()),
            model: Some(model.into()),
            status: status.into(),
            error: error.map(str::to_string),
            summary: None,
            created_at: None,
        }
    }

    fn workstream(id: &str, status: &str, archived: bool, from: Option<&str>, runs: Vec<ChainRun>) -> ChainWorkstream {
        ChainWorkstream {
            id: id.into(),
            title: format!("Title {id}"),
            status: status.into(),
            archived,
            continued_from: from.map(str::to_string),
            created_at: None,
            pr_number: None,
            pr_url: None,
            change: None,
            runs,
        }
    }

    /// The reported case: the worker's run was cancelled by a spend limit, the
    /// user continued the workstream on another harness and it finished there.
    #[test]
    fn a_cancelled_run_continued_on_another_harness_is_finished() {
        let chain = vec![
            workstream("ws_a", "needs_action", true, None, vec![run("run_a", "claude", "opus", "cancelled", Some("Spend limit reached"))]),
            workstream("ws_b", "ready_for_review", false, Some("ws_a"), vec![run("run_b", "codex", "gpt-5", "completed", None)]),
        ];
        let chain = TicketChain::new(&chain);
        let outcome = chain.outcome();
        assert_eq!(outcome["state"], "finished");
        assert_eq!(outcome["workstreamId"], "ws_b");
        let detail = outcome["detail"].as_str().unwrap();
        assert!(detail.contains("on codex/gpt-5"), "{detail}");
        assert!(detail.contains("ws_a's run on claude/opus was cancelled"), "{detail}");

        let view = chain.view(false, &HashMap::new());
        assert_eq!(view["liveWorkstreamId"], "ws_b");
        assert_eq!(view["workstreams"][0]["continuedBy"], json!(["ws_b"]));
        assert_eq!(view["workstreams"][0]["latestRun"]["error"], "Spend limit reached");
        assert_eq!(view["workstreams"][1]["continuedFrom"], "ws_a");
        assert_eq!(view["workstreams"][1]["harnesses"], json!(["codex/gpt-5"]));
        assert!(view["workstreams"][1].get("runs").is_none());

        let replies = HashMap::from([("ws_b".to_string(), "Done: fixed the form".to_string())]);
        let full = chain.view(true, &replies);
        assert_eq!(full["workstreams"][1]["reply"], "Done: fixed the form");
        assert_eq!(full["workstreams"][0]["runs"][0]["id"], "run_a");
    }

    #[test]
    fn a_merged_workstream_anywhere_finishes_the_ticket() {
        let chain = vec![
            workstream("ws_a", "done", true, None, vec![run("run_a", "claude", "opus", "completed", None)]),
            workstream("ws_b", "failed", false, None, vec![run("run_b", "codex", "gpt-5", "failed", Some("boom"))]),
        ];
        assert_eq!(TicketChain::new(&chain).outcome()["state"], "finished");
    }

    #[test]
    fn a_successor_still_running_is_working() {
        let chain = vec![
            workstream("ws_a", "needs_action", true, None, vec![run("run_a", "claude", "opus", "cancelled", None)]),
            workstream("ws_b", "running", false, Some("ws_a"), vec![run("run_b", "codex", "gpt-5", "running", None)]),
        ];
        let outcome = TicketChain::new(&chain).outcome();
        assert_eq!(outcome["state"], "working");
        assert_eq!(outcome["workstreamId"], "ws_b");
    }

    /// An unlinked successor on the ticket (a later delegate) still supersedes an archived workstream.
    #[test]
    fn an_unlinked_successor_on_the_ticket_supersedes_an_archived_workstream() {
        let chain = vec![
            workstream("ws_a", "needs_action", true, None, vec![run("run_a", "claude", "opus", "cancelled", None)]),
            workstream("ws_b", "ready_for_review", false, None, vec![run("run_b", "claude", "sonnet", "completed", None)]),
        ];
        assert_eq!(TicketChain::new(&chain).outcome()["state"], "finished");
    }

    #[test]
    fn a_cancelled_run_with_no_continuation_is_stopped_and_says_why() {
        let chain = vec![workstream("ws_a", "needs_action", false, None, vec![run("run_a", "claude", "opus", "cancelled", Some("Spend limit reached"))])];
        let outcome = TicketChain::new(&chain).outcome();
        assert_eq!(outcome["state"], "stopped");
        assert!(outcome["detail"].as_str().unwrap().contains("cancelled: Spend limit reached"));
        assert_eq!(TicketChain::new(&[]).outcome()["state"], "not_started");
    }
}
