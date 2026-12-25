use std::sync::LazyLock;

use autopilot_contracts::js;
use chrono::{DateTime, Duration, SecondsFormat, Utc};
use regex::Regex;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::db::stored_object;
use crate::domain::projector::lock_workstream;
use crate::domain::store::append_workstream;
use crate::domain::tasks::continue_paused_run;
use crate::domain::views::list_harness_views;

pub const MAX_AUTO_CONTINUES: i64 = 3;
const RESET_GRACE_MS: i64 = 60_000;
const UNKNOWN_RESET_BACKOFF_MS: i64 = 30 * 60_000;
const CREDIT_LIMIT: &str = "credit balance";
const OWN_SIGN_IN_LABEL: &str = "Harness sign-in";

#[derive(Clone, Copy, PartialEq, Debug)]
enum Exhaustion {
    Window,
    Credit,
}

struct UsageLimitHit {
    limit: Option<String>,
    exhaustion: Exhaustion,
    resets_at: Option<DateTime<Utc>>,
}

fn pattern(source: &str) -> Regex {
    Regex::new(source).expect("static pattern")
}

static REFUSED_CREDENTIAL: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?i)\b401\b|unauthori[sz]ed|invalid[\s_-]*(api[\s_-]*key|token|credential)|not (logged|signed) in|please (run )?/?log ?in|authentication[\s_-]*(failed|error|required)|credential.{0,20}(refused|expired|revoked)")
});
static USAGE_LIMIT: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?i)usage limit|hit your (?:\w+ )?limit|reached your (?:\w+ )?limit|limit reached|(?:5|five)[\s-]?hour limit|weekly limit|out of (?:extra )?usage")
});
static CREDIT_EXHAUSTED: LazyLock<Regex> = LazyLock::new(|| {
    pattern(r"(?i)credit balance is too low|insufficient[\s_-]*(?:quota|credits?|funds|balance)|exceeded your current quota|out of credits?|(?:spending|billing)(?: hard)? limit")
});

fn limit_label(text: &str) -> Option<&'static str> {
    static FIVE_HOUR: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)(?:5|five)[\s-]?hour"));
    static WEEK: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)week"));
    static SESSION: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)session limit"));
    if FIVE_HOUR.is_match(text) {
        Some("5-hour limit")
    } else if WEEK.is_match(text) {
        Some("weekly limit")
    } else if SESSION.is_match(text) {
        Some("session limit")
    } else {
        None
    }
}

fn parse_time(text: &str) -> Option<DateTime<Utc>> {
    let text = text.trim();
    if let Ok(at) = DateTime::parse_from_rfc3339(text) {
        return Some(at.with_timezone(&Utc));
    }
    let (head, tail) = text.split_at(text.len().checked_sub(5)?);
    if tail.starts_with(['+', '-']) && tail[1..].chars().all(|c| c.is_ascii_digit()) {
        return DateTime::parse_from_rfc3339(&format!("{head}{}:{}", &tail[..3], &tail[3..])).ok().map(|at| at.with_timezone(&Utc));
    }
    chrono::NaiveDateTime::parse_from_str(text.trim_end_matches('Z'), "%Y-%m-%dT%H:%M").ok().filter(|_| text.ends_with('Z')).map(|at| at.and_utc())
}

fn parse_reset(text: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    static EPOCH: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)limit reached\|(\d{9,13})"));
    static RESET_EPOCH: LazyLock<Regex> = LazyLock::new(|| pattern(r"(?i)\breset(?:s|ting)?(?: at)?[:\s]+(\d{10})\b"));
    static ISO: LazyLock<Regex> = LazyLock::new(|| pattern(r"\b(\d{4}-\d{2}-\d{2}T[\d:.]+(?:Z|[+-]\d{2}:?\d{2}))\b"));
    static RELATIVE: LazyLock<Regex> = LazyLock::new(|| {
        pattern(r"(?i)\bin\s+(?:(\d+)\s*d(?:ays?)?)?\s*(?:(\d+)\s*h(?:ours?|rs?)?)?\s*(?:(\d+)\s*m(?:in(?:ute)?s?)?)?\b")
    });
    if let Some(epoch) = EPOCH.captures(text).or_else(|| RESET_EPOCH.captures(text)) {
        let raw: f64 = epoch[1].parse().unwrap_or(f64::NAN);
        let ms = if raw < 1e11 { raw * 1000.0 } else { raw };
        if let Some(at) = DateTime::from_timestamp_millis(ms as i64) {
            return Some(at);
        }
    }
    if let Some(iso) = ISO.captures(text) {
        if let Some(at) = parse_time(&iso[1]) {
            return Some(at);
        }
    }
    if let Some(relative) = RELATIVE.captures(text) {
        let number = |index: usize| relative.get(index).map_or(0, |m| m.as_str().parse::<i64>().unwrap_or(0));
        if (1..=3).any(|index| relative.get(index).is_some()) {
            let ms = (number(1) * 24 * 60 + number(2) * 60 + number(3)) * 60_000;
            if ms > 0 {
                return Some(now + Duration::milliseconds(ms));
            }
        }
    }
    None
}

