//! Command types moved to the server answer as recorded: the vault and
//! credential writes (`harness.vault.save`, `rewrap`, `rotate`,
//! `harness.credential.save`, `project.vault.file.save`, `remove`),
//! `initiative.edit`, `projectNote.promote` and moving and removing a
//! repository (`project.assignRepository`, `removeRepository`,
//! `repository.linkCheckout`), with their refusals and the
//! rows each leaves. Also the messages they announce: the vault push the
//! worker hub acts on, and the `planning` and `board` hints open clients
//! read. See `tests/support/parity.rs` and `docs/server.md`.

mod support;

use std::time::{Duration, Instant};

use serde_json::{json, Value};
use sqlx::postgres::PgListener;

use support::parity::{command, id_of, rows_json, Check};
use support::{start, Database, Server, Side, TOKEN};

#[tokio::test(flavor = "multi_thread")]
async fn ported_commands_answer_as_recorded() {
    let Some(database) = Database::open().await else { return };
    let server = start(&database.data_dir(), &database.url).await;
    let db = database.pool().await;

    let mut failures = Vec::new();
    failures.extend(vault_writes(&server, &db).await);
    failures.extend(initiatives(&server, &db).await);
    failures.extend(note_promotion(&server, &db).await);
    failures.extend(repositories(&server, &db).await);
    vault_push(&server, &db).await;
    stream(&server, &db).await;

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

async fn post(check: &mut Check<'_>, body: Value) -> Value {
    check.same("POST", "/api/commands", Some(body)).await
}

fn ciphertext(text: &str) -> Value {
    json!({ "v": 1, "alg": "xchacha20poly1305-ietf", "nonce": "A".repeat(32), "ciphertext": text })
}

fn recovery_wrap(salt: &str) -> Value {
    json!({ "v": 1, "alg": "hkdf-sha256+xchacha20poly1305-ietf", "salt": salt, "nonce": "A".repeat(32), "ciphertext": "Y2lwaGVy" })
}

fn sealed(ephemeral: &str) -> Value {
    json!({ "v": 1, "alg": "x25519-xsalsa20-poly1305-sealedbox", "ephemeralPublicKey": ephemeral, "ciphertext": "c2VhbGVk" })
}

const KEY: &str = "x25519:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";

fn recipient(kind: &str, id: &str, fingerprint: Value) -> Value {
    json!({ "kind": kind, "id": id, "fingerprint": fingerprint, "envelope": sealed(KEY) })
}

/// The vault, its wrapped copies, a profile's credential, project files and
/// the key rotation that swaps every ciphertext at once.
async fn vault_writes(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "command-vault");
    run(db, &[
        "insert into runtimes (id, name, token, public_key, fingerprint, approval_state) values
           ('rt_vault', 'Vault box', 'tok_v', 'x25519:MDEyMzQ1Njc4OTo7PD0-P0BBQkNERUZHSElKS0xNTk8', 'rtfp-vault', 'approved'),
           ('rt_waiting', 'Waiting', 'tok_w', 'x25519:KCkqKywtLi8wMTIzNDU2Nzg5Ojs8PT4_QEFCQ0RFRkc', 'rtfp-wait', 'pending'),
           ('rt_legacy', 'Legacy', 'tok_l', null, null, 'approved')",
        "insert into client_devices (id, name, public_key, fingerprint, approval_state) values
           ('cdev_vault', 'Laptop', 'x25519:ICEiIyQlJicoKSorLC0uLzAxMjM0NTY3ODk6Ozw9Pj8', 'dfp-vault', 'approved')",
        "insert into harness_profiles (id, harness_id, name, credential_rejected_at) values
           ('prof_vclaude', 'claude', 'Work vault', now()), ('prof_vcodex', 'codex', 'Codex vault', null)",
        "insert into repos (id, project_id, name, mirror_path, sort_order) values ('repo_vault', 'proj_notes', 'vaulted', '/tmp/vaulted', 0)",
        "insert into projects (id, name, slug) values ('proj_vault_other', 'Other', 'vault-other')",
        "insert into repos (id, project_id, name, mirror_path, sort_order) values ('repo_far', 'proj_vault_other', 'far', '/tmp/far', 0)",
    ])
    .await;
    let send = async |check: &mut Check<'_>, kind: &str, payload: Value| post(check, command(kind, payload)).await;
    let credential = |profile: &str, kind: &str, envelope: Value| json!({ "profileId": profile, "kind": kind, "ciphertext": envelope });
    let claude = credential("prof_vclaude", "claude_code_oauth_token", ciphertext("dG9rZW4"));
    let good_wrap = recovery_wrap(&"A".repeat(22));

    send(&mut check, "harness.credential.save", claude.clone()).await;
    send(&mut check, "harness.vault.rewrap", json!({ "recipients": [] })).await;
    for recipients in [
        json!([{ "kind": "runtime", "id": "rt_vault", "fingerprint": "rtfp-vault", "envelope": sealed("x25519:short") }]),
        json!([recipient("runtime", "rt_vault", json!("rtfp-vault")), recipient("runtime", "rt_vault", json!("rtfp-vault"))]),
        json!([recipient("runtime", "rt_ghost", json!("x"))]),
        json!([recipient("runtime", "rt_waiting", json!("rtfp-wait"))]),
        json!([recipient("runtime", "rt_legacy", json!("x"))]),
        json!([recipient("runtime", "rt_vault", Value::Null)]),
        json!([recipient("runtime", "rt_vault", json!("rtfp-other"))]),
        json!([recipient("device", "cdev_ghost", json!("x"))]),
        json!([recipient("device", "cdev_vault", json!(""))]),
        json!([recipient("runtime", "   ", json!("x"))]),
    ] {
        send(&mut check, "harness.vault.save", json!({ "recoveryWrap": good_wrap, "recipients": recipients })).await;
    }
    send(&mut check, "harness.vault.save", json!({ "recoveryWrap": recovery_wrap("c2FsdA"), "recipients": [] })).await;
    send(&mut check, "harness.vault.save", json!({ "recoveryWrap": good_wrap, "recipients": [recipient("runtime", "rt_vault", json!("rtfp-vault"))] })).await;
    // The device is approved but holds no copy yet, so a secret would not reach it.
    send(&mut check, "harness.credential.save", claude.clone()).await;
    send(
        &mut check,
        "harness.vault.rewrap",
        json!({ "recipients": [recipient("runtime", "rt_vault", json!("rtfp-vault")), recipient("device", "  cdev_vault  ", json!("dfp-vault"))] }),
    )
    .await;

    for payload in [
        credential("  ", "claude_code_oauth_token", ciphertext("dG9rZW4")),
        credential("prof_vclaude", "not_a_kind", ciphertext("dG9rZW4")),
        json!({ "profileId": "prof_vclaude", "kind": "claude_code_oauth_token", "ciphertext": { "v": 1, "alg": "xchacha20poly1305-ietf", "nonce": "AAAA", "ciphertext": "eA" } }),
        credential("prof_ghost", "claude_code_oauth_token", ciphertext("dG9rZW4")),
        credential("prof_vcodex", "claude_code_oauth_token", ciphertext("dG9rZW4")),
        claude.clone(),
        credential(" prof_vclaude ", "claude_code_oauth_token", ciphertext("bmV3")),
    ] {
        send(&mut check, "harness.credential.save", payload).await;
    }

    let file = |repo: &str, path: &str, sha: &str, envelope: Value| {
        json!({ "projectId": "proj_notes", "repoId": repo, "path": path, "ciphertext": envelope, "size": 12, "sha256": sha, "mode": 384 })
    };
    let sha = "a".repeat(64);
    for payload in [
        file("repo_vault", "../escape", &sha, ciphertext("ZmlsZQ")),
        file("repo_vault", ".env", &sha, json!({ "v": 1, "alg": "xchacha20poly1305-ietf", "nonce": "AA", "ciphertext": "eA" })),
        file("repo_vault", ".env", &"A".repeat(64), ciphertext("ZmlsZQ")),
        file("repo_far", ".env", &sha, ciphertext("ZmlsZQ")),
    ] {
        send(&mut check, "project.vault.file.save", payload).await;
    }
    let saved = send(&mut check, "project.vault.file.save", file("repo_vault", ".env", &sha, ciphertext("ZmlsZQ"))).await;
    let env_id = id_of(&saved, "/result/file/id");
    let mut replaced = file("repo_vault", ".env", &"b".repeat(64), ciphertext("bmV3ZmlsZQ"));
    replaced["sourceMachineId"] = json!("  mach_v  ");
    replaced["mode"] = json!(420);
    send(&mut check, "project.vault.file.save", replaced).await;
    let second = send(&mut check, "project.vault.file.save", file("repo_vault", "config/app.json", &sha, ciphertext("YXBw"))).await;
    let second_id = id_of(&second, "/result/file/id");
    send(&mut check, "project.vault.file.remove", json!({ "projectId": "proj_vault_other", "fileId": second_id })).await;
    send(&mut check, "project.vault.file.remove", json!({ "projectId": "proj_notes", "fileId": second_id })).await;
    send(&mut check, "project.vault.file.remove", json!({ "projectId": "proj_notes", "fileId": second_id })).await;

    // Known ids, so a refusal naming a stored row reads the same on both sides.
    let valid = ciphertext("Y2lwaGVy").to_string();
    run(db, &[
        "update harness_credentials set id = 'hcred_vault' where profile_id = 'prof_vclaude'",
        &format!("update project_vault_files set id = 'pvf_vault' where id = '{env_id}'"),
        &format!(
            "insert into broker_accounts (id, harness_id, display_name, account_id, status, vault_id, ciphertext, token_endpoint, client_id, access_ciphertext, generation) values
               ('brk_vault', 'codex', 'Me', 'acct_v', 'active', 'vault_install', '{valid}'::jsonb, 'https://x', 'c', '{valid}'::jsonb, 3),
               ('brk_revoked', 'codex', 'Old', 'acct_r', 'revoked', 'vault_install', '{valid}'::jsonb, 'https://x', 'c', null, 1)"
        ),
        &format!("insert into broker_vault_keys (id, envelope, fingerprint) values ('broker_install', '{}'::jsonb, 'bkfp')", sealed(KEY)),
        &format!(
            "insert into access_grants (id, project_id, environment, environment_key, kind, identity, ciphertext) values
               ('agr_vault', 'proj_notes', 'Production', 'production', 'database', 'reader', '{valid}'::jsonb),
               ('agr_broken', 'proj_notes', 'Staging', 'staging', 'database', 'reader', '{{\"v\": 2}}'::jsonb)"
        ),
    ])
    .await;
    let rotated = |id: &str, text: &str| json!({ "id": id, "ciphertext": ciphertext(text) });
    let recipients = json!([recipient("runtime", "rt_vault", json!("rtfp-vault"))]);
    let rotation = |credentials: Value, brokers: Option<Value>, files: Option<Value>, grants: Option<Value>| {
        let mut payload = json!({ "recoveryWrap": recovery_wrap("AQEBAQEBAQEBAQEBAQEBAQ"), "recipients": recipients, "credentials": credentials });
        for (key, value) in [("brokerAccounts", brokers), ("projectFiles", files), ("accessGrants", grants)] {
            if let Some(value) = value {
                payload[key] = value;
            }
        }
        payload
    };
    let all_brokers = json!([rotated("brk_vault", "YnJr")]);
    let all_files = json!([rotated("pvf_vault", "Zmls")]);
    let all_grants = json!([rotated("agr_vault", "Z3JhbnQ")]);
    let mut bad_wrap = rotation(json!([rotated("hcred_vault", "Y3JlZA")]), Some(all_brokers.clone()), Some(all_files.clone()), Some(all_grants.clone()));
    bad_wrap["recoveryWrap"] = recovery_wrap("c2FsdA");
    for payload in [
        bad_wrap,
        rotation(json!([]), None, None, None),
        rotation(json!([rotated("hcred_ghost", "eA")]), None, None, None),
        rotation(json!([rotated("hcred_vault", "eA"), rotated(" hcred_vault ", "eA")]), None, None, None),
        rotation(json!([{ "id": "hcred_vault", "ciphertext": { "v": 1, "alg": "xchacha20poly1305-ietf", "nonce": "AA", "ciphertext": "eA" } }]), None, None, None),
        rotation(json!([{ "id": "  ", "ciphertext": ciphertext("eA") }]), None, None, None),
        rotation(json!([rotated("hcred_vault", "Y3JlZA")]), None, None, None),
        rotation(json!([rotated("hcred_vault", "Y3JlZA")]), Some(json!([])), None, None),
        rotation(json!([rotated("hcred_vault", "Y3JlZA")]), Some(json!([rotated("brk_revoked", "eA")])), None, None),
        rotation(json!([rotated("hcred_vault", "Y3JlZA")]), Some(all_brokers.clone()), None, None),
        rotation(json!([rotated("hcred_vault", "Y3JlZA")]), Some(all_brokers.clone()), Some(all_files.clone()), None),
        rotation(json!([rotated("hcred_vault", "Y3JlZA")]), Some(all_brokers.clone()), Some(all_files.clone()), Some(json!([rotated("agr_broken", "eA")]))),
        rotation(json!([rotated("hcred_vault", "Y3JlZA")]), Some(all_brokers.clone()), Some(all_files.clone()), Some(json!([]))),
        rotation(json!([rotated("hcred_vault", "Y3JlZA")]), Some(all_brokers), Some(all_files), Some(all_grants)),
    ] {
        send(&mut check, "harness.vault.rotate", payload).await;
    }

    for (step, sql) in [
        ("the wrapped copies", "select recipient_kind, recipient_id, recipient_fingerprint, envelope from credential_vault_recipients order by recipient_kind, recipient_id"),
        ("the vault", "select id, recovery_wrap from credential_vaults"),
        ("the credentials", "select id, profile_id, harness_id, kind, vault_id, ciphertext from harness_credentials order by id"),
        ("the profiles' rejections", "select id, credential_rejected_at is null as cleared from harness_profiles where id like 'prof_v%' order by id"),
        ("the project files", "select id, project_id, repo_id, rel_path, vault_id, ciphertext, size, sha256, mode, source_machine from project_vault_files order by rel_path"),
        ("the subscription accounts", "select id, ciphertext, access_ciphertext, access_expires_at, generation from broker_accounts order by id"),
        ("the sealed broker key", "select count(*) as kept from broker_vault_keys"),
        ("the access grants", "select id, ciphertext from access_grants order by id"),
        (
            "the ledger",
            "select action, subject_kind, subject_id, subject_label, actor_id, detail from settings_audit order by created_at, action, subject_label",
        ),
    ] {
        check.observe(step, None, (200, rows_json(db, sql).await));
    }
    check.finish()
}

