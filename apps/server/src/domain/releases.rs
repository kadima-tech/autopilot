//! A release the user starts with one press: the release agent.
//!
//! `release.start` (and a confirmed `environment.release`) starts a `release`
//! workstream in the environment's repository. Its brief carries the
//! project's release runbook (the playbook's `release` entry), the tracked
//! deployment status of every environment and the ledger's blockers. The
//! agent runs the pre-release checks and, only when nothing blocks, follows
//! the runbook, reporting each check, each step and the outcome with
//! `release.report`; each report lands on the release record the ledger
//! shows. The platform reads the tracked status itself before the agent
//! starts and again after its outcome, so the record names both.
//!
//! The agent never decides when to release: the user's press is the decision.
//! It holds only what the project granted: the run's forge credential and
//! the project's environment grants (`autopilot investigate`), never the
//! user's own logins.

use anyhow::Result;
use autopilot_contracts::commands::{CommandInput, TaskCreate};
use autopilot_contracts::domain::Risk;
use autopilot_contracts::environments::{
    environment_blocker_line, environment_summary, release_step_line, EnvironmentBlocker, EnvironmentBlockerKind, EnvironmentLedger, EnvironmentStateSource,
    EnvironmentView, ReleaseStatus, ReleaseStep, ReleaseStepKind, ReleaseStepState, ReleaseView,
};
use autopilot_contracts::js;
use autopilot_contracts::stream::StreamHintKind;
use autopilot_contracts::views::WorkstreamKind;
use serde_json::{json, Map, Value};
use sqlx::PgPool;

use crate::domain::agent_tools::{tool_run, Refusal, ToolAnswer};
use crate::domain::commands::{done, refused};
use crate::domain::environments;
use crate::domain::hosted_commands::Reach;
use crate::domain::ids::new_id;
use crate::domain::project_playbook::project_playbook;
use crate::domain::store::append_workstream;
use crate::domain::tasks::create_task_of_kind;
use crate::plugin_host::PluginHost;
use crate::stream;

pub const COMMANDS: &[&str] = &["release.start"];

/// The playbook entry that holds the release runbook.
pub const RUNBOOK_FIELD: &str = "release";
/// The tool a release run reports with.
pub const REPORT_TOOL: &str = "release.report";

pub const NO_RUNBOOK: &str = "This project has no release runbook, so nothing was started. Add the release steps to the project's playbook (Release runbook) and press Release again.";
const NO_ENVIRONMENT: &str = "This project has no production environment to release to. Add one under the project's Environments, so the release has a target and its deployment status is tracked.";
const ABANDONED: &str = "The release agent stopped without reporting an outcome. Open its workstream to see the last step it took; the deployment status below is what the platform reads now.";
const DETAIL_MAX: usize = 2_000;
const NAME_MAX: usize = 200;
const STEPS_MAX: usize = 100;

/// The project's release runbook, when its playbook has one.
pub async fn runbook(db: &PgPool, project_id: &str) -> sqlx::Result<Option<String>> {
    let configuration: Option<Value> = sqlx::query_scalar("select configuration from projects where id = $1").bind(project_id).fetch_optional(db).await?;
    Ok(configuration.and_then(|configuration| project_playbook(&configuration).remove(RUNBOOK_FIELD)))
}

/// What the tracked deployment status of an environment says, or that it cannot be determined.
pub fn status_detail(environment: &EnvironmentView) -> String {
    let state = &environment.state;
    if state.source == EnvironmentStateSource::Unknown {
        let why = state.detail.clone().unwrap_or_else(|| "Nothing reports this environment's deployments.".into());
        return format!("Status can't be determined. {why}");
    }
    let mut line = environment_summary(environment);
    if let Some(checked) = state.checked_at.as_deref().filter(|at| !at.is_empty()) {
        line = format!("{line} (checked {checked})");
    }
    match state.detail.as_deref().map(js::trim).filter(|detail| !detail.is_empty()) {
        Some(detail) => format!("{line}. {detail}"),
        None => line,
    }
}

