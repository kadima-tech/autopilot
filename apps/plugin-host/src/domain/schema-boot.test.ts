import assert from "node:assert/strict";
import test from "node:test";
import { PGlite } from "@electric-sql/pglite";
import { bootDatabase, bootSchema } from "../db";
import { wrapPglite } from "../db/testing";
import { MIGRATIONS, SCHEMA, splitSchema } from "@autopilot/contracts/database";

/**
 * Boot has to work on databases that predate the current schema.
 *
 * `create table if not exists` is a no-op on an existing table, so a column
 * added to the definition only reaches old databases through an ALTER. Anything
 * that references such a column — an index, especially — must therefore run
 * after the ALTERs, or boot dies with `column "…" does not exist`.
 */

/**
 * Every column only a migration can add, per table.
 *
 * `create table if not exists` leaves an existing table alone, so this is
 * exactly the set of columns a pre-existing install lacks.
 */
function migratedColumns(): Map<string, Set<string>> {
  const byTable = new Map<string, Set<string>>();
  for (const migration of MIGRATIONS) {
    const match = /alter table (\w+) add column if not exists (\w+)/i.exec(migration);
    if (!match) continue;
    const columns = byTable.get(match[1]!) ?? new Set<string>();
    columns.add(match[2]!);
    byTable.set(match[1]!, columns);
  }
  return byTable;
}

/**
 * The schema as an older install has it: same tables, without any column a
 * migration would have added later.
 */
function preMigrationSql(): string {
  const migrated = migratedColumns();
  const { tables } = splitSchema(SCHEMA);

  // Remove whole column definitions, not lines: a definition can wrap, and
  // dropping only its first line leaves a dangling comma or a stray constraint.
  return tables.replace(/create table if not exists (\w+)\s*\(([\s\S]*?)\n\);/gi, (_match, name: string, body: string) => {
    const columns: string[] = [];
    let depth = 0;
    let current = "";
    for (const char of body) {
      if (char === "(") depth += 1;
      if (char === ")") depth -= 1;
      if (char === "," && depth === 0) {
        columns.push(current);
        current = "";
        continue;
      }
      current += char;
    }
    columns.push(current);

    const removed = new Set<string>();
    const kept = columns.filter((column) => {
      const first = /^\s*([a-z_][a-z0-9_]*)/i.exec(column);
      if (first && migrated.get(name)?.has(first[1]!)) {
        removed.add(first[1]!);
        return false;
      }
      return true;
    });
    // A constraint that names a removed column cannot exist on that older table
    // either, and leaving it in makes the simulated schema invalid.
    const valid = kept.filter((column) => {
      if (!/^\s*(check|constraint|unique|primary|foreign)\b/i.test(column)) return true;
      return ![...removed].some((columnName) => new RegExp(`\\b${columnName}\\b`).test(column));
    });
    return `create table if not exists ${name} (${valid.join(",")}\n);`;
  });
}

test("boots on a database created before newer columns existed", async () => {
  const db = new PGlite();
  await db.waitReady;

  // The shape this project had before projects.description / repos.sort_order.
  await db.exec(`
    create table projects (
      id text primary key,
      name text not null,
      slug text not null unique,
      created_at timestamptz not null default now()
    );
    create table repos (
      id text primary key,
      project_id text not null references projects(id) on delete cascade,
      name text not null,
      mirror_path text not null,
      remote_url text,
      default_branch text not null default 'main',
      created_at timestamptz not null default now()
    );
    insert into projects (id, name, slug) values ('p1', 'Old', 'old');
    insert into repos (id, project_id, name, mirror_path) values ('r1', 'p1', 'old', '/tmp/x.git');
  `);

  await assert.doesNotReject(() => bootSchema(db), "boot must not fail on a pre-migration database");

  const columns = await db.query<{ column_name: string }>(
    `select column_name from information_schema.columns where table_name = 'repos'`,
  );
  const names = columns.rows.map((row) => row.column_name);
  assert.ok(names.includes("sort_order"), "repos.sort_order is added to existing databases");

  const indexes = await db.query<{ indexname: string }>(
    `select indexname from pg_indexes where tablename = 'repos'`,
  );
  assert.ok(
    indexes.rows.some((row) => row.indexname === "repos_project_idx"),
    "the index that depends on it is created in the same boot",
  );

  await db.close();
});

test("boots twice, because every statement is idempotent", async () => {
  const db = new PGlite();
  await db.waitReady;

  await bootSchema(db);
  await assert.doesNotReject(() => bootSchema(db), "a second boot must be a no-op, not an error");

  await db.close();
});

