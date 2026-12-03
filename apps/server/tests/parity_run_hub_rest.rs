//! What moved to Rust with both switches at `rust` (`AUTOPILOT_WORKER_HUB` and
//! `AUTOPILOT_PLUGIN_HOST`) after the run lifecycle: `approval.resolve`
//! ("Resolving approvals" in `docs/server.md`) and `workstream.integrate`
//! ("Integrating a workstream"). Each answers as the TypeScript command did,
//! with the rows and events it leaves.
//!
//! The control plane runs with both switches at `rust` for recording and
//! verifying alike, since the TypeScript side answers `x-autopilot-legacy`
//! requests whatever they are. GitLab runs for real with its API stubbed
//! (`GITLAB_HOST`), over a local remote its repository's URL is rewritten to.

mod support;

use serde_json::{json, Value};
use sqlx::PgPool;

use support::http_stub::{serve, Stub};
use support::parity::{command, rows_json, Check};
use support::{start_with, Database};

async fn run(db: &PgPool, statements: &[&str]) {
    for statement in statements {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

const BLOCKED: &str = r#"{"status": "blocked", "summary": "Needs access.", "risks": [], "inspected": [], "couldNotInspect": ["prod logs"], "asked": ["read the prod logs"],
  "packages": [], "bug": true, "options": [], "constraints": [], "updatedAt": "2026-01-01T00:00:00.000Z"}"#;

const OPTIONS: &str = r#"{"status": "options_proposed", "summary": "Two ways.", "risks": [], "inspected": [], "couldNotInspect": [], "asked": [], "packages": [],
  "bug": false, "constraints": [], "updatedAt": "2026-01-01T00:00:00.000Z",
  "options": [{"title": "Migrate", "changes": "A migration.", "manualSteps": [], "repositories": ["web"], "size": "small", "risk": "Low", "violates": []},
              {"title": "Script", "changes": "A script.", "manualSteps": ["Run it by hand"], "repositories": ["web"], "size": "medium", "risk": "Manual", "violates": []}]}"#;

const STEPS: &str = r#"[{"id": "step_1", "owner": "You", "text": "Create the read-only role.", "kind": "manual", "done": false},
  {"id": "credential", "owner": "Environment administrator", "text": "Store the issued agent credential for this environment in the vault.", "kind": "credential", "done": false}]"#;

