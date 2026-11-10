import assert from "node:assert/strict";
import test from "node:test";
import { PGlite } from "@electric-sql/pglite";
import type { ProjectNoteView, ProjectTaskView } from "@autopilot/contracts";
import { SCHEMA, MIGRATIONS } from "../db/schema";
import type { Db } from "../db";
import { PlanningService } from "./planning";
import { EventStore } from "./store";
import { CommandService } from "./commands";
import { getProjectNoteView, listProjectNoteViews } from "./project-notes";
import { getProjectTaskView } from "./project-tasks";

async function fixture() {
  const client = new PGlite();
  await client.waitReady;
  await client.exec(SCHEMA);
  for (const migration of MIGRATIONS) await client.exec(migration);
  const db: Db = {
    rows: async <T>(sql: string, params: unknown[] = []) =>
      (await client.query<T>(sql, params as any[])).rows,
    one: async <T>(sql: string, params: unknown[] = []) =>
      (await client.query<T>(sql, params as any[])).rows[0] ?? null,
    exec: async (sql) => {
      await client.exec(sql);
    },
    tx: async (fn) => {
      await client.exec("BEGIN");
      try {
        const value = await fn(db);
        await client.exec("COMMIT");
        return value;
      } catch (error) {
        await client.exec("ROLLBACK");
        throw error;
      }
    },
    close: () => client.close(),
  };
  await db.rows(`insert into projects(id,name,slug) values('p1','One','one'),('p2','Two','two')`);
  await db.rows(
    `insert into project_tasks(id,project_id,title,objective) values('existing','p1','Existing onboarding work','Onboarding related idea')`,
  );
  await db.rows(
    `insert into runtimes(id,name,token,status,capabilities) values('rt','Runtime','secret','online',$1::jsonb)`,
    [JSON.stringify({ adapters: ["codex"], models: ["codex/default"] })],
  );
  const store = new EventStore(db);
  const commands = new CommandService(db, store, {} as any, {} as any);
  const service = new PlanningService(db, store, commands, "/tmp/autopilot-refine-tests", "http://localhost");
  const conversation = await service.create("p1");
  await service.message(conversation.id, { text: "Help me refine notes", requestId: "first" });
  const lease = (await service.lease("rt", ["codex"]))!;
  const token = lease.tools!.token;
  const createNote = async (title: string, body: string, projectId = "p1") => {
    const result = await commands.execute(
      { type: "projectNote.create", payload: { projectId, title, body } } as any,
      "local-user",
    );
    assert.equal(result.ok, true, result.error);
    return result.result?.note as ProjectNoteView;
  };
  const refine = async (input: unknown) =>
    (await service.tool(token, { tool: "refine", input })).result as any;
  return { db, store, commands, service, conversation, lease, token, createNote, refine, close: () => db.close() };
}

const proposal = (noteId: string, title: string, overrides: Record<string, unknown> = {}) => ({
  noteId,
  intent: "create",
  title,
  outcome: `${title} outcome`,
  boundaries: `${title} boundaries`,
  acceptanceCriteria: `${title} acceptance`,
  status: "backlog",
  ...overrides,
});