fn status_step(environment: &EnvironmentView, when: &str) -> ReleaseStep {
    ReleaseStep {
        kind: ReleaseStepKind::Status,
        name: format!("{} {when}", environment.name),
        state: ReleaseStepState::Info,
        detail: Some(status_detail(environment)),
        at: js::now_iso(),
    }
}

/// The release agent's brief: the target, the tracked status, the blockers the ledger sees and the runbook.
pub fn release_brief(ledger: &EnvironmentLedger, environment: &EnvironmentView, runbook: &str) -> String {
    let statuses: Vec<String> = ledger.environments.iter().map(|env| format!("- {}: {}", env.name, status_detail(env))).collect();
    let blockers: Vec<String> = environment.blockers.iter().map(|blocker| format!("- {}", environment_blocker_line(blocker))).collect();
    let blockers = if blockers.is_empty() { "- None.".to_string() } else { blockers.join("\n") };
    let candidate = match (&ledger.candidate.version, ledger.candidate.features.is_empty()) {
        (Some(version), true) => format!("{version}."),
        (Some(version), false) => {
            let features: Vec<String> = ledger.candidate.features.iter().map(|feature| format!("{} ({})", feature.title, feature.status)).collect();
            format!("{version}, carrying {}.", features.join(", "))
        }
        (None, _) => "none tracked: no merged change is newer than what is deployed. The runbook may still cut a release.".into(),
    };
    format!(
        r#"Release this project to {name} by its release runbook. The user pressed Release: they decided to release now. Your job is to check that nothing blocks a release and, only if nothing does, to roll it out exactly the way the runbook says. You do not decide whether or when to release, and you do not change what is released.

## Tracked deployment status (before the release)

{statuses}

Release candidate: {candidate}

Blockers the platform tracks for {name}:
{blockers}

## Release runbook

{runbook}

## How to work

Report every result with `autopilot tool {tool} '<json>'`; the user sees each one on the release as it happens.

1. Run the pre-release checks first, on the development branch in this checkout and on anything local the runbook names: the project's tests and build (see the playbook), CI on the branch being released, a clean working tree, the checks the runbook lists, and each blocker above. Report each check:

       autopilot tool {tool} '{{"kind":"check","name":"Tests","state":"passed","detail":"212 passed in 3 suites"}}'

   state is passed, failed or skipped. A check that fails, or that you cannot run, blocks the release. A tracked blocker blocks it too, unless you can show it does not apply (say why in its check).
2. If anything blocks, run no runbook step. Report the outcome, naming what blocked and where (the file, job, branch or environment), then stop:

       autopilot tool {tool} '{{"kind":"outcome","state":"blocked","detail":"CI on main is failing: job build-linux, run 812"}}'

3. Otherwise follow the runbook in order and report each step as it finishes (kind step, state passed or failed, detail what it did or printed).
4. When the runbook is done, report the outcome with the version it released:

       autopilot tool {tool} '{{"kind":"outcome","state":"released","version":"v1.8.0","detail":"Tagged v1.8.0 and the deploy workflow finished"}}'

5. If a step fails, stop there. Do not improvise a fix or a rollback the runbook does not describe. Report the outcome failed, naming the step and the state the release was left in (what already happened, what did not, what is live now):

       autopilot tool {tool} '{{"kind":"outcome","state":"failed","step":"Publish to npm","detail":"Tag v1.8.0 is pushed; the package was not published; production still runs v1.7.2"}}'

After your outcome the platform reads the tracked deployment status again and adds it to the release, so report what you saw, not what you expect it to show.

Access: use only what this project has granted. That is the forge credential this run carries and the project's environment grants, reached with `autopilot investigate request --kind system --grant <environment>`. Never use the user's own logins, tokens or keys found on this computer. If a runbook step needs access the project has not granted, that blocks the release: report it as blocked and name the access it needs.

Do not commit to this branch or open a pull request: a release changes nothing in the repository except what the runbook itself does (a tag, say)."#,
        name = environment.name,
        statuses = statuses.join("\n"),
        tool = REPORT_TOOL,
    )
}

