import assert from "node:assert/strict";
import test from "node:test";
import { MAX_PROJECT_NOTE_BODY, type ProjectTaskView } from "@autopilot/contracts";
import { openMemoryDb, seedAccounts } from "../db/testing";
import { CommandService } from "./commands";
import { PlanningService } from "./planning";
import { EventStore } from "./store";
import { getProjectNoteView, listProjectNoteViews } from "./project-notes";

async function fixture() {
  const db = await seedAccounts(await openMemoryDb());
  await db.rows(
    `insert into projects(id,name,slug) values
       ('p1','Onboarding','onboarding'),
       ('p2','Billing','billing'),
       ('p3','Billing Ops','billing-ops'),
       ('p4','Mobile App','mobile-app')`,
  );
  await db.rows(
    `insert into repos(id,project_id,name,mirror_path)
     values('r1','p4','cadence-mobile','/tmp/cadence-mobile')`,
  );
  await db.rows(
    `insert into runtimes(id,name,token,status,capabilities)
     values('rt','Runtime','secret','online',$1::jsonb)`,
    [JSON.stringify({ adapters: ["codex"], models: ["codex/default"] })],
  );
  const store = new EventStore(db);
  const commands = new CommandService(db, store, {} as any, {} as any);
  const service = new PlanningService(
    db,
    store,
    commands,
    "/tmp/autopilot-pm-note-tests",
    "http://localhost",
  );
  const conversation = await service.create("p1");
  await service.message(conversation.id, { text: "Help me plan", requestId: "first" });
  const lease = (await service.lease("rt", ["codex"]))!;
  const token = lease.tools!.token;
  const create = async (input: unknown) =>
    (await service.tool(token, { tool: "note", input })).result as any;
  // Starting a refinement opens a working session; later operations run on
  // that breakout's lease.
  const sessionTokens = new Map<string, string>();
  const refine = async (input: any) => {
    if (input?.operation === "start") {
      const result = (await service.tool(token, { tool: "refine", input })).result as any;
      const sessionId = String(result.session.id);
      await service.message(result.breakout.conversationId, {
        text: "Work this refinement session",
        requestId: `refine-${sessionId}`,
      });
      const breakoutLease = (await service.lease("rt", ["codex"]))!;
      sessionTokens.set(sessionId, breakoutLease.tools!.token);
      return result;
    }
    const sessionId = String(input?.sessionId ?? "");
    const sessionToken = sessionTokens.get(sessionId);
    if (!sessionToken) throw new Error(`No working-session lease for ${sessionId}`);
    return (await service.tool(sessionToken, { tool: "refine", input })).result as any;
  };
  const counts = async () =>
    (await db.one<any>(
      `select (select count(*)::int from project_tasks) as tasks,
              (select count(*)::int from runs) as runs,
              (select count(*)::int from workstreams) as workstreams`,
    ))!;
  return { db, store, commands, service, conversation, token, create, refine, counts, close: () => db.close() };
}

test("a single PM note lands as one raw note in the conversation project with provenance", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const body = "First line\n\n- keep  two spaces and **markdown**\nSecond line.";
  const before = await f.counts();

  const result = await f.create({
    operation: "create",
    requestKey: "single-note",
    notes: [{ body }],
  });

  assert.equal(result.created.length, 1);
  assert.equal(result.failed.length, 0);
  const created = result.created[0];
  assert.equal(created.index, 0);
  assert.equal(created.projectId, "p1");
  assert.equal(created.projectName, "Onboarding");
  assert.equal(created.existed, false);
  assert.equal(created.note.body, body, "note text is preserved verbatim");
  assert.equal(created.note.title, "First line", "an untitled note is titled from its first line");
  assert.equal(created.note.status, "raw");
  assert.equal(created.note.capturedVia, "pm-chat");
  assert.equal(created.note.createdBy, "project-manager");
  assert.match(result.message, /Filed 1 note to Onboarding/);
  assert.match(result.message, new RegExp(created.noteId));
  assert.match(result.message, /First line/);

  const list = await listProjectNoteViews(f.db, "p1");
  assert.deepEqual(list.map((note) => note.id), [created.noteId]);
  const stored = await getProjectNoteView(f.db, "p1", created.noteId);
  assert.equal(stored?.body, body);
  assert.equal(stored?.capturedVia, "pm-chat");

  // Capture only: no ticket, worker or workstream is created.
  assert.deepEqual(await f.counts(), before);
});

