import assert from "node:assert/strict";
import test from "node:test";
import {
  parseCommand,
  reorderProjectTaskIds,
} from "@autopilot/contracts";
import { openMemoryDb } from "../db/testing";
import { CommandService } from "./commands";
import { mergeColumnOrder } from "./project-tasks";
import { EventStore } from "./store";

test("a dragged card can be placed before, after or at the end of a column", () => {
  const column = ["a", "b", "c"];

  assert.deepEqual(reorderProjectTaskIds(column, "c", "a"), ["c", "a", "b"]);
  assert.deepEqual(reorderProjectTaskIds(column, "a", null, "c"), ["b", "c", "a"]);
  assert.deepEqual(reorderProjectTaskIds(column, "a"), ["b", "c", "a"]);
});

test("reordering does not depend on the card already being in the list", () => {
  // Moving between columns means the card is not in the destination list yet.
  assert.deepEqual(reorderProjectTaskIds(["a", "b"], "moved", "b"), ["a", "moved", "b"]);
});

test("an unknown neighbour appends instead of dropping the card", () => {
  assert.deepEqual(reorderProjectTaskIds(["a", "b"], "moved", "missing"), ["a", "b", "moved"]);
});

test("the projectTask.reorder contract requires a complete destination order", () => {
  const parsed = parseCommand({
    type: "projectTask.reorder",
    payload: { taskId: "ptask_1", status: "in_progress", taskIds: ["ptask_1", "ptask_2"] },
  });

  assert.equal(parsed.type, "projectTask.reorder");
  if (parsed.type !== "projectTask.reorder") return;
  assert.equal(parsed.payload.status, "in_progress");
  assert.deepEqual(parsed.payload.taskIds, ["ptask_1", "ptask_2"]);
});

test("creating a planning task defaults to backlog", () => {
  const parsed = parseCommand({
    type: "projectTask.create",
    payload: { projectId: "proj_1", title: "Ship onboarding" },
  });

  assert.equal(parsed.type, "projectTask.create");
  if (parsed.type !== "projectTask.create") return;
  assert.equal(parsed.payload.status, "backlog");
  assert.equal(parsed.payload.objective, "");
});

test("a worker task can be linked to a planning task", () => {
  const parsed = parseCommand({
    type: "task.create",
    payload: {
      projectId: "proj_1",
      title: "Ship onboarding",
      projectTaskId: "ptask_1",
    },
  });

  assert.equal(parsed.type, "task.create");
  if (parsed.type !== "task.create") return;
  assert.equal(parsed.payload.projectTaskId, "ptask_1");
});

test("an older worker task without a planning link still parses", () => {
  const parsed = parseCommand({
    type: "task.create",
    payload: { projectId: "proj_1", title: "Ship onboarding" },
  });

  assert.equal(parsed.type, "task.create");
  if (parsed.type !== "task.create") return;
  assert.equal(parsed.payload.projectTaskId, undefined);
});

test("unknown board statuses are rejected at the command boundary", () => {
  assert.throws(() =>
    parseCommand({
      type: "projectTask.reorder",
      payload: { taskId: "ptask_1", status: "doing", taskIds: ["ptask_1"] },
    }),
  );
});

test("a Linear integration is project-scoped and defaults to enabled", () => {
  const parsed = parseCommand({
    type: "project.integration.save",
    payload: { projectId: "proj_1", provider: "linear", config: { teamId: "team_1" } },
  });

  assert.equal(parsed.type, "project.integration.save");
  if (parsed.type !== "project.integration.save") return;
  assert.equal(parsed.payload.provider, "linear");
  assert.equal(parsed.payload.enabled, true);
  assert.deepEqual(parsed.payload.config, { teamId: "team_1" });
});

test("a GitHub Issues integration uses the same project-scoped command", () => {
  const parsed = parseCommand({
    type: "project.integration.save",
    payload: {
      projectId: "proj_1",
      provider: "github",
      config: { repository: "acme/web", token: "secret" },
    },
  });

  assert.equal(parsed.type, "project.integration.save");
  if (parsed.type !== "project.integration.save") return;
  assert.equal(parsed.payload.provider, "github");
  assert.equal(parsed.payload.enabled, true);
});

test("integration sync can target one connection or the whole project", () => {
  const one = parseCommand({
    type: "project.integration.sync",
    payload: { projectId: "proj_1", integrationId: "int_1" },
  });
  assert.equal(one.type, "project.integration.sync");
  if (one.type === "project.integration.sync") assert.equal(one.payload.integrationId, "int_1");

  const all = parseCommand({
    type: "project.integration.sync",
    payload: { projectId: "proj_1" },
  });
  assert.equal(all.type, "project.integration.sync");
  if (all.type === "project.integration.sync") assert.equal(all.payload.integrationId, undefined);
});

