import assert from "node:assert/strict";
import test from "node:test";
import { PGlite } from "@electric-sql/pglite";
import { parseCommand, type ProjectNoteView, type ProjectTaskView } from "@autopilot/contracts";
import type { Db } from "../db";
import { MIGRATIONS, SCHEMA } from "../db/schema";
import { CommandService } from "./commands";
import { EventStore } from "./store";
import {
  getProjectNoteView,
  listProjectNoteViews,
  repairPromotedNotes,
} from "./project-notes";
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
  const store = new EventStore(db);
  const commands = new CommandService(db, store, {} as any, {} as any);
  return { db, store, commands, close: () => db.close() };
}

async function noteCommand(commands: CommandService, type: string, payload: Record<string, unknown>) {
  return commands.execute(parseCommand({ type, payload }));
}

async function createNote(
  commands: CommandService,
  payload: Record<string, unknown> = {},
): Promise<ProjectNoteView> {
  const created = await noteCommand(commands, "projectNote.create", {
    projectId: "p1",
    title: "Onboarding idea",
    body: "Make the first run feel obvious.",
    ...payload,
  });
  assert.equal(created.ok, true, created.error);
  return created.result?.note as ProjectNoteView;
}

async function shapeNote(commands: CommandService, note: ProjectNoteView): Promise<ProjectNoteView> {
  const shaped = await noteCommand(commands, "projectNote.shape", {
    projectId: note.projectId,
    noteId: note.id,
    expectedRevision: note.revision,
  });
  assert.equal(shaped.ok, true, shaped.error);
  return shaped.result?.note as ProjectNoteView;
}

async function promoteNote(
  commands: CommandService,
  note: ProjectNoteView,
  payload: Record<string, unknown> = {},
) {
  return noteCommand(commands, "projectNote.promote", {
    projectId: note.projectId,
    noteId: note.id,
    expectedRevision: note.revision,
    title: "Ship onboarding",
    objective: "New users reach their first note.",
    status: "planned",
    ...payload,
  });
}

test("a note is captured, edited with a revision guard, shaped, archived and restored", async (t) => {
  const fixtureDb = await fixture();
  t.after(fixtureDb.close);
  const { commands, db } = fixtureDb;

  const created = await createNote(commands, { title: "", body: "A raw thought" });
  assert.equal(created.status, "raw");
  assert.equal(created.revision, 1);
  assert.equal(created.excerpt, "A raw thought");

  const blank = await noteCommand(commands, "projectNote.create", {
    projectId: "p1",
    title: "   ",
    body: "\n\t",
  });
  assert.equal(blank.ok, false);
  assert.match(blank.error ?? "", /title or some text/i);

  const updated = await noteCommand(commands, "projectNote.update", {
    projectId: "p1",
    noteId: created.id,
    title: "",
    body: "A raw thought, refined",
    expectedRevision: 1,
  });
  assert.equal(updated.ok, true, updated.error);
  const afterUpdate = updated.result?.note as ProjectNoteView;
  assert.equal(afterUpdate.revision, 2);
  assert.equal(afterUpdate.body, "A raw thought, refined");

  const stale = await noteCommand(commands, "projectNote.update", {
    projectId: "p1",
    noteId: created.id,
    title: "Old window",
    expectedRevision: 1,
  });
  assert.equal(stale.ok, false);
  assert.match(stale.error ?? "", /changed in another window/i);
  assert.equal((await getProjectNoteView(db, "p1", created.id))?.title, "");

  const blockedShape = await noteCommand(commands, "projectNote.shape", {
    projectId: "p1",
    noteId: created.id,
    expectedRevision: 2,
  });
  assert.equal(blockedShape.ok, false);
  assert.match(blockedShape.error ?? "", /title before shaping/i);

  const titled = await noteCommand(commands, "projectNote.update", {
    projectId: "p1",
    noteId: created.id,
    title: "Onboarding idea",
    expectedRevision: 2,
  });
  assert.equal(titled.ok, true, titled.error);
  const shaped = await shapeNote(commands, titled.result?.note as ProjectNoteView);
  assert.equal(shaped.status, "shaping");

  const archived = await noteCommand(commands, "projectNote.archive", {
    projectId: "p1",
    noteId: created.id,
    expectedRevision: shaped.revision,
  });
  assert.equal(archived.ok, true, archived.error);
  const archivedNote = archived.result?.note as ProjectNoteView;
  assert.equal(archivedNote.status, "archived");
  assert.equal(archivedNote.archivedFrom, "shaping");
  assert.deepEqual(await listProjectNoteViews(db, "p1"), []);
  assert.equal((await listProjectNoteViews(db, "p1", { includeArchived: true })).length, 1);
  assert.equal((await listProjectNoteViews(db, "p1", { status: "archived" })).length, 1);

  const restored = await noteCommand(commands, "projectNote.restore", {
    projectId: "p1",
    noteId: created.id,
    expectedRevision: archivedNote.revision,
  });
  assert.equal(restored.ok, true, restored.error);
  const restoredNote = restored.result?.note as ProjectNoteView;
  assert.equal(restoredNote.status, "shaping");
  assert.equal(restoredNote.archivedFrom, null);
});