test("a single note becomes one pending high-level proposal and only approval creates the ticket", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const note = await f.createNote("Onboarding idea", "Make the first run feel obvious.");

  const started = await f.refine({ operation: "start", noteIds: [note.id], reason: "Refine onboarding" });
  const sessionId = started.session.id;
  assert.equal(started.notes.length, 1);
  assert.match(started.notes[0].body, /first run/);
  assert.equal(started.session.notes[0].state, "proposed");

  await f.service.saveSettings("p1", { autonomy: "delegate", maxWorkers: 2 });
  const proposed = await f.refine({
    operation: "propose",
    sessionId,
    proposals: [proposal(note.id, "Ship onboarding")],
  });
  assert.equal(proposed.actionIds.length, 1);
  const counts = await f.db.one<any>(
    `select (select count(*)::int from project_tasks) as tasks,
            (select count(*)::int from runs) as runs,
            (select count(*)::int from workstreams) as workstreams,
            (select count(*)::int from design_reviews) as designs`,
  );
  assert.deepEqual(counts, { tasks: 1, runs: 0, workstreams: 0, designs: 0 });

  const detail = await f.service.detail(f.conversation.id);
  assert.equal(detail.actions.filter((a) => a.action.kind === "refine_note" && a.status === "pending").length, 1);
  assert.equal(detail.refinements[0]?.notes[0]?.state, "proposed");
  assert.equal(detail.refinements[0]?.notes[0]?.proposals[0]?.status, "pending");

  const applied = await f.service.applyAction(proposed.actionIds[0]);
  assert.equal(applied.ok, true, (applied as { error?: string }).error);
  const task = (applied.result as any).task as ProjectTaskView;
  assert.equal(task.title, "Ship onboarding");
  assert.match(task.objective, /## Outcome\nShip onboarding outcome/);
  assert.match(task.objective, /## Boundaries\nShip onboarding boundaries/);
  assert.match(task.objective, /## Acceptance criteria\nShip onboarding acceptance/);
  assert.doesNotMatch(task.objective, /implementation/i);
  assert.deepEqual(task.originNote && { id: task.originNote.id, status: task.originNote.status }, {
    id: note.id,
    status: "archived",
  });

  const archived = (await getProjectNoteView(f.db, "p1", note.id))!;
  assert.equal(archived.status, "archived");
  assert.ok(archived.promotedAt);
  assert.deepEqual(archived.producedTickets.map((ticket) => ticket.id), [task.id]);
  assert.deepEqual((await listProjectNoteViews(f.db, "p1")).map((item) => item.id), []);
  assert.deepEqual(
    (await listProjectNoteViews(f.db, "p1", { status: "archived" })).map((item) => item.id),
    [note.id],
  );
  const after = await f.service.detail(f.conversation.id);
  assert.equal(after.refinements[0]?.notes[0]?.state, "promoted");
  assert.equal(after.refinements[0]?.notes[0]?.producedTickets.length, 1);
  // A repeated approval is idempotent at the proposal boundary: it never
  // creates a second ticket or a second backlink.
  await f.service.applyAction(proposed.actionIds[0]);
  assert.equal((await f.db.one<any>(`select count(*)::int as n from project_tasks`))?.n, 2);
  assert.equal((await getProjectNoteView(f.db, "p1", note.id))!.producedTickets.length, 1);
});

test("dismissing a note records a reason, creates nothing and stays recoverable", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const note = await f.createNote("Unnecessary idea", "A tangent we do not need.");
  const started = await f.refine({ operation: "start", noteIds: [note.id] });
  const sessionId = started.session.id;
  const proposed = await f.refine({
    operation: "propose",
    sessionId,
    proposals: [proposal(note.id, "Do not build this")],
  });

  const dismissed = await f.refine({
    operation: "dismiss_note",
    sessionId,
    noteId: note.id,
    reason: "Already covered by the onboarding ticket",
  });
  assert.equal(dismissed.note.status, "dismissed");
  assert.equal(dismissed.note.dismissedReason, "Already covered by the onboarding ticket");
  assert.equal(dismissed.session.notes[0]?.state, "dismissed");
  assert.equal(
    dismissed.session.notes[0]?.reason,
    "Already covered by the onboarding ticket",
  );
  assert.equal(
    (await f.db.one<any>(`select status from planning_actions where id=$1`, [proposed.actionIds[0]]))?.status,
    "superseded",
  );
  assert.equal((await f.db.one<any>(`select count(*)::int as n from project_tasks`))?.n, 1);
  assert.deepEqual((await listProjectNoteViews(f.db, "p1")).map((item) => item.id), []);
  assert.deepEqual(
    (await listProjectNoteViews(f.db, "p1", { status: "dismissed" })).map((item) => item.id),
    [note.id],
  );

  const restored = await f.commands.execute({
    type: "projectNote.restore",
    payload: { projectId: "p1", noteId: note.id, expectedRevision: dismissed.note.revision },
  } as any);
  assert.equal(restored.ok, true, restored.error);
  assert.equal((restored.result?.note as ProjectNoteView).status, "raw");
  assert.equal((await getProjectNoteView(f.db, "p1", note.id))?.dismissedAt, null);
  assert.equal(
    (await f.db.one<any>(`select state from note_refinement_items where note_id=$1`, [note.id]))?.state,
    "proposed",
  );
});

test("rejecting a proposal creates nothing and leaves the note untouched", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const note = await f.createNote("Rejected idea", "Maybe not worth it.");
  const started = await f.refine({ operation: "start", noteIds: [note.id] });
  const proposed = await f.refine({
    operation: "propose",
    sessionId: started.session.id,
    proposals: [proposal(note.id, "Not happening")],
  });
  const rejected = await f.refine({
    operation: "decide",
    sessionId: started.session.id,
    decision: "reject",
    actionIds: [proposed.actionIds[0]],
  });
  assert.equal(rejected.results[0]?.ok, true);
  assert.equal((await f.db.one<any>(`select count(*)::int as n from project_tasks`))?.n, 1);
  const unchanged = (await getProjectNoteView(f.db, "p1", note.id))!;
  assert.equal(unchanged.status, "raw");
  assert.equal(unchanged.revision, note.revision);
  assert.deepEqual(unchanged.producedTickets, []);
  const detail = await f.service.detail(f.conversation.id);
  assert.equal(detail.actions.find((a) => a.id === proposed.actionIds[0])?.status, "dismissed");
});