fn detect_usage_limit(error: Option<&str>, now: DateTime<Utc>) -> Option<UsageLimitHit> {
    let text = js::trim(error.unwrap_or_default());
    if text.is_empty() || REFUSED_CREDENTIAL.is_match(text) {
        return None;
    }
    let limit = limit_label(text);
    if limit.is_none() && CREDIT_EXHAUSTED.is_match(text) {
        return Some(UsageLimitHit { limit: Some(CREDIT_LIMIT.into()), exhaustion: Exhaustion::Credit, resets_at: None });
    }
    if !USAGE_LIMIT.is_match(text) {
        return None;
    }
    Some(UsageLimitHit { limit: limit.map(str::to_string), exhaustion: Exhaustion::Window, resets_at: parse_reset(text, now) })
}

/// Whether the error says that the account has nothing left to spend for now.
pub fn is_usage_limit(error: &str) -> bool {
    detect_usage_limit(Some(error), Utc::now()).is_some()
}

fn exhausted_window(windows: &[Value], now: DateTime<Utc>) -> Option<(Option<String>, DateTime<Utc>)> {
    let mut found: Option<(Option<String>, DateTime<Utc>)> = None;
    for window in windows {
        let used = window.get("usedPercent").and_then(Value::as_f64);
        if used.is_none_or(|used| used < 100.0) {
            continue;
        }
        let Some(at) = window.get("resetsAt").and_then(Value::as_str).filter(|at| !at.is_empty()).and_then(parse_time) else { continue };
        if at <= now {
            continue;
        }
        if found.as_ref().is_none_or(|(_, latest)| at > *latest) {
            found = Some((window.get("label").and_then(Value::as_str).map(str::to_string), at));
        }
    }
    found
}

struct PausePlan {
    limit: String,
    exhaustion: Exhaustion,
    resume_at: DateTime<Utc>,
    reset_at: Option<DateTime<Utc>>,
}

fn plan_pause(hit: &UsageLimitHit, windows: &[Value], now: DateTime<Utc>) -> PausePlan {
    let window = exhausted_window(windows, now);
    let said = hit.resets_at.filter(|at| *at > now);
    let reported = window.as_ref().map(|(_, at)| *at);
    let reset = match (said, reported) {
        (Some(said), Some(reported)) => Some(said.max(reported)),
        (said, reported) => said.or(reported),
    };
    if hit.exhaustion == Exhaustion::Credit && window.is_none() {
        return PausePlan {
            limit: CREDIT_LIMIT.into(),
            exhaustion: Exhaustion::Credit,
            resume_at: now + Duration::milliseconds(UNKNOWN_RESET_BACKOFF_MS),
            reset_at: None,
        };
    }
    let named = if hit.exhaustion == Exhaustion::Window { hit.limit.clone() } else { None };
    PausePlan {
        limit: named.or_else(|| window.and_then(|(label, _)| label)).unwrap_or_else(|| "usage limit".into()),
        exhaustion: Exhaustion::Window,
        resume_at: reset.map_or(now + Duration::milliseconds(UNKNOWN_RESET_BACKOFF_MS), |reset| reset + Duration::milliseconds(RESET_GRACE_MS)),
        reset_at: reset,
    }
}

#[derive(PartialEq)]
enum PauseHold {
    Credit,
    Capped,
    Off,
}

struct PauseFacts {
    plan: PausePlan,
    continues: i64,
    auto_continue: bool,
    api_credits: bool,
}

fn pause_hold(facts: &PauseFacts) -> Option<PauseHold> {
    if facts.plan.exhaustion == Exhaustion::Credit {
        return Some(PauseHold::Credit);
    }
    if facts.continues >= MAX_AUTO_CONTINUES {
        return Some(PauseHold::Capped);
    }
    (!facts.auto_continue).then_some(PauseHold::Off)
}

fn clock(at: DateTime<Utc>) -> String {
    at.format("%Y-%m-%d %H:%M UTC").to_string()
}

