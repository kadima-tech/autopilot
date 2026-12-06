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
import { getProjectTaskView } from "./project-tasks";
import { investigationFromRow, investigationPullRequestBlock, prepareInvestigationRun, repeatReportEarlier } from "./repeat-report";
import { RepoManager } from "./repo-manager";
import { EventStore } from "./store";

const run = promisify(execFile);
type Row = Record<string, any>;

/** The parts of a bug report body (`plugins/github/bug-report.ts`) a follow-up carries. */
const FOLLOW_UP = `<!-- autopilot:bug-report v1 -->

### Description

Capture still fails on the canvas.

### Failing call

| | |
|---|---|
| **Symptom** | \`sym_0123456789ab\` |

### Earlier attempts

This symptom was reported before and still fails after these attempts.

- [#573](https://github.com/acme/app/issues/573) Canvas capture fails (closed)
  - Pull requests: [#580](https://github.com/acme/app/pull/580) Fix capture (merged)
- [#583](https://github.com/acme/app/issues/583) Capture fails again (closed)
  - Pull requests: none linked

### Where it happened`;

async function memoryDb(t: { after(fn: () => Promise<void>): void }) {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Autopilot','autopilot')`);
  return db;
}

async function ticket(db: Awaited<ReturnType<typeof openMemoryDb>>, id: string, objective: string, extra: Row = {}) {
  await db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order, kind, external_number, discovery)
     values ($1,'proj_1',$2,$3,$4,0,$5,$6,$7::jsonb)`,
    [id, extra.title ?? id, objective, extra.status ?? "planned", extra.kind ?? "feature", extra.number ?? null, extra.discovery ? JSON.stringify(extra.discovery) : null],
  );
  return (await db.one<Row>(`select * from project_tasks where id = $1`, [id]))!;
}

test("a follow-up bug report repeats the earlier attempts it lists, by number and with known titles", async (t) => {
  const db = await memoryDb(t);
  await ticket(db, "ptask_573", "Capture fails.", { title: "Canvas capture fails", status: "done", number: 573 });
  const followUp = await ticket(db, "ptask_new", FOLLOW_UP);
  assert.deepEqual(await repeatReportEarlier(db, followUp), ["#573 Canvas capture fails", "#583"]);
});

test("a symptom key alone repeats only a ticket that was already claimed fixed", async (t) => {
  const db = await memoryDb(t);
  const report = "Capture fails.\n\n| **Symptom** | `sym_0123456789ab` |";
  const open = await ticket(db, "ptask_open", report, { status: "in_progress" });
  const fresh = await ticket(db, "ptask_new", report);
  assert.equal(await repeatReportEarlier(db, fresh), null, "an open ticket with the same symptom is not an earlier fix");
  await db.rows(`update project_tasks set status = 'done', title = 'Capture fails', external_number = 573 where id = $1`, [open.id]);
  assert.deepEqual(await repeatReportEarlier(db, fresh), ["#573 Capture fails"]);
});

test("ordinary, design and already-implementing tickets run without an investigation", async (t) => {
  const db = await memoryDb(t);
  await ticket(db, "ptask_plain", "Add a dark mode.");
  await ticket(db, "ptask_design", FOLLOW_UP, { kind: "design" });
  await ticket(db, "ptask_legacy", FOLLOW_UP, { discovery: { status: "proceed", updatedAt: "" } });
  for (const id of ["ptask_plain", "ptask_design", "ptask_legacy"]) {
    assert.deepEqual(await prepareInvestigationRun(db, id, "ws_1"), { kind: "none", prompt: "" }, id);
    assert.equal(investigationFromRow((await db.one<Row>(`select * from project_tasks where id = $1`, [id]))!), null, id);
  }
});

async function gitRepo(root: string): Promise<string> {
  const dir = path.join(root, "app");
  const env = { ...process.env, GIT_AUTHOR_NAME: "t", GIT_AUTHOR_EMAIL: "t@t", GIT_COMMITTER_NAME: "t", GIT_COMMITTER_EMAIL: "t@t" };
  await run("git", ["init", "-q", "-b", "main", dir], { env });
  await writeFile(path.join(dir, "README.md"), "# app\n");
  await run("git", ["-C", dir, "add", "-A"], { env });
  await run("git", ["-C", dir, "commit", "-qm", "base"], { env });
  return dir;
}

/** A project whose PM may start work directly, with a follow-up report on the board. */
async function fixture(t: { after(fn: () => Promise<void>): void }) {
  const root = await mkdtemp(path.join(os.tmpdir(), "autopilot-repeat-report-"));
  const db = await openMemoryDb();
  const store = new EventStore(db);
  const repos = new RepoManager(path.join(root, "data"));
  const commands = new CommandService(db, store, repos, {} as AppUpdater);
  commands.attachHub({ wake: () => undefined, releaseWorkspaces: () => undefined } as unknown as Parameters<CommandService["attachHub"]>[0]);
  t.after(async () => {
    await commands.preparationSettled();
    await db.close();
    await rm(root, { recursive: true, force: true });
  });
  await db.rows(`insert into projects (id, name, slug, configuration) values ('proj_1','Autopilot','autopilot',$1::jsonb)`, [
    JSON.stringify({ planning: { autonomy: "delegate" } }),
  ]);
  await db.rows(
    `insert into repos (id, project_id, name, mirror_path, source_path, default_branch, sort_order) values ('repo_1','proj_1','app',$1,$2,'main',0)`,
    [repos.mirrorPath("repo_1"), await gitRepo(root)],
  );
  await db.rows(`insert into runtimes (id, name, status, token, capabilities) values ('rt_1','test','online','token',$1::jsonb)`, [
    JSON.stringify({ adapters: ["scripted"] }),
  ]);
  await db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order, external_number)
     values ('ptask_573','proj_1','Canvas capture fails','Capture fails.','done',0,573)`,
  );
  await db.rows(
    `insert into project_tasks (id, project_id, title, objective, status, sort_order, worker_adapter)
     values ('ptask_1','proj_1','Capture still fails',$1,'planned',1,'scripted')`,
    [FOLLOW_UP],
  );
  const turns = new WorkstreamTurnSource(db, store, commands, repos, "http://127.0.0.1:0");
  const claim = async () => {
    const first = await turns.claimNext("rt_1", ["scripted"]);
    if (first) return first;
    await commands.preparationSettled();
    return turns.claimNext("rt_1", ["scripted"]);
  };
  /** What `autopilot investigate read` records on the run once it has looked. */
  const investigated = (workstreamId: string, runId: string) =>
    store.append(
      workstreamId,
      [{ type: "tool.call", payload: { runId, name: "investigate", args: { op: "read" }, ok: true, output: "no checkout recorded", callId: "call_1", phase: "completed" } }],
      "system",
    );
  return { db, commands, claim, investigated };
}

