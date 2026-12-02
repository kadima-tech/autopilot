//! Workstream reads, attachments and the debug reads answer as recorded
//! (`tests/support/parity.rs`; `docs/server.md` says how a group is recorded).

mod support;

use serde_json::json;

use support::parity::Check;
use support::{start, Database, Server, Side};

#[tokio::test(flavor = "multi_thread")]
async fn workstream_reads_answer_as_recorded() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;
    seed(&db).await;

    let mut failures = Vec::new();
    failures.extend(workstreams(&server).await);
    failures.extend(attachments(&server, &database.data_dir()).await);
    failures.extend(debug(&server).await);

    drop(server);
    db.close().await;
    database.close().await;
    assert!(failures.is_empty(), "{} difference(s) from the recordings:\n{}", failures.len(), failures.join("\n"));
}

async fn seed(db: &sqlx::PgPool) {
    for statement in [
        "insert into repos (id, project_id, name, mirror_path, remote_url, provider)
         values ('repo_ws', 'proj_notes', 'ws-repo', '/tmp/none', 'https://github.com/o/ws-repo.git', 'github')",
        // A reviewed workstream: a change request, CI, an imported session and stats written as text.
        r#"insert into workstreams (id, project_id, repo_id, title, objective, status, branch, base_branch, external_source,
                pr_url, pr_number, pr_provider, pr_status, ci_status, imported_session, stats, version, created_at, updated_at)
         values ('ws_review', 'proj_notes', 'repo_ws', 'Review me', 'Fix the bug', 'ready_for_review', 'fix/bug', 'main', 'conductor',
                 'https://github.com/o/ws-repo/pull/7', 7, 'github',
                 '{"provider":"github","number":7,"url":"https://github.com/o/ws-repo/pull/7","state":"open","merged":false,"mergeable":true,"mergeableState":"clean","extra":"kept"}',
                 '{"state":"ok","status":"running","conclusion":null,"verifiedAt":"2026-11-01T00:00:00.000Z"}',
                 '{"id":"cs_1","harness":"claude","adapter":"claude","model":7}',
                 '{"filesChanged":"3","additions":12,"deletions":"x","commits":null,"stepsTotal":true}',
                 42, '2026-11-01T10:00:00Z', '2026-11-03T10:00:00Z')"#,
        // Malformed stored readings degrade to null; a JSON-text change request still parses.
        r#"insert into workstreams (id, project_id, title, status, branch, pr_status, ci_status, imported_session, stats, updated_at)
         values ('ws_odd', 'proj_notes', 'Odd', 'running', 'odd', '"{\"provider\":\"gitlab\",\"number\":2,\"state\":\"merged\",\"merged\":true,\"mergeableState\":\"merged\",\"draft\":\"yes\"}"',
                 '"not json"', '{"id":"cs_2"}', '[1,2]', '2026-11-02T10:00:00Z'),
                ('ws_bare', 'proj_notes', 'Bare', 'queued', '', null, null, null, '"text"', '2026-11-01T12:00:00Z')"#,
        r#"insert into workstreams (id, project_id, title, status, branch, archived, pr_status, updated_at)
         values ('ws_archived', 'proj_notes', 'Old', 'done', 'old', true, '{"provider":"github","number":"1"}', '2026-10-01T10:00:00Z')"#,
        "insert into tasks (id, workstream_id, title) values ('task_ws', 'ws_review', 'Fix'), ('task_odd', 'ws_odd', 'Odd')",
        r#"insert into runs (id, task_id, workstream_id, attempt, status, adapter, model, runtime_id, branch, summary,
                started_at, finished_at, input_tokens, output_tokens, cost_usd, duration_ms, usage_source, usage_detail,
                usage_recorded_at, billing_mode, billing_label, billing_source, task_snapshot, created_at)
         values ('run_old', 'task_ws', 'ws_review', 1, 'failed', 'claude', 'sonnet', 'rt_x', 'fix/bug', 'first try',
                 '2026-11-01T10:01:00Z', '2026-11-01T10:05:00Z', null, null, null, null, 'bogus', null, null,
                 'credits', 'Team key', 'project', null, '2026-11-01T10:00:30Z'),
                ('run_new', 'task_ws', 'ws_review', 2, 'completed', 'claude', 'sonnet', 'rt_x', 'fix/bug', 'done',
                 '2026-11-02T10:01:00Z', '2026-11-02T10:05:00.123456Z', 1200, 300, 0.5, 240000, 'harness', 'reported',
                 '2026-11-02T10:05:00Z', 'subscription', '', 'other', '{"taskId":"t"}', '2026-11-02T10:00:30Z'),
                ('run_odd', 'task_odd', 'ws_odd', 1, 'stalled', 'codex', null, null, null, null,
                 null, null, null, null, null, null, null, null, null, null, null, null, null, '2026-11-02T09:00:00Z')"#,
        r#"insert into approvals (id, workstream_id, action, scope) values ('appr_ws', 'ws_review', 'bash', '{"rule":"bash:npm test"}')"#,
        "insert into attention_items (id, workstream_id, dedupe_key, kind, severity, title, detail, action, approval_id, created_at)
         values ('att_low', 'ws_review', 'k1', 'info', 'low', 'FYI', '', 'open', null, '2026-11-02T10:00:00Z'),
                ('att_urgent', 'ws_review', 'k2', 'approval', 'urgent', 'Approve', 'npm test', 'approve', 'appr_ws', '2026-11-02T11:00:00Z'),
                ('att_normal', 'ws_review', 'k3', 'question', 'normal', 'Answer', 'why', 'reply', 'appr_missing', '2026-11-02T09:00:00Z')",
        "insert into leases (id, run_id, runtime_id, epoch, expires_at, status, created_at)
         values ('lease_1', 'run_new', 'rt_x', 3, '2026-11-02T10:10:00Z', 'released', '2026-11-02T10:00:40Z'),
                ('lease_2', 'run_old', 'rt_x', 1, '2026-11-01T10:10:00Z', 'expired', '2026-11-01T10:00:40Z')",
        "insert into run_checkpoints (run_id, workstream_id, branch, steps_done, steps_total, safe_event_seq, safe_point, interruptions,
                last_interrupted_at, updated_at)
         values ('run_new', 'ws_review', 'fix/bug', 2, 5, 900002, 'after tests', 1, '2026-11-02T10:03:00Z', '2026-11-02T10:04:00Z')",
        "insert into worktrees (id, workstream_id, run_id, path, branch, base_ref, created_at)
         values ('wt_1', 'ws_review', 'run_new', '/tmp/wt', 'fix/bug', 'main', '2026-11-02T10:00:50Z')",
        r#"insert into events (seq, workstream_id, run_id, type, payload, actor_id, created_at)
         values (900001, 'ws_review', 'run_new', 'run.started', '{"attempt":2}', 'rt_x', '2026-11-02T10:01:00Z'),
                (900002, 'ws_review', 'run_new', 'run.completed', '{"summary":"done"}', 'rt_x', '2026-11-02T10:05:00Z'),
                (900003, 'ws_review', null, 'note', '{}', 'local-user', '2026-11-02T10:06:00Z')"#,
        "insert into attachments (id, workstream_id, name, mime_type, size, storage, sha256, data)
         values ('att_file', 'ws_review', 'shot.png', 'image/png', 9, 'file', 'ab12cd', null),
                ('att_legacy', 'ws_review', 'old.gif', 'image/gif', 5, 'db', null, 'aGVs bG8='),
                ('att_text', null, 'notes.txt', 'text/plain', 9, 'file', 'ab12cd', null),
                ('att_untyped', null, 'blob', '', 9, 'file', 'ab12cd', null),
                ('att_gone', null, 'gone.png', 'image/png', 9, 'file', 'ffee99', null),
                ('att_empty', null, 'empty.png', 'image/png', 0, 'db', null, '')",
    ] {
        sqlx::query(statement).execute(db).await.unwrap_or_else(|err| panic!("{err}: {statement}"));
    }
}

