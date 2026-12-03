import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdir, mkdtemp, readFile, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { promisify } from "node:util";
import { PGlite } from "@electric-sql/pglite";
import type { Db } from "../db";
import { planDataFiles, rewriteConfig, writeDataTarball } from "../db/export-files";
import {
  describeSchema,
  fingerprintSql,
  planExport,
  prepareSourceSession,
  runExport,
  targetContents,
} from "../db/export-to-postgres";
import { openMemoryDb, wrapPglite } from "../db/testing";

const run = promisify(execFile);
const FROM = "/Users/me/autopilot/.data";
const TO = "/data";
const prefixes = { source: FROM, target: TO };

/** One or more rows in every table, shaped like a real install. */
const SEED = `
insert into projects (id, name, slug, configuration, created_at) values
  ('proj_1', 'Autopilot', 'autopilot', '{"limits": {"ratio": 0.30000000000000004, "big": 12345678901234567890.125}}', '2026-11-11 10:00:00.123456+00'),
  ('proj_2', 'Notes', 'notes', '{}', now());
insert into repos (id, project_id, name, mirror_path, remote_url, source_path) values
  ('repo_1', 'proj_1', 'autopilot', '${FROM}/repos/repo_1.git', 'https://github.com/kadima-tech/autopilot.git', '/Users/me/src/autopilot'),
  ('repo_notes', 'proj_2', 'notes-api', '${FROM}/repos/repo_notes.git', '${FROM}/seed/notes-api', null),
  ('repo_sibling', 'proj_2', 'sibling', '${FROM}-other/repos/x.git', 'https://example.com/x.git', null);
insert into harness_profiles (id, harness_id, name, source_path, config) values
  ('hp_1', 'claude', 'work', '/Users/me/.claude-work', '{"model": "opus"}');
insert into project_tasks (id, project_id, title, design_for_task_id) values
  ('task_z', 'proj_1', 'Feature', null),
  ('task_a', 'proj_1', 'Design for the feature', 'task_z');
insert into project_notes (id, project_id, title, body) values ('note_1', 'proj_1', 'Idea', 'Rough idea');
insert into note_captures (id, body, project_id, project_note_id) values ('cap_1', 'Captured', 'proj_1', 'note_1');
insert into project_note_transfers (id, note_id, from_project_id, to_project_id) values ('xfer_1', 'note_1', 'proj_2', 'proj_1');
insert into project_note_tickets (id, project_id, note_id, task_id) values ('nt_1', 'proj_1', 'note_1', 'task_z');
insert into project_integrations (id, project_id, provider) values ('int_1', 'proj_1', 'github');
insert into routing_policies (id, project_id, name, definition) values ('rpol_1', 'proj_1', 'Default', '{}');
insert into project_mcp_servers (id, project_id, name) values ('pmcp_1', 'proj_1', 'GitHub');
insert into project_mcp_oauth_flows (state, project_id, mcp_id, verifier, redirect_uri, client, expires_at) values ('st_1', 'proj_1', 'pmcp_1', 'v', 'http://127.0.0.1/cb', '{}', now());
insert into project_environments (id, project_id, name, kind, provider, required_checks) values
  ('env_1', 'proj_1', 'Production', 'production', 'none', '[]');
insert into environment_observations (id, environment_id, health, version, commit_sha) values
  ('envobs_1', 'env_1', 'healthy', '1.0.0', 'abc123');
insert into environment_releases (id, project_id, environment_id, version, triggered_by) values
  ('envrel_1', 'proj_1', 'env_1', '1.0.0', 'local-user');
insert into workstreams (id, project_id, project_task_id, repo_id, title, branch, external_path, imported_session) values
  ('ws_1', 'proj_1', 'task_z', 'repo_1', 'Build it', 'agent/build-it', null, null),
  ('ws_2', 'proj_1', null, 'repo_1', 'Imported', 'imported', '/Users/me/conductor/workspaces/app/astana', '{"cwd": "/Users/me/conductor/workspaces/app/astana"}');
insert into tasks (id, workstream_id, title, routing) values ('t_1', 'ws_1', 'Build it', '{"adapter": "claude"}');
insert into runs (id, task_id, workstream_id, adapter, worktree_path, started_at, finished_at) values
  ('run_1', 't_1', 'ws_1', 'claude', '${FROM}/worktrees/ws_1/home', '2026-11-11 10:01:02.654321+00', '2026-11-11 10:05:00.000001+00');
insert into attachments (id, workstream_id, task_id, run_id, name, mime_type, size, storage, sha256) values
  ('att_1', 'ws_1', 't_1', 'run_1', 'shot.png', 'image/png', 1234, 'file', 'ab12');
insert into sessions (id, run_id, harness_session_id, resumable) values ('sess_1', 'run_1', 'claude-session-1', true);
insert into attention_items (id, workstream_id, run_id, dedupe_key, kind, title, action) values
  ('att_item_1', 'ws_1', 'run_1', 'ws_1:review', 'review', 'Review', 'open');
insert into approvals (id, workstream_id, action, scope) values ('appr_1', 'ws_1', 'push', '{"branch": "agent/build-it"}');
insert into runtimes (id, name, token, capabilities) values ('rt_local', 'local', 'dev-local-token', '{"protocol": 2}');
insert into credential_vaults (id, recovery_wrap) values ('vault_install', '{"v": 1, "alg": "x"}');
insert into credential_vault_recipients (vault_id, recipient_kind, recipient_id, recipient_fingerprint, envelope) values
  ('vault_install', 'runtime', 'rt_local', 'rtfp-0000-0000-0000-0000-0000', '{"v": 1, "alg": "x"}');
insert into harness_credentials (id, profile_id, harness_id, kind, vault_id, ciphertext) values
  ('cred_1', 'hp_1', 'claude', 'claude_code_oauth_token', 'vault_install', '{"v": 1, "alg": "x"}');
insert into access_grants (id, project_id, environment, environment_key, kind, identity, state, vault_id, ciphertext)
  values ('gnt_1', 'proj_1', 'Org / app / Production', 'org-app-production', 'cloud project', 'agent-app-production', 'ready', 'vault_install', '{"v": 1, "alg": "x"}'::jsonb);
insert into investigation_targets (id, project_id, name, name_key, kind, runtime_id, scope, details, state)
  values ('itg_1', 'proj_1', 'MyApp', 'myapp', 'app', 'rt_local', 'Read its logs', '{"logs": ["~/Library/Logs/MyApp/app.log"]}'::jsonb, 'approved');
insert into investigation_rules (id, level, behavior, pattern, project_id, runtime_id, origin_runtime_id)
  values ('irl_1', 'user', 'allow', 'Run(appctl restart:*)', 'proj_1', 'rt_local', 'rt_local');
insert into repo_local_sources (repo_id, machine_id, path) values ('repo_1', 'mach_1', '/Users/me/src/autopilot');
insert into project_vault_files (id, project_id, repo_id, rel_path, vault_id, ciphertext, size, sha256, mode, source_machine) values
  ('pvf_1', 'proj_1', 'repo_1', '.env', 'vault_install', '{"v": 1, "alg": "x"}', 12, 'aa', 384, 'mach_1');
insert into broker_accounts (id, harness_id, display_name, account_id, vault_id, ciphertext, token_endpoint, client_id)
  values ('bracct_1', 'codex', 'Work', 'acct_1', 'vault_install', '{"v": 1}'::jsonb, 'https://auth.openai.com/oauth/token', 'client');
insert into broker_refresh_leases (account_id, owner_id, generation, expires_at)
  values ('bracct_1', 'owner_1', 1, now() + interval '1 hour');
insert into broker_refresh_attempts (id, account_id, owner_id, generation_before, outcome)
  values ('brtry_1', 'bracct_1', 'owner_1', 1, 'rotated');
insert into broker_vault_keys (id, envelope, fingerprint)
  values ('broker_install', '{"v": 1}'::jsonb, 'demo');
insert into client_devices (id, name, public_key, fingerprint) values
  ('cdev_1', 'Studio Mac', 'x25519:AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8', 'rtfp-1111-2222-3333-4444-5555');
insert into settings_audit (id, action, subject_kind, subject_id, subject_label, actor_id) values
  ('audit_1', 'vault.rotate', 'vault', 'vault_install', 'Credential vault', 'local-user');
insert into leases (id, run_id, runtime_id, epoch, expires_at) values ('lease_1', 'run_1', 'rt_local', 3, '2026-11-11 10:10:00+00');
insert into tool_leases (lease_id, tool_key, tool_id, version, scope_kind, scope_id) values
  ('lease_1', 'pr.open', 'tool_pr_open', 1, 'role', 'engineering');
insert into worktrees (id, workstream_id, run_id, path, branch, base_ref) values
  ('wt_1', 'ws_1', 'run_1', '${FROM}/worktrees/ws_1/home', 'agent/build-it', 'origin/main');
insert into run_checkpoints (run_id, workstream_id, branch, base_sha, head_sha, steps_done, steps_total, safe_point, resume_session_id, interruptions, recoveries, last_interrupted_at)
  values ('run_1', 'ws_1', 'agent/build-it', 'abc123', 'def456', 2, 5, 'step 2 of 5', 'sess_1', 1, 0, '2026-11-11 10:02:00+00');
insert into command_log (idempotency_key, command, response) values ('cmd_1', 'workstream.create', '{"ok": true}');
insert into app_settings (key, value) values ('theme', '"dark"');
insert into plugins (id, manifest, enabled, builtin) values ('acme.kanban', '{"id": "acme.kanban"}', true, false);
insert into workspace_layouts (id, layout, revision) values ('default', null, 2);
insert into plugin_storage (plugin_id, collection, key, value) values ('acme.kanban', 'cards', 'one', '{"n": 1}');
insert into plugin_runtime (id, provides) values ('current', '{"tools": ["autopilot.github.repository.search"]}');
insert into tool_approval_rules (project_id, rule, created_by) values ('proj_1', 'npm test', 'local-user');
insert into mcp_clients (id, name, token_hash, token_prefix) values ('mcp_1', 'cli', 'hash', 'ap_');
insert into mcp_grants (id, client_id, project_id) values ('grant_1', 'mcp_1', 'proj_1');
insert into mcp_calls (id, client_id, client_name, tool, outcome) values ('call_1', 'mcp_1', 'cli', 'list_tasks', 'ok');
insert into planning_plans (project_id, body) values ('proj_1', 'The plan');
insert into planning_conversations (id, project_id, title, kind) values
  ('pconv_1', 'proj_1', 'PM', 'pm'),
  ('pconv_2', 'proj_1', 'Breakout', 'breakout');
insert into planning_actions (id, conversation_id, turn_id, request_key, action, reason) values
  ('pact_1', 'pconv_1', 'pturn_1', 'req_1', '{"type": "create_task"}', 'asked');
insert into configuration_requests (id, project_id, conversation_id, turn_id, request_key, name, purpose, destination, secret, required, requested_scope, status, value_scope, set_by, set_at) values
  ('cfg_1', 'proj_1', 'pconv_1', 'pturn_1', 'jev-api-key', 'Jev API key', 'Routing', 'Jev model routing', true, true, 'project', 'set', 'project', 'local-user', now());
insert into project_initiatives (id, project_id, title, owner, items, phases, request_key) values
  ('init_1', 'proj_1', 'API rate limiting', 'Platform', '[{"id":"item_1","kind":"check","title":"Retry path","owner":"QA","taskId":null,"state":"open","evidence":[]}]', '{}', 'rate-limiting');
insert into project_initiative_events (id, initiative_id, project_id, actor_kind, actor_id, actor_name, conversation_id, operation, summary) values
  ('ievt_1', 'init_1', 'proj_1', 'pm', 'pturn_1', 'Project manager', 'pconv_1', 'create', 'Started tracking');
insert into planning_breakouts (id, project_id, parent_conversation_id, conversation_id, title, problem) values
  ('brk_1', 'proj_1', 'pconv_1', 'pconv_2', 'Focus', 'A problem');
insert into note_refinement_sessions (id, project_id, conversation_id) values ('nrs_1', 'proj_1', 'pconv_1');
insert into note_refinement_items (id, session_id, note_id) values ('nri_1', 'nrs_1', 'note_1');
insert into note_refinement_revisions (id, session_id, action_id, kind, reason) values ('nrr_1', 'nrs_1', 'pa_1', 'revised', 'Tightened boundaries');
insert into pm_reports (dedupe_key, project_id, conversation_id, workstream_id, source_seq, kind, disposition) values
  ('pmr_1', 'proj_1', 'pconv_1', 'ws_1', 1, 'run_completed', 'noted');
insert into pm_report_cursor (id, seq) values ('default', 1);
insert into agent_threads (id, project_id, asker_kind, asker_surface, asker_chat_id, asker_name, answerer_kind, answerer_id, answerer_surface, answerer_chat_id, answerer_name) values
  ('athread_1', 'proj_1', 'head_of_product', 'supervisor', 'head-of-product', 'Head of Product', 'pm', 'proj_1', 'planning', 'pconv_2', 'Autopilot PM');
insert into agent_exchanges (id, thread_id, request_key, question, status, answer) values ('aex_1', 'athread_1', 'k1', 'What is the brief?', 'answered', 'Ship it');
insert into repository_readings (workstream_id, kind, attempted_at, checked_at, error) values ('ws_1', 'ci', now(), now(), null);
insert into checkout_leases (id, token, runtime_id, workstream_id, repo_id, read_refs, expires_at) values ('co_1', 'tok_co', 'rt_local', 'ws_1', 'repo_1', '["refs/heads/main"]', '2026-11-11 10:10:00+00');
insert into verify_activity (workstream_id, state, action, runtime_name, detail) values ('ws_1', 'preparing', 'test', 'Laptop', 'Preparing a checkout on Laptop');
insert into run_steering_interrupts (run_id, created_at) values ('run_1', '2026-11-11 10:04:00+00');
insert into design_reviews (id, project_id, title, brief, mode) values ('dreview_1', 'proj_1', 'Look', 'Make it nice', 'full');
insert into design_versions (id, review_id, stage, version, artifact, mode, harness, harness_reason) values
  ('dver_1', 'dreview_1', 'spec', 1, '{"html": "<p>hi</p>"}', 'full', 'claude', 'default');
insert into design_gate_decisions (id, review_id, gate, version_id, decision) values ('gate_1', 'dreview_1', 'spec', 'dver_1', 'approved');
insert into design_direction_decisions (id, review_id, version_id, direction_id, decision) values ('ddir_1', 'dreview_1', 'dver_1', 'direction-a', 'keep');
insert into chat_turns (id, surface, chat_id, conversation_id, review_id, adapter, status, data) values
  ('pturn_1', 'planning', 'pconv_1', 'pconv_1', null, 'claude', 'completed', '{}'),
  ('bturn_1', 'breakout', 'pconv_2', 'pconv_2', null, 'claude', 'completed', '{}'),
  ('designrun_1', 'design', 'dreview_1', null, 'dreview_1', 'claude', 'completed', '{"stage": "spec"}');
insert into node_turns (id, project_id, agent, workstream_id, adapter, title) values
  ('nturn_1', 'proj_1', 'autopilot.review/agent', 'ws_1', 'claude', 'Review the pull request');
insert into chat_requests (surface, chat_id, request_key, status, result) values ('planning', 'pconv_1', 'req_1', 'done', '{"turnId": "pturn_1"}');
insert into chat_harness_choices (surface, chat_id, adapter, profile_id, model) values ('planning', 'pconv_1', 'claude', null, 'opus');
insert into chat_pending_messages (id, surface, chat_id, request_key, position, text, mode, status) values ('pmsg_1', 'planning', 'pconv_1', 'req_2', 1, 'Also check the docs', 'queue', 'pending');
insert into memories (id, project_id, title, statement, tags, author_id, assessed_by, source_session_surface, source_session_id) values
  ('mem_1', 'proj_1', 'Retry policy', 'Retry transient failures with backoff.', '["retry"]', 'pm', 'claude', 'pm', 'pturn_1');
insert into memory_versions (id, memory_id, project_id, revision, title, statement) values
  ('memver_1', 'mem_1', 'proj_1', 1, 'Retry policy', 'Retry transient failures with backoff.');
insert into memory_shares (id, memory_id, from_project_id, to_project_id) values
  ('memshare_1', 'mem_1', 'proj_1', 'proj_2');
insert into memory_candidates (id, project_id, session_kind, session_id, task_id, run_id, author_id, statement, content_hash) values
  ('memcand_1', 'proj_1', 'worker_run', 'run_1', 'task_z', 'run_1', 'claude', 'Prefer bounded retry loops.', 'hash_1');
insert into memory_assessments (id, project_id, session_id, assessed_by, summary) values
  ('memassess_1', 'proj_1', 'pturn_1', 'claude', 'Retry lesson');
insert into memory_injections (id, project_id, subject_kind, subject_id, surface, query, memory_ids, snapshot) values
  ('meminj_1', 'proj_1', 'worker_run', 'run_1', 'workstream', 'retry', '["mem_1"]', '{"selection": {"memoryIds": ["mem_1"]}}');
insert into memory_index_state (project_id, status, indexed_at) values ('proj_1', 'ready', now());
insert into events (workstream_id, run_id, type, payload, created_at, chat_surface, chat_id, turn_id) values
  ('ws_1', null, 'workstream.created', '{"title": "Build it"}', '2026-11-11 10:00:00.000001+00', 'workstream', 'ws_1', null),
  ('ws_1', 'run_1', 'run.leased', '{"runId": "run_1", "worktree": "${FROM}/worktrees/ws_1/home", "epoch": 3}', now(), 'workstream', 'ws_1', 'run_1'),
  ('ws_1', 'run_1', 'tool.call', '{"tool": "Bash", "args": "ls ${FROM}/worktrees"}', now(), 'workstream', 'ws_1', 'run_1'),
  (null, null, 'agent.message', '{"text": "Planning reply", "n": 1e400}', now(), 'planning', 'pconv_1', 'pturn_1'),
  (null, null, 'agent.message', '{"text": "Breakout reply"}', now(), 'breakout', 'pconv_2', 'bturn_1'),
  (null, null, 'design.progress', '{"text": "Design"}', now(), 'design', 'dreview_1', 'designrun_1');
`;