test("a note must always keep a title or a body and promoted notes are read-only", async (t) => {
  const fixtureDb = await fixture();
  t.after(fixtureDb.close);
  const { commands } = fixtureDb;
  const note = await createNote(commands);

  const cleared = await noteCommand(commands, "projectNote.update", {
    projectId: "p1",
    noteId: note.id,
    title: "",
    body: "",
    expectedRevision: note.revision,
  });
  assert.equal(cleared.ok, false);
  assert.match(cleared.error ?? "", /Keep a title or some text/i);

  const shaped = await shapeNote(commands, note);
  const promoted = await promoteNote(commands, shaped);
  assert.equal(promoted.ok, true, promoted.error);
  const promotedNote = promoted.result?.note as ProjectNoteView;
  assert.equal(promotedNote.status, "archived");
  assert.equal(promotedNote.producedTickets.length, 1);

  for (const [type, payload] of [
    ["projectNote.update", { title: "Changed" }],
    ["projectNote.shape", {}],
    ["projectNote.archive", {}],
  ] as const) {
    const result = await noteCommand(commands, type, {
      projectId: "p1",
      noteId: note.id,
      expectedRevision: promotedNote.revision,
      ...payload,
    });
    assert.equal(result.ok, false, `${type} must reject a promoted note`);
    assert.match(result.error ?? "", /archived|promoted|read-only/i);
  }
});

test("promotion creates exactly one feature ticket and the origin link both ways", async (t) => {
  const fixtureDb = await fixture();
  t.after(fixtureDb.close);
  const { commands, db } = fixtureDb;
  const note = await shapeNote(commands, await createNote(commands));

  const promoted = await promoteNote(commands, note, {
    title: "Ship onboarding",
    objective: "## Outcome\nNew users reach their first note.",
    status: "planned",
  });
  assert.equal(promoted.ok, true, promoted.error);
  const promotedNote = promoted.result?.note as ProjectNoteView;
  const task = promoted.result?.task as ProjectTaskView;

  assert.equal(promotedNote.status, "archived");
  assert.equal(promotedNote.promotedTask?.id, task.id);
  assert.equal(promotedNote.promotedTask?.status, "planned");
  assert.deepEqual(promotedNote.producedTickets.map((ticket) => ticket.id), [task.id]);
  assert.ok(promotedNote.promotedAt);
  assert.equal(task.title, "Ship onboarding");
  assert.equal(task.objective, "## Outcome\nNew users reach their first note.");
  assert.equal(task.status, "planned");
  assert.equal(task.kind, "feature");
  assert.equal(task.needsDesign, false);
  assert.deepEqual(task.originNote, {
    id: note.id,
    title: note.title,
    status: "archived",
  });

  // Promotion records intent only: no worker, run, design work or PM message.
  const counts = await db.one<Record<string, number>>(
    `select
       (select count(*)::int from project_tasks) as tasks,
       (select count(*)::int from workstreams) as workstreams,
       (select count(*)::int from runs) as runs,
       (select count(*)::int from design_reviews) as designs,
       (select count(*)::int from planning_events) as pm_messages`,
  );
  assert.deepEqual(counts, {
    tasks: 1,
    workstreams: 0,
    runs: 0,
    designs: 0,
    pm_messages: 0,
  });

  const duplicate = await promoteNote(commands, promotedNote, { title: "Second ticket" });
  assert.equal(duplicate.ok, false);
  assert.match(duplicate.error ?? "", /already been promoted|changed in another window/i);
  assert.equal((await db.one<{ n: number }>(`select count(*)::int as n from project_tasks`))?.n, 1);
});

test("deleting a promoted ticket returns its note to shaping and clears the link", async (t) => {
  const fixtureDb = await fixture();
  t.after(fixtureDb.close);
  const { commands, db, store } = fixtureDb;
  const note = await shapeNote(commands, await createNote(commands));
  const promoted = await promoteNote(commands, note);
  assert.equal(promoted.ok, true, promoted.error);
  const promotedNote = promoted.result?.note as ProjectNoteView;
  const task = promoted.result?.task as ProjectTaskView;

  const messages: any[] = [];
  store.bus.on("message", (message) => messages.push(message));

  const deleted = await noteCommand(commands, "projectTask.delete", { taskId: task.id });
  assert.equal(deleted.ok, true, deleted.error);
  assert.equal(deleted.result?.revertedNoteId, note.id);
  assert.equal(deleted.result?.noteProjectId, "p1");

  const reverted = await getProjectNoteView(db, "p1", note.id);
  assert.equal(reverted?.status, "shaping");
  assert.equal(reverted?.promotedTask, null);
  assert.equal(reverted?.promotedAt, null);
  assert.ok(reverted!.revision > promotedNote.revision);
  assert.equal(await getProjectTaskView(db, task.id), null);
  assert.ok(messages.some((message) => message.kind === "notes" && message.projectId === "p1"));
  assert.ok(messages.some((message) => message.kind === "board"));
});

