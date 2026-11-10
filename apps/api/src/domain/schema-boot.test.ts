import assert from "node:assert/strict";
import test from "node:test";
import { PGlite } from "@electric-sql/pglite";
import { MIGRATIONS, SCHEMA } from "../db/schema";

/**
 * Boot has to work on databases that predate the current schema.
 *
 * `create table if not exists` is a no-op on an existing table, so a column
 * added to the definition only reaches old databases through an ALTER. Anything
 * that references such a column — an index, especially — must therefore run
 * after the ALTERs, or boot dies with `column "…" does not exist`.
 */
async function boot(db: PGlite): Promise<void> {
  await db.exec(SCHEMA);
  for (const migration of MIGRATIONS) await db.exec(migration);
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

  await assert.doesNotReject(() => boot(db), "boot must not fail on a pre-migration database");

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

  await boot(db);
  await assert.doesNotReject(() => boot(db), "a second boot must be a no-op, not an error");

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

  await assert.doesNotReject(() => boot(db), "old notes databases must migrate instead of failing boot");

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