/// An initiative through its life: refused items and evidence, every
/// operation, sign-off and reopening, with the events each change records.
async fn initiatives(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "command-initiatives");
    let change = |change: Value| command("initiative.edit", json!({ "projectId": "proj_notes", "change": change }));
    run(db, &[
        "insert into projects (id, name, slug) values ('proj_init_far', 'Far', 'init-far')",
        r#"insert into workstreams (id, project_id, title, branch, pr_status, ci_status) values
           ('ws_init_pr', 'proj_notes', 'Ship it', 'init-1', '{"provider": "github", "number": 7, "state": "merged", "merged": true, "mergeableState": "clean", "url": "https://example.test/pr/7"}'::jsonb, '{"state": "ok", "status": "passed"}'::jsonb),
           ('ws_init_open', 'proj_notes', 'Still open', 'init-2', '{"provider": "github", "number": 8, "state": "open", "merged": false, "mergeableState": "clean"}'::jsonb, '{"state": "ok", "status": "failed"}'::jsonb),
           ('ws_init_none', 'proj_notes', 'No change', 'init-3', null, null),
           ('ws_init_err', 'proj_notes', 'Unreadable', 'init-4', null, '{"state": "error"}'::jsonb),
           ('ws_init_far', 'proj_init_far', 'Elsewhere', 'init-5', null, null)"#,
        "insert into tasks (id, workstream_id, title) values ('task_init', 'ws_init_pr', 'Build')",
        "insert into runs (id, task_id, workstream_id, adapter, status) values
           ('run_init_done', 'task_init', 'ws_init_pr', 'scripted', 'completed'),
           ('run_init_live', 'task_init', 'ws_init_pr', 'scripted', 'running')",
        "insert into planning_conversations (id, project_id, title) values ('pconv_init', 'proj_notes', 'PM')",
        "insert into pm_reports (dedupe_key, project_id, conversation_id, workstream_id, source_seq, kind, disposition) values
           ('pmr_init', 'proj_notes', 'pconv_init', 'ws_init_pr', 1, 'completed', 'reported')",
        "insert into project_tasks (id, project_id, title, status) values
           ('task_init_done', 'proj_notes', 'Done ticket', 'done'),
           ('task_init_review', 'proj_notes', 'Review ticket', 'in_review'),
           ('task_init_far', 'proj_init_far', 'Far ticket', 'done')",
    ])
    .await;
    let send = async |check: &mut Check<'_>, payload: Value| post(check, change(payload)).await;
    let create = |items: Value| json!({ "operation": "create", "title": "Launch", "items": items });

    for items in [
        json!([{ "kind": "ticket", "title": "No link" }]),
        json!([{ "kind": "flag", "taskId": "task_init_done" }]),
        json!([{ "kind": "ticket", "taskId": "task_init_far" }]),
        json!([{ "kind": "check" }]),
        json!([{ "kind": "follow_up", "taskId": "task_init_done", "state": "active" }]),
    ] {
        send(&mut check, create(items)).await;
    }
    let created = send(
        &mut check,
        json!({
            "operation": "create", "requestKey": "rk-launch", "title": "Launch", "owner": "Ana",
            "items": [
                { "kind": "ticket", "taskId": "task_init_review" },
                { "kind": "follow_up", "taskId": "task_init_done", "title": "Follow through", "owner": "Bo" },
                { "kind": "check", "title": "Smoke test" },
                { "kind": "watch", "title": "Error rate" },
                { "kind": "flag", "title": "new-ui" },
            ],
        }),
    )
    .await;
    let id = id_of(&created, "/result/initiative/id");
    let item = |index: usize| id_of(&created, &format!("/result/initiative/items/{index}/id"));
    let (ticket, check_item, watch, flag) = (item(0), item(2), item(3), item(4));
    send(&mut check, json!({ "operation": "create", "requestKey": "rk-launch", "title": "Launch again" })).await;
    send(&mut check, json!({ "operation": "update", "initiativeId": id, "title": "Launch v2", "summary": "" })).await;
    send(&mut check, json!({ "operation": "update", "initiativeId": id })).await;
    let added = send(&mut check, json!({ "operation": "add_item", "initiativeId": id, "item": { "kind": "cleanup", "title": "Drop the old page" } })).await;
    let cleanup = id_of(&added, "/result/initiative/items/5/id");
    send(&mut check, json!({ "operation": "update_item", "initiativeId": id, "itemId": ticket, "state": "open" })).await;
    send(&mut check, json!({ "operation": "update_item", "initiativeId": id, "itemId": check_item, "state": "active", "title": "Smoke" })).await;
    send(&mut check, json!({ "operation": "update_item", "initiativeId": id, "itemId": "item_missing", "owner": "x" })).await;
    let evidence = |kind: &str, reference: &str| json!({ "kind": kind, "ref": reference });
    send(&mut check, json!({ "operation": "complete", "initiativeId": id, "itemId": check_item, "phase": "verification", "evidence": [evidence("user", "x")] })).await;
    send(&mut check, json!({ "operation": "complete", "initiativeId": id, "evidence": [evidence("user", "x")] })).await;
    send(&mut check, json!({ "operation": "complete", "initiativeId": id, "phase": "implementation", "evidence": [evidence("user", "x")] })).await;
    send(&mut check, json!({ "operation": "complete", "initiativeId": id, "itemId": ticket, "evidence": [evidence("user", "x")] })).await;
    for claimed in [
        evidence("run", "run_init_live"),
        evidence("run", "run_ghost"),
        evidence("pr", "ws_init_open"),
        evidence("pr", "ws_init_none"),
        evidence("pr", "ws_init_far"),
        evidence("check", "ws_init_open"),
        evidence("check", "ws_init_none"),
        evidence("check", "ws_init_err"),
        evidence("brief", "ws_init_open"),
        evidence("ticket", "task_init_review"),
        evidence("ticket", "task_init_far"),
    ] {
        send(&mut check, json!({ "operation": "complete", "initiativeId": id, "itemId": check_item, "evidence": [claimed] })).await;
    }
    send(
        &mut check,
        json!({
            "operation": "complete", "initiativeId": id, "itemId": check_item,
            "evidence": [
                evidence("run", "run_init_done"),
                { "kind": "pr", "ref": "ws_init_pr", "note": "merged on time" },
                evidence("check", "ws_init_pr"),
                evidence("brief", "ws_init_pr"),
                evidence("ticket", "task_init_done"),
                { "kind": "user", "ref": "looked at it", "note": "" },
                { "kind": "user", "ref": "x", "note": "watched the dashboard" },
            ],
        }),
    )
    .await;
    send(&mut check, json!({ "operation": "sign_off", "initiativeId": id })).await;
    send(&mut check, json!({ "operation": "remove_item", "initiativeId": id, "itemId": watch, "reason": "Covered by alerts" })).await;
    send(&mut check, json!({ "operation": "remove_item", "initiativeId": id, "itemId": "item_missing", "reason": "x" })).await;
    send(&mut check, json!({ "operation": "complete", "initiativeId": id, "itemId": flag, "evidence": [evidence("user", "flag is on")] })).await;
    run(db, &["update project_tasks set status = 'done' where id = 'task_init_review'"]).await;
    send(&mut check, json!({ "operation": "complete", "initiativeId": id, "phase": "implementation", "evidence": [evidence("ticket", "task_init_review")] })).await;
    send(&mut check, json!({ "operation": "complete", "initiativeId": id, "phase": "verification", "evidence": [evidence("user", "smoke passed")] })).await;
    send(&mut check, json!({ "operation": "complete", "initiativeId": id, "phase": "cleanup", "evidence": [evidence("user", "cleaned")] })).await;
    send(&mut check, json!({ "operation": "sign_off", "initiativeId": id, "note": "" })).await;
    send(&mut check, json!({ "operation": "complete", "initiativeId": id, "itemId": cleanup, "evidence": [evidence("user", "page removed")] })).await;
    send(&mut check, json!({ "operation": "complete", "initiativeId": id, "phase": "cleanup", "evidence": [evidence("user", "cleaned")] })).await;
    send(&mut check, json!({ "operation": "sign_off", "initiativeId": id, "note": "Shipped" })).await;
    send(&mut check, json!({ "operation": "update", "initiativeId": id, "owner": "Cy" })).await;
    send(&mut check, json!({ "operation": "reopen", "initiativeId": id, "itemId": ticket, "reason": "Regressed" })).await;
    send(&mut check, json!({ "operation": "reopen", "initiativeId": id, "phase": "verification", "reason": "Regressed" })).await;
    send(&mut check, json!({ "operation": "reopen", "initiativeId": id, "itemId": check_item, "reason": "Flaky" })).await;
    send(&mut check, json!({ "operation": "update", "initiativeId": "init_missing", "title": "x" })).await;
    send(&mut check, json!({ "operation": "add_item", "initiativeId": id, "item": { "kind": "check", "title": "   " } })).await;

    for (step, sql) in [
        (
            "the initiatives",
            "select title, summary, owner, items, phases, signed_off, revision, request_key from project_initiatives order by created_at",
        ),
        (
            "the events",
            "select actor_kind, actor_id, actor_name, conversation_id, operation, summary, evidence from project_initiative_events order by created_at, id",
        ),
        ("the tickets untouched", "select id, status from project_tasks where id like 'task_init%' order by id"),
    ] {
        check.observe(step, None, (200, rows_json(db, sql).await));
    }
    check.finish()
}