test("a task can carry a ticket key, number and assignment", () => {
  const parsed = parseCommand({
    type: "projectTask.create",
    payload: {
      projectId: "proj_1",
      title: "Ship onboarding",
      externalSource: "linear",
      externalId: "issue_1",
      externalIdentifier: "ENG-1",
      externalNumber: 1,
      assigneeId: "user_1",
      assigneeName: "Ada",
    },
  });

  assert.equal(parsed.type, "projectTask.create");
  if (parsed.type !== "projectTask.create") return;
  assert.equal(parsed.payload.externalIdentifier, "ENG-1");
  assert.equal(parsed.payload.externalNumber, 1);
  assert.equal(parsed.payload.assigneeId, "user_1");
});

test("assignment can be cleared explicitly", () => {
  const parsed = parseCommand({
    type: "projectTask.assign",
    payload: { taskId: "ptask_1", assigneeId: null, assigneeName: null },
  });

  assert.equal(parsed.type, "projectTask.assign");
  if (parsed.type !== "projectTask.assign") return;
  assert.equal(parsed.payload.assigneeId, null);
});

test("ignoring a ticket defaults to hiding it and is explicitly reversible", () => {
  const hide = parseCommand({
    type: "projectTask.ignore",
    payload: { taskId: "ptask_1" },
  });

  assert.equal(hide.type, "projectTask.ignore");
  if (hide.type !== "projectTask.ignore") return;
  assert.equal(hide.payload.ignored, true);

  const restore = parseCommand({
    type: "projectTask.ignore",
    payload: { taskId: "ptask_1", ignored: false },
  });
  assert.equal(restore.type, "projectTask.ignore");
  if (restore.type !== "projectTask.ignore") return;
  assert.equal(restore.payload.ignored, false);
});

/**
 * A real database is the point here: a board move is only done when the
 * destination column can be read back after the command returns.
 */
async function boardFixture() {
  const db = await openMemoryDb();
  await db.rows(`insert into projects(id,name,slug) values('p1','One','one')`);
  await db.rows(
    `insert into project_tasks(id,project_id,title,status,sort_order) values
      ('a','p1','A','planned',0),
      ('b','p1','B','planned',1),
      ('c','p1','C','in_review',0),
      ('d','p1','D','in_review',1)`,
  );
  const store = new EventStore(db);
  const commands = new CommandService(db, store, {} as any, {} as any);
  return { db, commands, close: () => db.close() };
}

test("a cross-column drag persists the complete destination column", async (t) => {
  const fixture = await boardFixture();
  t.after(fixture.close);

  const result = await fixture.commands.execute(
    parseCommand({
      type: "projectTask.reorder",
      payload: { taskId: "a", status: "in_review", taskIds: ["c", "d", "a"] },
    }),
  );

  assert.equal(result.ok, true);
  const rows = await fixture.db.rows<{ id: string; status: string; sort_order: number }>(
    `select id, status, sort_order from project_tasks where project_id = 'p1' order by status, sort_order`,
  );
  const inReview = rows.filter((row) => row.status === "in_review");
  assert.deepEqual(inReview.map((row) => row.id), ["c", "d", "a"]);
  assert.deepEqual(inReview.map((row) => row.sort_order), [0, 1, 2]);
  assert.equal(rows.find((row) => row.id === "a")?.status, "in_review");
  assert.equal(rows.find((row) => row.id === "b")?.status, "planned");
});

test("a drag marks only the moved card as touched, not its new neighbours", async (t) => {
  const fixture = await boardFixture();
  t.after(fixture.close);
  const old = "2026-01-01T00:00:00.000Z";
  await fixture.db.rows(`update project_tasks set updated_at = $1`, [old]);

  const result = await fixture.commands.execute(
    parseCommand({
      type: "projectTask.reorder",
      payload: { taskId: "a", status: "in_review", taskIds: ["a", "c", "d"] },
    }),
  );

  assert.equal(result.ok, true);
  const rows = await fixture.db.rows<{ id: string; updated_at: string | Date }>(
    `select id, updated_at from project_tasks where project_id = 'p1'`,
  );
  const touched = (id: string) =>
    new Date(rows.find((row) => row.id === id)!.updated_at).toISOString() !== old;
  assert.equal(touched("a"), true);
  assert.equal(touched("c"), false);
  assert.equal(touched("d"), false);
  assert.equal(touched("b"), false);
});

test("a column order merges the cards the client did not know about", () => {
  // d entered the column after the client read it: it keeps its place after c.
  assert.deepEqual(mergeColumnOrder(["c", "d"], ["c", "a"], "a"), ["c", "d", "a"]);
  assert.deepEqual(mergeColumnOrder(["c", "d"], ["a", "c"], "a"), ["a", "c", "d"]);
  // A new first card stays first.
  assert.deepEqual(mergeColumnOrder(["n", "c"], ["c", "a"], "a"), ["n", "c", "a"]);
  // A card that left the column is dropped rather than dragged back.
  assert.deepEqual(mergeColumnOrder(["c"], ["c", "gone", "a"], "a"), ["c", "a"]);
  // The client's own reordering of known cards wins.
  assert.deepEqual(mergeColumnOrder(["c", "d", "a"], ["d", "a", "c"], "a"), ["d", "a", "c"]);
});