async fn seed_approvals(db: &PgPool) {
    let grants = format!(
        "insert into access_grants (id, project_id, environment, environment_key, kind, identity, state, setup) values
           ('gnt_prod', 'proj_ap', 'Production', 'production', 'postgres', 'autopilot-reader', 'awaiting_identity', '{STEPS}'::jsonb),
           ('gnt_stage', 'proj_ap', 'Staging', 'staging', 'postgres', 'autopilot-stage', 'awaiting_identity', '{STEPS}'::jsonb),
           ('gnt_ready', 'proj_ap', 'Reporting', 'reporting', 'postgres', 'autopilot-report', 'ready', '[]'::jsonb)"
    );
    let tasks = format!(
        "insert into project_tasks (id, project_id, title, objective, status, sort_order, kind, discovery) values
           ('pt_access', 'proj_ap', 'Access ticket', 'Fix the bug.', 'in_progress', 0, 'bug', '{BLOCKED}'::jsonb),
           ('pt_choice', 'proj_ap', 'Choice ticket', 'Pick one.', 'in_progress', 1, 'feature', '{OPTIONS}'::jsonb)"
    );
    run(db, &[
        "insert into projects (id, name, slug, configuration) values ('proj_ap', 'Approvals', 'approvals', '{\"keep\": 1}'::jsonb)",
        "insert into runtimes (id, name, token, status, fingerprint, approval_state, capabilities) values
           ('rt_ap', 'Laptop', 'tok', 'offline', 'rtfp-ap', 'approved', '{}'::jsonb)",
        "insert into workstreams (id, project_id, title, branch, status) values
           ('ws_ap', 'proj_ap', 'Approvals', 'approvals', 'backlog'),
           ('ws_done', 'proj_ap', 'Done one', 'done-one', 'backlog')",
        "insert into tasks (id, workstream_id, title, objective) values ('task_ap', 'ws_ap', 'Approvals', 'Ask')",
        "insert into runs (id, task_id, workstream_id, adapter, model, status, attempt, created_at) values
           ('run_gate1', 'task_ap', 'ws_ap', 'codex', 'gpt', 'pending_approval', 2, now() - interval '9 minutes'),
           ('run_gate2', 'task_ap', 'ws_ap', 'claude', '', 'pending_approval', 1, now() - interval '8 minutes'),
           ('run_gate3', 'task_ap', 'ws_ap', 'claude', '', 'running', 1, now() - interval '7 minutes'),
           ('run_live', 'task_ap', 'ws_ap', 'claude', '', 'running', 1, now() - interval '6 minutes'),
           ('run_over', 'task_ap', 'ws_done', 'claude', '', 'completed', 1, now() - interval '5 minutes')",
        "insert into planning_conversations (id, project_id, title, kind) values ('pconv_ap', 'proj_ap', 'PM', 'pm')",
        "insert into chat_turns (id, surface, chat_id, conversation_id, status, adapter) values
           ('turn_ap', 'planning', 'pconv_ap', 'pconv_ap', 'running', 'claude')",
        "insert into investigation_targets (id, project_id, name, name_key, kind, runtime_id) values
           ('itg_app', 'proj_ap', 'Web app', 'web app', 'app', 'rt_ap'),
           ('itg_plane', 'proj_ap', 'Control plane', 'control plane', 'control_plane', 'rt_ap')",
        &grants,
        &tasks,
        r#"insert into approvals (id, workstream_id, task_id, run_id, action, scope, requested_at) values
           ('apv_gate1', 'ws_ap', 'task_ap', 'run_gate1', 'execute', '{}', now() - interval '30 minutes'),
           ('apv_gate2', 'ws_ap', 'task_ap', 'run_gate2', 'execute', '{}', now() - interval '29 minutes'),
           ('apv_gate3', 'ws_ap', 'task_ap', 'run_gate3', 'execute', '{}', now() - interval '28 minutes'),
           ('apv_gone', 'ws_ap', 'task_ap', 'run_missing', 'execute', '{}', now() - interval '27 minutes'),
           ('apv_rule', 'ws_ap', 'task_ap', 'run_live', 'tool', '{"rule": "bash:npm test"}', now() - interval '26 minutes'),
           ('apv_norule', 'ws_ap', 'task_ap', 'run_live', 'tool', '{}', now() - interval '25 minutes'),
           ('apv_over', 'ws_done', null, 'run_over', 'tool', '{}', now() - interval '24 minutes'),
           ('apv_auto', 'ws_ap', 'task_ap', 'run_live', 'tool', '{"rule": "tool:Write"}', now() - interval '23 minutes'),
           ('apv_waiting', 'ws_ap', 'task_ap', 'run_live', 'tool', '{}', now() - interval '22 minutes'),
           ('apv_ask', 'ws_ap', 'task_ap', 'run_live', 'tool', '{"alwaysAsk": true}', now() - interval '21 minutes'),
           ('apv_ended', 'ws_done', null, 'run_over', 'tool', '{}', now() - interval '20 minutes'),
           ('apv_target', 'ws_ap', 'task_ap', 'run_live', 'investigate_target', '{"targetId": "itg_app"}', now() - interval '19 minutes'),
           ('apv_plane', 'ws_ap', 'task_ap', 'run_live', 'investigate_target', '{"targetId": "itg_plane"}', now() - interval '18 minutes'),
           ('apv_cmd', 'ws_ap', 'task_ap', 'run_live', 'investigate_command', '{"prefix": "Run(git status)", "computerId": "rt_ap"}', now() - interval '17 minutes'),
           ('apv_write', 'ws_ap', 'task_ap', 'run_live', 'investigate_command', '{"prefix": "Run(rm -rf tmp)", "write": true}', now() - interval '16 minutes'),
           ('apv_access', 'ws_ap', 'task_ap', 'run_live', 'discovery_access', '{"projectTaskId": "pt_access"}', now() - interval '15 minutes'),
           ('apv_choice', 'ws_ap', 'task_ap', 'run_live', 'discovery_choice', '{"projectTaskId": "pt_choice"}', now() - interval '14 minutes'),
           ('apv_ident', 'ws_ap', 'task_ap', 'run_live', 'access_identity', '{"grantId": "gnt_prod"}', now() - interval '13 minutes'),
           ('apv_ident2', 'ws_ap', 'task_ap', 'run_live', 'access_identity', '{"grantId": "gnt_stage"}', now() - interval '12 minutes'),
           ('apv_wr', 'ws_ap', 'task_ap', 'run_live', 'access_write', '{"grantId": "gnt_ready", "target": "orders", "operation": "delete row 7", "command": "psql -c delete"}', now() - interval '11 minutes')"#,
        r#"insert into approvals (id, workstream_id, task_id, run_id, action, scope, requested_at) values
           ('apv_chat', null, null, 'turn_ap', 'tool', '{"rule": "tool:Read", "chat": {"surface": "planning", "id": "pconv_ap", "projectId": "proj_ap"}}', now() - interval '10 minutes')"#,
    ])
    .await;
}