fn iso(at: DateTime<Utc>) -> String {
    at.to_rfc3339_opts(SecondsFormat::Millis, true)
}

fn pause_reason(facts: &PauseFacts) -> String {
    let plan = &facts.plan;
    let hold = pause_hold(facts);
    let when = match (plan.exhaustion, plan.reset_at) {
        (Exhaustion::Credit, _) => "it does not reset by itself".to_string(),
        (_, Some(reset)) => format!("resets {}", clock(reset)),
        (_, None) => "its reset time is not known".to_string(),
    };
    let next = match hold {
        None => format!("Continues automatically at {} (continue {} of {MAX_AUTO_CONTINUES}).", clock(plan.resume_at), facts.continues + 1),
        Some(PauseHold::Credit) if facts.api_credits => {
            "This run is billed to API credits and the account is out of credit, so it waits for you to resume it.".into()
        }
        Some(PauseHold::Credit) => "The account is out of credit, so it waits for you to resume it.".into(),
        Some(PauseHold::Capped) => format!("It was already continued {MAX_AUTO_CONTINUES} times, so it waits for you to resume it."),
        Some(PauseHold::Off) => "Automatic continue is off for this project, so it waits for you to resume it.".into(),
    };
    format!("Paused on the {} ({when}). {next}", plan.limit)
}

pub struct RunPause {
    pub payload: Value,
    pub paused_until: Option<DateTime<Utc>>,
}

fn pause_outcome(facts: PauseFacts) -> RunPause {
    let automatic = pause_hold(&facts).is_none();
    let plan = &facts.plan;
    let payload = json!({
        "reason": pause_reason(&facts),
        "limit": plan.limit,
        "resetsAt": plan.reset_at.map(iso),
        "resumeAt": automatic.then(|| iso(plan.resume_at)),
        "autoContinue": automatic,
        "continues": facts.continues,
        "maxContinues": MAX_AUTO_CONTINUES,
    });
    RunPause { payload, paused_until: automatic.then_some(plan.resume_at) }
}

fn billed_to_api_credits(run: &Map<String, Value>) -> bool {
    run.get("billing_mode").and_then(Value::as_str) == Some("credits") && run.get("billing_label").and_then(Value::as_str) != Some(OWN_SIGN_IN_LABEL)
}

async fn auto_continue_enabled(db: &PgPool, project_id: &str) -> sqlx::Result<bool> {
    let configuration: Option<Value> = sqlx::query_scalar("select configuration from projects where id = $1").bind(project_id).fetch_optional(db).await?.flatten();
    let planning = stored_object(configuration).get("planning").cloned();
    let planning = stored_object(planning);
    Ok(match planning.get("autoContinue") {
        None | Some(Value::Null) => true,
        Some(Value::Bool(on)) => *on,
        Some(_) => true,
    })
}

pub async fn decide_run_pause(db: &PgPool, run: &Map<String, Value>, project_id: Option<&str>, error: Option<&str>) -> anyhow::Result<Option<RunPause>> {
    let now = Utc::now();
    let Some(hit) = detect_usage_limit(error, now) else { return Ok(None) };
    let profile_id = run.get("profile_id").and_then(Value::as_str).filter(|id| !id.is_empty());
    let adapter = run.get("adapter").cloned().unwrap_or(Value::Null);
    let views = list_harness_views(db).await?;
    let harness = views.iter().find(|view| view.get("id") == Some(&adapter));
    let accounts: Vec<&Value> = harness
        .and_then(|harness| harness.get("instances"))
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|instance| profile_id.is_none_or(|profile| instance.get("profileId").and_then(Value::as_str) == Some(profile)))
        .collect();
    if accounts.iter().any(|instance| instance.get("credentialStatus").and_then(Value::as_str) == Some("unreadable")) {
        return Ok(None);
    }
    let windows: Vec<Value> =
        accounts.iter().flat_map(|instance| instance.pointer("/usage/windows").and_then(Value::as_array).cloned().unwrap_or_default()).collect();
    let auto_continue = match project_id.filter(|id| !id.is_empty()) {
        Some(project_id) => auto_continue_enabled(db, project_id).await?,
        None => true,
    };
    Ok(Some(pause_outcome(PauseFacts {
        plan: plan_pause(&hit, &windows, now),
        continues: run.get("continues").and_then(Value::as_i64).unwrap_or(0),
        auto_continue,
        api_credits: billed_to_api_credits(run),
    })))
}

const CONTINUE_SWITCHED_OFF: &str = "Automatic continue was switched off for this project, so the paused run waits for you to resume it.";