test("a drag from a stale board still lands, and keeps every card in its column", async (t) => {
  const fixture = await boardFixture();
  t.after(fixture.close);

  // Another window added d to the destination column and moved b away; this
  // drag never saw either change.
  await fixture.db.rows(`update project_tasks set status = 'done' where id = 'b'`);
  const result = await fixture.commands.execute(
    parseCommand({
      type: "projectTask.reorder",
      payload: { taskId: "a", status: "in_review", taskIds: ["c", "b", "a"] },
    }),
  );

  assert.equal(result.ok, true, result.error);
  assert.deepEqual(result.result?.taskIds, ["c", "d", "a"]);
  const rows = await fixture.db.rows<{ id: string; status: string; sort_order: number }>(
    `select id, status, sort_order from project_tasks where project_id = 'p1' order by status, sort_order`,
  );
  const inReview = rows.filter((row) => row.status === "in_review");
  assert.deepEqual(inReview.map((row) => row.id), ["c", "d", "a"]);
  assert.deepEqual(inReview.map((row) => row.sort_order), [0, 1, 2]);
  assert.equal(rows.find((row) => row.id === "b")?.status, "done", "a stale order never moves another card");
});

test("repeated drags and re-reads settle on the last move", async (t) => {
  const fixture = await boardFixture();
  t.after(fixture.close);
  const move = (taskId: string, status: string, taskIds: string[]) =>
    fixture.commands.execute(parseCommand({ type: "projectTask.reorder", payload: { taskId, status, taskIds } }));
  const column = async (status: string) =>
    (
      await fixture.db.rows<{ id: string }>(
        `select id from project_tasks where status = $1 order by sort_order, created_at`,
        [status],
      )
    ).map((row) => row.id);

  // The same stale snapshot of the board drives every drag, as a client
  // whose reads lag behind its own writes would.
  assert.equal((await move("a", "in_review", ["c", "d", "a"])).ok, true);
  assert.equal((await move("b", "in_review", ["c", "d", "b"])).ok, true);
  assert.equal((await move("a", "planned", ["a"])).ok, true);
  assert.equal((await move("a", "in_review", ["a", "c", "d"])).ok, true);
  assert.deepEqual(await column("in_review"), ["a", "c", "d", "b"]);
  assert.deepEqual(await column("planned"), []);
  assert.deepEqual(await column("in_review"), ["a", "c", "d", "b"], "a re-read returns the settled board");
});

test("ignoring changes only display state and leaves the external ticket intact", async (t) => {
  const fixture = await boardFixture();
  t.after(fixture.close);

  await fixture.db.rows(
    `update project_tasks
        set external_source = 'github', external_id = 'issue_1',
            external_identifier = 'acme/web#1', external_url = 'https://github.com/acme/web/issues/1'
      where id = 'a'`,
  );
  const before = await fixture.db.one<Record<string, any>>(
    `select * from project_tasks where id = 'a'`,
  );
  assert.equal(before?.ignored_at, null);

  const hidden = await fixture.commands.execute(
    parseCommand({ type: "projectTask.ignore", payload: { taskId: "a" } }),
  );
  assert.equal(hidden.ok, true, hidden.error);
  assert.equal((hidden.result as any)?.task?.ignored, true);

  const ignored = await fixture.db.one<Record<string, any>>(
    `select * from project_tasks where id = 'a'`,
  );
  assert.ok(ignored?.ignored_at, "the display flag is durable");
  assert.equal(ignored?.status, before?.status, "ignore is not a status change");
  assert.equal(ignored?.sort_order, before?.sort_order, "ignore keeps the card's place");
  assert.equal(ignored?.external_id, "issue_1");
  assert.equal(ignored?.external_identifier, "acme/web#1");
  assert.equal(ignored?.external_url, "https://github.com/acme/web/issues/1");
  assert.equal(ignored?.updated_at?.toString(), before?.updated_at?.toString());

  const restored = await fixture.commands.execute(
    parseCommand({ type: "projectTask.ignore", payload: { taskId: "a", ignored: false } }),
  );
  assert.equal(restored.ok, true, restored.error);
  assert.equal((restored.result as any)?.task?.ignored, false);
  const restoredRow = await fixture.db.one<Record<string, any>>(
    `select * from project_tasks where id = 'a'`,
  );
  assert.equal(restoredRow?.ignored_at, null);
  assert.equal(restoredRow?.external_identifier, "acme/web#1", "restore keeps the external link");
});

test("an Autopilot-created ticket can never be ignored", async (t) => {
  const fixture = await boardFixture();
  t.after(fixture.close);

  // b is a local card: it has no external_source.
  const result = await fixture.commands.execute(
    parseCommand({ type: "projectTask.ignore", payload: { taskId: "b" } }),
  );

  assert.equal(result.ok, false);
  assert.match(result.error ?? "", /external tracker/i);
  const row = await fixture.db.one<Record<string, any>>(
    `select ignored_at from project_tasks where id = 'b'`,
  );
  assert.equal(row?.ignored_at, null);
});
