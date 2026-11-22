import assert from "node:assert/strict";
import test from "node:test";
import type { ProjectNoteView, ProjectTaskView } from "@autopilot/contracts";
import { openMemoryDb, seedAccounts } from "../db/testing";
import { PlanningService } from "./planning";
import { EventStore } from "./store";
import { CommandService } from "./commands";
import { createRefinementSession, openRefinementsForNotes } from "./note-refinement";
import { getProjectNoteView, listProjectNoteViews } from "./project-notes";
import { getProjectTaskView } from "./project-tasks";

async function fixture() {
  const db = await seedAccounts(await openMemoryDb());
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
  // Starting a refinement opens a working session. Every later refinement
  // operation runs on that breakout's lease, exactly as the agent would.
  const sessionTokens = new Map<string, string>();
  const sessionLeases = new Map<string, Awaited<ReturnType<typeof service.lease>>>();
  const refine = async (input: any) => {
    if (input?.operation === "start") {
      const result = (await service.tool(token, { tool: "refine", input })).result as any;
      const sessionId = String(result.session.id);
      await service.message(result.breakout.conversationId, {
        text: "Work this refinement session",
        requestId: `refine-${sessionId}`,
      });
      const breakoutLease = (await service.lease("rt", ["codex"]))!;
      assert.equal(breakoutLease.purpose, "breakout");
      sessionTokens.set(sessionId, breakoutLease.tools!.token);
      sessionLeases.set(sessionId, breakoutLease);
      return result;
    }
    const sessionId = String(input?.sessionId ?? "");
    const sessionToken = sessionTokens.get(sessionId);
    if (!sessionToken) throw new Error(`No working-session lease for ${sessionId}`);
    return (await service.tool(sessionToken, { tool: "refine", input })).result as any;
  };
  /** End a leased breakout turn as the worker reports it. */
  const complete = async (granted: Awaited<ReturnType<typeof service.lease>>) => {
    await service.handle("rt", {
      type: "planning.complete", runId: granted!.runId, leaseId: granted!.leaseId, epoch: granted!.epoch, status: "completed", summary: "Done.",
    } as any);
  };
  return { db, store, commands, service, conversation, lease, token, createNote, refine, sessionLeases, complete, close: () => db.close() };
}

