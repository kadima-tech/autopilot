import assert from "node:assert/strict";
import { mkdtemp } from "node:fs/promises";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { pmReportForEvent } from "@autopilot/contracts";
import { configureAttachmentStore } from "./attachments";
import { CommandService } from "./commands";
import { listProjectTaskViews } from "./project-tasks";
import { EventStore } from "./store";
import { openMemoryDb } from "../db/testing";

type Row = Record<string, any>;

const PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";
const OTHER_PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNk+M9QDwADhgGAWjR9awAAAABJRU5ErkJggg==";

/**
 * A run in a repository-backed workstream, with a fake repo manager whose diff
 * reports `changedPaths`. Completion is exercised end to end: images published
 * through the run tool, the `run.completed` record, the PM report built from
 * it and the task view that reads it back.
 */
async function fixture(t: test.TestContext, changedPaths: string[]) {
  configureAttachmentStore(await mkdtemp(path.join(tmpdir(), "autopilot-visual-")));
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.exec(`
    insert into projects (id, name, slug) values ('p1','One','one');
    insert into repos (id, project_id, name, mirror_path) values ('repo_1','p1','web','/tmp/none');
    insert into project_tasks (id, project_id, title, status, sort_order)
      values ('task_1','p1','Restyle checkout','in_progress',0);
    insert into workstreams (id, project_id, project_task_id, repo_id, title, objective, status, branch, base_branch)
      values ('ws_1','p1','task_1','repo_1','Restyle checkout','Restyle checkout','running','agent/restyle','main');
    insert into tasks (id, workstream_id, title, objective, risk, status, requires_approval)
      values ('work_1','ws_1','Restyle checkout','Restyle checkout','low','running',false);
    insert into runs (id, task_id, workstream_id, attempt, status, adapter, model, branch)
      values ('run_1','work_1','ws_1',1,'running','scripted','scripted/deterministic','agent/restyle');
    insert into leases (id, run_id, runtime_id, epoch, expires_at, tool_token, status)
      values ('lease_1','run_1','rt',1,now() + interval '1 hour','token_1','active');
  `);
  const repos = {
    mirrorPath: () => "/tmp/none",
    homePath: () => "/tmp/none-home",
    diff: async () => ({ patch: "", files: changedPaths.length, additions: changedPaths.length, deletions: 0 }),
    diffNames: async () => changedPaths,
    mergeFastForward: async () => undefined,
  };
  const store = new EventStore(db);
  const commands = new CommandService(db, store, repos as any, {} as any);
  const publish = (data: string, caption: string) =>
    commands.attachImage({ token: "token_1", name: `${caption}.png`, mimeType: "image/png", data, caption });
  const complete = async () => {
    await commands.completeRun("run_1", "completed", "Restyled the checkout.", undefined);
    const row = (await db.one<Row>(
      `select seq, payload, created_at from events where run_id = 'run_1' and type = 'run.completed'`,
    ))!;
    const payload = typeof row.payload === "string" ? JSON.parse(row.payload) : row.payload;
    const report = pmReportForEvent(
      { seq: Number(row.seq), type: "run.completed", payload, createdAt: new Date().toISOString() },
      { workstreamId: "ws_1", workstreamTitle: "Restyle checkout", projectTaskId: "task_1" },
    )!;
    const [task] = await listProjectTaskViews(db, ["p1"]);
    return { payload, report, workstream: task!.workstreams[0]! };
  };
  return { db, commands, publish, complete };
}

test("a visual change ends with its screenshot on the report and the task", async (t) => {
  const f = await fixture(t, ["src/components/Checkout.tsx", "src/api/cart.ts"]);
  assert.equal((await f.publish(PNG, "After")).ok, true);

  const { payload, report, workstream } = await f.complete();
  assert.equal(payload.images.length, 1);
  assert.equal(payload.visualEvidence.status, "attached");
  assert.deepEqual(payload.visualEvidence.visualPaths, ["src/components/Checkout.tsx"]);

  assert.deepEqual(report.images.map((image) => image.caption), ["After"]);
  assert.match(report.text, /Visual change: 1 screenshot of the result attached\./);
  assert.equal(report.runId, "run_1");

  assert.deepEqual(workstream.resultImages.map((image) => image.id), [payload.images[0].id]);
  assert.equal(workstream.resultVisualEvidence?.status, "attached");
});

