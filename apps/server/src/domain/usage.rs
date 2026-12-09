//! What runs consumed, per project and period: built from the stored `runs`
//! rows, so it is project-scoped and survives a restart. Nothing is
//! estimated: a run that reported no tokens or cost counts in
//! `unavailableRuns` and adds no number to the sums.

use autopilot_contracts::domain::RunStatus;
use autopilot_contracts::parse_opt;
use autopilot_contracts::views::{RunUsageSource, UsageHarnessRow, UsageReport, UsageRunRow, UsageTaskRow, UsageTotals};
use chrono::{DateTime, Utc};
use indexmap::IndexMap;
use serde_json::json;
use sqlx::postgres::PgRow;
use sqlx::{PgPool, Row};

use crate::db::iso_opt;

/// Which runs a report covers.
pub struct UsageQuery {
    /// One project; `None` aggregates every project.
    pub project_id: Option<String>,
    /// Runs recorded at or after this instant.
    pub since: Option<DateTime<Utc>>,
    /// Runs recorded at or before this instant.
    pub until: DateTime<Utc>,
    /// Only this profile's runs: a report never counts another's.
    pub owner: String,
}

struct Run {
    view: UsageRunRow,
    /// `usage_recorded_at`, else finished, else started: when its usage was last known.
    recorded_at: Option<String>,
}

fn sum(values: impl Iterator<Item = Option<f64>>) -> Option<f64> {
    values.flatten().fold(None, |total, value| Some(total.unwrap_or(0.0) + value))
}

fn metered(run: &UsageRunRow) -> bool {
    run.input_tokens.is_some() || run.output_tokens.is_some() || run.cost_usd.is_some()
}

fn read(row: &PgRow) -> sqlx::Result<Run> {
    let started_at: Option<DateTime<Utc>> = row.try_get("started_at")?;
    let finished_at: Option<DateTime<Utc>> = row.try_get("finished_at")?;
    let recorded_at: Option<DateTime<Utc>> = row.try_get("usage_recorded_at")?;
    let tokens = |column: &str| -> sqlx::Result<Option<f64>> { Ok(row.try_get::<Option<i64>, _>(column)?.map(|value| value as f64)) };
    // The worker's recorded duration, else the time between start and finish.
    let duration_ms = match row.try_get::<Option<i64>, _>("duration_ms")? {
        Some(recorded) => Some(recorded.max(0) as f64),
        None => match (started_at, finished_at) {
            (Some(start), Some(end)) if end >= start => Some((end - start).num_milliseconds() as f64),
            _ => None,
        },
    };
    // Rows from before the source was recorded: infer only what the stored
    // values prove. A duration can be derived; tokens and cost cannot.
    let stored_source: Option<String> = row.try_get("usage_source")?;
    let source = stored_source.as_deref().and_then(|text| parse_opt(&json!(text))).unwrap_or(if duration_ms.is_some() {
        RunUsageSource::Platform
    } else {
        RunUsageSource::Unavailable
    });
    let status: String = row.try_get("status")?;
    let view = UsageRunRow {
        run_id: row.try_get("id")?,
        task_id: row.try_get("task_id")?,
        workstream_id: row.try_get("workstream_id")?,
        title: row.try_get::<Option<String>, _>("workstream_title")?.unwrap_or_default(),
        harness: row.try_get::<Option<String>, _>("adapter")?.unwrap_or_default(),
        model: row.try_get("model")?,
        // A status the contract does not know reads as the column default.
        status: parse_opt::<RunStatus>(&json!(status)).unwrap_or(RunStatus::Queued),
        input_tokens: tokens("input_tokens")?,
        output_tokens: tokens("output_tokens")?,
        cost_usd: row.try_get::<Option<String>, _>("cost_usd")?.and_then(|text| text.parse().ok()),
        duration_ms,
        source,
        detail: row.try_get("usage_detail")?,
        started_at: iso_opt(started_at),
        finished_at: iso_opt(finished_at),
    };
    Ok(Run { view, recorded_at: iso_opt(recorded_at).or_else(|| iso_opt(finished_at)).or_else(|| iso_opt(started_at)) })
}

fn totals(runs: &[&UsageRunRow]) -> UsageTotals {
    UsageTotals {
        input_tokens: sum(runs.iter().map(|run| run.input_tokens)),
        output_tokens: sum(runs.iter().map(|run| run.output_tokens)),
        cost_usd: sum(runs.iter().map(|run| run.cost_usd)),
        duration_ms: sum(runs.iter().map(|run| run.duration_ms)),
        runs: runs.len() as i64,
        measured_runs: runs.iter().filter(|run| metered(run)).count() as i64,
        unavailable_runs: runs.iter().filter(|run| !metered(run)).count() as i64,
    }
}

fn instant(value: Option<&String>) -> Option<i64> {
    value.and_then(|text| DateTime::parse_from_rfc3339(text).ok()).map(|at| at.timestamp_millis())
}

/// The group's newest run, by finish (else start); the first one on a tie.
fn latest<'a>(runs: &[&'a UsageRunRow]) -> Option<&'a UsageRunRow> {
    let at = |run: &UsageRunRow| instant(run.finished_at.as_ref().or(run.started_at.as_ref())).unwrap_or(0);
    let mut newest: Option<&UsageRunRow> = None;
    for run in runs {
        if newest.is_none_or(|current| at(run) > at(current)) {
            newest = Some(run);
        }
    }
    newest
}

