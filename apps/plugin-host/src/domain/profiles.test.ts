import assert from "node:assert/strict";
import test from "node:test";
import { DEFAULT_PROFILE_ID, DEFAULT_PROFILE_NAME } from "@autopilot/contracts";
import { bootDatabase } from "../db";
import { openMemoryDb } from "../db/testing";
const PROFILE_OWNED_TABLES = [
  "projects", "project_tasks", "project_notes", "memories", "workstreams", "tasks",
  "runs", "worktrees", "harness_profiles", "harness_credentials", "broker_accounts", "credential_vaults",
  "note_captures",
] as const;

async function owners(db: Awaited<ReturnType<typeof openMemoryDb>>, table: string): Promise<string[]> {
  const rows = await db.rows<{ owner_profile_id: string }>(`select owner_profile_id from ${table} order by 1`);
  return rows.map((row) => row.owner_profile_id);
}

test("a new database has the default profile, and rows written without one belong to it", async () => {
  const db = await openMemoryDb();
  assert.deepEqual(await db.rows(`select id, name, status from profiles`), [
    { id: DEFAULT_PROFILE_ID, name: DEFAULT_PROFILE_NAME, status: "active" },
  ]);

  await db.rows(`insert into projects (id, name, slug) values ('proj_1','App','app')`);
  assert.deepEqual(await owners(db, "projects"), [DEFAULT_PROFILE_ID]);

  // A row can only name a profile that exists.
  await assert.rejects(
    db.rows(`insert into projects (id, name, slug, owner_profile_id) values ('proj_2','Other','other','profile_nobody')`),
    /foreign key/,
  );
});

test("every profile-owned table names its profile, required and defaulted", async () => {
  const db = await openMemoryDb();
  const columns = await db.rows<{ table_name: string; is_nullable: string; column_default: string }>(
    `select table_name, is_nullable, column_default from information_schema.columns
      where column_name = 'owner_profile_id' and table_schema = 'public' order by table_name`,
  );
  assert.deepEqual(columns.map((c) => c.table_name), [...PROFILE_OWNED_TABLES].sort());
  for (const column of columns) {
    assert.equal(column.is_nullable, "NO", column.table_name);
    assert.match(column.column_default, new RegExp(`'${DEFAULT_PROFILE_ID}'`), column.table_name);
  }
});

test("an install from before profiles is backfilled to the default profile on boot, and a second boot changes nothing", async () => {
  const db = await openMemoryDb();
  // The database as it was before profiles: no profiles table, no owner
  // columns, no triggers that fill them from the parent.
  for (const table of PROFILE_OWNED_TABLES) {
    await db.exec(`drop trigger if exists autopilot_owner on ${table}; alter table ${table} drop column owner_profile_id`);
  }
  await db.exec(`drop table profiles`);
  await db.rows(`insert into projects (id, name, slug) values ('proj_old','Old','old')`);
  await db.rows(`insert into project_tasks (id, project_id, title) values ('ptask_old','proj_old','Old ticket')`);
  await db.rows(`insert into harness_profiles (id, harness_id, name) values ('acct_old','claude','Old account')`);

  await bootDatabase(db, { seedTools: false });
  assert.deepEqual(await owners(db, "projects"), [DEFAULT_PROFILE_ID]);
  assert.deepEqual(await owners(db, "project_tasks"), [DEFAULT_PROFILE_ID]);
  assert.deepEqual(await owners(db, "harness_profiles"), [DEFAULT_PROFILE_ID]);

  // A renamed default profile keeps its id and its name across boots.
  await db.rows(`update profiles set name = 'Ada' where id = $1`, [DEFAULT_PROFILE_ID]);
  await bootDatabase(db, { seedTools: false });
  assert.deepEqual(await db.rows(`select id, name from profiles`), [{ id: DEFAULT_PROFILE_ID, name: "Ada" }]);
  assert.deepEqual(await owners(db, "projects"), [DEFAULT_PROFILE_ID]);
});