async function seededSource(): Promise<Db> {
  const db = await openMemoryDb();
  await db.exec(SEED);
  // A deleted tail: the sequence is ahead of max(seq), and the target must not hand those numbers out again.
  await db.exec(`insert into events (type) values ('scratch'), ('scratch'); delete from events where type = 'scratch'`);
  await db.exec(`
    create table planning_events_legacy (seq bigserial primary key, conversation_id text, type text, payload jsonb);
    insert into planning_events_legacy (conversation_id, type, payload) values ('pconv_1', 'agent.message', '{}');`);
  await prepareSourceSession(db);
  return db;
}

async function emptyTarget(): Promise<Db> {
  const client = new PGlite();
  await client.waitReady;
  return wrapPglite(client);
}

async function counts(db: Db, tables: string[]): Promise<Record<string, number>> {
  const result: Record<string, number> = {};
  for (const table of tables) result[table] = Number((await db.one<{ n: string }>(`select count(*)::text as n from "${table}"`))!.n);
  return result;
}

const quiet = { log: () => {} };

test("export copies every table with identical values, resets sequences and rewrites data-dir paths", async () => {
  const source = await seededSource();
  const target = await emptyTarget();
  try {
    const schema = await describeSchema(source);
    const tables = [...schema.tables.keys()].filter((name) => !name.endsWith("_legacy"));
    const before = await counts(source, tables);
    for (const [table, rows] of Object.entries(before)) assert.ok(rows > 0, `the seed leaves ${table} empty; add a row for it`);

    const reference = await openMemoryDb();
    const dryRun = await planExport(source, reference, prefixes);
    await reference.close();
    assert.deepEqual(dryRun.skippedLegacy, [{ name: "planning_events_legacy", rows: 1 }]);
    assert.deepEqual(
      dryRun.rewrites.map((r) => [r.rule.label, r.rows]),
      [
        ["repos.mirror_path", 2],
        ["repos.remote_url", 1],
        ["runs.worktree_path", 1],
        ["worktrees.path", 1],
        ["events.payload.worktree (run.leased)", 1],
      ],
    );
    assert.deepEqual(
      dryRun.leftovers.map((l) => [l.table, l.column, l.kind, l.rows]),
      [["events", "payload", "tool.call", 1]],
    );
    assert.deepEqual(
      dryRun.flagged.map((f) => `${f.table}.${f.column}`).sort(),
      ["harness_profiles.source_path", "repo_local_sources.path", "repos.mirror_path", "repos.source_path", "workstreams.external_path"],
    );
    assert.equal(dryRun.deferredForeignKeys.map((fk) => fk.table).join(), "memories,memories,project_tasks");
    assert.deepEqual(await targetContents(target), [], "a dry run writes nothing to the target");

    const result = await runExport(source, target, prefixes, { ...quiet, batchRows: 2 });
    assert.deepEqual(await counts(target, tables), before);
    assert.equal(result.tables.length, tables.length);
    for (const table of result.tables) {
      const fresh = await target.tx(async (tx) => {
        await tx.exec("set local timezone = 'UTC'");
        return tx.one<{ a: string; b: string }>(fingerprintSql(schema.tables.get(table.name)!));
      });
      assert.equal(table.fingerprint, `${fresh!.a}:${fresh!.b}`, table.name);
    }

    const exact = `select created_at::text as created, configuration::text as config from projects where id = 'proj_1'`;
    await source.exec("set timezone = 'UTC'");
    await target.exec("set timezone = 'UTC'");
    assert.deepEqual(await target.one(exact), await source.one(exact));
    assert.deepEqual(
      await target.one(`select started_at::text as s, finished_at::text as f from runs`),
      await source.one(`select started_at::text as s, finished_at::text as f from runs`),
    );
    assert.deepEqual(
      await target.rows(`select seq::text, chat_surface, chat_id, type from events order by seq`),
      await source.rows(`select seq::text, chat_surface, chat_id, type from events order by seq`),
    );

    const sourceTop = await source.one<{ n: string }>(`select last_value::text as n from events_seq_seq`);
    const inserted = await target.one<{ seq: string }>(`insert into events (type) values ('after.migration') returning seq::text`);
    assert.equal(BigInt(inserted!.seq), BigInt(sourceTop!.n) + 1n);
    const ws = await target.one<{ id: string }>(`select id from workstreams where id = 'ws_1'`);
    assert.ok(ws);

    assert.deepEqual(await target.rows(`select id, mirror_path, remote_url, source_path from repos order by id`), [
      { id: "repo_1", mirror_path: "/data/repos/repo_1.git", remote_url: "https://github.com/kadima-tech/autopilot.git", source_path: "/Users/me/src/autopilot" },
      { id: "repo_notes", mirror_path: "/data/repos/repo_notes.git", remote_url: "/data/seed/notes-api", source_path: null },
      { id: "repo_sibling", mirror_path: `${FROM}-other/repos/x.git`, remote_url: "https://example.com/x.git", source_path: null },
    ]);
    assert.equal((await target.one<{ p: string }>(`select worktree_path as p from runs`))!.p, "/data/worktrees/ws_1/home");
    assert.equal((await target.one<{ p: string }>(`select path as p from worktrees`))!.p, "/data/worktrees/ws_1/home");
    const leased = await target.one<{ payload: Record<string, unknown> }>(`select payload from events where type = 'run.leased'`);
    assert.deepEqual(leased!.payload, { runId: "run_1", worktree: "/data/worktrees/ws_1/home", epoch: 3 });
    const tool = await target.one<{ payload: Record<string, unknown> }>(`select payload from events where type = 'tool.call'`);
    assert.equal(tool!.payload.args, `ls ${FROM}/worktrees`);
    assert.equal((await target.one<{ p: string }>(`select source_path as p from harness_profiles`))!.p, "/Users/me/.claude-work");
    assert.equal(await target.one(`select 1 from pg_class where relname = 'planning_events_legacy'`), null);
    assert.deepEqual(
      (await target.rows<{ id: string; design_for_task_id: string | null }>(`select id, design_for_task_id from project_tasks order by id`)),
      [{ id: "task_a", design_for_task_id: "task_z" }, { id: "task_z", design_for_task_id: null }],
    );
    await assert.rejects(
      target.exec(`insert into project_tasks (id, project_id, title, design_for_task_id) values ('t_bad', 'proj_1', 'x', 'missing')`),
      /foreign key/,
      "the deferred self-reference is enforced again",
    );

    await assert.rejects(runExport(source, target, prefixes, quiet), /not empty/);
    const again = await runExport(source, target, prefixes, { ...quiet, forceEmptyTarget: true });
    assert.deepEqual(await counts(target, tables), before);
    assert.deepEqual(again.tables, result.tables);
  } finally {
    await source.close();
    await target.close();
  }
});

