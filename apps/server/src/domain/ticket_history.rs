//! A ticket's work can continue across workstreams, so one workstream's latest run says nothing about the ticket.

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
/// A cycle is impossible through forking; this only bounds a hand-edited row.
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
    pub kind: String,
    pub status: String,
    pub archived: bool,
    pub continued_from: Option<String>,
    pub created_at: Option<String>,
    pub pr_number: Option<i64>,
    pub pr_url: Option<String>,
    pub change: Option<Map<String, Value>>,
    /// Oldest first.
    pub runs: Vec<ChainRun>,
}

impl ChainWorkstream {
    fn latest_run(&self) -> Option<&ChainRun> {
        self.runs.last()
    }

    fn investigation(&self) -> bool {
        self.kind == "investigation"
    }

    fn change_state(&self) -> String {
        self.change.as_ref().and_then(|change| change.get("state")).and_then(Value::as_str).unwrap_or_default().to_lowercase()
    }

    /// The forge's reading, or `done` on a workstream that opened a change request (the merge signal sets it).
    fn merged(&self) -> bool {
        let reported = self.change.as_ref().is_some_and(|change| change.get("merged") == Some(&Value::Bool(true)) || self.change_state() == "merged");
        let linked = self.pr_number.is_some() || self.pr_url.is_some() || self.change.is_some();
        reported || (self.status == "done" && linked && !self.investigation())
    }

    fn closed_unmerged(&self) -> bool {
        !self.merged() && self.change_state() == "closed"
    }

    fn change_number(&self) -> Option<Value> {
        self.change.as_ref().and_then(|change| change.get("number")).filter(|number| !number.is_null()).cloned().or_else(|| self.pr_number.map(Value::from))
    }

    fn change_url(&self) -> Option<Value> {
        self.change.as_ref().and_then(|change| change.get("url")).filter(|url| !url.is_null()).cloned().or_else(|| self.pr_url.clone().map(Value::String))
    }

    fn change_label(&self) -> String {
        match (self.change_number(), self.change_url()) {
            (Some(number), Some(url)) => format!("change request #{} ({})", js::to_string(Some(&number)).unwrap_or_default(), js::to_string(Some(&url)).unwrap_or_default()),
            (Some(number), None) => format!("change request #{}", js::to_string(Some(&number)).unwrap_or_default()),
            (None, Some(url)) => format!("change request {}", js::to_string(Some(&url)).unwrap_or_default()),
            (None, None) => "its change request".into(),
        }
    }
}

fn harness_label(run: &ChainRun) -> Option<String> {
    match (run.adapter.as_deref(), run.model.as_deref().filter(|model| !model.is_empty())) {
        (Some(adapter), Some(model)) => Some(format!("{adapter}/{model}")),
        (Some(adapter), None) => Some(adapter.to_string()),
        _ => None,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ChainState {
    Landed,
    InReview,
    Working,
    Failed,
    Reported,
    NotStarted,
}

impl ChainState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Landed => "landed",
            Self::InReview => "in_review",
            Self::Working => "working",
            Self::Failed => "failed",
            Self::Reported => "reported",
            Self::NotStarted => "not_started",
        }
    }
}