test("a batch writes one note per item in order and never merges the batch", async (t) => {
  const f = await fixture();
  t.after(f.close);

  const result = await f.create({
    operation: "create",
    requestKey: "batch-notes",
    notes: [
      { title: "First", body: "One idea." },
      { title: "", body: "Two idea." },
      { title: "Third", body: "Three idea." },
    ],
  });

  assert.equal(result.failed.length, 0);
  assert.equal(result.created.length, 3);
  assert.deepEqual(result.created.map((entry: any) => entry.index), [0, 1, 2]);
  assert.deepEqual(result.created.map((entry: any) => entry.note.title), [
    "First",
    "Two idea.",
    "Third",
  ]);
  assert.deepEqual(result.created.map((entry: any) => entry.note.body), [
    "One idea.",
    "Two idea.",
    "Three idea.",
  ]);
  assert.equal(new Set(result.created.map((entry: any) => entry.noteId)).size, 3);
  assert.equal((await listProjectNoteViews(f.db, "p1")).length, 3);
  assert.match(result.message, /First/);
  assert.match(result.message, /Two idea/);
  assert.match(result.message, /Third/);
  assert.match(result.message, /Filed 3 notes to Onboarding/);
});

test("a partial batch files valid notes and a retry only creates the missing item", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const first = { title: "Valid one", body: "Keep me." };
  const invalid = { title: "", body: "   " };
  const third = { title: "Valid three", body: "Keep me too." };

  const partial = await f.create({
    operation: "create",
    requestKey: "partial-retry",
    notes: [first, invalid, third],
  });
  assert.equal(partial.created.length, 2);
  assert.equal(partial.failed.length, 1);
  assert.equal(partial.failed[0].index, 1);
  assert.equal(partial.failed[0].reason, "invalid");
  assert.match(partial.failed[0].error, /title or some text/);
  assert.match(partial.message, /Could not file 1 note/);
  assert.equal((await listProjectNoteViews(f.db, "p1")).length, 2);
  const firstIds = partial.created.map((entry: any) => entry.noteId);

  // Replaying the identical request is a pure retry: no duplicate notes.
  const replay = await f.create({
    operation: "create",
    requestKey: "partial-retry",
    notes: [first, invalid, third],
  });
  assert.deepEqual(replay.created.map((entry: any) => entry.noteId), firstIds);
  assert.deepEqual(replay.created.map((entry: any) => entry.existed), [true, true]);
  assert.equal(replay.failed.length, 1);
  assert.equal((await listProjectNoteViews(f.db, "p1")).length, 2);

  // Fixing the failed item under the same request key adds exactly one note.
  const retried = await f.create({
    operation: "create",
    requestKey: "partial-retry",
    notes: [first, { title: "Now valid", body: "Finally." }, third],
  });
  assert.equal(retried.created.length, 3);
  assert.deepEqual(retried.created.map((entry: any) => entry.existed), [true, false, true]);
  assert.deepEqual(retried.created.map((entry: any) => entry.note.title), [
    "Valid one",
    "Now valid",
    "Valid three",
  ]);
  assert.equal((await listProjectNoteViews(f.db, "p1")).length, 3);
  assert.equal(
    (await f.db.one<any>(`select count(*)::int as n from project_notes where body='Finally.'`))?.n,
    1,
  );
});

test("destination routing reuses #shorthand, explicit project aliases and asks on ambiguity", async (t) => {
  const f = await fixture();
  t.after(f.close);

  const shorthand = await f.create({
    operation: "create",
    requestKey: "shorthand-note",
    notes: [{ body: "#mobile-app Bottom nav is crowded." }],
  });
  assert.equal(shorthand.failed.length, 0);
  assert.equal(shorthand.created[0].projectId, "p4");
  assert.equal(shorthand.created[0].note.routing?.basis, "shorthand");
  assert.equal(shorthand.created[0].note.routing?.shorthand, "mobile-app");
  assert.match(shorthand.message, /Mobile App/);

  // An exact project name beats the whole-word shorthand tolerance.
  const explicit = await f.create({
    operation: "create",
    requestKey: "explicit-note",
    project: "Billing",
    notes: [{ body: "Invoice reminder for the account team." }],
  });
  assert.equal(explicit.failed.length, 0);
  assert.equal(explicit.created[0].projectId, "p2");
  assert.equal(explicit.created[0].note.routing?.basis, "manual");

  // #billing is ambiguous between Billing and Billing Ops: nothing is filed.
  const ambiguous = await f.create({
    operation: "create",
    requestKey: "ambiguous-note",
    notes: [{ body: "#billing Add a reminder." }],
  });
  assert.equal(ambiguous.created.length, 0);
  assert.equal(ambiguous.failed.length, 1);
  assert.equal(ambiguous.failed[0].reason, "needs_project");
  assert.match(ambiguous.failed[0].error, /more than one project/i);
  assert.deepEqual(
    ambiguous.failed[0].candidates.map((candidate: any) => candidate.projectId).sort(),
    ["p2", "p3"],
  );
  assert.equal((await listProjectNoteViews(f.db, "p2")).length, 1);

  const unknown = await f.create({
    operation: "create",
    requestKey: "unknown-project",
    project: "No Such Project",
    notes: [{ body: "Do not guess." }],
  });
  assert.equal(unknown.created.length, 0);
  assert.equal(unknown.failed[0].reason, "unknown_project");
  assert.match(unknown.failed[0].error, /No project matches/i);
});