test("notes and their ticket links never cross projects", async (t) => {
  const fixtureDb = await fixture();
  t.after(fixtureDb.close);
  const { commands, db } = fixtureDb;
  const note = await shapeNote(commands, await createNote(commands));

  assert.equal(await getProjectNoteView(db, "p2", note.id), null);
  assert.deepEqual(await listProjectNoteViews(db, "p2"), []);
  for (const [type, payload] of [
    ["projectNote.update", { title: "Leaked" }],
    ["projectNote.shape", {}],
    ["projectNote.archive", {}],
    ["projectNote.restore", {}],
  ] as const) {
    const result = await noteCommand(commands, type, {
      projectId: "p2",
      noteId: note.id,
      expectedRevision: note.revision,
      ...payload,
    });
    assert.equal(result.ok, false, `${type} must reject a note from another project`);
    assert.match(result.error ?? "", /Unknown note/i);
  }
  const crossPromote = await noteCommand(commands, "projectNote.promote", {
    projectId: "p2",
    noteId: note.id,
    expectedRevision: note.revision,
    title: "Wrong project",
  });
  assert.equal(crossPromote.ok, false);
  assert.match(crossPromote.error ?? "", /Unknown note/i);
  assert.equal((await getProjectNoteView(db, "p1", note.id))?.status, "shaping");

  const promoted = await promoteNote(commands, note);
  assert.equal(promoted.ok, true, promoted.error);
  const task = promoted.result?.task as ProjectTaskView;
  const moved = await noteCommand(commands, "projectTask.update", {
    taskId: task.id,
    projectId: "p2",
  });
  assert.equal(moved.ok, false);
  assert.match(moved.error ?? "", /stay in the note's project/i);
});

test("search matches the body inside one project and hides archived notes by default", async (t) => {
  const fixtureDb = await fixture();
  t.after(fixtureDb.close);
  const { commands, db } = fixtureDb;
  const visible = await createNote(commands, {
    title: "Alpha",
    body: "A rare phrase is hidden in this body.",
  });
  const archived = await createNote(commands, {
    title: "Beta",
    body: "Archived body still searchable.",
  });
  const archivedResult = await noteCommand(commands, "projectNote.archive", {
    projectId: "p1",
    noteId: archived.id,
    expectedRevision: archived.revision,
  });
  assert.equal(archivedResult.ok, true, archivedResult.error);
  await createNote(commands, {
    projectId: "p2",
    title: "Other project",
    body: "A rare phrase belongs to project two.",
  });

  const found = await listProjectNoteViews(db, "p1", { query: "rare phrase" });
  assert.deepEqual(found.map((item) => item.id), [visible.id]);
  assert.deepEqual(
    (await listProjectNoteViews(db, "p1")).map((item) => item.id),
    [visible.id],
  );
  assert.equal((await listProjectNoteViews(db, "p1", { includeArchived: true })).length, 2);
  assert.equal((await listProjectNoteViews(db, "p1", { status: "archived" }))[0]?.id, archived.id);
});

test("boot repair returns only invalid promoted notes to shaping", async (t) => {
  const fixtureDb = await fixture();
  t.after(fixtureDb.close);
  const { commands, db } = fixtureDb;

  const valid = await shapeNote(commands, await createNote(commands, { title: "Valid" }));
  const promoted = await promoteNote(commands, valid);
  assert.equal(promoted.ok, true, promoted.error);

  await db.rows(
    `insert into project_notes (id, project_id, title, body, status, promoted_at, revision)
     values ('invalid', 'p1', 'Stranded', 'A broken pointer', 'promoted', now(), 4)`,
  );
  assert.equal(await repairPromotedNotes(db), 1);
  const repaired = await getProjectNoteView(db, "p1", "invalid");
  assert.equal(repaired?.status, "shaping");
  assert.equal(repaired?.promotedAt, null);
  assert.equal(repaired?.revision, 5);
  assert.equal((await getProjectNoteView(db, "p1", valid.id))?.status, "archived");
  assert.equal((await getProjectNoteView(db, "p1", valid.id))?.producedTickets.length, 1);
  assert.equal(await repairPromotedNotes(db), 0);
});
