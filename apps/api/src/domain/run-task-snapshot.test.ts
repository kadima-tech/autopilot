import assert from "node:assert/strict";
import test from "node:test";
import type { RunTaskSnapshot } from "@autopilot/contracts";
import { openMemoryDb } from "../db/testing";
import { captureRunTaskSnapshot, TICKET_BRIEF_MAX_CHARS, ticketBriefPrompt, workstreamTaskSnapshot } from "./run-task-snapshot";

async function fixture(t: test.TestContext) {
  const db = await openMemoryDb();
  t.after(() => db.close());
  await db.exec(`
    insert into projects (id, name, slug) values ('p1','One','one');
    insert into project_tasks (id, project_id, title, objective, status, sort_order)
      values ('ptask_1','p1','Fix login','Users cannot sign in.\n\nSteps: open the page.','backlog',0);
    insert into workstreams (id, project_id, project_task_id, title, objective, status, branch, base_branch)
      values ('ws_1','p1','ptask_1','Fix login','Fix login','running','agent/fix','main'),
             ('ws_plain','p1',null,'Loose','Loose','running','agent/loose','main');
    insert into tasks (id, workstream_id, title, objective, risk, status, requires_approval)
      values ('task_1','ws_1','Fix login','brief','low','queued',false),
             ('task_plain','ws_plain','Loose','brief','low','queued',false);
    insert into runs (id, task_id, workstream_id, attempt, status, adapter)
      values ('run_1','task_1','ws_1',1,'queued','scripted'),
             ('run_plain','task_plain','ws_plain',1,'queued','scripted');
  `);
  return db;
}

const image = { id: "att_1", name: "shot.png", mimeType: "image/png", size: 12, readable: true, reason: null };

test("a run records the ticket as it started, untruncated, and the notice appears only after a content change", async (t) => {
  const db = await fixture(t);
  await captureRunTaskSnapshot(db, { runId: "run_1", projectTaskId: "ptask_1", attachments: [image] });

  const fresh = await workstreamTaskSnapshot(db, "ws_1");
  assert.equal(fresh.snapshot?.title, "Fix login");
  assert.equal(fresh.snapshot?.description, "Users cannot sign in.\n\nSteps: open the page.");
  assert.deepEqual(fresh.snapshot?.attachments, [image]);
  assert.equal(fresh.changed, false);

  // Ordering and status are not content.
  await db.rows(`update project_tasks set status = 'in_progress', sort_order = 5 where id = 'ptask_1'`);
  assert.equal((await workstreamTaskSnapshot(db, "ws_1")).changed, false);

  await db.rows(`update project_tasks set objective = 'Rewritten.' where id = 'ptask_1'`);
  const edited = await workstreamTaskSnapshot(db, "ws_1");
  assert.equal(edited.changed, true);
  assert.equal(edited.snapshot?.description, "Users cannot sign in.\n\nSteps: open the page.");
  assert.equal(edited.current?.id, "ptask_1");
});

test("a re-lease keeps the first capture", async (t) => {
  const db = await fixture(t);
  await captureRunTaskSnapshot(db, { runId: "run_1", projectTaskId: "ptask_1", attachments: [] });
  await db.rows(`update project_tasks set title = 'Renamed' where id = 'ptask_1'`);
  await captureRunTaskSnapshot(db, { runId: "run_1", projectTaskId: "ptask_1", attachments: [] });
  assert.equal((await workstreamTaskSnapshot(db, "ws_1")).snapshot?.title, "Fix login");
});

test("a run with no snapshot reports none rather than the live ticket", async (t) => {
  const db = await fixture(t);
  const older = await workstreamTaskSnapshot(db, "ws_1");
  assert.equal(older.snapshot, null);
  assert.equal(older.changed, false);
  assert.equal(older.taskId, "ptask_1");
  assert.equal(older.current?.title, "Fix login");

  await captureRunTaskSnapshot(db, { runId: "run_plain", projectTaskId: null, attachments: [] });
  const plain = await workstreamTaskSnapshot(db, "ws_plain");
  assert.equal(plain.taskId, null);
  assert.equal(plain.snapshot, null);
});

test("a deleted ticket still shows its snapshot and is flagged as changed", async (t) => {
  const db = await fixture(t);
  await captureRunTaskSnapshot(db, { runId: "run_1", projectTaskId: "ptask_1", attachments: [] });
  await db.rows(`delete from project_tasks where id = 'ptask_1'`);
  const gone = await workstreamTaskSnapshot(db, "ws_1");
  assert.equal(gone.snapshot?.title, "Fix login");
  assert.equal(gone.current, null);
  assert.equal(gone.changed, true);
});

test("a run is briefed with its ticket unless the objective already carries it", () => {
  const ticket: RunTaskSnapshot = {
    taskId: "ptask_1",
    title: "Fix login",
    description: "Users cannot sign in.",
    kind: "feature",
    identifier: "#42",
    url: "https://forge.test/issues/42",
    state: null,
    designSpec: null,
    designTicket: null,
    designFor: null,
    attachments: [],
    fingerprint: "f",
    capturedAt: "2026-01-01T00:00:00.000Z",
  };
  const brief = ticketBriefPrompt(ticket, "Deliver the ticket (#42).");
  assert.match(brief, /## The ticket\nThis run delivers ticket #42 "Fix login" \(https:\/\/forge\.test\/issues\/42\)/);
  assert.match(brief, /Users cannot sign in\.$/);
  assert.equal(ticketBriefPrompt(ticket, "Fix login\n\nUsers cannot sign in."), "");
  assert.equal(ticketBriefPrompt(null, "anything"), "");
  assert.equal(ticketBriefPrompt({ ...ticket, description: "  " }, ""), "");

  const long = ticketBriefPrompt({ ...ticket, description: "x".repeat(TICKET_BRIEF_MAX_CHARS + 50) }, "");
  assert.ok(long.length < TICKET_BRIEF_MAX_CHARS + 400);
  assert.match(long, /cut at 12000 characters; read the rest at https:\/\/forge\.test\/issues\/42/);
});

test("the capture returns what the run is recorded with, the first capture on a retry", async (t) => {
  const db = await fixture(t);
  const first = await captureRunTaskSnapshot(db, { runId: "run_1", projectTaskId: "ptask_1", attachments: [] });
  assert.match(String(first?.description), /Users cannot sign in/);
  await db.rows(`update project_tasks set objective = 'Edited later.' where id = 'ptask_1'`);
  const again = await captureRunTaskSnapshot(db, { runId: "run_1", projectTaskId: "ptask_1", attachments: [] });
  assert.equal(again?.description, first?.description);
  assert.equal(await captureRunTaskSnapshot(db, { runId: "run_1", projectTaskId: null, attachments: [] }), null);
});
