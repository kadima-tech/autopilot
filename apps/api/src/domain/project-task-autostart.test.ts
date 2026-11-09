import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { promisify } from "node:util";
import { PGlite } from "@electric-sql/pglite";
import { MIGRATIONS, SCHEMA } from "../db/schema";
import type { Db } from "../db";
import type { AppUpdater } from "./app-update";
import { CommandService } from "./commands";
import type { FetchLike } from "./linear";
import { RepoManager } from "./repo-manager";
import { EventStore } from "./store";

const run = promisify(execFile);

async function git(args: string[], cwd: string) {
  return run("git", args, {
    cwd,
    env: {
      ...process.env,
      GIT_AUTHOR_NAME: "Test",
      GIT_AUTHOR_EMAIL: "test@example.test",
      GIT_COMMITTER_NAME: "Test",
      GIT_COMMITTER_EMAIL: "test@example.test",
    },
  });
}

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

test("continuing a workstream keeps the planning-task and issue link", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-fork-task-"));
  const repoPath = path.join(root, "repo");
  const dataDir = path.join(root, "data");
  const { db, client } = await makeDb();
  t.after(async () => {
    await client.close();
    await rm(root, { recursive: true, force: true });
  });

  await git(["init", "-b", "main", repoPath], root);
  await writeFile(path.join(repoPath, "README.md"), "# test\n");
  await git(["add", "."], repoPath);
  await git(["commit", "-m", "init"], repoPath);

  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Checkout','checkout')`);
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, source_path, default_branch)
     values ('repo_1','proj_1','local',$1,$2,'main')`,
    [path.join(root, "mirror"), repoPath],
  );
  await db.rows(
    `insert into project_tasks
       (id, project_id, title, objective, status, sort_order, external_source, external_id,
        external_identifier, external_number, external_metadata)
     values ('ptask_42','proj_1','Ship onboarding','Make the first run obvious.','in_progress',0,
             'github','101','acme/web#42',42,$1::jsonb)`,
    [JSON.stringify({ provider: "github", repository: { owner: "acme", repo: "web" } })],
  );
  await db.rows(
    `insert into workstreams
       (id, project_id, project_task_id, repo_id, title, objective, status, branch, base_branch)
     values ('ws_source','proj_1','ptask_42','repo_1','Ship onboarding','Make it obvious.','needs_action',
             'agent/gh-42-ship-onboarding-abcde','main')`,
  );

  const commands = new CommandService(
    db,
    new EventStore(db),
    new RepoManager(dataDir),
    {} as AppUpdater,
  );
  const result = await commands.execute({
    type: "workstream.forkTranscript",
    payload: { workstreamId: "ws_source", archiveSource: false },
  });

  assert.equal(result.ok, true, result.error);
  const created = await db.one<Record<string, any>>(
    `select * from workstreams where id = $1`,
    [String(result.result?.workstreamId)],
  );
  assert.equal(created?.project_task_id, "ptask_42", "the continued workstream remains on the card");
  assert.equal(created?.external_source, "github");
  assert.equal(created?.external_id, "acme/web#42");
  assert.match(String(created?.branch ?? ""), /^agent\/gh-42-/);
});

test("moving a Linear-backed card to In Progress claims the ticket and starts an agent", async (t) => {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-autostart-"));
  const repoPath = path.join(root, "repo");
  const dataDir = path.join(root, "data");
  const { db, client } = await makeDb();
  t.after(async () => {
    await client.close();
    await rm(root, { recursive: true, force: true });
  });

  await git(["init", "-b", "main", repoPath], root);
  await writeFile(path.join(repoPath, "README.md"), "# test\n");
  await git(["add", "."], repoPath);
  await git(["commit", "-m", "init"], repoPath);

  await db.rows(
    `insert into projects (id, name, slug) values ('proj_1','Checkout','checkout')`,
  );
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, source_path, default_branch)
     values ('repo_1','proj_1','local',$1,$2,'main')`,
    [path.join(root, "mirror"), repoPath],
  );
  await db.rows(
    `insert into project_integrations (id, project_id, provider, name, config)
     values ('int_1','proj_1','linear','Linear',$1::jsonb)`,
    [JSON.stringify({ apiKey: "lin_api_test", teamId: "team_1" })],
  );
  await db.rows(
    `insert into project_tasks
       (id, project_id, title, objective, status, sort_order, external_source, external_id,
        external_identifier, external_number)
     values ('ptask_1','proj_1','Ship onboarding','Make the first run obvious.','planned',0,
             'linear','issue_1','ENG-1',1)`,
  );

  const updates: Array<Record<string, unknown>> = [];
  const fetchImpl: FetchLike = async (_url, init) => {
    const body = JSON.parse(init?.body ?? "{}") as { query?: string; variables?: any };
    if ((body.query ?? "").includes("Viewer")) {
      return {
        ok: true,
        status: 200,
        json: async () => ({ data: { viewer: { id: "user_me", name: "Autopilot", email: null } } }),
      };
    }
    if ((body.query ?? "").includes("IssueUpdate")) {
      updates.push(body.variables?.input ?? {});
      return {
        ok: true,
        status: 200,
        json: async () => ({
          data: {
            issueUpdate: {
              success: true,
              issue: {
                id: "issue_1",
                identifier: "ENG-1",
                number: 1,
                title: "Ship onboarding",
                description: "Make the first run obvious.",
                url: "https://linear.app/acme/issue/ENG-1",
                updatedAt: "2026-01-02T10:00:00.000Z",
                priority: 1,
                state: { id: "state_started", name: "In Progress", type: "started" },
                assignee: { id: "user_me", name: "Autopilot", email: null },
                team: { id: "team_1", key: "ENG", name: "Engineering" },
              },
            },
          },
        }),
      };
    }
    throw new Error(`Unexpected query: ${(body.query ?? "").slice(0, 60)}`);
  };

  // The claim uses the global fetch path, so this test sets it for the duration
  // of the command instead of threading a fetch implementation through every
  // command signature.
  const previousFetch = globalThis.fetch;
  globalThis.fetch = fetchImpl as unknown as typeof fetch;
  t.after(() => {
    globalThis.fetch = previousFetch;
  });

  const commands = new CommandService(
    db,
    new EventStore(db),
    new RepoManager(dataDir),
    {} as AppUpdater,
  );
  const result = await commands.execute({
    type: "projectTask.reorder",
    payload: { taskId: "ptask_1", status: "in_progress", taskIds: ["ptask_1"] },
  });

  assert.equal(result.ok, true, result.error);
  assert.equal(result.result?.started, true);
  assert.equal(updates.length, 1);
  assert.equal(updates[0]?.assigneeId, "user_me");

  const task = await db.one<Record<string, any>>(`select * from project_tasks where id = 'ptask_1'`);
  assert.equal(task?.status, "in_progress");
  assert.equal(task?.assignee_id, "user_me");

  const workstreams = await db.one<Record<string, any>>(`select count(*)::int as n from workstreams`);
  assert.equal(Number(workstreams?.n ?? 0), 1);
  const runs = await db.one<Record<string, any>>(`select count(*)::int as n from runs`);
  assert.equal(Number(runs?.n ?? 0), 1);
});