/// What a resolve left: approvals, events, runs, rules, targets, grants, tickets, the project's configuration and the audit.
async fn approvals_left(db: &PgPool) -> Value {
    json!({
        "approvals": rows_json(db, "select id, workstream_id, run_id, action, scope, status, note, resolved_by, resolved_at is not null as resolved from approvals order by requested_at, id").await,
        "events": rows_json(db, "select workstream_id, chat_surface, chat_id, run_id, type, actor_id, payload from events where (workstream_id like 'ws_%' or chat_id = 'pconv_ap') and type <> 'pm.report' order by seq").await,
        "runs": rows_json(db, "select id, status, finished_at is not null as finished from runs order by id").await,
        "rules": rows_json(db, "select project_id, rule, created_by from tool_approval_rules order by rule").await,
        "investigationRules": rows_json(db, "select level, behavior, pattern, project_id, runtime_id, origin_runtime_id, source, created_by from investigation_rules order by pattern").await,
        "targets": rows_json(db, "select id, state, reach, approved_by, approved_at is not null as approved from investigation_targets order by id").await,
        "grants": rows_json(db, "select id, state, approved_by from access_grants order by id").await,
        "discovery": rows_json(db, "select id, discovery - 'updatedAt' - 'choice' as discovery, discovery->'choice'->>'title' as chosen from project_tasks order by id").await,
        "project": rows_json(db, "select configuration from projects where id = 'proj_ap'").await,
        "audit": rows_json(db, "select action, subject_kind, subject_id, subject_label, actor_id, detail from settings_audit order by created_at, action").await,
    })
}

async fn pending_followup(db: &PgPool, grant: &str, next: &str) -> String {
    sqlx::query_scalar("select id from approvals where action = 'access_followup' and status = 'pending' and scope->>'grantId' = $1 and scope->>'next' = $2")
        .bind(grant)
        .bind(next)
        .fetch_one(db)
        .await
        .unwrap()
}

fn resolve(approval: &str, extra: Value) -> Value {
    let mut payload = json!({ "approvalId": approval, "decision": "approved" });
    payload.as_object_mut().unwrap().extend(extra.as_object().cloned().unwrap_or_default());
    command("approval.resolve", payload)
}

async fn step(check: &mut Check<'_>, db: &PgPool, body: Value) {
    let label = format!("approval.resolve {}", support::parity::normalize(&body["payload"], true));
    check.call("POST", "/api/commands", Some(body)).await;
    check.observe(&format!("{label} leaves"), None, (200, approvals_left(db).await));
}