async fn workstreams(server: &Server) -> Vec<String> {
    let mut check = Check::new(server, "workstream-views");
    for path in [
        "/api/workstreams",
        "/api/workstreams?archived=1",
        "/api/workstreams?archived=true",
        "/api/workstreams?archived=yes",
        "/api/workstreams/ws_review",
        "/api/workstreams/ws_odd",
        "/api/workstreams/ws_bare",
        "/api/workstreams/ws_archived",
        "/api/workstreams/ws_missing",
    ] {
        check.same("GET", path, None).await;
    }
    check.finish()
}

async fn attachments(server: &Server, data_dir: &std::path::Path) -> Vec<String> {
    let mut check = Check::new(server, "attachments");
    let blob = data_dir.join("attachments").join("ab").join("ab12cd");
    std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
    std::fs::write(&blob, b"PNG bytes").unwrap();
    for id in ["att_file", "att_legacy", "att_text", "att_untyped", "att_gone", "att_empty", "att_missing"] {
        let path = format!("/api/attachments/{id}");
        let mut request = server.http.get(format!("{}{path}", server.base)).bearer_auth(support::TOKEN);
        if check.side() == Side::TypeScript {
            request = request.header("x-autopilot-legacy", "1");
        }
        let response = request.send().await.unwrap();
        let status = response.status().as_u16();
        let header = |name: &str| response.headers().get(name).map(|value| value.to_str().unwrap().to_string());
        let headers = json!({
            "content-type": header("content-type"),
            "cache-control": header("cache-control"),
            "x-content-type-options": header("x-content-type-options"),
        });
        let body = String::from_utf8_lossy(&response.bytes().await.unwrap()).to_string();
        check.observe(&format!("GET {path}"), Some(json!(id)), (status, json!({ "headers": headers, "body": body })));
    }
    check.finish()
}

async fn debug(server: &Server) -> Vec<String> {
    let mut check = Check::new(server, "debug-reads");
    for path in [
        "/api/debug/leases",
        "/api/debug/runs/run_new",
        "/api/debug/runs/run_odd",
        "/api/debug/runs/run_missing",
        "/api/debug/projection/ws_review",
        "/api/debug/projection/ws_missing",
    ] {
        check.same("GET", path, None).await;
    }
    check.finish()
}