test("the same image published twice in one run is attached once", async (t) => {
  const f = await fixture(t, ["src/styles/app.css"]);
  const first = await f.publish(PNG, "After");
  const again = await f.publish(PNG, "After again");
  const other = await f.publish(OTHER_PNG, "Mobile");
  assert.equal(first.ok && again.ok && other.ok, true);
  assert.equal((again as any).result.duplicate, true);
  assert.equal((again as any).result.url, (first as any).result.url);

  const { payload } = await f.complete();
  assert.deepEqual(payload.images.map((image: Row) => image.caption), ["After", "Mobile"]);
  const stored = await f.db.one<Row>(`select count(*)::int as n from attachments where run_id = 'run_1'`);
  assert.equal(stored?.n, 2);
});

test("a visual change without a screenshot reports the evidence as missing, with the reason, and still completes", async (t) => {
  const f = await fixture(t, ["src/pages/checkout.vue"]);
  const reported = await f.commands.reportImageUnavailable({ token: "token_1", reason: "The app needs a database that is not available here." });
  assert.equal(reported.ok, true);

  const { payload, report, workstream } = await f.complete();
  assert.deepEqual(payload.images, []);
  assert.equal(payload.visualEvidence.status, "missing");
  assert.equal(payload.visualEvidence.captureNote, "The app needs a database that is not available here.");
  assert.match(report.text, /Visual evidence missing: .*\(The app needs a database that is not available here\)\./);
  assert.deepEqual(report.images, []);
  assert.equal(report.kind, "completed");
  assert.equal(workstream.resultVisualEvidence?.status, "missing");
  const run = await f.db.one<Row>(`select status from runs where id = 'run_1'`);
  assert.equal(run?.status, "completed");
});

test("a missing-screenshot report needs a reason and a live run", async (t) => {
  const f = await fixture(t, ["src/App.tsx"]);
  assert.equal((await f.commands.reportImageUnavailable({ token: "token_1", reason: "  " })).ok, false);
  assert.equal((await f.commands.reportImageUnavailable({ token: "wrong", reason: "x" })).ok, false);
});

test("a visual change whose agent said nothing is still reported as missing evidence", async (t) => {
  const f = await fixture(t, ["src/App.tsx"]);
  const { payload, report } = await f.complete();
  assert.equal(payload.visualEvidence.status, "missing");
  assert.equal(payload.visualEvidence.captureNote, "");
  assert.match(report.text, /no screenshot was captured\./);
});

test("a non-visual change attaches nothing and says it was not visual", async (t) => {
  const f = await fixture(t, ["apps/api/src/server.ts", "README.md"]);
  const { payload, report, workstream } = await f.complete();
  assert.deepEqual(payload.images, []);
  assert.equal(payload.visualEvidence.status, "not_visual");
  assert.equal(payload.visualEvidence.visual, false);
  assert.match(report.text, /Not a visual change, so no screenshot was expected\./);
  assert.deepEqual(report.images, []);
  assert.deepEqual(workstream.resultImages, []);
});

test("a run that changed nothing attaches nothing, even if it published an image", async (t) => {
  const f = await fixture(t, []);
  assert.equal((await f.publish(PNG, "Stale")).ok, true);
  const { payload, report, workstream } = await f.complete();
  assert.deepEqual(payload.images, []);
  assert.equal(payload.visualEvidence.status, "no_changes");
  assert.equal(report.terse, true);
  assert.deepEqual(report.images, []);
  assert.deepEqual(workstream.resultImages, []);
});