fn gitlab_answer(method: &str, target: &str, _body: &str) -> (u16, String) {
    let ok = |value: Value| (200, value.to_string());
    let mr = |number: u64, state: &str, merge_status: &str, draft: bool| {
        json!({
            "iid": number, "web_url": format!("https://gitlab.example.test/acme/app/-/merge_requests/{number}"), "state": state,
            "merge_status": merge_status, "draft": draft, "title": "Work", "source_branch": format!("feature-{number}"),
            "sha": format!("head{number}"), "diff_refs": { "base_sha": "base000" }, "merge_commit_sha": null,
        })
    };
    match (method, target.split('?').next().unwrap_or(target)) {
        ("GET", "/api/v4/user") => ok(json!({ "id": 7, "username": "stub-user" })),
        ("GET", "/api/v4/projects/acme%2Fapp/merge_requests/11") => ok(mr(11, "opened", "cannot_be_merged", false)),
        ("GET", "/api/v4/projects/acme%2Fapp/merge_requests/12") => ok(mr(12, "opened", "can_be_merged", true)),
        ("GET", "/api/v4/projects/acme%2Fapp/merge_requests/13") => ok(mr(13, "opened", "can_be_merged", false)),
        ("PUT", "/api/v4/projects/acme%2Fapp/merge_requests/13/merge") => (405, json!({ "message": "Method Not Allowed" }).to_string()),
        _ => (404, json!({ "message": "404 Not found" }).to_string()),
    }
}

/// A bare remote with `main` and the workstreams' branches, and the mirror cloned from it.
fn repositories(root: &std::path::Path, data_dir: &std::path::Path) -> std::path::PathBuf {
    let git = |dir: &std::path::Path, args: &[&str]| {
        let status = std::process::Command::new("git")
            .current_dir(dir)
            .args(args)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.test")
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.test")
            .env("GIT_AUTHOR_DATE", "2026-01-01T00:00:00Z")
            .env("GIT_COMMITTER_DATE", "2026-01-01T00:00:00Z")
            .status()
            .unwrap();
        assert!(status.success(), "git {args:?}");
    };
    let work = root.join("work");
    std::fs::create_dir_all(&work).unwrap();
    git(&work, &["init", "-q", "-b", "main"]);
    std::fs::write(work.join("README.md"), "base\n").unwrap();
    git(&work, &["add", "."]);
    git(&work, &["commit", "-q", "-m", "base"]);
    for branch in ["local-work", "feature-11", "feature-12", "feature-13"] {
        git(&work, &["checkout", "-q", "-b", branch, "main"]);
        std::fs::write(work.join(format!("{branch}.txt")), format!("{branch}\n")).unwrap();
        git(&work, &["add", "."]);
        git(&work, &["commit", "-q", "-m", branch]);
    }
    git(&work, &["checkout", "-q", "main"]);
    let remote = root.join("remote.git");
    git(root, &["clone", "-q", "--bare", work.to_str().unwrap(), remote.to_str().unwrap()]);
    let repos = data_dir.join("repos");
    std::fs::create_dir_all(&repos).unwrap();
    git(&repos, &["clone", "-q", "--bare", remote.to_str().unwrap(), "repo_lab.git"]);
    git(&repos, &["clone", "-q", "--bare", work.to_str().unwrap(), "repo_local.git"]);
    remote
}

async fn seed_integrate(db: &PgPool, data_dir: &std::path::Path) {
    let lab = data_dir.join("repos/repo_lab.git");
    let local = data_dir.join("repos/repo_local.git");
    let repos = format!(
        "insert into repos (id, project_id, name, mirror_path, remote_url, default_branch, sort_order) values
           ('repo_lab', 'proj_int', 'app', '{}', 'https://gitlab.example.test/acme/app.git', 'main', 0),
           ('repo_local', 'proj_int', 'local', '{}', null, 'main', 1)",
        lab.display(),
        local.display()
    );
    run(db, &[
        "insert into projects (id, name, slug) values ('proj_int', 'Integrate', 'integrate')",
        &repos,
        "insert into workstreams (id, project_id, title, branch, base_branch, repo_id, status, pr_number, pr_url, archived) values
           ('ws_norepo', 'proj_int', 'No repo', 'none', 'main', null, 'backlog', null, null, false),
           ('ws_local', 'proj_int', 'Local', 'local-work', 'main', 'repo_local', 'backlog', null, null, false),
           ('ws_unlinked', 'proj_int', 'Unlinked', 'feature-10', 'main', 'repo_lab', 'backlog', null, null, false),
           ('ws_conflict', 'proj_int', 'Conflict', 'feature-11', 'main', 'repo_lab', 'backlog', 11, 'https://gitlab.example.test/acme/app/-/merge_requests/11', false),
           ('ws_draft', 'proj_int', 'Draft', 'feature-12', 'main', 'repo_lab', 'backlog', 12, 'https://gitlab.example.test/acme/app/-/merge_requests/12', false),
           ('ws_refused', 'proj_int', 'Refused', 'feature-13', 'main', 'repo_lab', 'backlog', 13, 'https://gitlab.example.test/acme/app/-/merge_requests/13', false)",
    ])
    .await;
}