test("a failed export leaves the target empty", async () => {
  const source = await seededSource();
  const target = await emptyTarget();
  try {
    await assert.rejects(
      runExport(source, target, prefixes, {
        ...quiet,
        afterTable: (table) => {
          if (table === "workstreams") throw new Error("interrupted");
        },
      }),
      /interrupted/,
    );
    assert.deepEqual(await targetContents(target), []);
    const result = await runExport(source, target, prefixes, quiet);
    assert.ok(result.tables.every((t) => t.rows > 0));
  } finally {
    await source.close();
    await target.close();
  }
});

test("export refuses a source whose schema this build does not know", async () => {
  const source = await seededSource();
  const target = await emptyTarget();
  try {
    await source.exec(`create table future_feature (id text primary key)`);
    await assert.rejects(runExport(source, target, prefixes, quiet), /future_feature: exists on the source/);
    await source.exec(`drop table future_feature; alter table repos drop column sort_order cascade`);
    await assert.rejects(runExport(source, target, prefixes, quiet), /repos: missing sort_order/);
  } finally {
    await source.close();
    await target.close();
  }
});

test("the file set ships attachments, mirrors and seed with rewritten mirror configs", async () => {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-export-files-test-"));
  const dataDir = path.join(root, "data");
  const out = path.join(root, "out", "autopilot-data.tgz");
  try {
    const write = async (rel: string, content: string) => {
      await mkdir(path.dirname(path.join(dataDir, rel)), { recursive: true });
      await writeFile(path.join(dataDir, rel), content);
    };
    await write("attachments/ab/ab12", "png bytes");
    await write("repos/repo_notes.git/config", `[remote "origin"]\n\turl = ${dataDir}/seed/notes-api\n`);
    await write("repos/repo_notes.git/HEAD", "ref: refs/heads/main\n");
    await write("repos/repo_notes.git/worktrees/home/gitdir", `${dataDir}/worktrees/ws_1/home/.git\n`);
    await write("repos/repo_1.git/config", `[remote "origin"]\n\turl = https://github.com/kadima-tech/autopilot.git\n`);
    await write("seed/notes-api/README.md", "seed");
    await write("worktrees/ws_1/home/file.txt", "scratch");
    await write("design/dreview_1/designrun_1/out.html", "scratch");
    await write("install-id", "inst_source");
    await write("pgdata/PG_VERSION", "17");
    await write("something-else/x", "?");

    const plan = await planDataFiles(dataDir, { source: dataDir, target: TO });
    assert.deepEqual(plan.ship.map((e) => e.path), ["attachments", "repos", "seed"]);
    assert.deepEqual(plan.skip.map((e) => e.path), ["design", "install-id", "pgdata", "worktrees"]);
    assert.deepEqual(plan.unknown.map((e) => e.path), ["something-else"]);
    assert.deepEqual(plan.rewrites.map((r) => r.file), ["repos/repo_notes.git/config"]);

    await writeDataTarball(plan, out);
    const { stdout } = await run("tar", ["-tzf", out]);
    const listed = stdout.split("\n").filter(Boolean).map((p) => p.replace(/\/$/, ""));
    assert.ok(listed.includes("attachments/ab/ab12"));
    assert.ok(listed.includes("repos/repo_notes.git/HEAD"));
    assert.ok(listed.includes("repos/repo_notes.git/config"));
    assert.ok(listed.includes("seed/notes-api/README.md"));
    assert.equal(listed.filter((p) => p === "repos/repo_notes.git/config").length, 1);
    for (const gone of ["worktrees", "design", "install-id", "pgdata", "something-else", "repos/repo_notes.git/worktrees"]) {
      assert.ok(!listed.some((p) => p === gone || p.startsWith(`${gone}/`)), `${gone} is not shipped`);
    }

    const extracted = path.join(root, "extracted");
    await mkdir(extracted);
    await run("tar", ["-xzf", out, "-C", extracted]);
    assert.equal(await readFile(path.join(extracted, "repos/repo_notes.git/config"), "utf8"), `[remote "origin"]\n\turl = /data/seed/notes-api\n`);
    assert.equal(await readFile(path.join(extracted, "repos/repo_1.git/config"), "utf8"), `[remote "origin"]\n\turl = https://github.com/kadima-tech/autopilot.git\n`);
  } finally {
    await rm(root, { recursive: true, force: true });
  }
});

test("mirror config rewrites stop at the prefix boundary", () => {
  assert.equal(rewriteConfig("\turl = /a/.data/seed/x\n", "/a/.data", "/data"), "\turl = /data/seed/x\n");
  assert.equal(rewriteConfig("\turl = /a/.data-old/seed/x\n", "/a/.data", "/data"), "\turl = /a/.data-old/seed/x\n");
});
