import assert from "node:assert/strict";
import { execFile } from "node:child_process";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { promisify } from "node:util";
import { openMemoryDb } from "../db/testing";
import type { AppUpdater } from "./app-update";
import { WorkstreamTurnSource } from "./chat/sources/workstream";
import { CommandService } from "./commands";
import { DESIGN_MISSING } from "./design-handoff";
import { RepoManager } from "./repo-manager";
import { workstreamTaskSnapshot } from "./run-task-snapshot";
import { EventStore } from "./store";

const run = promisify(execFile);
type Row = Record<string, any>;

/** A project with one repository, one runtime, and a feature ticket marked Needs design. */
async function fixture(t: { after(fn: () => Promise<void>): void }) {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-design-run-"));
  const source = path.join(root, "source");
  const env = { ...process.env, GIT_AUTHOR_NAME: "t", GIT_AUTHOR_EMAIL: "t@t", GIT_COMMITTER_NAME: "t", GIT_COMMITTER_EMAIL: "t@t" };
  await run("git", ["init", "-q", "-b", "main", source], { env });
  await writeFile(path.join(source, "README.md"), "# base\n");
  await run("git", ["-C", source, "add", "-A"], { env });
  await run("git", ["-C", source, "commit", "-qm", "base"], { env });

  const db = await openMemoryDb();
  const store = new EventStore(db);
  const repos = new RepoManager(path.join(root, "data"));
  const commands = new CommandService(db, store, repos, {} as AppUpdater);
  commands.attachHub({ wake: () => undefined } as unknown as Parameters<CommandService["attachHub"]>[0]);
  t.after(async () => {
    await commands.preparationSettled();
    await db.close();
    await rm(root, { recursive: true, force: true });
  });

  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Checkout','checkout')`);
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, source_path, default_branch)
     values ('repo_1','proj_1','web',$1,$2,'main')`,
    [repos.mirrorPath("repo_1"), source],
  );
  await db.rows(
    `insert into runtimes (id, name, status, token, capabilities) values ('rt_1','test','online','token',$1::jsonb)`,
    [JSON.stringify({ adapters: ["scripted"] })],
  );
  await db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order, needs_design)
     values ('ptask_feature','proj_1','Redesign checkout','Build the pinned design.','planned',0,true)`,
  );
  const turns = new WorkstreamTurnSource(db, store, commands, repos, "http://127.0.0.1:0");
  return { db, commands, claim: () => turns.claimNext("rt_1", ["scripted"]) };
}

test("a design-gated run without its design stops with the missing-design state, visible in the run inspector", async (t) => {
  const f = await fixture(t);
  const created = await f.commands.execute({
    type: "task.create",
    payload: { projectId: "proj_1", repoId: "repo_1", title: "Redesign checkout", adapter: "scripted" },
  } as any);
  assert.equal(created.ok, true, created.error);
  const { workstreamId, runId } = created.result as { workstreamId: string; runId: string };
  await f.db.rows(`update workstreams set project_task_id = 'ptask_feature' where id = $1`, [workstreamId]);

  // The first claim prepares the mirror; the next one reaches the kick-off.
  await f.claim();
  await f.commands.preparationSettled();
  assert.equal(await f.claim(), null, "no lease is granted to a run without its design");

  const stopped = (await f.db.one<Row>(`select status, error, error_code from runs where id = $1`, [runId]))!;
  assert.equal(stopped.status, "failed");
  assert.equal(stopped.error_code, DESIGN_MISSING);
  assert.match(String(stopped.error), /^Missing design: this ticket is marked Needs design/);
  const leases = await f.db.one<Row>(`select count(*)::int as n from leases where run_id = $1`, [runId]);
  assert.equal(Number(leases?.n), 0);

  const failed = await f.db.one<Row>(
    `select payload from events where workstream_id = $1 and type = 'run.failed' order by seq desc limit 1`,
    [workstreamId],
  );
  const payload = typeof failed?.payload === "string" ? JSON.parse(failed.payload) : failed?.payload;
  assert.match(String(payload?.error), /^Missing design: /, "the chat names the state, not a lease fault");

  const snapshot = await workstreamTaskSnapshot(f.db, workstreamId);
  assert.equal(snapshot.runId, runId);
  assert.equal(snapshot.designMissing, stopped.error, "the inspector reads the named state");
  assert.equal(snapshot.snapshot?.taskId, "ptask_feature", "the ticket the run was given is still recorded");
  assert.equal(snapshot.context, null, "nothing was handed to a harness");
});