/// Oldest first.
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

    /// Live ones win over archived ones, so a superseded archived source is not the ticket's state.
    fn heads(&self) -> Vec<&'a ChainWorkstream> {
        let ends: Vec<&ChainWorkstream> = self.workstreams.iter().filter(|ws| self.continued_by(&ws.id).is_empty()).collect();
        let live: Vec<&ChainWorkstream> = ends.iter().copied().filter(|ws| !ws.archived).collect();
        if live.is_empty() {
            ends
        } else {
            live
        }
    }

    /// Where a question or a message reaches the ticket's worker.
    pub fn live_workstream(&self) -> Option<&'a ChainWorkstream> {
        self.workstreams.iter().rev().find(|ws| !ws.archived)
    }

    /// What the whole chain came to, archived workstreams included, rather than one workstream's latest run.
    pub fn outcome(&self) -> Value {
        let described = |ws: &ChainWorkstream| {
            let run = ws.latest_run();
            let on = run.and_then(harness_label).map(|label| format!(" on {label}")).unwrap_or_default();
            let archived = if ws.archived { ", archived" } else { "" };
            (format!("workstream {} ({}{archived})", ws.id, ws.title), on)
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
        let with_earlier = |head: &ChainWorkstream, detail: String| {
            let failures = earlier_failures(head);
            if failures.is_empty() {
                detail
            } else {
                format!("{detail}; earlier in the chain {}, and that does not mean the ticket saw no work", failures.join(", "))
            }
        };
        let state = |state: ChainState, ws: Option<&ChainWorkstream>, detail: String| {
            let mut out = Map::new();
            out.insert("state".into(), json!(state.as_str()));
            out.insert("workstreamId".into(), ws.map_or(Value::Null, |ws| json!(ws.id)));
            out.insert("detail".into(), json!(detail));
            Value::Object(out)
        };
        if let Some(ws) = self.workstreams.iter().rev().find(|ws| ws.merged()) {
            let (name, on) = described(ws);
            let mut out = state(ChainState::Landed, Some(ws), with_earlier(ws, format!("{name}{on} merged {}", ws.change_label())));
            out["mergedChange"] = json!({ "workstreamId": ws.id, "number": ws.change_number(), "url": ws.change_url(), "archived": ws.archived });
            return out;
        }
        let heads = self.heads();
        if let Some(ws) = heads.iter().find(|ws| ws.latest_run().is_some_and(|run| IN_PROGRESS_RUN_STATUSES.contains(&run.status.as_str()))) {
            let (name, on) = described(ws);
            let status = ws.latest_run().map(|run| run.status.as_str()).unwrap_or_default();
            return state(ChainState::Working, Some(ws), format!("{name} has a run {status}{on}"));
        }
        if let Some(ws) = heads.iter().rev().find(|ws| ws.latest_run().is_some_and(|run| run.status == "completed")) {
            let (name, on) = described(ws);
            if ws.investigation() {
                return state(ChainState::Reported, Some(ws), with_earlier(ws, format!("{name} reported its findings{on}; an investigation lands no change")));
            }
            if ws.closed_unmerged() {
                return state(ChainState::Failed, Some(ws), with_earlier(ws, format!("{name} finished{on}, but {} was closed without merging", ws.change_label())));
            }
            let review = if ws.change_number().is_some() || ws.change_url().is_some() {
                format!("{} is open and not merged", ws.change_label())
            } else {
                "no change request is open yet".into()
            };
            return state(ChainState::InReview, Some(ws), with_earlier(ws, format!("{name} finished its latest run{on}; {review}")));
        }
        if let Some(ws) = heads.iter().rev().find(|ws| ws.latest_run().is_some()) {
            let (name, on) = described(ws);
            let run = ws.latest_run().expect("found with a run");
            let error = run.error.as_deref().map(|error| format!(": {}", js::truncate(error, 300))).unwrap_or_default();
            let completed_before = self.workstreams.iter().flat_map(|ws| &ws.runs).any(|run| run.status == "completed");
            let earlier = if completed_before { "; an earlier run in the chain completed, so read its reply before saying no work was done" } else { "" };
            return state(ChainState::Failed, Some(ws), format!("{name}'s latest run{on} was {}{error}{earlier}", run.status));
        }
        if let Some(ws) = self.workstreams.last() {
            let (name, _) = described(ws);
            return state(ChainState::NotStarted, Some(ws), format!("{name} exists but no run has started"));
        }
        state(ChainState::NotStarted, None, "no workstream has worked on this ticket".into())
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
        if ws.investigation() {
            out.insert("kind".into(), json!(ws.kind));
        }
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

    /// `full` adds every run and each workstream's latest reply.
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

/// By ticket id; oldest workstream and run first.
pub async fn load_chains(db: &PgPool, task_ids: &[String]) -> Result<HashMap<String, Vec<ChainWorkstream>>> {
    if task_ids.is_empty() {
        return Ok(HashMap::new());
    }
    let rows = sqlx::query(
        "select id, project_task_id, title, coalesce(kind, '') as kind, status, archived, created_at, pr_number, pr_url, pr_status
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
            kind: row.try_get("kind")?,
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

/// `continue` links in `workstream_links`: what each continues and what continues it.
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

pub fn put_links(entry: &mut Value, links: Option<&(Option<String>, Vec<String>)>) {
    let Some((from, by)) = links else { return };
    if let Some(from) = from {
        entry["continuedFrom"] = json!(from);
    }
    if !by.is_empty() {
        entry["continuedBy"] = json!(by);
    }
}

/// Directly or through further continuations: where a message for an archived workstream reaches its worker now.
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
            kind: "work".into(),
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

    /// A spend-limit cancel continued on another harness that finished there.
    #[test]
    fn a_cancelled_run_continued_on_another_harness_is_in_review() {
        let chain = vec![
            workstream("ws_a", "needs_action", true, None, vec![run("run_a", "claude", "opus", "cancelled", Some("Spend limit reached"))]),
            workstream("ws_b", "ready_for_review", false, Some("ws_a"), vec![run("run_b", "codex", "gpt-5", "completed", None)]),
        ];
        let chain = TicketChain::new(&chain);
        let outcome = chain.outcome();
        assert_eq!(outcome["state"], "in_review");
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

    fn change(number: i64, state: &str, merged: bool) -> Option<Map<String, Value>> {
        json!({ "number": number, "url": format!("https://github.com/acme/web/pull/{number}"), "state": state, "merged": merged }).as_object().cloned()
    }

    #[test]
    fn a_merged_change_in_an_archived_workstream_lands_the_ticket_and_names_it() {
        let mut merged = workstream("ws_a", "ready_for_review", true, None, vec![run("run_a", "claude", "opus", "completed", None)]);
        merged.change = change(41, "closed", true);
        let chain = vec![merged, workstream("ws_b", "failed", false, None, vec![run("run_b", "codex", "gpt-5", "failed", Some("boom"))])];
        let outcome = TicketChain::new(&chain).outcome();
        assert_eq!(outcome["state"], "landed");
        assert_eq!(outcome["mergedChange"], json!({ "workstreamId": "ws_a", "number": 41, "url": "https://github.com/acme/web/pull/41", "archived": true }));
        assert!(outcome["detail"].as_str().unwrap().contains("merged change request #41"), "{outcome}");
    }

    #[test]
    fn a_done_workstream_with_a_change_request_landed_but_a_done_investigation_did_not() {
        let mut done = workstream("ws_a", "done", true, None, vec![run("run_a", "claude", "opus", "completed", None)]);
        done.pr_number = Some(7);
        assert_eq!(TicketChain::new(&[done]).outcome()["state"], "landed");

        let mut investigation = workstream("ws_i", "done", false, None, vec![run("run_i", "claude", "opus", "completed", None)]);
        investigation.kind = "investigation".into();
        let outcome = TicketChain::new(&[investigation]).outcome();
        assert_eq!(outcome["state"], "reported");
        assert!(outcome.get("mergedChange").is_none());

        let unlinked = workstream("ws_u", "done", false, None, vec![run("run_u", "claude", "opus", "completed", None)]);
        assert_eq!(TicketChain::new(&[unlinked]).outcome()["state"], "in_review");
    }

    #[test]
    fn a_change_request_closed_without_merging_failed() {
        let mut closed = workstream("ws_a", "ready_for_review", false, None, vec![run("run_a", "claude", "opus", "completed", None)]);
        closed.change = change(9, "closed", false);
        let outcome = TicketChain::new(&[closed]).outcome();
        assert_eq!(outcome["state"], "failed");
        assert!(outcome["detail"].as_str().unwrap().contains("#9"), "{outcome}");
    }

    #[test]
    fn an_open_change_request_is_in_review() {
        let mut open = workstream("ws_a", "ready_for_review", false, None, vec![run("run_a", "claude", "opus", "completed", None)]);
        open.change = change(12, "open", false);
        let outcome = TicketChain::new(&[open]).outcome();
        assert_eq!(outcome["state"], "in_review");
        assert!(outcome["detail"].as_str().unwrap().contains("#12"), "{outcome}");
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
        assert_eq!(TicketChain::new(&chain).outcome()["state"], "in_review");
    }

    #[test]
    fn a_cancelled_run_with_no_continuation_failed_and_says_why() {
        let chain = vec![workstream("ws_a", "needs_action", false, None, vec![run("run_a", "claude", "opus", "cancelled", Some("Spend limit reached"))])];
        let outcome = TicketChain::new(&chain).outcome();
        assert_eq!(outcome["state"], "failed");
        assert!(outcome["detail"].as_str().unwrap().contains("cancelled: Spend limit reached"));
        assert_eq!(TicketChain::new(&[]).outcome()["state"], "not_started");
        assert_eq!(TicketChain::new(&[workstream("ws_q", "queued", false, None, vec![])]).outcome()["state"], "not_started");
    }
}