test("bulk approve and bulk reject have the same effect as individual decisions", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const first = await f.createNote("First outcome", "One idea with two outcomes.");
  const second = await f.createNote("Second outcome", "Another note.");
  const started = await f.refine({ operation: "start", noteIds: [first.id, second.id] });
  const proposed = await f.refine({
    operation: "propose",
    sessionId: started.session.id,
    proposals: [
      proposal(first.id, "First ticket"),
      proposal(first.id, "Second ticket"),
      proposal(second.id, "Third ticket"),
    ],
  });
  assert.equal(proposed.actionIds.length, 3);

  const approved = await f.refine({
    operation: "decide",
    sessionId: started.session.id,
    decision: "approve",
    actionIds: proposed.actionIds.slice(0, 2),
  });
  assert.deepEqual(approved.results.map((r: any) => r.ok), [true, true]);
  assert.equal((await f.db.one<any>(`select count(*)::int as n from project_tasks`))?.n, 3);
  const firstLinks = (await getProjectNoteView(f.db, "p1", first.id))!.producedTickets;
  assert.equal(firstLinks.length, 2);
  assert.equal((await getProjectNoteView(f.db, "p1", first.id))!.status, "archived");

  const rejected = await f.refine({
    operation: "decide",
    sessionId: started.session.id,
    decision: "reject",
    actionIds: [proposed.actionIds[2]],
  });
  assert.equal(rejected.results[0]?.ok, true);
  assert.equal((await f.db.one<any>(`select count(*)::int as n from project_tasks`))?.n, 3);
  assert.equal((await getProjectNoteView(f.db, "p1", second.id))!.status, "raw");
  assert.deepEqual((await getProjectNoteView(f.db, "p1", second.id))!.producedTickets, []);

  const reloaded = await f.service.detail(f.conversation.id);
  assert.equal(reloaded.refinements[0]?.notes.find((note) => note.noteId === first.id)?.state, "promoted");
  assert.equal(reloaded.refinements[0]?.notes.find((note) => note.noteId === second.id)?.state, "proposed");
});

test("chat approve-all and reject-all apply to every pending proposal in the session", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const first = await f.createNote("First batch note", "First batch text.");
  const second = await f.createNote("Second batch note", "Second batch text.");
  const started = await f.refine({ operation: "start", noteIds: [first.id, second.id] });
  const proposed = await f.refine({
    operation: "propose",
    sessionId: started.session.id,
    proposals: [proposal(first.id, "First batch ticket"), proposal(second.id, "Second batch ticket")],
  });
  assert.equal(proposed.actionIds.length, 2);
  const approved = await f.refine({
    operation: "decide",
    sessionId: started.session.id,
    decision: "approve",
  });
  assert.deepEqual(approved.results.map((r: any) => r.ok), [true, true]);
  assert.equal((await f.db.one<any>(`select count(*)::int as n from project_tasks`))?.n, 3);

  const third = await f.createNote("Reject-all note", "This one should not become a ticket.");
  const rejectedSession = await f.refine({ operation: "start", noteIds: [third.id] });
  await f.refine({
    operation: "propose",
    sessionId: rejectedSession.session.id,
    proposals: [proposal(third.id, "Rejected batch ticket")],
  });
  const rejected = await f.refine({
    operation: "decide",
    sessionId: rejectedSession.session.id,
    decision: "reject",
  });
  assert.deepEqual(rejected.results.map((r: any) => r.ok), [true]);
  assert.equal((await f.db.one<any>(`select count(*)::int as n from project_tasks`))?.n, 3);
  assert.equal((await getProjectNoteView(f.db, "p1", third.id))!.status, "raw");
});