async fn integrate_left(db: &PgPool, stub: &Stub, data_dir: &std::path::Path) -> Value {
    let head = |repo: &str| {
        let output = std::process::Command::new("git").args(["--git-dir", data_dir.join(format!("repos/{repo}.git")).to_str().unwrap(), "rev-parse", "refs/heads/main"]).output().unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    };
    let local_head = head("repo_local");
    let local_branch = {
        let output = std::process::Command::new("git").args(["--git-dir", data_dir.join("repos/repo_local.git").to_str().unwrap(), "rev-parse", "refs/heads/local-work"]).output().unwrap();
        String::from_utf8_lossy(&output.stdout).trim().to_string()
    };
    json!({
        "events": rows_json(db, "select workstream_id, type, actor_id, payload - 'sha' as payload, payload ? 'sha' as has_sha from events where workstream_id in ('ws_norepo','ws_local','ws_unlinked','ws_conflict','ws_draft','ws_refused') order by seq").await,
        "workstreams": rows_json(db, "select id, status, pr_status->>'mergeableState' as state from workstreams where project_id = 'proj_int' order by id").await,
        "localAdvanced": local_head == local_branch,
        "forge": json!(stub.received().into_iter().filter(|call| call["target"] != "/api/v4/user").map(|call| json!({ "method": call["method"], "target": call["target"] })).collect::<Vec<_>>()),
    })
}

const PROVED: &str = r#"{"status": "proceed", "summary": "Reproduced.", "risks": [], "inspected": ["logs"], "couldNotInspect": [], "asked": [], "packages": [],
  "bug": true, "options": [], "constraints": [], "updatedAt": "2026-01-01T00:00:00.000Z",
  "reproduction": {"how": "test", "target": null, "command": "pnpm test capture", "before": "1 failing: no checkout", "after": null, "provedAt": null}}"#;