fn tokens(input: Option<f64>, output: Option<f64>) -> f64 {
    input.unwrap_or(0.0) + output.unwrap_or(0.0)
}

/// Most tokens first, then most runs; otherwise the order the groups appeared.
fn most_usage(left: (f64, i64), right: (f64, i64)) -> std::cmp::Ordering {
    right.0.partial_cmp(&left.0).unwrap_or(std::cmp::Ordering::Equal).then(right.1.cmp(&left.1))
}

fn grouped(runs: &[UsageRunRow], key: impl Fn(&UsageRunRow) -> String) -> IndexMap<String, Vec<&UsageRunRow>> {
    let mut groups: IndexMap<String, Vec<&UsageRunRow>> = IndexMap::new();
    for run in runs {
        groups.entry(key(run)).or_default().push(run);
    }
    groups
}

fn by_task(runs: &[UsageRunRow]) -> Vec<UsageTaskRow> {
    let mut rows: Vec<UsageTaskRow> = grouped(runs, |run| run.task_id.clone())
        .into_iter()
        .map(|(task_id, group)| {
            let newest = latest(&group);
            let all = totals(&group);
            UsageTaskRow {
                task_id,
                workstream_id: newest.map(|run| run.workstream_id.clone()).unwrap_or_default(),
                title: newest.map(|run| run.title.clone()).unwrap_or_default(),
                harness: newest.map(|run| run.harness.clone()).unwrap_or_default(),
                model: newest.and_then(|run| run.model.clone()),
                runs: all.runs,
                input_tokens: all.input_tokens,
                output_tokens: all.output_tokens,
                cost_usd: all.cost_usd,
                duration_ms: all.duration_ms,
                unavailable_runs: all.unavailable_runs,
                last_run_at: newest.and_then(|run| run.finished_at.clone().or_else(|| run.started_at.clone())),
            }
        })
        .collect();
    rows.sort_by(|a, b| most_usage((tokens(a.input_tokens, a.output_tokens), a.runs), (tokens(b.input_tokens, b.output_tokens), b.runs)));
    rows
}

fn by_harness(runs: &[UsageRunRow]) -> Vec<UsageHarnessRow> {
    let mut rows: Vec<UsageHarnessRow> = grouped(runs, |run| format!("{}\u{0}{}", run.harness, run.model.as_deref().unwrap_or_default()))
        .into_values()
        .map(|group| {
            let all = totals(&group);
            UsageHarnessRow {
                harness: group[0].harness.clone(),
                model: group[0].model.clone(),
                runs: all.runs,
                input_tokens: all.input_tokens,
                output_tokens: all.output_tokens,
                cost_usd: all.cost_usd,
                duration_ms: all.duration_ms,
                unavailable_runs: all.unavailable_runs,
            }
        })
        .collect();
    rows.sort_by(|a, b| most_usage((tokens(a.input_tokens, a.output_tokens), a.runs), (tokens(b.input_tokens, b.output_tokens), b.runs)));
    rows
}

/// The newest start or finish among the runs, when none recorded its usage time.
fn newest_timestamp(runs: &[UsageRunRow]) -> Option<String> {
    let mut newest: Option<(i64, &String)> = None;
    for run in runs {
        for value in [run.finished_at.as_ref(), run.started_at.as_ref()].into_iter().flatten() {
            let Some(at) = instant(Some(value)) else { continue };
            if newest.is_none_or(|(best, _)| at > best) {
                newest = Some((at, value));
            }
        }
    }
    newest.map(|(_, value)| value.clone())
}

pub async fn report(db: &PgPool, query: &UsageQuery) -> sqlx::Result<UsageReport> {
    let rows = sqlx::query(
        "select r.id, r.task_id, r.workstream_id, r.adapter, r.model, r.status, r.input_tokens, r.output_tokens,
                r.cost_usd::text as cost_usd, r.duration_ms, r.usage_source, r.usage_detail, r.usage_recorded_at,
                r.started_at, r.finished_at, w.title as workstream_title
           from runs r
           join workstreams w on w.id = r.workstream_id
          where ($1::text is null or w.project_id = $1)
            and ($2::timestamptz is null or coalesce(r.finished_at, r.started_at, r.created_at) >= $2)
            and coalesce(r.finished_at, r.started_at, r.created_at) <= $3
            and r.owner_profile_id = $4
          order by coalesce(r.finished_at, r.started_at, r.created_at) desc",
    )
    .bind(&query.project_id)
    .bind(query.since)
    .bind(query.until)
    .bind(&query.owner)
    .fetch_all(db)
    .await?;
    let read: Vec<Run> = rows.iter().map(read).collect::<sqlx::Result<_>>()?;
    let updated = read.iter().filter_map(|run| run.recorded_at.clone()).max();
    let runs: Vec<UsageRunRow> = read.into_iter().map(|run| run.view).collect();
    let all: Vec<&UsageRunRow> = runs.iter().collect();
    Ok(UsageReport {
        project_id: query.project_id.clone(),
        since: iso_opt(query.since),
        until: crate::db::iso(query.until),
        totals: totals(&all),
        by_task: by_task(&runs),
        by_harness: by_harness(&runs),
        updated_at: updated.or_else(|| newest_timestamp(&runs)),
        runs,
    })
}
