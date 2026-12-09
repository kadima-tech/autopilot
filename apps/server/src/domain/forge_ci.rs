//! CI as every forge reports it (`providers/ci.ts`): the shared statuses,
//! the limits a forge reads within, and the rules that turn a forge's answer
//! into runs, checks and log states. A native forge builds its CI answers
//! from these; `repository_ci` reads them the same way.

use autopilot_contracts::js;
use serde_json::Value;

use crate::plugin_host::process::CallError;

/// How many runs of a branch's history are listed (`BRANCH_RUNS`).
pub const BRANCH_RUNS: usize = 20;
/// The largest page a forge is asked for when every run of a commit is read (`COMMIT_RUNS_PAGE`).
pub const COMMIT_RUNS_PAGE: usize = 100;
/// Pages read for one commit before giving up (`COMMIT_RUNS_PAGES`).
pub const COMMIT_RUNS_PAGES: usize = 10;
/// Jobs of one run whose logs are read (`RUN_LOG_JOBS`).
pub const RUN_LOG_JOBS: usize = 30;

/// A forge's refusal to read CI (`CiError`): `failure` is `no_connection`, `denied` or `refused`.
pub fn ci_error(failure: &str, message: impl Into<String>) -> CallError {
    CallError { message: message.into(), name: Some("CiError".into()), state: Some(failure.into()) }
}

/// `ciFailureForStatus`: a forge's HTTP refusal as the failure a client can name.
pub fn ci_failure_for_status(status: u16) -> &'static str {
    match status {
        401 => "no_connection",
        403 | 404 => "denied",
        _ => "refused",
    }
}

/// `logStateForStatus`: 410 expired, 401/403 not permitted, anything else absent.
pub fn log_state_for_status(status: u16) -> &'static str {
    match status {
        410 => "expired",
        401 | 403 => "denied",
        _ => "missing",
    }
}

pub fn status_of(run: &Value) -> &str {
    run.get("status").and_then(Value::as_str).unwrap_or_default()
}

/// `isFinal`: a status that will not change.
pub fn is_final(status: &str) -> bool {
    status != "running" && status != "pending"
}

/// `rollupStatus`: any failure fails it, then running, then pending.
pub fn rollup_status(checks: &[Value]) -> &'static str {
    let has = |status: &str| checks.iter().any(|check| status_of(check) == status);
    if has("failed") {
        "failed"
    } else if has("running") {
        "running"
    } else if has("pending") {
        "pending"
    } else if checks.is_empty() {
        "skipped"
    } else if has("passed") {
        "passed"
    } else if has("cancelled") {
        "cancelled"
    } else {
        "skipped"
    }
}

/// `secondsBetween`: whole seconds from `start` to `end`, when both are times in order.
pub fn seconds_between(start: Option<&str>, end: Option<&str>) -> Option<f64> {
    let from = js::parse_date_ms(start.filter(|at| !at.is_empty())?)?;
    let to = js::parse_date_ms(end.filter(|at| !at.is_empty())?)?;
    (to >= from).then(|| ((to - from) / 1000.0).round())
}

/// `runSeconds`: a finished run from start to end, a running one from start to `now_ms`.
pub fn run_seconds(status: &str, start: Option<&str>, end: Option<&str>, now_ms: f64) -> Option<f64> {
    let start = start.filter(|at| !at.is_empty())?;
    if status == "running" {
        return js::parse_date_ms(start).map(|from| ((now_ms - from) / 1000.0).round().max(0.0));
    }
    seconds_between(Some(start), end)
}

/// `mergeRuns`: each run once (the first list that has it wins), newest first, at most `limit`.
pub fn merge_runs(lists: Vec<Vec<Value>>, limit: Option<usize>) -> Vec<Value> {
    let mut seen: Vec<Value> = Vec::new();
    for run in lists.into_iter().flatten() {
        let id = run.get("id").cloned();
        if !seen.iter().any(|known| known.get("id") == id.as_ref()) {
            seen.push(run);
        }
    }
    let started = |run: &Value| run.get("startedAt").and_then(Value::as_str).and_then(js::parse_date_ms).unwrap_or(0.0);
    let number = |run: &Value| js::to_string(run.get("id")).and_then(|id| js::trim(&id).parse::<f64>().ok());
    seen.sort_by(|a, b| {
        let by_start = started(b) - started(a);
        let by_id = match (number(b), number(a)) {
            (Some(b), Some(a)) => b - a,
            _ => 0.0,
        };
        let order = if by_start != 0.0 { by_start } else { by_id };
        order.partial_cmp(&0.0).unwrap_or(std::cmp::Ordering::Equal)
    });
    seen.truncate(limit.unwrap_or(usize::MAX));
    seen
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn run(id: &str, sha: &str, status: &str, started: Option<&str>) -> Value {
        json!({ "id": id, "sha": sha, "status": status, "startedAt": started })
    }

    #[test]
    fn runs_merge_once_each_newest_first() {
        let merged = merge_runs(
            vec![
                vec![run("2", "a", "passed", Some("2024-01-02T00:00:00Z")), run("1", "a", "failed", Some("2024-01-01T00:00:00Z"))],
                vec![run("2", "a", "failed", None), run("3", "b", "passed", None), run("4", "b", "passed", None)],
            ],
            None,
        );
        let ids: Vec<&str> = merged.iter().map(|run| run["id"].as_str().unwrap()).collect();
        assert_eq!(ids, ["2", "1", "4", "3"]);
        assert_eq!(merged[0]["status"], "passed", "the first list that has a run wins");
        assert_eq!(merge_runs(vec![merged], Some(2)).len(), 2);
    }

    #[test]
    fn a_rollup_names_the_worst_status() {
        assert_eq!(rollup_status(&[]), "skipped");
        assert_eq!(rollup_status(&[run("1", "a", "passed", None), run("2", "a", "running", None)]), "running");
        assert_eq!(rollup_status(&[run("1", "a", "pending", None), run("2", "a", "failed", None)]), "failed");
        assert_eq!(rollup_status(&[run("1", "a", "cancelled", None), run("2", "a", "skipped", None)]), "cancelled");
    }

    #[test]
    fn a_run_takes_from_start_to_end_or_to_now_while_it_runs() {
        assert_eq!(run_seconds("passed", Some("2026-11-20T02:00:00Z"), Some("2026-11-20T02:03:00Z"), 0.0), Some(180.0));
        assert_eq!(run_seconds("passed", Some("2026-11-20T02:03:00Z"), Some("2026-11-20T02:00:00Z"), 0.0), None);
        let start = js::parse_date_ms("2026-11-20T02:00:00Z").unwrap();
        assert_eq!(run_seconds("running", Some("2026-11-20T02:00:00Z"), None, start + 61_400.0), Some(61.0));
        assert_eq!(run_seconds("running", None, None, start), None);
    }

    #[test]
    fn http_refusals_name_why() {
        assert_eq!([401, 403, 404, 500].map(ci_failure_for_status), ["no_connection", "denied", "denied", "refused"]);
        assert_eq!([410, 401, 403, 500].map(log_state_for_status), ["expired", "denied", "denied", "missing"]);
    }
}