test("a PM-created note is selectable and refinable into a ticket by the shipped session", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const body = "Refinable PM note: make the first run obvious.";
  const created = await f.create({
    operation: "create",
    requestKey: "refinable-note",
    notes: [{ title: "Onboarding idea", body }],
  });
  const noteId = created.created[0].noteId;

  const started = await f.refine({
    operation: "start",
    noteIds: [noteId],
    reason: "Refine the PM-captured note",
  });
  assert.equal(started.session.id.length > 0, true);
  assert.equal(started.notes.length, 1);
  assert.equal(started.notes[0].id, noteId);
  assert.equal(started.notes[0].body, body);
  assert.equal(started.notes[0].capturedVia, "pm-chat");
  assert.equal(started.session.notes[0].state, "proposed");

  const proposed = await f.refine({
    operation: "propose",
    sessionId: started.session.id,
    proposals: [
      {
        noteId,
        intent: "create",
        title: "Ship a clearer first run",
        outcome: "New users reach their first note without confusion.",
        boundaries: "Only the first-run path; no onboarding redesign.",
        acceptanceCriteria: "The first-run flow is obvious and covered by a test.",
        status: "backlog",
        designDecision: "not_required",
        designReason: "The first-run copy and routing change needs no new visual design pass.",
      },
    ],
  });
  assert.equal(proposed.actionIds.length, 1);
  assert.equal((await f.counts()).tasks, 0, "the proposal alone creates no ticket");

  const applied = await f.service.applyAction(proposed.actionIds[0]);
  assert.equal(applied.ok, true, (applied as { error?: string }).error);
  const task = (applied.result as any).task as ProjectTaskView;
  assert.equal(task.title, "Ship a clearer first run");
  assert.deepEqual(task.originNote && { id: task.originNote.id, status: task.originNote.status }, {
    id: noteId,
    status: "archived",
  });
  const archived = await getProjectNoteView(f.db, "p1", noteId);
  assert.equal(archived?.status, "archived");
  assert.deepEqual(archived?.producedTickets.map((ticket) => ticket.id), [task.id]);
});

test("a new request key files a separate note even for identical text", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const body = "The same words twice.";

  const first = await f.create({ operation: "create", requestKey: "a", notes: [{ body }] });
  const second = await f.create({ operation: "create", requestKey: "b", notes: [{ body }] });
  assert.notEqual(first.created[0].noteId, second.created[0].noteId);
  assert.equal((await listProjectNoteViews(f.db, "p1")).length, 2);
});

test("a PM note title-only item is accepted and a fully empty item is rejected", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const result = await f.create({
    operation: "create",
    requestKey: "title-only",
    notes: [{ title: "A title with no body", body: "" }],
  });
  assert.equal(result.created.length, 1);
  assert.equal(result.created[0].note.title, "A title with no body");
  assert.equal(result.created[0].note.body, "");

  const empty = await f.create({
    operation: "create",
    requestKey: "empty",
    notes: [{ title: "", body: "" }],
  });
  assert.equal(empty.created.length, 0);
  assert.equal(empty.failed[0].reason, "invalid");
  assert.equal((await listProjectNoteViews(f.db, "p1")).length, 1);

  // An oversized item is reported per item instead of rejecting the batch.
  const oversized = await f.create({
    operation: "create",
    requestKey: "oversized",
    notes: [
      { title: "Fits", body: "A normal note." },
      { title: "", body: "x".repeat(MAX_PROJECT_NOTE_BODY + 1) },
    ],
  });
  assert.equal(oversized.created.length, 1);
  assert.equal(oversized.failed.length, 1);
  assert.equal(oversized.failed[0].reason, "invalid");
  assert.match(oversized.failed[0].error, /at most 30000 characters/);
  assert.equal((await listProjectNoteViews(f.db, "p1")).length, 2);
});