test("a repeat report's first run investigates, writes why the earlier fixes didn't hold, then hands off to engineering", async (t) => {
  const f = await fixture(t);
  // The PM (or the board) starts the ticket the ordinary way.
  const started = await f.commands.startProjectTask("ptask_1", "planning:conv_1", "planning");
  assert.equal(started.ok, true, started.error);
  assert.match(String((started.result as Row).startMessage), /first run investigates why the earlier fixes didn't hold/);
  const investigationWs = String((started.result as Row).workstreamId);

  const lease = await f.claim();
  assert.ok(lease, "the run is leased");
  assert.ok(lease.chat?.toolGrants.some((grant) => grant.id === "investigate"), "investigate is offered");
  assert.match(lease.task.objective, /## Investigation comes first/);
  assert.match(lease.task.objective, /#573 Canvas capture fails, #583/);
  assert.match(lease.task.objective, /autopilot investigate note --why/);
  assert.doesNotMatch(lease.task.objective, /## Discovery comes first/, "the investigation run is not a fix");
  let view = await getProjectTaskView(f.db, "ptask_1");
  assert.equal(view?.investigation?.status, "investigating");
  assert.equal(view?.investigation?.open, true);
  assert.equal(view?.discovery, null);

  const token = lease.tools!.token;
  const note = (body: Record<string, unknown>) => f.commands.investigateTool({ token, op: "note", body });

  // It must look before it explains.
  const unlooked = await note({ why: "The fix was in the wrong place." });
  assert.equal(unlooked.ok, false);
  assert.match(String(unlooked.error), /Investigate first/);
  const empty = await note({ evidence: ["x"] });
  assert.match(String(empty.error), /Say why the earlier fixes didn't hold/);
  // And it delivers no code (the pull-request tool asks this before anything else).
  const row = (await f.db.one<Row>(`select * from project_tasks where id = 'ptask_1'`))!;
  assert.match(String(investigationPullRequestBlock(row, investigationWs)), /investigation run/);

  await f.investigated(investigationWs, lease.runId);
  const why = "#580 fixed the workbench path, but the canvas caller has no workstream, so no checkout is ever recorded.";
  const recorded = await note({ why, evidence: ["investigate read: control plane shows no recorded checkout"] });
  assert.equal(recorded.ok, true, recorded.error);
  assert.match(String((recorded.result as Row).message), /starts the engineering run/);
  const again = await note({ why });
  assert.match(String(again.error), /already on the ticket/);

  // The ticket shows the note before the engineering run starts.
  view = await getProjectTaskView(f.db, "ptask_1");
  assert.equal(view?.investigation?.status, "recorded");
  assert.equal(view?.investigation?.whyEarlierFixesDidNotHold, why);
  assert.equal(view?.investigation?.open, false);
  assert.match(String(investigationPullRequestBlock((await f.db.one<Row>(`select * from project_tasks where id = 'ptask_1'`))!, investigationWs)), /investigation run/);
  const engineeringBefore = await f.db.one<Row>(
    `select count(*)::int as n from workstreams where project_task_id = 'ptask_1' and id <> $1`,
    [investigationWs],
  );
  assert.equal(Number(engineeringBefore?.n), 0);

  await f.commands.completeRun(lease.runId, "completed", "Investigated.", undefined);

  const closed = (await f.db.one<Row>(`select archived, pr_url from workstreams where id = $1`, [investigationWs]))!;
  assert.equal(closed.archived, true, "the investigation workstream is closed");
  assert.equal(closed.pr_url, null, "and opens no pull request");
  const next = await f.db.one<Row>(`select id from workstreams where project_task_id = 'ptask_1' and archived = false`);
  assert.ok(next, "the engineering run was started");

  const second = await f.claim();
  assert.ok(second);
  assert.equal(second.workstreamId, next.id);
  assert.match(second.task.objective, /## Why the earlier fixes didn't hold \(investigation\)/);
  assert.ok(second.task.objective.includes(why));
  assert.match(second.task.objective, /## Discovery comes first/, "the engineering run starts with discovery as usual");
  assert.doesNotMatch(second.task.objective, /## Investigation comes first/);
});

test("an investigation that cannot reach the failure waits on the user and starts nothing", async (t) => {
  const f = await fixture(t);
  const started = await f.commands.startProjectTask("ptask_1", "user_1", "board");
  const investigationWs = String((started.result as Row).workstreamId);
  const lease = (await f.claim())!;
  const blocked = await f.commands.investigateTool({
    token: lease.tools!.token,
    op: "note",
    body: { missingAccess: "the MacBook where the user saw it is offline" },
  });
  assert.equal(blocked.ok, true, blocked.error);
  const view = await getProjectTaskView(f.db, "ptask_1");
  assert.equal(view?.investigation?.status, "blocked");
  assert.equal(view?.investigation?.label, "Needs you · Missing access to investigate");

  await f.commands.completeRun(lease.runId, "completed", "Blocked.", undefined);
  const count = await f.db.one<Row>(`select count(*)::int as n from workstreams where project_task_id = 'ptask_1'`);
  assert.equal(Number(count?.n), 1, "no engineering run starts");
  assert.equal((await f.db.one<Row>(`select archived from workstreams where id = $1`, [investigationWs]))!.archived, false);
});