/// Promoting a shaping note into a ticket, and every note that cannot be.
async fn note_promotion(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "command-note-promote");
    run(db, &[
        "insert into project_notes (id, project_id, title, body, status, promoted_at, revision) values
           ('note_shape', 'proj_notes', 'Shaped idea', 'The body of it', 'shaping', null, 3),
           ('note_second', 'proj_notes', 'Another idea', 'Second body', 'shaping', null, 1),
           ('note_raw', 'proj_notes', 'Raw idea', '', 'raw', null, 1),
           ('note_dismissed', 'proj_notes', 'Dropped', '', 'dismissed', null, 1),
           ('note_untitled', 'proj_notes', '   ', 'Body only', 'shaping', null, 1),
           ('note_old', 'proj_notes', 'Promoted long ago', '', 'archived', now(), 1)",
        "insert into project_tasks (id, project_id, title, status, sort_order) values ('task_planned_seed', 'proj_notes', 'Already planned', 'planned', 4)",
    ])
    .await;
    let promote = |note: &str, extra: Value| {
        let mut payload = json!({ "projectId": "proj_notes", "noteId": note, "title": "  The ticket  " });
        payload.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        command("projectNote.promote", payload)
    };
    for (note, extra) in [
        ("note_ghost", json!({})),
        ("note_shape", json!({ "expectedRevision": 2 })),
        ("note_raw", json!({})),
        ("note_dismissed", json!({})),
        ("note_untitled", json!({})),
        ("note_old", json!({})),
        ("note_shape", json!({ "expectedRevision": 3, "status": "planned" })),
        ("note_shape", json!({})),
        ("note_second", json!({ "objective": "A clearer objective" })),
    ] {
        check.same("POST", "/api/commands", Some(promote(note, extra))).await;
    }
    for (step, sql) in [
        (
            "the notes",
            "select id, status, revision, promoted_task_id is not null as linked, promoted_at is not null as promoted, archived_at is not null as archived
               from project_notes where id like 'note_%' order by id",
        ),
        ("the tickets", "select title, objective, status, sort_order, kind, needs_design from project_tasks where id like 'ptask_%' order by sort_order, status"),
        ("the links", "select l.note_id, t.title from project_note_tickets l join project_tasks t on t.id = l.task_id order by l.note_id"),
    ] {
        check.observe(step, None, (200, rows_json(db, sql).await));
    }
    check.finish()
}