async fn seed_pr_tools(db: &PgPool) {
    let tasks = format!(
        "insert into project_tasks (id, project_id, title, objective, status, sort_order, kind, discovery, investigation) values
           ('pt_open', 'proj_pr', 'Open discovery', 'Pick.', 'in_progress', 0, 'feature', '{OPTIONS}'::jsonb, null),
           ('pt_proved', 'proj_pr', 'Proved', 'Fix.', 'in_progress', 1, 'bug', '{PROVED}'::jsonb, null),
           ('pt_inv', 'proj_pr', 'Again', 'Fix again.', 'in_progress', 2, 'bug', null, '{{\"status\": \"investigating\", \"workstreamId\": \"ws_pr_inv\"}}'::jsonb)"
    );
    run(db, &[
        "insert into projects (id, name, slug) values ('proj_pr', 'Pull requests', 'pull-requests')",
        "insert into repos (id, project_id, name, mirror_path, remote_url, default_branch, sort_order) values
           ('repo_pr', 'proj_pr', 'app', '/nonexistent/pr.git', 'https://gitlab.example.test/acme/app.git', 'main', 0),
           ('repo_pr_bare', 'proj_pr', 'bare', '/nonexistent/bare.git', null, 'main', 1)",
        &tasks,
        "insert into workstreams (id, project_id, title, branch, repo_id, project_task_id, status, pr_url) values
           ('ws_pr', 'proj_pr', 'Main', 'main-work', 'repo_pr', null, 'backlog', null),
           ('ws_pr_open', 'proj_pr', 'Opened', 'opened', 'repo_pr', null, 'backlog', 'https://gitlab.example.test/acme/app/-/merge_requests/3'),
           ('ws_pr_norepo', 'proj_pr', 'No repo', 'norepo', null, null, 'backlog', null),
           ('ws_pr_bare', 'proj_pr', 'Bare', 'bare', 'repo_pr_bare', null, 'backlog', null),
           ('ws_pr_disc', 'proj_pr', 'Discovery', 'disc', 'repo_pr', 'pt_open', 'backlog', null),
           ('ws_pr_proved', 'proj_pr', 'Proved', 'proved', 'repo_pr', 'pt_proved', 'backlog', null),
           ('ws_pr_inv', 'proj_pr', 'Investigation', 'inv', 'repo_pr', 'pt_inv', 'backlog', null)",
        "insert into tasks (id, workstream_id, title, objective) values
           ('task_pr', 'ws_pr', 'Main', 'Do it'), ('task_pr_open', 'ws_pr_open', 'Opened', 'Do it'), ('task_pr_norepo', 'ws_pr_norepo', 'No repo', 'Do it'),
           ('task_pr_bare', 'ws_pr_bare', 'Bare', 'Do it'), ('task_pr_disc', 'ws_pr_disc', 'Discovery', 'Do it'),
           ('task_pr_proved', 'ws_pr_proved', 'Proved', 'Do it'), ('task_pr_inv', 'ws_pr_inv', 'Investigation', 'Do it')",
        "insert into runs (id, task_id, workstream_id, adapter, status) values
           ('run_pr', 'task_pr', 'ws_pr', 'claude', 'running'), ('run_pr_open', 'task_pr_open', 'ws_pr_open', 'claude', 'running'),
           ('run_pr_norepo', 'task_pr_norepo', 'ws_pr_norepo', 'claude', 'running'), ('run_pr_bare', 'task_pr_bare', 'ws_pr_bare', 'claude', 'running'),
           ('run_pr_disc', 'task_pr_disc', 'ws_pr_disc', 'claude', 'running'), ('run_pr_proved', 'task_pr_proved', 'ws_pr_proved', 'claude', 'running'),
           ('run_pr_inv', 'task_pr_inv', 'ws_pr_inv', 'claude', 'running'), ('run_pr_over', 'task_pr', 'ws_pr', 'claude', 'completed')",
        "insert into leases (id, run_id, runtime_id, epoch, expires_at, status, tool_token) values
           ('lease_pr', 'run_pr', 'rt_ap', 1, now() + interval '1 hour', 'active', 'tok-pr'),
           ('lease_pr_open', 'run_pr_open', 'rt_ap', 1, now() + interval '1 hour', 'active', 'tok-pr-open'),
           ('lease_pr_norepo', 'run_pr_norepo', 'rt_ap', 1, now() + interval '1 hour', 'active', 'tok-pr-norepo'),
           ('lease_pr_bare', 'run_pr_bare', 'rt_ap', 1, now() + interval '1 hour', 'active', 'tok-pr-bare'),
           ('lease_pr_disc', 'run_pr_disc', 'rt_ap', 1, now() + interval '1 hour', 'active', 'tok-pr-disc'),
           ('lease_pr_proved', 'run_pr_proved', 'rt_ap', 1, now() + interval '1 hour', 'active', 'tok-pr-proved'),
           ('lease_pr_inv', 'run_pr_inv', 'rt_ap', 1, now() + interval '1 hour', 'active', 'tok-pr-inv'),
           ('lease_pr_over', 'run_pr_over', 'rt_ap', 1, now() + interval '1 hour', 'active', 'tok-pr-over')",
    ])
    .await;
}