test("adds global capture to an existing project_notes table", async () => {
  const db = new PGlite();
  await db.waitReady;

  // The note table as it existed before global capture existed.
  await db.exec(`
    create table projects (
      id text primary key,
      name text not null,
      slug text not null unique,
      created_at timestamptz not null default now()
    );
    create table project_notes (
      id                text primary key,
      project_id        text not null references projects(id) on delete cascade,
      title             text not null default '',
      body              text not null default '',
      status            text not null default 'raw',
      promoted_task_id  text,
      promoted_at       timestamptz,
      archived_at       timestamptz,
      archived_from     text,
      revision          integer not null default 1,
      created_by        text not null default 'local-user',
      updated_by        text not null default 'local-user',
      created_at        timestamptz not null default now(),
      updated_at        timestamptz not null default now(),
      check (status in ('raw', 'shaping', 'promoted', 'archived')),
      check (archived_from is null or archived_from in ('raw', 'shaping')),
      check (title <> '' or body <> '')
    );
  `);

  await assert.doesNotReject(() => bootSchema(db), "old notes databases must migrate instead of failing boot");

  const columns = await db.query<{ column_name: string }>(
    `select column_name from information_schema.columns where table_name = 'project_notes'`,
  );
  const names = columns.rows.map((row) => row.column_name);
  for (const column of [
    "capture_id",
    "captured_via",
    "route_basis",
    "route_confidence",
    "route_shorthand",
    "origin_key",
  ]) {
    assert.ok(names.includes(column), `project_notes.${column} is added`);
  }

  const indexes = await db.query<{ indexname: string }>(
    `select indexname from pg_indexes where tablename = 'project_notes'`,
  );
  assert.ok(
    indexes.rows.some((row) => row.indexname === "project_notes_capture_idx"),
    "the capture index is created after the column exists",
  );
  assert.ok(
    indexes.rows.some((row) => row.indexname === "project_notes_origin_key_idx"),
    "the PM note idempotency index is created after the column exists",
  );

  await db.close();
});

/**
 * The general form of two production failures: `repos.sort_order` and
 * `planning_conversations.kind` were indexed in the bootstrap SQL while the
 * column only arrived through a migration, so every existing install died on
 * boot with `column "…" does not exist`.
 */
test("boots on a database that predates every migrated column", async () => {
  const db = new PGlite();
  await db.waitReady;

  const old = preMigrationSql();
  await assert.doesNotReject(() => db.exec(old), "the pre-migration schema itself must be valid");
  await assert.doesNotReject(() => bootSchema(db), "boot must add the columns before the indexes that use them");

  const columns = await db.query<{ table_name: string; column_name: string }>(
    `select table_name, column_name from information_schema.columns`,
  );
  const present = new Set(columns.rows.map((row) => `${row.table_name}.${row.column_name}`));
  for (const [table, names] of migratedColumns()) {
    for (const name of names) {
      assert.ok(present.has(`${table}.${name}`), `${table}.${name} is added to the old database`);
    }
  }

  await db.close();
});

test("an install from before the chat store boots, gains the chat columns and moves its planning events", async () => {
  const client = new PGlite();
  await client.waitReady;
  // events, planning and their parents as they were before the chat store.
  await client.exec(`
    create table projects (id text primary key, name text not null, slug text not null unique,
      created_at timestamptz not null default now());
    create table events (seq bigserial primary key, workstream_id text, run_id text, type text not null,
      payload jsonb not null default '{}'::jsonb, actor_id text not null default 'local-user',
      created_at timestamptz not null default now());
    create index events_workstream_idx on events (workstream_id, seq);
    create table planning_conversations (id text primary key, project_id text not null references projects(id) on delete cascade,
      title text not null, created_at timestamptz not null default now(), updated_at timestamptz not null default now());
    create table planning_turns (id text primary key, conversation_id text not null references planning_conversations(id) on delete cascade,
      request_key text not null, status text not null default 'queued', adapter text not null, model text not null,
      runtime_id text, lease_id text, token text, epoch integer not null default 0, expires_at timestamptz,
      error text, created_at timestamptz not null default now(), finished_at timestamptz, unique(conversation_id,request_key));
    create table planning_events (seq bigserial primary key, conversation_id text not null references planning_conversations(id) on delete cascade,
      turn_id text references planning_turns(id), type text not null, payload jsonb not null,
      created_at timestamptz not null default now());
    insert into projects (id, name, slug) values ('p1', 'Old', 'old');
    insert into planning_conversations (id, project_id, title) values ('c1', 'p1', 'PM');
    insert into events (workstream_id, run_id, type) values ('ws1', 'run1', 'run.started');
    insert into planning_events (conversation_id, type, payload) values ('c1', 'user.message', '{"text":"a"}'), ('c1', 'agent.message', '{"text":"b"}');
  `);
  const db = wrapPglite(client);
  await assert.doesNotReject(() => bootDatabase(db), "an old install must migrate instead of failing boot");

  const rows = await db.rows(`select chat_surface, chat_id, turn_id, type from events order by seq`);
  assert.deepEqual(rows, [
    { chat_surface: "workstream", chat_id: "ws1", turn_id: "run1", type: "run.started" },
    { chat_surface: "planning", chat_id: "c1", turn_id: null, type: "user.message" },
    { chat_surface: "planning", chat_id: "c1", turn_id: null, type: "agent.message" },
  ]);
  const indexes = await db.rows<{ indexname: string }>(`select indexname from pg_indexes where tablename = 'events'`);
  assert.ok(indexes.some((row) => row.indexname === "events_chat_idx"));

  await assert.doesNotReject(() => bootDatabase(db), "a second boot is a no-op");
  assert.equal((await db.rows(`select 1 from events`)).length, 3);
  await db.close();
});

test("the bootstrap SQL carries no indexes of its own", () => {
  const { tables, indexes } = splitSchema(SCHEMA);

  assert.ok(indexes.length > 0, "indexes are still created, just after the migrations");
  assert.doesNotMatch(tables, /create\s+(?:unique\s+)?index/i, "tables and indexes are separate phases");
});