/// Moving a repository between projects with its work, and removing one no work used.
async fn repositories(server: &Server, db: &sqlx::PgPool) -> Vec<String> {
    let mut check = Check::new(server, "command-repositories");
    run(db, &[
        "insert into projects (id, name, slug, organization, external_source) values
           ('proj_repo_dest', 'Dest', 'repo-dest', 'acme', null),
           ('proj_repo_import', 'Imported', 'repo-import', null, 'conductor'),
           ('proj_repo_keep', 'Keep', 'repo-keep', null, null),
           ('proj_repo_empty', 'Empty', 'repo-empty', null, null)",
        "insert into repos (id, project_id, name, mirror_path, remote_url, sort_order) values
           ('repo_mv', 'proj_repo_import', 'mv', '/tmp/mv', 'https://github.com/acme-co/mv.git', 0),
           ('repo_dup_src', 'proj_repo_keep', 'dup', '/tmp/dup', 'git@github.com:Acme/Web.git', 0),
           ('repo_dup_dest', 'proj_repo_dest', 'web', '/tmp/web', 'https://github.com/acme/web', 3),
           ('repo_busy', 'proj_repo_keep', 'busy', '/tmp/busy', 'https://gitlab.com/x%20y/busy', 1),
           ('repo_idle', 'proj_repo_dest', 'idle', '/tmp/idle', null, 4)",
        "insert into project_tasks (id, project_id, title) values ('task_repo_dest', 'proj_repo_dest', 'Here'), ('task_repo_keep', 'proj_repo_keep', 'There')",
        "insert into workstreams (id, project_id, repo_id, title, branch, project_task_id) values
           ('ws_repo_kept', 'proj_repo_import', 'repo_mv', 'Kept link', 'r1', 'task_repo_dest'),
           ('ws_repo_cut', 'proj_repo_import', 'repo_mv', 'Cut link', 'r2', 'task_repo_keep'),
           ('ws_repo_free', 'proj_repo_import', 'repo_mv', 'No link', 'r3', null),
           ('ws_repo_busy', 'proj_repo_keep', 'repo_busy', 'Busy', 'r4', null)",
    ])
    .await;
    let repository = |kind: &str, project: &str, repo: &str| command(kind, json!({ "projectId": project, "repoId": repo }));
    for (project, repo) in [
        ("proj_ghost", "repo_mv"),
        ("proj_repo_dest", "repo_ghost"),
        ("proj_repo_dest", "repo_dup_dest"),
        ("proj_repo_dest", "repo_dup_src"),
        ("proj_repo_dest", "repo_mv"),
        ("proj_repo_empty", "repo_busy"),
    ] {
        post(&mut check, repository("project.assignRepository", project, repo)).await;
    }
    for (project, repo) in [("proj_ghost", "repo_idle"), ("proj_repo_keep", "repo_idle"), ("proj_repo_empty", "repo_busy"), ("proj_repo_dest", "repo_idle")] {
        post(&mut check, repository("project.removeRepository", project, repo)).await;
    }
    for (project, repo, path) in [
        ("proj_repo_keep", "repo_mv", "/src/mv"),
        ("proj_repo_dest", "repo_mv", "  /src/mv  "),
        ("proj_repo_dest", "repo_mv", "/elsewhere/mv"),
        ("proj_repo_dest", "repo_dup_dest", "/src/web"),
    ] {
        let link = json!({ "projectId": project, "repoId": repo, "localCheckout": { "machineId": " mach_repo ", "path": path } });
        post(&mut check, command("project.repository.linkCheckout", link)).await;
    }
    for (step, sql) in [
        ("the projects", "select id, organization from projects where id like 'proj_repo%' order by id"),
        ("the repositories", "select id, project_id, sort_order from repos where id like 'repo_%' and id not in ('repo_notes', 'repo_vault', 'repo_far') order by id"),
        ("the workstreams", "select id, project_id, project_task_id from workstreams where id like 'ws_repo%' order by id"),
        ("the checkouts", "select repo_id, machine_id, path from repo_local_sources where machine_id = 'mach_repo' order by repo_id"),
    ] {
        check.observe(step, None, (200, rows_json(db, sql).await));
    }
    check.finish()
}