const proposal = (noteId: string, title: string, overrides: Record<string, unknown> = {}) => ({
  noteId,
  intent: "create",
  title,
  outcome: `${title} outcome`,
  boundaries: `${title} boundaries`,
  acceptanceCriteria: `${title} acceptance`,
  status: "backlog",
  designDecision: "not_required",
  designReason: `${title} does not need a new design surface`,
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

  const detail = await f.service.detail(started.session.conversationId);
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
  assert.match(task.objective, /## Design decision\n\nNot required/);
  assert.match(task.objective, /does not need a new design surface/);
  assert.equal(task.needsDesign, false);
  assert.equal(task.designTicket, null);
  assert.equal(task.designBlock, null);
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
  const after = await f.service.detail(started.session.conversationId);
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
  const detail = await f.service.detail(started.session.conversationId);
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

  const reloaded = await f.service.detail(started.session.conversationId);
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
  const detail = await f.service.detail(started.session.conversationId);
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


test("a design-needed refinement proposal creates one linked design ticket and blocks engineering until approval", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const note = await f.createNote("Checkout design", "Rework the checkout surface.");
  const started = await f.refine({ operation: "start", noteIds: [note.id] });
  const proposed = await f.refine({
    operation: "propose",
    sessionId: started.session.id,
    proposals: [
      proposal(note.id, "Rework checkout", {
        designDecision: "required",
        designReason: "The checkout flow needs a reviewed screen before implementation.",
      }),
    ],
  });
  const pending = await f.service.detail(started.session.conversationId);
  const action = pending.actions.find((entry) => entry.id === proposed.actionIds[0]);
  assert.equal(action?.action.kind, "refine_note");
  assert.equal((action?.action as any).designDecision, "required");
  assert.match(String((action?.action as any).designReason), /reviewed screen/);

  const applied = await f.service.applyAction(proposed.actionIds[0]);
  assert.equal(applied.ok, true, (applied as { error?: string }).error);
  const feature = (applied.result as any).task as ProjectTaskView;
  assert.equal(feature.needsDesign, true);
  assert.ok(feature.designTicket, "the feature carries its linked design ticket");
  assert.ok(feature.designBlock, "the feature is blocked by the unapproved design");
  assert.match(String(feature.designBlock?.designTaskTitle), /Design: Rework checkout/);
  assert.match(feature.objective, /## Design decision\n\nRequired/);
  assert.match(feature.objective, /reviewed screen/);

  const designRows = await f.db.rows<any>(
    `select id, status, design_for_task_id from project_tasks where kind = 'design'`,
  );
  assert.equal(designRows.length, 1, "exactly one design ticket exists for the feature");
  assert.equal(designRows[0].design_for_task_id, feature.id);
  const review = await f.db.one<any>(
    `select status, stage, pinned_spec_version_id from design_reviews where design_for_task_id = $1`,
    [feature.id],
  );
  assert.equal(review?.status, "in_progress");
  assert.equal(review?.stage, "brief");
  assert.equal(review?.pinned_spec_version_id, null, "the PM never pins or approves design");
  assert.equal(
    Number((await f.db.one<any>(`select count(*)::int as n from design_gate_decisions`))?.n ?? 0),
    0,
  );

  // A repeated approval is idempotent at the proposal boundary and cannot
  // duplicate the design ticket.
  await f.service.applyAction(proposed.actionIds[0]);
  assert.equal(
    Number((await f.db.one<any>(`select count(*)::int as n from project_tasks where kind = 'design'`))?.n ?? 0),
    1,
  );

  // Human design approval unblocks engineering without inventing a new ticket.
  await f.db.rows(
    `update design_reviews set status = 'approved', stage = 'spec' where design_for_task_id = $1`,
    [feature.id],
  );
  const approved = (await getProjectTaskView(f.db, feature.id))!;
  assert.equal(approved.designBlock, null);
  assert.equal(
    Number((await f.db.one<any>(`select count(*)::int as n from project_tasks where kind = 'design'`))?.n ?? 0),
    1,
    "approval reuses the existing design ticket",
  );
});

test("an existing feature that lacks a design pass can be given one by an update proposal", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const note = await f.createNote("Checkout polish", "Polish the checkout flow.");
  const started = await f.refine({ operation: "start", noteIds: [note.id] });
  const created = await f.refine({
    operation: "propose",
    sessionId: started.session.id,
    proposals: [proposal(note.id, "Polish checkout")],
  });
  const applied = await f.service.applyAction(created.actionIds[0]);
  assert.equal(applied.ok, true, (applied as { error?: string }).error);
  const feature = (applied.result as any).task as ProjectTaskView;
  assert.equal(feature.designTicket, null);
  assert.equal(feature.designBlock, null);

  const again = await f.refine({ operation: "start", noteIds: [note.id] });
  const update = await f.refine({
    operation: "propose",
    sessionId: again.session.id,
    proposals: [
      proposal(note.id, "Polish checkout", {
        intent: "update",
        targetTaskId: feature.id,
        designDecision: "required",
        designReason: "The polish changes the visible checkout screen.",
      }),
    ],
  });
  const updated = await f.service.applyAction(update.actionIds[0]);
  assert.equal(updated.ok, true, (updated as { error?: string }).error);
  const refreshed = (updated.result as any).task as ProjectTaskView;
  assert.equal(refreshed.id, feature.id);
  assert.equal(refreshed.needsDesign, true);
  assert.ok(refreshed.designTicket);
  assert.ok(refreshed.designBlock);
  assert.match(refreshed.objective, /## Design decision\n\nRequired/);
  assert.equal(
    Number((await f.db.one<any>(`select count(*)::int as n from project_tasks where kind = 'design'`))?.n ?? 0),
    1,
  );
});

test("an inline session is handed to one working session with its drafts and revisions intact", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const notes = [];
  for (let index = 0; index < 5; index += 1) {
    notes.push(await f.createNote(`Onboarding idea ${index + 1}`, `Rough onboarding thought ${index + 1}.`));
  }

  // A session that predates the working-session door lives in the PM thread.
  // Its drafts and revision history are the shipped records, not a copy.
  const inline = await createRefinementSession(f.db, {
    projectId: "p1",
    conversationId: f.conversation.id,
    noteIds: notes.map((note) => note.id),
  });
  const proposed = (await f.service.tool(f.token, {
    tool: "refine",
    input: {
      operation: "propose",
      sessionId: inline.id,
      proposals: notes.map((note, index) => proposal(note.id, `Onboarding draft ${index + 1}`)),
    },
  })).result as any;
  assert.equal(proposed.actionIds.length, 5);
  const firstAction = proposed.actionIds[0] as string;
  const revised = (await f.service.tool(f.token, {
    tool: "refine",
    input: {
      operation: "revise",
      sessionId: inline.id,
      actionId: firstAction,
      reason: "The user challenged the first-run scope",
      changes: { boundaries: "No product tour in the first release." },
    },
  })).result as any;
  assert.deepEqual(revised.changed, ["boundaries"]);

  // Opening the card's action moves the same session, drafts and history to
  // the one breakout the Notes -> Refine door uses.
  const opened = await f.service.openRefinementSession(f.conversation.id, inline.id);
  assert.equal(opened.session.id, inline.id);
  assert.equal(opened.session.conversationId, opened.breakout.conversationId);
  assert.notEqual(opened.breakout.conversationId, f.conversation.id);

  // The inline card is no longer live; the working session is the only one
  // that holds these notes.
  assert.equal((await f.service.detail(f.conversation.id)).refinements.length, 0);
  const working = await f.service.detail(opened.breakout.conversationId);
  const session = working.refinements.find((item) => item.id === inline.id);
  assert.ok(session);
  assert.equal(session.notes.length, 5);
  assert.equal(
    working.actions.filter((action) => action.action.kind === "refine_note" && action.status === "pending").length,
    5,
  );
  const revisions = session.notes.flatMap((note) => note.proposals.flatMap((draft) => draft.revisions));
  assert.equal(revisions.length, 1);
  assert.match(revisions[0]!.reason, /challenged the first-run scope/);
  assert.equal(
    (await openRefinementsForNotes(f.db, "p1", notes.map((note) => note.id))).length,
    1,
    "the same note never sits in two live sessions",
  );

  // Reopening or starting again is idempotent: the same session, never a
  // duplicate breakout or a second copy of the drafts.
  const again = await f.service.openRefinementSession(f.conversation.id, inline.id);
  assert.equal(again.breakout.conversationId, opened.breakout.conversationId);
  const viaStart = await f.service.startRefinementSession(f.conversation.id, {
    noteIds: notes.map((note) => note.id),
  });
  assert.equal(viaStart.session.id, inline.id);
  assert.equal(viaStart.breakout.conversationId, opened.breakout.conversationId);
  assert.equal(
    Number((await f.db.one<any>(`select count(*)::int as n from note_refinement_sessions`))?.n),
    1,
  );

  // Handing the session over changes nothing that was decided: five drafts
  // are still pending, no ticket was created and no worker started.
  const counts = await f.db.one<any>(
    `select (select count(*)::int as tasks from project_tasks) as tasks,
            (select count(*)::int as runs from runs) as runs,
            (select count(*)::int as workstreams from workstreams) as workstreams,
            (select count(*)::int as designs from design_reviews) as designs`,
  );
  assert.deepEqual(counts, { tasks: 1, runs: 0, workstreams: 0, designs: 0 });
});

test("a refinement session is a breakout the user works through: drafts are revised, split, merged and dropped before any decision", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const noteA = await f.createNote("Onboarding idea", "Make the first run obvious and add a tour.");
  const noteB = await f.createNote("Billing idea", "Show usage on the invoice.");

  const started = await f.service.startRefinementSession(f.conversation.id, { noteIds: [noteA.id, noteB.id] });
  assert.match(started.breakout.title, /^Refine: Onboarding idea \+1 more/);
  assert.equal(started.session.conversationId, started.breakout.conversationId);
  assert.equal(started.session.notes.length, 2);
  // Starting creates nothing: no proposal, no ticket, notes stay raw.
  assert.equal(Number((await f.db.one<any>(`select count(*)::int as n from planning_actions where action->>'kind' = 'refine_note'`))?.n), 0);
  assert.equal((await getProjectNoteView(f.db, "p1", noteA.id))?.status, "raw");
  const pm = await f.service.detail(f.conversation.id);
  assert.equal(pm.refinements.length, 0);
  assert.equal(pm.breakouts[0]?.id, started.breakout.id);
  await assert.rejects(f.service.startRefinementSession(started.breakout.conversationId, {}), /project-manager/);

  await f.service.message(started.breakout.conversationId, { text: "Let's shape the onboarding note", requestId: "b1" });
  const lease = (await f.service.lease("rt", ["codex"]))!;
  assert.equal(lease.purpose, "breakout");
  assert.match(lease.task.objective, new RegExp(started.session.id));
  const refine = async (input: unknown) => (await f.service.tool(lease.tools!.token, { tool: "refine", input })).result as any;
  const sessionId = started.session.id;

  const proposed = await refine({ operation: "propose", sessionId, proposals: [proposal(noteA.id, "Guided onboarding")] });
  const original = proposed.actionIds[0] as string;

  // Revise: the draft changes in place, with the reason and fields recorded.
  const revised = await refine({
    operation: "revise", sessionId, actionId: original, reason: "User asked to keep the tour out of scope",
    changes: { boundaries: "No product tour.", designDecision: "required", designReason: "First-run screens change." },
  });
  assert.deepEqual(revised.changed, ["boundaries", "designDecision", "designReason"]);
  const action = (await f.service.detail(started.breakout.conversationId)).actions.find((a) => a.id === original)!;
  assert.equal(action.status, "pending");
  assert.equal((action.action as any).boundaries, "No product tour.");
  assert.equal((action.action as any).designDecision, "required");
  const draftItem = revised.session.notes.find((n: any) => n.noteId === noteA.id);
  assert.equal(draftItem.proposals[0].revisions[0].kind, "revised");
  assert.match(draftItem.proposals[0].revisions[0].reason, /tour/);
  await assert.rejects(refine({ operation: "revise", sessionId, actionId: original, reason: "Same", changes: { boundaries: "No product tour." } }), /changes nothing/);

  // Split: two drafts, the original is replaced, never silently.
  const split = await refine({
    operation: "split", sessionId, actionId: original, reason: "Tour and first-run copy ship separately",
    drafts: [proposal(noteA.id, "First-run copy"), proposal(noteA.id, "Product tour")].map(({ noteId: _n, intent: _i, ...draft }) => draft),
  });
  assert.equal(split.actionIds.length, 2);
  const detail = await f.service.detail(started.breakout.conversationId);
  assert.equal(detail.actions.find((a) => a.id === original)?.status, "superseded");
  const [first, second] = split.actionIds as string[];

  // Merge: back into one draft; the note link is kept.
  const merged = await refine({
    operation: "merge", sessionId, actionIds: [first, second], reason: "Shipping together after all",
    draft: { title: "Onboarding", outcome: "o", boundaries: "b", acceptanceCriteria: "a", status: "backlog", designDecision: "not_required", designReason: "No new surface." },
  });
  assert.equal(merged.actionIds.length, 1);
  const mergedId = merged.actionIds[0] as string;
  await assert.rejects(refine({ operation: "revise", sessionId, actionId: first, reason: "x", changes: { title: "Late" } }), /superseded/);

  // A draft from the other note cannot be merged with it; drop works and creates nothing.
  const other = (await refine({ operation: "propose", sessionId, proposals: [proposal(noteB.id, "Usage on invoice")] })).actionIds[0] as string;
  await assert.rejects(refine({ operation: "merge", sessionId, actionIds: [mergedId, other], reason: "x", draft: { title: "t", outcome: "o", boundaries: "b", acceptanceCriteria: "a", designDecision: "not_required", designReason: "r" } }), /same note/);
  await refine({ operation: "drop", sessionId, actionId: other, reason: "Not now" });
  assert.equal((await f.service.detail(started.breakout.conversationId)).actions.find((a) => a.id === other)?.status, "superseded");
  assert.equal(Number((await f.db.one<any>(`select count(*)::int as n from project_tasks where id <> 'existing'`))?.n), 0);

  // Nothing applied itself; only an explicit decision creates exactly one ticket, once.
  const decided = await f.service.decideRefinement(started.breakout.conversationId, sessionId, "approve", [mergedId]);
  assert.equal(decided.results[0].ok, true);
  assert.equal(Number((await f.db.one<any>(`select count(*)::int as n from project_tasks where kind = 'feature' and id <> 'existing'`))?.n), 1);
  const again = await f.service.decideRefinement(started.breakout.conversationId, sessionId, "approve").catch(() => null);
  assert.equal(Number((await f.db.one<any>(`select count(*)::int as n from project_tasks where kind = 'feature' and id <> 'existing'`))?.n), 1);
  void again;
  const finalSession = decided.session!;
  const itemA = finalSession.notes.find((n) => n.noteId === noteA.id)!;
  assert.equal(itemA.state, "promoted");
  assert.equal(itemA.producedTickets.length, 1);
});

test("a completed refinement closes its session, and a reply in it reopens it", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const note = await f.createNote("Onboarding idea", "Make the first run feel obvious.");
  const other = await f.createNote("Billing idea", "Show the invoice total up front.");
  const started = await f.refine({ operation: "start", noteIds: [note.id] });
  const sessionId = String(started.session.id);
  const breakoutChat = String(started.breakout.conversationId);
  const state = async () => {
    const detail = await f.service.detail(breakoutChat);
    return { breakout: detail.breakout?.status, session: detail.refinements.find((item) => item.id === sessionId)?.status };
  };
  assert.deepEqual(await state(), { breakout: "open", session: "open" });

  // Completing the refinement closes the session without any user action.
  const proposed = await f.refine({ operation: "propose", sessionId, proposals: [proposal(note.id, "Ship onboarding")] });
  const applied = await f.service.applyAction(proposed.actionIds[0]);
  assert.equal(applied.ok, true, (applied as { error?: string }).error);
  assert.deepEqual(await state(), { breakout: "closed", session: "completed" });
  await f.complete(f.sessionLeases.get(sessionId)!);
  assert.deepEqual(await state(), { breakout: "closed", session: "completed" }, "the turn ending keeps it closed");
  const listed = (await f.service.listBreakouts("p1")).find((item) => item.conversationId === breakoutChat);
  assert.equal(listed?.status, "closed", "the Breakouts list no longer shows it as open work");
  const pmThread = (await f.service.detail(f.conversation.id)).breakouts.find((item) => item.conversationId === breakoutChat);
  assert.equal(pmThread?.status, "closed", "the PM thread's card agrees");

  // A closed session does not block a refinement for notes outside it.
  const second = await f.service.startRefinementSession(f.conversation.id, { noteIds: [other.id] });
  assert.notEqual(second.session.id, sessionId);
  assert.equal(second.breakout.status, "open");

  // Replying reopens it; the turn that answers ends with it closed again
  // when the discussion left the refinement complete.
  await f.service.message(breakoutChat, { text: "One more thought on onboarding", requestId: "reopen-1" });
  assert.deepEqual(await state(), { breakout: "open", session: "open" });
  const reply = (await f.service.lease("rt", ["codex"]))!;
  assert.equal(reply.purpose, "breakout");
  await f.complete(reply);
  assert.deepEqual(await state(), { breakout: "closed", session: "completed" });

  // A reply that leads to a new draft keeps the session open until decided.
  await f.service.message(breakoutChat, { text: "Clarify the onboarding outcome", requestId: "reopen-2" });
  const working = (await f.service.lease("rt", ["codex"]))!;
  const task = (applied.result as any).task as ProjectTaskView;
  const update = (await f.service.tool(working.tools!.token, {
    tool: "refine",
    input: {
      operation: "propose",
      sessionId,
      proposals: [proposal(note.id, "Ship onboarding, clarified", { intent: "update", targetTaskId: task.id })],
    },
  })).result as any;
  await f.complete(working);
  assert.deepEqual(await state(), { breakout: "open", session: "open" });
  const decided = await f.service.applyAction(update.actionIds[0]);
  assert.equal(decided.ok, true, (decided as { error?: string }).error);
  assert.deepEqual(await state(), { breakout: "closed", session: "completed" });
});

test("a reply does not reopen a closed session whose note another open session now holds", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const note = await f.createNote("Promoted idea", "The original outcome.");
  const first = await f.refine({ operation: "start", noteIds: [note.id] });
  const firstChat = String(first.breakout.conversationId);
  const proposed = await f.refine({ operation: "propose", sessionId: first.session.id, proposals: [proposal(note.id, "Original ticket")] });
  assert.equal((await f.service.applyAction(proposed.actionIds[0])).ok, true);
  await f.complete(f.sessionLeases.get(String(first.session.id))!);

  const again = await f.service.startRefinementSession(f.conversation.id, { noteIds: [note.id] });
  assert.notEqual(again.session.id, first.session.id, "the closed session no longer holds the note");
  assert.equal(again.session.status, "open");

  await f.service.message(firstChat, { text: "Anything else?", requestId: "late-reply" });
  const detail = await f.service.detail(firstChat);
  assert.equal(detail.refinements[0]?.status, "completed", "two open sessions never share a note");
  assert.equal(detail.breakout?.status, "closed");
  assert.equal(
    (await openRefinementsForNotes(f.db, "p1", [note.id])).map((session) => session.id).join(),
    again.session.id,
  );
});