async fn pr_tools_left(db: &PgPool) -> Value {
    json!({
        "events": rows_json(db, "select workstream_id, run_id, type, actor_id, payload from events where workstream_id like 'ws_pr%' order by seq").await,
        "reproduction": rows_json(db, "select id, (discovery->'reproduction') - 'provedAt' as reproduction, (discovery->'reproduction') ? 'provedAt' as proved from project_tasks where id = 'pt_proved'").await,
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn approvals_and_integration_answer_as_recorded() {
    let Some(database) = Database::open().await else { return };
    let stub = serve(gitlab_answer).await;
    let scratch = tempfile::tempdir().unwrap();
    let path = support::failing_clis(scratch.path());
    let remote = repositories(scratch.path(), &database.data_dir());
    let git_config = scratch.path().join("gitconfig");
    std::fs::write(&git_config, format!("[url \"{}\"]\n\tinsteadOf = https://gitlab.example.test/acme/app.git\n", remote.display())).unwrap();
    let gitlab = stub.url();
    let server = start_with(
        &database.data_dir(),
        &database.url,
        &[
            ("AUTOPILOT_WORKER_HUB", "rust"),
            ("AUTOPILOT_PLUGIN_HOST", "rust"),
            ("PATH", &path),
            ("GITLAB_HOST", &gitlab),
            ("GITLAB_TOKEN", "stub-token"),
            ("GL_TOKEN", ""),
            ("GITHUB_TOKEN", ""),
            ("GH_TOKEN", ""),
            ("GIT_CONFIG_GLOBAL", git_config.to_str().unwrap()),
            ("AUTOPILOT_CHANGE_SYNC_MS", "0"),
            ("AUTOPILOT_CHANGE_SETTLE_MS", "10"),
            ("CI_RESPONDER_POLL_MS", "0"),
        ],
    )
    .await;
    let db = database.pool().await;
    seed_approvals(&db).await;
    seed_integrate(&db, &database.data_dir()).await;
    seed_pr_tools(&db).await;

    let mut approvals = Check::new(&server, "run-hub-approvals");
    step(&mut approvals, &db, resolve("apv_unknown", json!({}))).await;
    step(&mut approvals, &db, resolve("apv_gate1", json!({ "note": "go" }))).await;
    step(&mut approvals, &db, resolve("apv_gate1", json!({}))).await;
    step(&mut approvals, &db, resolve("apv_gate2", json!({ "decision": "denied" }))).await;
    step(&mut approvals, &db, resolve("apv_gate3", json!({}))).await;
    step(&mut approvals, &db, resolve("apv_gone", json!({}))).await;
    step(&mut approvals, &db, resolve("apv_over", json!({}))).await;
    step(&mut approvals, &db, resolve("apv_norule", json!({ "remember": true }))).await;
    step(&mut approvals, &db, resolve("apv_rule", json!({ "remember": true }))).await;
    step(&mut approvals, &db, resolve("apv_chat", json!({ "remember": true }))).await;
    step(&mut approvals, &db, resolve("apv_auto", json!({ "decision": "denied", "autoApprove": true }))).await;
    step(&mut approvals, &db, resolve("apv_auto", json!({ "autoApprove": true, "note": "fine" }))).await;
    step(&mut approvals, &db, resolve("apv_target", json!({ "autoApprove": true }))).await;
    step(&mut approvals, &db, resolve("apv_target", json!({ "reach": "project", "note": "" }))).await;
    step(&mut approvals, &db, resolve("apv_plane", json!({ "decision": "denied", "note": "not now" }))).await;
    step(&mut approvals, &db, resolve("apv_write", json!({ "remember": true }))).await;
    step(&mut approvals, &db, resolve("apv_cmd", json!({ "remember": true, "reach": "computer" }))).await;
    step(&mut approvals, &db, resolve("apv_access", json!({ "remember": true }))).await;
    step(&mut approvals, &db, resolve("apv_access", json!({ "note": "  You have read access now.  " }))).await;
    step(&mut approvals, &db, resolve("apv_choice", json!({ "autoApprove": true }))).await;
    step(&mut approvals, &db, resolve("apv_choice", json!({ "decision": "denied", "note": "Neither", "option": 2 }))).await;
    step(&mut approvals, &db, resolve("apv_ident", json!({}))).await;
    let verify = pending_followup(&db, "gnt_prod", "verify_setup").await;
    step(&mut approvals, &db, resolve(&verify, json!({ "decision": "denied" }))).await;
    step(&mut approvals, &db, resolve(&verify, json!({}))).await;
    step(&mut approvals, &db, resolve("apv_ident2", json!({ "decision": "denied" }))).await;
    let reconsider = pending_followup(&db, "gnt_stage", "reconsider_identity").await;
    step(&mut approvals, &db, resolve(&reconsider, json!({}))).await;
    step(&mut approvals, &db, resolve("apv_wr", json!({ "decision": "denied", "note": "no" }))).await;
    let rewrite = pending_followup(&db, "gnt_ready", "reconsider_write").await;
    step(&mut approvals, &db, resolve(&rewrite, json!({}))).await;
    let mut failures = approvals.finish();

    let mut integrate = Check::new(&server, "run-hub-integrate");
    for workstream in ["ws_unknown", "ws_norepo", "ws_unlinked", "ws_conflict", "ws_draft", "ws_refused", "ws_local", "ws_local"] {
        let body = command("workstream.integrate", json!({ "workstreamId": workstream }));
        integrate.call("POST", "/api/commands", Some(body)).await;
        integrate.observe(&format!("workstream.integrate {workstream} leaves"), None, (200, integrate_left(&db, &stub, &database.data_dir()).await));
    }
    failures.extend(integrate.finish());

    let mut tools = Check::new(&server, "run-hub-pr-tools");
    let pr_steps: Vec<(&str, Option<&str>, Value)> = vec![
        ("/api/agent/tools/open-change", None, json!({ "title": "No token" })),
        ("/api/agent/tools/open-change", Some("tok-unknown"), json!({ "title": "Unknown" })),
        ("/api/agent/tools/open-pr", Some("tok-pr-over"), json!({ "title": "Finished" })),
        ("/api/agent/tools/pr", Some("tok-pr-open"), json!({ "title": "Again" })),
        ("/api/agent/tools/open-pull-request", Some("tok-pr-norepo"), json!({ "title": "No repo" })),
        ("/api/agent/tools/open-change", Some("tok-pr-bare"), json!({ "title": "Bare" })),
        ("/api/agent/tools/open-change", Some("tok-pr-disc"), json!({ "title": "Discovery" })),
        ("/api/agent/tools/open-change", Some("tok-pr-inv"), json!({ "title": "Investigation" })),
        ("/api/agent/tools/open-change", Some("tok-pr"), json!({ "title": "   " })),
        ("/api/agent/tools/open-change", None, json!({ "token": " tok-pr ", "title": "  Make it  ", "description": "  Why.  ", "draft": true, "followUps": ["  Tidy   up ", "Tidy up", 5, ""] })),
        ("/api/agent/tools", Some("tok-pr"), json!({ "tool": "open_pr", "title": "Through the dispatcher", "body": "Body", "draft": "yes" })),
        ("/api/agent/tools", Some("tok-pr"), json!({ "name": "unknown_tool", "title": "x" })),
        ("/api/agent/tools/open-change", Some("tok-pr-proved"), json!({ "title": "Fix capture" })),
        ("/api/agent/tools/open-change", Some("tok-pr-proved"), json!({ "title": "Fix capture", "reproduced": " 1 failing: no checkout " })),
        ("/api/agent/tools/open-change", Some("tok-pr-proved"), json!({ "title": "Fix capture", "body": "Fixed.", "reproduced": "all passing" })),
    ];
    for (path, token, body) in pr_steps {
        let mut request = server.http.post(format!("{}{path}", server.base)).json(&body);
        if let Some(token) = token {
            request = request.bearer_auth(token);
        }
        if tools.side() == support::Side::TypeScript {
            request = request.header("x-autopilot-legacy", "1");
        }
        let response = request.send().await.expect("request");
        let status = response.status().as_u16();
        let text = response.text().await.unwrap();
        tools.observe(&format!("POST {path} as {}", token.unwrap_or("nobody")), Some(body.clone()), (status, serde_json::from_str(&text).unwrap_or(Value::String(text))));
        tools.observe(&format!("{path} {body} leaves"), None, (200, pr_tools_left(&db).await));
    }
    failures.extend(tools.finish());

    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings:\n{}", failures.len(), failures.join("\n"));
}