/// A committed vault write tells the worker hub to push the vault again; a refused one does not.
async fn vault_push(server: &Server, db: &sqlx::PgPool) {
    let mut listener = PgListener::connect_with(db).await.unwrap();
    listener.listen("autopilot_stream").await.unwrap();
    let rewrap = |id: &str| command("harness.vault.rewrap", json!({ "recipients": [recipient("runtime", id, json!("rtfp-vault"))] }));
    let (status, _) = server.call(Side::Rust, "POST", "/api/commands", Some(&rewrap("rt_ghost"))).await;
    assert_eq!(status, 400);
    let (status, answer) = server.call(Side::Rust, "POST", "/api/commands", Some(&rewrap("rt_vault"))).await;
    assert!(status == 200 && answer["ok"] == true, "{answer}");
    let notification = tokio::time::timeout(Duration::from_secs(10), listener.recv()).await.expect("no notification").unwrap();
    let message: Value = serde_json::from_str(notification.payload()).unwrap();
    assert_eq!(message, json!({ "kind": "runtime-control", "action": "push-vault" }), "the first message is the push, not a refusal's");
}

/// An initiative change reaches a client holding `/api/stream` as the
/// `planning` hint, and a promotion as the `board` hint.
async fn stream(server: &Server, db: &sqlx::PgPool) {
    run(db, &["insert into project_notes (id, project_id, title, body, status) values ('note_stream', 'proj_notes', 'Streamed', '', 'shaping')"]).await;
    let mut response = server.http.get(format!("{}/api/stream", server.base)).bearer_auth(TOKEN).send().await.expect("opening the stream");
    assert_eq!(response.status(), 200);
    let deadline = Instant::now() + Duration::from_secs(15);
    let mut buffer = String::new();
    let mut expected = vec![json!({ "kind": "planning", "projectId": "proj_notes", "conversationId": "" }), json!({ "kind": "board" })];
    let mut sent = false;
    while Instant::now() < deadline {
        let Ok(Ok(Some(chunk))) = tokio::time::timeout(deadline - Instant::now(), response.chunk()).await else { break };
        buffer.push_str(&String::from_utf8_lossy(&chunk));
        while let Some(end) = buffer.find("\n\n") {
            let frame: String = buffer.drain(..end + 2).collect();
            let Some(message) = frame.lines().find_map(|line| line.strip_prefix("data: ")).and_then(|data| serde_json::from_str::<Value>(data).ok())
            else {
                continue;
            };
            if message["kind"] == "snapshot" && !sent {
                sent = true;
                for body in [
                    command("initiative.edit", json!({ "projectId": "proj_notes", "change": { "operation": "create", "title": "Streamed" } })),
                    command("projectNote.promote", json!({ "projectId": "proj_notes", "noteId": "note_stream", "title": "Streamed" })),
                ] {
                    let (status, answer) = server.call(Side::Rust, "POST", "/api/commands", Some(&body)).await;
                    assert!(status == 200 && answer["ok"] == true, "{answer}");
                }
            } else if sent {
                expected.retain(|wanted| wanted != &message);
                if expected.is_empty() {
                    return;
                }
            }
        }
    }
    panic!("the stream never delivered {expected:?}");
}