test("a promoted note can only be re-refined as an update of its linked ticket", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const note = await f.createNote("Promoted idea", "The original outcome.");
  const started = await f.refine({ operation: "start", noteIds: [note.id] });
  const proposed = await f.refine({
    operation: "propose",
    sessionId: started.session.id,
    proposals: [proposal(note.id, "Original ticket")],
  });
  const applied = await f.service.applyAction(proposed.actionIds[0]);
  assert.equal(applied.ok, true, (applied as { error?: string }).error);
  const task = (applied.result as any).task as ProjectTaskView;
  const before = (await f.db.one<any>(`select count(*)::int as n from project_tasks`))?.n;

  const again = await f.refine({ operation: "start", noteIds: [note.id] });
  assert.equal(again.session.notes[0]?.state, "promoted");
  await assert.rejects(
    f.refine({
      operation: "propose",
      sessionId: again.session.id,
      proposals: [proposal(note.id, "Duplicate ticket")],
    }),
    /already promoted.*update|update.*instead/i,
  );
  const update = await f.refine({
    operation: "propose",
    sessionId: again.session.id,
    proposals: [
      proposal(note.id, "Original ticket, clarified", {
        intent: "update",
        targetTaskId: task.id,
        outcome: "A clearer outcome",
      }),
    ],
  });
  const updated = await f.service.applyAction(update.actionIds[0]);
  assert.equal(updated.ok, true, (updated as { error?: string }).error);
  assert.equal((await f.db.one<any>(`select count(*)::int as n from project_tasks`))?.n, before);
  const refreshed = (await getProjectTaskView(f.db, task.id))!;
  assert.equal(refreshed.title, "Original ticket, clarified");
  assert.match(refreshed.objective, /A clearer outcome/);
  const unchangedLinks = (await getProjectNoteView(f.db, "p1", note.id))!.producedTickets;
  assert.equal(unchangedLinks.length, 1);
});

test("refinement reads scoped context, stays in the conversation and rejects cross-project notes", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await f.service.saveSettings("p1", {
    instructions: "Prefer small outcomes and keep the existing onboarding flow.",
    autonomy: "review",
  });
  const note = await f.createNote("Onboarding related idea", "Existing onboarding work should stay small.");
  const other = await f.createNote("Other project", "Not mine", "p2");
  const started = await f.refine({ operation: "start", mode: "unrefined" });
  assert.match(started.conventions, /existing onboarding flow/);
  assert.ok(started.relatedTickets.some((ticket: any) => ticket.id === "existing"));
  assert.ok(started.notes.every((item: any) => item.projectId === "p1"));
  assert.equal(started.session.notes.length, 1, "only unrefined notes in this project are in scope");
  await assert.rejects(f.refine({ operation: "start", noteIds: [other.id] }), /Unknown note/i);

  const loaded = await f.refine({ operation: "context", sessionId: started.session.id });
  assert.equal(loaded.notes[0]?.id, note.id);
  const detail = await f.service.detail(f.conversation.id);
  assert.equal(detail.refinements[0]?.notes[0]?.noteId, note.id);
});

test("the last deleted ticket returns a promoted note to shaping while other links are kept", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const note = await f.createNote("Two outcomes", "This yields two tickets.");
  const started = await f.refine({ operation: "start", noteIds: [note.id] });
  const proposed = await f.refine({
    operation: "propose",
    sessionId: started.session.id,
    proposals: [proposal(note.id, "Outcome one"), proposal(note.id, "Outcome two")],
  });
  const first = await f.service.applyAction(proposed.actionIds[0]);
  const second = await f.service.applyAction(proposed.actionIds[1]);
  assert.equal(first.ok, true, (first as { error?: string }).error);
  assert.equal(second.ok, true, (second as { error?: string }).error);
  const firstTask = (first.result as any).task as ProjectTaskView;
  const secondTask = (second.result as any).task as ProjectTaskView;
  assert.equal((await getProjectNoteView(f.db, "p1", note.id))!.producedTickets.length, 2);

  await f.commands.execute({ type: "projectTask.delete", payload: { taskId: firstTask.id } } as any);
  const stillPromoted = (await getProjectNoteView(f.db, "p1", note.id))!;
  assert.equal(stillPromoted.status, "archived");
  assert.deepEqual(stillPromoted.producedTickets.map((ticket) => ticket.id), [secondTask.id]);

  const deleted = await f.commands.execute({
    type: "projectTask.delete",
    payload: { taskId: secondTask.id },
  } as any);
  assert.equal(deleted.ok, true, (deleted as { error?: string }).error);
  const reverted = (await getProjectNoteView(f.db, "p1", note.id))!;
  assert.equal(reverted.status, "shaping");
  assert.deepEqual(reverted.producedTickets, []);
  assert.equal(reverted.promotedAt, null);
});