/// A release that is still running, or why one cannot start.
async fn running_release(db: &PgPool, project_id: &str) -> sqlx::Result<Option<String>> {
    sqlx::query_scalar("select id from environment_releases where project_id = $1 and status = 'running' limit 1").bind(project_id).fetch_optional(db).await
}

/// A running release whose agent has no run left that could report: failed, saying so.
pub async fn settle_abandoned(db: &PgPool, project_id: &str) -> sqlx::Result<()> {
    sqlx::query(
        "update environment_releases r
            set status = 'failed', message = $2, finished_at = now()
          where r.project_id = $1 and r.status = 'running' and r.workstream_id is not null
            and not exists (
              select 1 from runs n
               where n.workstream_id = r.workstream_id
                 and n.status not in ('completed','failed','cancelled'))",
    )
    .bind(project_id)
    .bind(ABANDONED)
    .execute(db)
    .await?;
    Ok(())
}

/// What one start names: who pressed, what they confirmed and the candidate they saw.
pub struct StartInput<'a> {
    pub project_id: &'a str,
    pub environment_id: Option<&'a str>,
    pub actor_id: &'a str,
    pub confirmation: &'a str,
    pub version: Option<&'a str>,
    pub commit: Option<&'a str>,
}

/// Start the release agent for one environment, recording the release with the status read before it.
pub async fn start(reach: &Reach<'_>, input: &StartInput<'_>) -> Result<Result<ReleaseView, String>> {
    let db = reach.db;
    let Some(runbook) = runbook(db, input.project_id).await? else { return Ok(Err(NO_RUNBOOK.into())) };
    let ledger = environments::ledger(db, reach.host, input.project_id).await?;
    let environment = match input.environment_id {
        Some(id) => ledger.environments.iter().find(|env| env.id == id).cloned(),
        None => ledger.production.clone(),
    };
    let Some(environment) = environment else { return Ok(Err(NO_ENVIRONMENT.into())) };
    if running_release(db, input.project_id).await?.is_some() {
        return Ok(Err("A release is already running for this project. Wait for it to finish before releasing again.".into()));
    }
    let payload = TaskCreate {
        project_id: input.project_id.to_string(),
        repo_id: environment.repository_id.clone(),
        title: format!("Release {}", environment.name),
        objective: release_brief(&ledger, &environment, &runbook),
        risk: Risk::Medium,
        adapter: None,
        model: None,
        profile_id: None,
        // The press is the approval: a second gate would ask the same question again.
        requires_approval: Some(false),
        attachments: Vec::new(),
        project_task_id: None,
        investigation: false,
        ticket: false,
        runtime_id: None,
    };
    let created = match create_task_of_kind(reach, &payload, input.actor_id, WorkstreamKind::Release).await? {
        Ok(created) => created,
        Err(error) => return Ok(Err(error)),
    };
    let workstream_id = created.get("workstreamId").and_then(Value::as_str).unwrap_or_default().to_string();
    let id = new_id("rel");
    let version = input.version.or(ledger.candidate.version.as_deref()).unwrap_or_default();
    let commit = input.commit.or(ledger.candidate.commit.as_deref());
    let steps = vec![status_step(&environment, "before the release")];
    sqlx::query(
        "insert into environment_releases
           (id, project_id, environment_id, version, commit_sha, status, triggered_by, confirmation, message, blockers,
            workstream_id, steps, created_at, started_at)
         values ($1, $2, $3, $4, $5, 'running', $6, $7, $8, '[]'::jsonb, $9, $10::jsonb, now(), now())",
    )
    .bind(&id)
    .bind(input.project_id)
    .bind(&environment.id)
    .bind(version)
    .bind(commit)
    .bind(input.actor_id)
    .bind(input.confirmation)
    .bind("The release agent is running the pre-release checks.")
    .bind(&workstream_id)
    .bind(json!(steps))
    .execute(db)
    .await?;
    board_changed(db).await?;
    let release = environments::release_by_id(db, &id).await?.ok_or_else(|| anyhow::anyhow!("The release record could not be read back."))?;
    Ok(Ok(release))
}