/// Continues the paused runs whose limit reset. One that cannot continue waits for the user from then on.
pub async fn continue_paused_runs(db: &PgPool) -> anyhow::Result<usize> {
    let due: Vec<(String, String, String)> = sqlx::query_as(
        "select r.id, r.workstream_id, w.project_id from runs r join workstreams w on w.id = r.workstream_id
          where r.status = 'paused' and r.paused_until <= now() order by r.paused_until",
    )
    .fetch_all(db)
    .await?;
    let mut continued = 0;
    for (run_id, workstream_id, project_id) in due {
        let refused = if auto_continue_enabled(db, &project_id).await? {
            match continue_paused_run(db, &run_id).await? {
                Ok(_) => {
                    continued += 1;
                    continue;
                }
                Err(error) => format!("The usage limit reset, but the run could not continue by itself: {error}"),
            }
        } else {
            CONTINUE_SWITCHED_OFF.to_string()
        };
        wait_for_user(db, &workstream_id, &run_id, &refused).await?;
    }
    Ok(continued)
}

async fn wait_for_user(db: &PgPool, workstream_id: &str, run_id: &str, reason: &str) -> anyhow::Result<()> {
    let mut tx = db.begin().await?;
    lock_workstream(&mut tx, workstream_id).await?;
    let latest: Option<bool> = sqlx::query_scalar(
        "update runs r set paused_until = null where r.id = $1 and r.status = 'paused'
         returning not exists (select 1 from runs n where n.workstream_id = r.workstream_id and n.created_at > r.created_at)",
    )
    .bind(run_id)
    .fetch_optional(&mut *tx)
    .await?;
    if latest == Some(true) {
        let payload = json!({ "runId": run_id, "reason": reason, "autoContinue": false, "maxContinues": MAX_AUTO_CONTINUES });
        append_workstream(&mut tx, workstream_id, &[("run.paused", payload)], "system").await?;
    }
    Ok(tx.commit().await?)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at(text: &str) -> DateTime<Utc> {
        parse_time(text).unwrap()
    }

    #[test]
    fn usage_limit_wording_is_told_apart_from_a_refused_sign_in() {
        let now = at("2026-01-01T00:00:00Z");
        assert!(detect_usage_limit(Some("401 Unauthorized: usage limit"), now).is_none());
        assert!(detect_usage_limit(Some("something else broke"), now).is_none());
        let hit = detect_usage_limit(Some("You've hit your usage limit. Try again later."), now).unwrap();
        assert_eq!((hit.limit, hit.exhaustion, hit.resets_at), (None, Exhaustion::Window, None));
        let hit = detect_usage_limit(Some("Claude AI usage limit reached|1767232800"), now).unwrap();
        assert_eq!(hit.resets_at, Some(at("2026-01-01T02:00:00Z")));
        let hit = detect_usage_limit(Some("5-hour limit reached, resets in 2h 30m"), now).unwrap();
        assert_eq!((hit.limit.as_deref(), hit.resets_at), (Some("5-hour limit"), Some(at("2026-01-01T02:30:00Z"))));
        let hit = detect_usage_limit(Some("Your credit balance is too low"), now).unwrap();
        assert_eq!(hit.exhaustion, Exhaustion::Credit);
    }

    #[test]
    fn a_pause_names_what_ran_out_and_what_happens_next() {
        let now = at("2026-01-01T00:00:00Z");
        let hit = detect_usage_limit(Some("weekly limit reached"), now).unwrap();
        let windows = [json!({ "label": "weekly", "usedPercent": 100, "resetsAt": "2026-01-01T03:00:00.000Z" })];
        let outcome = pause_outcome(PauseFacts { plan: plan_pause(&hit, &windows, now), continues: 0, auto_continue: true, api_credits: false });
        assert_eq!(
            outcome.payload,
            json!({
                "reason": "Paused on the weekly limit (resets 2026-01-01 03:00 UTC). Continues automatically at 2026-01-01 03:01 UTC (continue 1 of 3).",
                "limit": "weekly limit",
                "resetsAt": "2026-01-01T03:00:00.000Z",
                "resumeAt": "2026-01-01T03:01:00.000Z",
                "autoContinue": true,
                "continues": 0,
                "maxContinues": 3,
            })
        );
        let capped = pause_outcome(PauseFacts { plan: plan_pause(&hit, &[], now), continues: 3, auto_continue: true, api_credits: false });
        assert_eq!(capped.paused_until, None);
        assert_eq!(
            capped.payload["reason"],
            "Paused on the weekly limit (its reset time is not known). It was already continued 3 times, so it waits for you to resume it."
        );
    }
}
