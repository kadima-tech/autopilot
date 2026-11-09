import assert from "node:assert/strict";
import test from "node:test";
import { PGlite } from "@electric-sql/pglite";
import type { AppUpdater } from "./app-update";
import { SCHEMA, MIGRATIONS } from "../db/schema";
import type { Db } from "../db";
import { CommandService } from "./commands";
import type { RepoManager } from "./repo-manager";
import { EventStore } from "./store";

/**
 * Project-level account assignments (harness profiles) are resolved by the
 * command service, not only by the composer: an API caller with no profileId
 * must still run the account the project allocated.
 */

async function makeDb(): Promise<{ db: Db; client: PGlite }> {
  const client = new PGlite();
  await client.waitReady;
  const db = {
    rows: async <T>(sql: string, params: unknown[] = []) =>
      (await client.query(sql, params as any[])).rows as T[],
    one: async <T>(sql: string, params: unknown[] = []) => {
      const rows = (await client.query(sql, params as any[])).rows as T[];
      return rows[0] ?? null;
    },
    exec: async (sql: string) => {
      await client.exec(sql);
    },
    tx: async <T>(fn: (inner: Db) => Promise<T>) => fn(db as Db),
    close: async () => {},
  } as Db;
  await db.exec(SCHEMA);
  for (const migration of MIGRATIONS) await db.exec(migration);
  return { db, client };
}

/** Enough of RepoManager for task creation; no checkout is created on disk. */
function fakeRepos(): RepoManager {
  return {
    ensureMirror: async () => "/tmp/autopilot-test/repo.git",
    setRemote: async () => {},
    createWorktree: async () => {},
    homePath: (workstreamId: string) => `/tmp/autopilot-test/${workstreamId}`,
    fetchBase: async () => ({ ref: "refs/heads/main" }),
  } as unknown as RepoManager;
}

function service(db: Db): CommandService {
  return new CommandService(db, new EventStore(db), fakeRepos(), {} as AppUpdater);
}

async function seed(db: Db, configuration: Record<string, unknown>): Promise<void> {
  await db.rows(
    `insert into projects (id, name, slug, configuration)
     values ('proj_1','Checkout','checkout',$1::jsonb)`,
    [JSON.stringify(configuration)],
  );
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, default_branch)
     values ('repo_1','proj_1','web','/tmp/autopilot-test/repo.git','main')`,
  );
  await db.rows(
    `insert into harness_profiles (id, harness_id, name, source_path, config_dir_env, config, settings)
     values
       ('prof_work','claude','Work','/Users/me/.claude-work','CLAUDE_CONFIG_DIR','{}','{}'),
       ('prof_personal','claude','Personal','/Users/me/.claude','CLAUDE_CONFIG_DIR','{}','{}'),
       ('prof_codex','codex','Codex','/Users/me/.codex','CODEX_HOME','{}','{}')`,
  );
  await db.rows(
    `insert into runtimes (id, name, status, token, capabilities)
     values ('rt_1','test','online','token',$1::jsonb)`,
    [JSON.stringify({ adapters: ["claude", "codex"], models: ["claude/default", "codex/default"] })],
  );
}

function createTask(
  commands: CommandService,
  extra: Record<string, unknown> = {},
): Promise<Awaited<ReturnType<CommandService["execute"]>>> {
  return commands.execute({
    type: "task.create",
    payload: {
      projectId: "proj_1",
      repoId: "repo_1",
      title: "Add checkout",
      adapter: "claude",
      ...extra,
    },
  } as any);
}

test("task creation applies the project's account for the routed harness", async (t) => {
  const { db, client } = await makeDb();
  t.after(async () => {
    await client.close();
  });
  await seed(db, { harnessAccounts: { claude: "prof_work" }, defaultHarness: "claude" });

  const commands = service(db);
  const created = await createTask(commands);
  assert.equal(created.ok, true, created.error);
  const runId = String(created.result?.runId);

  const run = await db.one<Record<string, any>>(`select * from runs where id = $1`, [runId]);
  assert.equal(run?.adapter, "claude");
  assert.equal(run?.profile_id, "prof_work");

  // A retry is the same task; it must keep the allocated account rather than
  // fall back to the ambient sign-in.
  const retried = await commands.execute({ type: "task.retry", payload: { runId } } as any);
  assert.equal(retried.ok, true, retried.error);
  const retry = await db.one<Record<string, any>>(
    `select * from runs where id = $1`,
    [String(retried.result?.runId)],
  );
  assert.equal(retry?.profile_id, "prof_work");
});

test("an explicit per-task account wins over the project assignment", async (t) => {
  const { db, client } = await makeDb();
  t.after(async () => {
    await client.close();
  });
  await seed(db, { harnessAccounts: { claude: "prof_work" }, defaultHarness: "claude" });

  const created = await createTask(service(db), { profileId: "prof_personal" });
  assert.equal(created.ok, true, created.error);
  const run = await db.one<Record<string, any>>(`select * from runs where id = $1`, [
    String(created.result?.runId),
  ]);
  assert.equal(run?.profile_id, "prof_personal");
});

test("a stale project account fails closed instead of using another sign-in", async (t) => {
  const { db, client } = await makeDb();
  t.after(async () => {
    await client.close();
  });
  await seed(db, { harnessAccounts: { claude: "prof_deleted" }, defaultHarness: "claude" });

  const created = await createTask(service(db));
  assert.equal(created.ok, false);
  assert.match(created.error ?? "", /no longer exists/);
  const runs = await db.rows(`select id from runs`);
  assert.equal(runs.length, 0);
});

test("a project account for a different harness is rejected", async (t) => {
  const { db, client } = await makeDb();
  t.after(async () => {
    await client.close();
  });
  await seed(db, { harnessAccounts: { claude: "prof_codex" }, defaultHarness: "claude" });

  const created = await createTask(service(db));
  assert.equal(created.ok, false);
  assert.match(created.error ?? "", /belongs to "codex"/);
});