async fn board_changed(db: &PgPool) -> Result<()> {
    let mut conn = db.acquire().await?;
    stream::publish_hint(&mut conn, StreamHintKind::Board).await?;
    Ok(())
}

/// `release.start`.
pub async fn execute(reach: &Reach<'_>, command: &CommandInput, actor_id: &str) -> Result<Value> {
    let CommandInput::ReleaseStart(input) = command else { anyhow::bail!("{} is not a release command", command.kind()) };
    let start_input = StartInput {
        project_id: &input.project_id,
        environment_id: input.environment_id.as_deref().filter(|id| !id.is_empty()),
        actor_id,
        confirmation: "release button",
        version: None,
        commit: None,
    };
    Ok(match start(reach, &start_input).await? {
        Ok(release) => done(json!({ "release": release })),
        Err(error) => refused(error),
    })
}

/* ------------------------------------------------------------------ */
/* What the agent reports                                               */
/* ------------------------------------------------------------------ */

/// One report, validated.
#[derive(Debug, PartialEq)]
pub enum Report {
    Entry(ReleaseStep),
    Outcome { status: ReleaseStatus, detail: String, version: Option<String>, step: Option<String> },
}

fn field(input: &Map<String, Value>, key: &str, max: usize) -> Option<String> {
    let text = js::to_string(input.get(key)).unwrap_or_default();
    let text = js::trim(&text);
    (!text.is_empty()).then(|| js::truncate(text, max))
}

/// A report as the agent sent it, or what is wrong with it.
pub fn parse_report(input: &Map<String, Value>, at: &str) -> std::result::Result<Report, String> {
    let kind = field(input, "kind", 20).unwrap_or_default();
    let state = field(input, "state", 20).unwrap_or_default();
    let detail = field(input, "detail", DETAIL_MAX);
    match kind.as_str() {
        "check" | "step" => {
            let Some(name) = field(input, "name", NAME_MAX) else { return Err(format!("Name the {kind} (\"name\").")) };
            let state = match state.as_str() {
                "passed" => ReleaseStepState::Passed,
                "failed" => ReleaseStepState::Failed,
                "skipped" => ReleaseStepState::Skipped,
                _ => return Err(format!("A {kind}'s state is passed, failed or skipped.")),
            };
            if state == ReleaseStepState::Failed && detail.is_none() {
                return Err("Say what failed and where (\"detail\"); the user sees it on the release.".to_owned());
            }
            let kind = if kind == "check" { ReleaseStepKind::Check } else { ReleaseStepKind::Step };
            Ok(Report::Entry(ReleaseStep { kind, name, state, detail, at: at.to_string() }))
        }
        "outcome" => {
            let status = match state.as_str() {
                "released" => ReleaseStatus::Succeeded,
                "blocked" => ReleaseStatus::Blocked,
                "failed" => ReleaseStatus::Failed,
                _ => return Err("The outcome's state is released, blocked or failed.".into()),
            };
            let Some(detail) = detail else {
                return Err(match status {
                    ReleaseStatus::Blocked => "Say what blocked the release and where (\"detail\").".into(),
                    ReleaseStatus::Failed => "Say what state the release was left in (\"detail\"): what already happened, what did not, what is live now.".into(),
                    _ => "Say what was released and how (\"detail\").".into(),
                });
            };
            let version = field(input, "version", 120);
            if status == ReleaseStatus::Succeeded && version.is_none() {
                return Err("Give the version that was released (\"version\").".into());
            }
            Ok(Report::Outcome { status, detail, version, step: field(input, "step", NAME_MAX) })
        }
        _ => Err("kind is check, step or outcome.".into()),
    }
}

