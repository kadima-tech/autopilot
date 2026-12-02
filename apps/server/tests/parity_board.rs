//! The board answers as recorded: `GET /api/project-tasks` and one ticket,
//! with the legacy design reviews they move into tickets first, a
//! workstream's task snapshot, and the ticket commands that only write the
//! row (`projectTask.ignore`, `worker`, `assign`, `delete`). See
//! `tests/support/parity.rs` and `docs/server.md`.

mod support;

use serde_json::{json, Value};
use sha2::{Digest, Sha256};

use support::parity::{command, rows_json, Check};
use support::{start, Database, Server, Side};

#[tokio::test(flavor = "multi_thread")]
async fn the_board_answers_as_recorded() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;

    seed(&server, &db).await;
    let mut failures = Vec::new();
    failures.extend(board(&server, &db).await);
    failures.extend(task_snapshot(&server).await);
    failures.extend(ticket_commands(&server, &db).await);

    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings:\n{}", failures.len(), failures.join("\n"));
}

async fn run(db: &sqlx::PgPool, statements: &[&str]) {
    for statement in statements {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

/// What a run records as its ticket's content, as the run start computes it.
fn fingerprint(title: &str, objective: &str, version: Option<&str>) -> String {
    Sha256::digest(json!([title, objective, version]).to_string().as_bytes()).iter().map(|byte| format!("{byte:02x}")).collect()
}

/// Tickets of every kind and source, their design reviews (current and
/// legacy), discovery and investigation records, workstreams with results,
/// worker choices against an online fleet, and a tracker in effect.
async fn seed(server: &Server, db: &sqlx::PgPool) {
    let (status, answer) = server
        .call(
            Side::Rust,
            "POST",
            "/api/commands",
            Some(&command("project.integration.save", json!({ "projectId": "proj_notes", "provider": "linear", "name": "Linear", "config": { "apiKey": "lin_x", "teamId": "TEAM" } }))),
        )
        .await;
    assert!(status == 200 && answer["ok"] == true, "{answer}");
    run(db, &[
        "insert into projects (id, name, slug, configuration) values
           ('proj_other', 'Other', 'other', '{\"planning\": {\"workerAdapter\": \" codex \", \"workerModel\": \"gpt-5\"}}'::jsonb),
           ('proj_text', 'Text', 'text', '\"not an object\"'::jsonb)",
        "update projects set configuration = '{\"allowedHarnesses\": [\"claude\", \"codex\"], \"harnessModels\": {\"claude\": \"claude/opus\"},
           \"planning\": {\"workerAdapter\": \"claude\", \"maxWorkers\": 99}}'::jsonb where id = 'proj_notes'",
        "insert into runtimes (id, name, host, machine_id, status, token, last_seen, capabilities) values
           ('rt_board', 'Board box', 'board.local', 'mach_board', 'online', 'x', now(),
            '{\"adapters\": [\"claude\", \"codex\", \"opencode\", \"scripted\"],
              \"harnesses\": [
                {\"id\": \"claude\", \"adapter\": \"claude\", \"status\": \"ready\", \"models\": {\"status\": \"ok\", \"models\": [\"sonnet\", {\"id\": \"opus\", \"label\": \"Opus\"}]}},
                {\"id\": \"codex\", \"adapter\": \"codex\", \"status\": \"ready\", \"models\": {\"status\": \"ok\", \"models\": [\"gpt-5\"]}},
                {\"id\": \"grok\", \"status\": \"broken\", \"detail\": \"no binary\"}]}'::jsonb)",
        "update project_integrations set status = '{\"state\": \"ok\"}'::jsonb where project_id = 'proj_notes'",
        "insert into credential_vaults (id, recovery_wrap) values ('vault_install', '{\"v\": 1, \"alg\": \"hkdf-sha256+xchacha20poly1305-ietf\", \"salt\": \"c2FsdA\", \"nonce\": \"bm9uY2U\", \"ciphertext\": \"Y2lwaGVy\"}'::jsonb)",
        "insert into harness_profiles (id, harness_id, name, created_at) values ('prof_board', 'claude', 'Work', now() - interval '1 day')",
        "insert into harness_credentials (id, profile_id, harness_id, kind, vault_id, ciphertext) values
           ('hcred_board', 'prof_board', 'claude', 'claude_code_oauth_token', 'vault_install', '{}'::jsonb)",
        r#"insert into project_tasks (id, project_id, title, objective, status, sort_order, kind, needs_design, worker_adapter, worker_model,
                worker_profile_id, discovery, investigation, design_for_task_id, external_source, external_id, external_identifier,
                external_number, external_url, external_metadata, external_state_id, external_state_name, external_state_type,
                assignee_id, assignee_name, assignee_email, sync_state, last_synced_at, ignored_at, application_id,
                design_skipped_at, design_skipped_by, design_skip_reason, created_at, updated_at) values
           ('ptask_feat', 'proj_notes', 'Pin notes', 'Let a note be pinned.', 'in_progress', 2, 'feature', true, ' claude ', 'opus',
            null,
            '{"status": "options_proposed", "inspected": ["api", 3], "risks": ["data"], "summary": "Two ways", "recommendation": "options",
              "packages": [{"title": "Split", "risk": "x", "repoId": "repo_notes"}, "odd"], "bug": true,
              "reproduction": {"how": "test", "command": "npm test", "before": "fail"},
              "decision": {"kind": "weird", "accepted": ["a"]},
              "options": [{"title": "A", "changes": "api", "manualSteps": ["migrate"], "repositories": [], "size": "large", "risk": "slow", "violates": ["no downtime"]},
                          {"title": "B", "changes": "web"}],
              "constraints": ["no downtime"], "choice": {"option": 2, "title": "B", "text": "", "decidedBy": "me"},
              "workstreamId": "ws_b1", "updatedAt": "2026-11-01T00:00:00.000Z"}'::jsonb,
            null, null, null, null, null, null, null, '{}'::jsonb, null, null, null, null, null, null, '{}'::jsonb, null, null, 'site',
            null, null, null, '2026-10-01T00:00:00Z', '2026-10-02T00:00:00Z'),
           ('ptask_design', 'proj_notes', 'Design: Pin notes', '', 'in_progress', 0, 'design', false, 'claude', null, null,
            '{"status": "proceed"}'::jsonb, '{"status": "recorded"}'::jsonb, 'ptask_feat', null, null, null, null, null, '{}'::jsonb,
            null, null, null, null, null, null, '{}'::jsonb, null, null, null, null, null, null, '2026-10-01T01:00:00Z', '2026-10-01T01:00:00Z'),
           ('ptask_lin', 'proj_notes', 'From Linear', 'Synced', 'todo', 1, 'feature', false, 'claude', 'gpt-9', null,
            '"{\"status\": \"blocked\", \"missingAccess\": \"prod logs\"}"'::jsonb,
            '{"status": "blocked", "earlier": ["Earlier: #1 Crash"], "evidence": [], "missingAccess": "logs"}'::jsonb,
            null, 'linear', 'lin-uuid', null, null, 'https://linear.app/x/LIN-7', '{"identifier": "LIN-7", "number": 7}'::jsonb,
            'st_1', 'Todo', 'unstarted', 'u1', '  Ada  ', 'ada@example.com',
            '{"local": {"title": "From Linear", "objective": "Synced", "status": "todo", "assigneeId": "u2"}, "lastError": "", "lastStartError": "start failed"}'::jsonb,
            '2026-10-05T00:00:00Z', '2026-10-06T00:00:00Z', null, null, null, null, '2026-10-01T02:00:00Z', '2026-10-01T02:00:00Z'),
           ('ptask_gh', 'proj_notes', 'From GitHub', '', 'weird', 1, 'feature', false, 'codex', null, null, null, null, null,
            'github', '55', 'acme/web#5', 5, null, '{"number": "6"}'::jsonb, null, 'Open', null, null, '', null,
            '{"local": {"title": "From GitHub", "objective": "", "status": "weird", "assigneeId": null}}'::jsonb, null, null, null,
            null, null, null, '2026-10-01T03:00:00Z', '2026-10-01T03:00:00Z'),
           ('ptask_jira', 'proj_notes', 'From Jira', '', 'backlog', 5, 'feature', false, 'opencode', null, null, null, null, null,
            'jira', 'J-1', null, null, null, '{"identifier": "J-1", "number": 1.5}'::jsonb, null, null, null, null, null, 'x@y.z',
            '[]'::jsonb, null, '2026-10-06T00:00:00Z', null, null, null, null, '2026-10-01T04:00:00Z', '2026-10-01T04:00:00Z'),
           ('ptask_skip', 'proj_notes', 'Skipped design', '', 'backlog', 5, 'feature', true, 'claude', null, 'prof_missing', null, null, null,
            null, null, null, null, null, '{}'::jsonb, null, null, null, null, null, null, '{}'::jsonb, null, '2026-10-06T00:00:00Z', null,
            '2026-10-07T00:00:00Z', 'local-user', 'No UI change', '2026-10-01T05:00:00Z', '2026-10-01T05:00:00Z'),
           ('ptask_skipd', 'proj_notes', 'Design: Skipped', '', 'todo', 3, 'design', false, null, null, null, null, null, 'ptask_skip',
            null, null, null, null, null, '{}'::jsonb, null, null, null, null, null, null, '{}'::jsonb, null, null, null,
            null, null, null, '2026-10-01T06:00:00Z', '2026-10-01T06:00:00Z'),
           ('ptask_spec', 'proj_notes', 'Spec attached', '', 'done', 0, 'feature', true, 'scripted', null, null, null, null, null,
            null, null, null, null, null, '{}'::jsonb, null, null, null, null, null, null, '{}'::jsonb, null, null, null,
            null, null, null, '2026-10-01T07:00:00Z', '2026-10-01T07:00:00Z'),
           ('ptask_specd', 'proj_notes', 'Design: Spec', '', 'cancelled', 0, 'design', false, null, null, null, null, null, 'ptask_spec',
            null, null, null, null, null, '{}'::jsonb, null, null, null, null, null, null, '{}'::jsonb, null, null, null,
            null, null, null, '2026-10-01T08:00:00Z', '2026-10-01T08:00:00Z'),
           ('ptask_other', 'proj_other', 'Elsewhere', '', 'todo', 0, 'feature', false, 'dsh', null, null, null, null, null,
            null, null, null, null, null, '{}'::jsonb, null, null, null, null, null, null, '{}'::jsonb, null, null, null,
            null, null, null, '2026-10-01T09:00:00Z', '2026-10-01T09:00:00Z'),
           ('ptask_default', 'proj_other', 'Project default', '', 'todo', 0, 'feature', false, null, null, null, null, null, null,
            null, null, null, null, null, '{}'::jsonb, null, null, null, null, null, null, '{}'::jsonb, null, null, null,
            null, null, null, '2026-10-01T10:00:00Z', '2026-10-01T10:00:00Z'),
           ('ptask_text', 'proj_text', 'Text project', '', 'todo', 0, 'feature', false, null, null, null, null, null, null,
            null, null, null, null, null, '{}'::jsonb, null, null, null, null, null, null, '{}'::jsonb, null, null, null,
            null, null, null, '2026-10-01T11:00:00Z', '2026-10-01T11:00:00Z'),
           ('ptask_legacy', 'proj_notes', 'Legacy feature', 'Old work', 'todo', 4, 'feature', false, null, null, null, null, null, null,
            null, null, null, null, null, '{}'::jsonb, null, null, null, null, null, null, '{}'::jsonb, null, null, null,
            null, null, null, '2026-10-01T12:00:00Z', '2026-10-01T12:00:00Z')"#,
        r#"update project_tasks set design_spec_version_id = 'dv_spec', design_spec_review_id = 'rev_spec' where id = 'ptask_spec'"#,
        r#"insert into design_reviews (id, project_id, project_task_id, design_for_task_id, intent, title, brief, mode, pack_id, status, stage,
                pinned_spec_version_id, handoff_project_task_id, created_at, updated_at) values
           ('rev_feat', 'proj_notes', 'ptask_design', 'ptask_feat', 'iteration', 'Pin notes', 'Brief', 'html-prototype', 'pack_1',
            'in_progress', 'directions', null, null, '2026-10-01T00:00:00Z', '2026-10-01T00:00:00Z'),
           ('rev_spec', 'proj_notes', 'ptask_specd', 'ptask_spec', 'odd', 'Spec', 'Brief', 'mystery', null,
            'approved', 'spec', 'dv_spec', null, '2026-10-02T00:00:00Z', '2026-10-02T00:00:00Z'),
           ('rev_skip', 'proj_notes', 'ptask_skipd', 'ptask_skip', 'new_feature', 'Skip', 'Brief', 'annotated-spec', null,
            'in_progress', 'brief', null, null, '2026-10-03T00:00:00Z', '2026-10-03T00:00:00Z'),
           ('rev_orphan', 'proj_notes', null, null, 'iteration', 'A legacy review with a title long enough', 'Old brief', 'html-prototype', 'pack_2',
            'handed_off', 'spec', null, null, '2026-09-01T00:00:00Z', '2026-09-01T00:00:00Z'),
           ('rev_on_feature', 'proj_notes', 'ptask_legacy', null, 'new_feature', 'On a feature', 'Feature brief', 'annotated-spec', null,
            'approved', 'spec', 'dv_legacy', null, '2026-09-02T00:00:00Z', '2026-09-02T00:00:00Z'),
           ('rev_handoff', 'proj_notes', null, null, 'new_feature', 'Handed off', '', 'annotated-spec', null,
            'in_progress', 'brief', null, 'ptask_gh', '2026-09-03T00:00:00Z', '2026-09-03T00:00:00Z')"#,
        r#"insert into design_versions (id, review_id, stage, version, artifact, mode, harness, harness_reason, status, approved_at, created_at) values
           ('dv_brief', 'rev_feat', 'brief', 1, '{}'::jsonb, 'html-prototype', 'claude', 'r', 'approved', null, '2026-10-01T00:00:00Z'),
           ('dv_crit', 'rev_feat', 'critique', 1, '{}'::jsonb, 'html-prototype', 'claude', 'r', 'draft', null, '2026-10-01T00:00:00Z'),
           ('dv_dir', 'rev_feat', 'directions', 2, '{}'::jsonb, 'html-prototype', 'claude', 'r', 'draft', null, '2026-10-01T00:00:00Z'),
           ('dv_spec', 'rev_spec', 'spec', 3, '{"title": "The spec", "body": "Do it", "meta": {"directionId": "d2"}}'::jsonb,
            'generated-image', 'claude', 'r', 'approved', '2026-10-03T00:00:00Z', '2026-10-02T00:00:00Z'),
           ('dv_legacy', 'rev_on_feature', 'spec', 1, '"{\"body\": 5}"'::jsonb, 'annotated-spec', 'claude', 'r', 'approved', null, '2026-09-02T00:00:00Z')"#,
        "insert into design_gate_decisions (id, review_id, gate, version_id, decision, created_at) values
           ('dg_1', 'rev_feat', 'g1', 'dv_brief', 'approved', '2026-10-01T00:00:00Z'),
           ('dg_2', 'rev_feat', 'g2', 'dv_dir', 'rejected', '2026-10-01T00:00:00Z')",
        "insert into repos (id, project_id, name, mirror_path, remote_url, provider) values ('repo_board', 'proj_notes', 'board', '/tmp/none', null, 'local')",
        "insert into workstreams (id, project_id, project_task_id, repo_id, title, status, branch, pr_url, pr_number, pr_provider, stats, archived, created_at, updated_at) values
           ('ws_b1', 'proj_notes', 'ptask_feat', 'repo_board', 'Attempt one', 'running', 'pin/1', null, null, null,
            '{\"filesChanged\": 2, \"additions\": 10, \"deletions\": 1, \"commits\": 1, \"testsPassed\": 4}', false, '2026-10-03T00:00:00Z', '2026-10-04T00:00:00Z'),
           ('ws_b2', 'proj_notes', 'ptask_feat', 'repo_board', 'Attempt two', 'done', 'pin/2', 'https://x/pr/2', 2, 'github',
            '{\"filesChanged\": 1, \"additions\": 3, \"testsFailed\": 1}', false, '2026-10-03T00:00:00Z', '2026-10-05T00:00:00Z'),
           ('ws_b3', 'proj_notes', 'ptask_lin', 'repo_board', 'Needs me', 'needs_action', 'lin/1', null, null, null, '{}', false, '2026-10-03T00:00:00Z', '2026-10-03T00:00:00Z'),
           ('ws_gone', 'proj_notes', 'ptask_feat', 'repo_board', 'Archived', 'done', 'pin/0', null, null, null, '{}', true, '2026-10-03T00:00:00Z', '2026-10-03T00:00:00Z'),
           ('ws_none', 'proj_notes', null, 'repo_board', 'No runs', 'queued', 'none', null, null, null, '{}', false, '2026-10-03T00:00:00Z', '2026-10-03T00:00:00Z'),
           ('ws_lost', 'proj_notes', null, 'repo_board', 'Ticket deleted', 'done', 'lost', null, null, null, '{}', false, '2026-10-03T00:00:00Z', '2026-10-03T00:00:00Z'),
           ('ws_b4', 'proj_notes', 'ptask_spec', 'repo_board', 'Spec run', 'failed', 'spec/1', null, null, null, '{}', false, '2026-10-03T00:00:00Z', '2026-10-03T00:00:00Z')",
        "insert into tasks (id, workstream_id, title) values ('task_b1', 'ws_b1', 'Run'), ('task_b2', 'ws_b2', 'Run'), ('task_b3', 'ws_b3', 'Run'), ('task_lost', 'ws_lost', 'Run'), ('task_b4', 'ws_b4', 'Run')",
        r#"insert into events (seq, workstream_id, run_id, type, payload, actor_id, created_at) values
           (910001, 'ws_b1', null, 'run.completed', '{"summary": " old "}', 'rt', '2026-10-04T00:00:00Z'),
           (910002, 'ws_b1', null, 'run.completed', '{"summary": "  Pinned  ", "diffstat": {"files": 2, "additions": 10, "deletions": 1.5},
              "followUps": ["  Share  it ", 5, "Share it"], "images": "nope", "visualEvidence": {"status": "bogus"}}', 'rt', '2026-10-04T00:01:00Z'),
           (910003, 'ws_b3', null, 'run.completed', '{"summary": "", "diffstat": {"files": "2"}}', 'rt', '2026-10-04T00:02:00Z')"#,
        "insert into project_notes (id, project_id, title, body, status, promoted_task_id, created_at) values
           ('pnote_linked', 'proj_notes', 'Pinning', 'Pin it', 'archived', null, '2026-09-01T00:00:00Z'),
           ('pnote_legacy', 'proj_notes', '', 'Old note', 'promoted', 'ptask_lin', '2026-09-01T00:00:00Z'),
           ('pnote_shared', 'proj_notes', 'Shared', 'Two tickets', 'archived', null, '2026-09-01T00:00:00Z')",
        "insert into project_note_tickets (id, project_id, note_id, task_id, created_at) values
           ('pntr_feat', 'proj_notes', 'pnote_linked', 'ptask_feat', '2026-09-02T00:00:00Z'),
           ('pntr_gh', 'proj_notes', 'pnote_shared', 'ptask_gh', '2026-09-02T00:00:00Z'),
           ('pntr_jira', 'proj_notes', 'pnote_shared', 'ptask_jira', '2026-09-03T00:00:00Z')",
    ])
    .await;
    let current = fingerprint("Pin notes", "Let a note be pinned.", None);
    let snapshots = [
        format!(r#"('run_b1', 'task_b1', 'ws_b1', 1, 'completed', null, null, '{{"taskId": "ptask_feat", "fingerprint": "{current}"}}', '{{"design": null}}', '2026-10-04T00:00:00Z')"#),
        r#"('run_b2a', 'task_b2', 'ws_b2', 1, 'failed', 'Design is missing', 'design_missing', '{"taskId": "ptask_feat", "fingerprint": "stale"}', null, '2026-10-04T00:00:00Z')"#.to_string(),
        r#"('run_b2b', 'task_b2', 'ws_b2', 2, 'queued', null, null, null, null, '2026-10-05T00:00:00Z')"#.to_string(),
        r#"('run_b3', 'task_b3', 'ws_b3', 1, 'completed', null, 'other', '"not json"', '"{\"design\": 1}"', '2026-10-04T00:00:00Z')"#.to_string(),
        r#"('run_lost', 'task_lost', 'ws_lost', 1, 'completed', null, null, '{"taskId": "ptask_deleted", "fingerprint": "x"}', null, '2026-10-04T00:00:00Z')"#.to_string(),
        r#"('run_b4', 'task_b4', 'ws_b4', 1, 'failed', null, 'design_missing', '{"taskId": "ptask_spec", "fingerprint": "stale"}', null, '2026-10-04T00:00:00Z')"#.to_string(),
    ];
    let runs = format!(
        "insert into runs (id, task_id, workstream_id, attempt, status, error, error_code, task_snapshot, context_snapshot, created_at, adapter) values {}",
        snapshots.iter().map(|row| format!("{}, 'claude')", row.trim_end_matches(')'))).collect::<Vec<_>>().join(", ")
    );
    run(db, &[runs.as_str()]).await;
}

async fn board(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "board");
    check.same("GET", "/api/project-tasks", None).await;
    check.observe(
        "legacy reviews moved into tickets",
        None,
        (
            200,
            rows_json(
                db,
                "select r.id, r.project_task_id = d.id as owned, d.kind, d.status, d.title, d.objective, d.design_intent, d.design_mode, d.design_pack_id,
                        d.design_spec_version_id, d.design_spec_review_id, f.id as feature_id, f.title as feature_title, f.status as feature_status,
                        f.needs_design, f.design_spec_version_id as feature_spec, r.handoff_project_task_id as handoff
                   from design_reviews r join project_tasks d on d.id = r.project_task_id join project_tasks f on f.id = r.design_for_task_id
                  order by r.id",
            )
            .await,
        ),
    );
    check.same("GET", "/api/project-tasks?projectId=proj_other", None).await;
    check.same("GET", "/api/project-tasks?projectIds=proj_text,%20proj_missing,,proj_other&projectId=proj_text", None).await;
    check.same("GET", "/api/project-tasks?projectId=proj_missing", None).await;
    for id in ["ptask_feat", "ptask_lin", "ptask_gh", "ptask_spec", "ptask_design", "ptask_legacy", "ptask_text", "ptask_missing"] {
        check.same("GET", &format!("/api/project-tasks/{id}"), None).await;
    }
    check.finish()
}

async fn task_snapshot(server: &Server) -> Vec<String> {
    let mut check = Check::new(server, "task-snapshot");
    for id in ["ws_b1", "ws_b2", "ws_b3", "ws_b4", "ws_none", "ws_lost", "ws_missing"] {
        check.same("GET", &format!("/api/workstreams/{id}/task-snapshot"), None).await;
    }
    check.finish()
}

async fn ticket_commands(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "ticket-commands");
    let send = |kind: &str, payload: Value| Some(command(kind, payload));
    for (kind, payload) in [
        ("projectTask.ignore", json!({ "taskId": "ptask_missing" })),
        ("projectTask.ignore", json!({ "taskId": "ptask_default" })),
        ("projectTask.ignore", json!({ "taskId": "ptask_default", "ignored": false })),
        ("projectTask.ignore", json!({ "taskId": "ptask_lin" })),
        ("projectTask.ignore", json!({ "taskId": "ptask_jira", "ignored": false })),
        ("projectTask.worker", json!({ "taskId": "ptask_design", "adapter": "claude" })),
        ("projectTask.worker", json!({ "taskId": "ptask_default", "adapter": " codex ", "model": "gpt-5", "profileId": "prof_x" })),
        ("projectTask.worker", json!({ "taskId": "ptask_gh", "adapter": null, "model": "ignored" })),
        ("projectTask.worker", json!({ "taskId": "ptask_missing", "adapter": "claude" })),
        ("projectTask.assign", json!({ "taskId": "ptask_default", "assigneeId": " u9 ", "assigneeName": "Bo" })),
        ("projectTask.assign", json!({ "taskId": "ptask_default", "assigneeEmail": "bo@example.com" })),
        ("projectTask.assign", json!({ "taskId": "ptask_lin", "assigneeId": null, "assigneeName": "  " })),
        ("projectTask.assign", json!({ "taskId": "ptask_missing" })),
        ("projectTask.delete", json!({ "taskId": "ptask_missing" })),
        ("projectTask.delete", json!({ "taskId": "ptask_gh" })),
        ("projectTask.delete", json!({ "taskId": "ptask_feat" })),
        ("projectTask.delete", json!({ "taskId": "ptask_jira" })),
    ] {
        check.same("POST", "/api/commands", send(kind, payload)).await;
    }
    check.observe(
        "the tickets left",
        None,
        (
            200,
            rows_json(
                db,
                "select id, ignored_at is not null as ignored, worker_adapter, worker_model, worker_profile_id, assignee_id, assignee_name, assignee_email
                   from project_tasks where id in ('ptask_default', 'ptask_lin', 'ptask_gh', 'ptask_jira', 'ptask_feat', 'ptask_design')
                  order by id",
            )
            .await,
        ),
    );
    check.observe(
        "workstreams and notes after the deletes",
        None,
        (
            200,
            json!({
                "workstreams": rows_json(db, "select id, project_task_id from workstreams where id like 'ws_b%' or id = 'ws_gone' order by id").await,
                "notes": rows_json(db, "select id, status, promoted_task_id, promoted_at is not null as promoted, archived_at is not null as archived, revision from project_notes order by id").await,
                "links": rows_json(db, "select note_id, task_id from project_note_tickets order by note_id, task_id").await,
            }),
        ),
    );
    check.finish()
}