fn stored_steps(value: Option<Value>) -> Vec<ReleaseStep> {
    match value {
        Some(Value::Array(items)) => items.into_iter().filter_map(|item| serde_json::from_value(item).ok()).collect(),
        _ => Vec::new(),
    }
}

/// The failed checks of a blocked release, as the ledger's blockers.
fn blockers_from(steps: &[ReleaseStep], detail: &str) -> Vec<EnvironmentBlocker> {
    let failed: Vec<EnvironmentBlocker> = steps
        .iter()
        .filter(|step| step.kind == ReleaseStepKind::Check && step.state == ReleaseStepState::Failed)
        .map(|step| EnvironmentBlocker {
            kind: EnvironmentBlockerKind::Check,
            key: step.name.clone(),
            label: step.name.clone(),
            detail: step.detail.clone().unwrap_or_default(),
        })
        .collect();
    if failed.is_empty() {
        vec![EnvironmentBlocker { kind: EnvironmentBlockerKind::Check, key: "release-agent".into(), label: "Pre-release checks".into(), detail: detail.to_string() }]
    } else {
        failed
    }
}

/// `autopilot tool release.report`: one check, step or the outcome, on the release this run carries out.
pub async fn report(db: &PgPool, host: &PluginHost, token: &str, body: &Map<String, Value>) -> Result<ToolAnswer> {
    let run = match tool_run(db, token, "The run has already finished; it cannot report on the release", Some(REPORT_TOOL)).await? {
        Ok(run) => run,
        Err(refusal) => return Ok(Err(refusal)),
    };
    let input = body.get("input").and_then(Value::as_object).unwrap_or(body);
    let row: Option<(String, String, String, Option<Value>)> = sqlx::query_as(
        "select id, status, environment_id, steps from environment_releases where workstream_id = $1 order by created_at desc limit 1",
    )
    .bind(&run.workstream_id)
    .fetch_optional(db)
    .await?;
    let Some((release_id, status, environment_id, steps)) = row else { return Ok(Err(Refusal::new("This run is not carrying out a release."))) };
    if status != "running" {
        return Ok(Err(Refusal::new(format!("The release already ended ({status}); nothing more is recorded on it."))));
    }
    let mut steps = stored_steps(steps);
    if steps.len() >= STEPS_MAX {
        return Ok(Err(Refusal::new(format!("A release records at most {STEPS_MAX} entries; report the outcome."))));
    }
    let at = js::now_iso();
    let report = match parse_report(input, &at) {
        Ok(report) => report,
        Err(error) => return Ok(Err(Refusal::new(error))),
    };
    let (line, result) = match report {
        Report::Entry(step) => {
            let line = release_step_line(&step);
            steps.push(step);
            sqlx::query("update environment_releases set steps = $2::jsonb where id = $1").bind(&release_id).bind(json!(steps)).execute(db).await?;
            (line.clone(), json!({ "releaseId": release_id, "message": format!("Recorded on the release: {line}") }))
        }
        Report::Outcome { status, detail, version, step } => {
            // The status after is read fresh, not from the reading the release started with.
            environments::forget_readings(&environment_id);
            let ledger = environments::ledger(db, host, &run.project_id).await?;
            if let Some(environment) = ledger.environments.iter().find(|env| env.id == environment_id) {
                steps.push(status_step(environment, "after the release"));
            }
            let blockers = if status == ReleaseStatus::Blocked { blockers_from(&steps, &detail) } else { Vec::new() };
            let failed_step = step.filter(|_| status == ReleaseStatus::Failed);
            sqlx::query(
                "update environment_releases
                    set status = $2, message = $3, version = coalesce($4, version), failed_step = $5,
                        blockers = $6::jsonb, steps = $7::jsonb, finished_at = now()
                  where id = $1",
            )
            .bind(&release_id)
            .bind(serde_json::to_value(status)?.as_str().unwrap_or("failed"))
            .bind(&detail)
            .bind(&version)
            .bind(&failed_step)
            .bind(json!(blockers))
            .bind(json!(steps))
            .execute(db)
            .await?;
            let line = format!("Release {}: {detail}", status.label().to_lowercase());
            (line.clone(), json!({ "releaseId": release_id, "status": status, "message": format!("Recorded the outcome. {line}") }))
        }
    };
    let mut tx = db.begin().await?;
    append_workstream(&mut tx, &run.workstream_id, &[("run.progress", json!({ "runId": run.run_id, "message": line }))], "worker").await?;
    stream::publish_hint(&mut tx, StreamHintKind::Board).await?;
    tx.commit().await?;
    Ok(Ok(result))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input(value: Value) -> Map<String, Value> {
        value.as_object().cloned().unwrap()
    }

    #[test]
    fn checks_and_steps_need_a_name_a_state_and_a_failures_detail() {
        let at = "2026-12-09T10:00:00Z";
        let Report::Entry(step) = parse_report(&input(json!({ "kind": "check", "name": " Tests ", "state": "passed", "detail": "212 passed" })), at).unwrap() else {
            panic!("an entry")
        };
        assert_eq!(step.kind, ReleaseStepKind::Check);
        assert_eq!(step.name, "Tests");
        assert_eq!(step.state, ReleaseStepState::Passed);
        assert_eq!(parse_report(&input(json!({ "kind": "step", "state": "passed" })), at).unwrap_err(), "Name the step (\"name\").");
        assert!(parse_report(&input(json!({ "kind": "check", "name": "CI", "state": "failed" })), at).unwrap_err().contains("what failed"));
        assert!(parse_report(&input(json!({ "kind": "check", "name": "CI", "state": "green" })), at).unwrap_err().contains("passed, failed or skipped"));
        assert_eq!(parse_report(&input(json!({ "kind": "note" })), at).unwrap_err(), "kind is check, step or outcome.");
    }

    #[test]
    fn an_outcome_names_what_blocked_the_state_left_or_the_version() {
        let at = "now";
        assert!(parse_report(&input(json!({ "kind": "outcome", "state": "blocked" })), at).unwrap_err().contains("what blocked"));
        assert!(parse_report(&input(json!({ "kind": "outcome", "state": "failed" })), at).unwrap_err().contains("what state"));
        assert!(parse_report(&input(json!({ "kind": "outcome", "state": "released", "detail": "done" })), at).unwrap_err().contains("version"));
        assert_eq!(
            parse_report(&input(json!({ "kind": "outcome", "state": "failed", "step": "Publish", "detail": "Tag pushed, not published" })), at).unwrap(),
            Report::Outcome { status: ReleaseStatus::Failed, detail: "Tag pushed, not published".into(), version: None, step: Some("Publish".into()) }
        );
        assert_eq!(
            parse_report(&input(json!({ "kind": "outcome", "state": "released", "version": "v1.8.0", "detail": "Deployed" })), at).unwrap(),
            Report::Outcome { status: ReleaseStatus::Succeeded, detail: "Deployed".into(), version: Some("v1.8.0".into()), step: None }
        );
    }

    #[test]
    fn a_blocked_release_lists_its_failed_checks() {
        let step = |name: &str, state| ReleaseStep { kind: ReleaseStepKind::Check, name: name.into(), state, detail: Some(format!("{name} detail")), at: "t".into() };
        let blockers = blockers_from(&[step("Tests", ReleaseStepState::Passed), step("CI", ReleaseStepState::Failed)], "CI is red");
        assert_eq!(blockers.len(), 1);
        assert_eq!(blockers[0].label, "CI");
        assert_eq!(blockers[0].detail, "CI detail");
        assert_eq!(blockers_from(&[], "Access to npm was not granted")[0].detail, "Access to npm was not granted");
    }
}
