import assert from "node:assert/strict";
import test from "node:test";
import { PGlite } from "@electric-sql/pglite";
import { SCHEMA, MIGRATIONS } from "../db/schema";
import type { Db } from "../db";
import { PlanningService } from "./planning";
import { EventStore } from "./store";
import { CommandService } from "./commands";

/**
 * A project with one PM conversation and one online runtime.
 *
 * The breakout is opened through the same service the route calls, so these
 * tests cover the real creation, lease, tool and return paths rather than a
 * parallel test-only shape.
 */
async function fixture() {
  const client = new PGlite();
  await client.waitReady;
  await client.exec(SCHEMA);
  for (const migration of MIGRATIONS) await client.exec(migration);
  const db: Db = {
    rows: async <T>(sql: string, p: unknown[] = []) => (await client.query<T>(sql, p as any[])).rows,
    one: async <T>(sql: string, p: unknown[] = []) => (await client.query<T>(sql, p as any[])).rows[0] ?? null,
    exec: async sql => { await client.exec(sql); },
    tx: async fn => { await client.exec("BEGIN"); try { const value = await fn(db); await client.exec("COMMIT"); return value; } catch (error) { await client.exec("ROLLBACK"); throw error; } },
    close: () => client.close(),
  };
  await db.rows(`insert into projects(id,name,slug) values('p1','One','one'),('p2','Two','two')`);
  await db.rows(`insert into project_tasks(id,project_id,title) values('task1','p1','First task'),('task2','p2','Other project')`);
  await db.rows(`insert into runtimes(id,name,token,status,capabilities) values('rt','Runtime','secret','online',$1::jsonb)`, [JSON.stringify({ adapters: ["codex"], models: ["codex/default"] })]);
  const store = new EventStore(db);
  const commands = new CommandService(db, store, {} as any, {} as any);
  const service = new PlanningService(db, store, commands, "/tmp/autopilot-breakout-tests", "http://localhost");
  const pm = await service.create("p1");
  return { db, service, conversation: pm, close: () => db.close() };
}

const action = (requestKey: string, input: unknown) => ({ tool: "action", input: { requestKey, reason: "One focused outcome", action: input } });

test("a breakout links from the PM thread and has its own problem-scoped conversation", async t => {
  const f = await fixture();
  t.after(f.close);
  const problem = "Compare the two import approaches and recommend one. Do not split this into implementation tickets.";
  const opened = await f.service.createBreakout("p1", { parentConversationId: f.conversation.id, problem });
  assert.equal(opened.warning, null);
  assert.equal(opened.breakout.title, "Compare the two import approaches and recommend one. Do not split this into imp…");
  assert.equal(opened.breakout.status, "open");

  const pm = await f.service.detail(f.conversation.id);
  assert.equal(pm.breakouts?.length, 1);
  assert.equal(pm.breakouts?.[0]?.id, opened.breakout.id);
  assert.equal(pm.breakouts?.[0]?.parentConversationId, f.conversation.id);
  const link = pm.events.find(event => event.type === "breakout.opened");
  assert.ok(link, "the PM transcript records the link");
  assert.equal(link?.payload.breakoutId, opened.breakout.id);

  const breakout = await f.service.detail(opened.breakout.id);
  assert.equal(breakout.breakout?.parent.id, f.conversation.id);
  assert.equal(breakout.breakout?.problem, problem);
  assert.equal(breakout.events[0]?.type, "user.message");
  assert.equal(breakout.events[0]?.payload.text, problem);
  assert.equal(breakout.conversation.kind, "breakout");
});

test("a breakout lease carries breakout instructions and never nests", async t => {
  const f = await fixture();
  t.after(f.close);
  const opened = await f.service.createBreakout("p1", { parentConversationId: f.conversation.id, problem: "Research the safest migration path." });
  const lease = (await f.service.lease("rt", ["codex"]))!;
  assert.equal(lease.purpose, "breakout");
  assert.match(lease.task.title, /^Breakout:/);
  assert.match(lease.task.objective, /safest migration path/);
  assert.match(lease.task.objective, /Focused breakout problem/);
  assert.match(lease.task.objective, /Current project snapshot/);
  assert.equal(lease.tools?.openChangeUrl, null);

  await assert.rejects(
    f.service.createBreakout("p1", { parentConversationId: opened.breakout.id, problem: "A breakout of a breakout." }),
    /never nest/,
  );
});

test("the breakout tool set is smaller than the PM and proposals never auto-apply", async t => {
  const f = await fixture();
  t.after(f.close);
  const opened = await f.service.createBreakout("p1", { parentConversationId: f.conversation.id, problem: "Investigate checkout failures before proposing work." });
  const lease = (await f.service.lease("rt", ["codex"]))!;
  const token = lease.tools!.token as string;

  await assert.rejects(f.service.tool(token, { tool: "plan", input: { body: "Rewrite the project plan", expectedRevision: 0, summary: "No" } }), /can only read project context/);
  await assert.rejects(f.service.tool(token, { tool: "focus", input: { panel: "board", reason: "Look" } }), /can only read project context/);
  await assert.rejects(f.service.tool(token, { tool: "refine", input: { operation: "start", mode: "unrefined", reason: "Refine" } }), /can only read project context/);
  await assert.rejects(f.service.tool(token, action("delegate", { kind: "delegate", taskId: "task1", objective: "Start work" })), /can only propose a new ticket/);
  await assert.rejects(f.service.tool(token, action("move", { kind: "update_task", taskId: "task1", status: "done" })), /can only propose a new ticket/);

  // Notes are filed as breakout findings in the breakout's own project only.
  const note = await f.service.tool(token, { tool: "note", input: { operation: "create", requestKey: "finding", notes: [{ title: "Import finding", body: "The second approach preserves ordering." }] } });
  const noteId = (note.result as any).created[0].noteId;
  const stored = await f.db.one<any>(`select source_conversation_id,captured_via from project_notes where id=$1`, [noteId]);
  assert.equal(stored.source_conversation_id, opened.breakout.id);
  assert.equal(stored.captured_via, "breakout");
  await assert.rejects(f.service.tool(token, { tool: "note", input: { operation: "create", requestKey: "elsewhere", notes: [{ title: "Wrong project", body: "No" }], projectId: "p2" } }), /own project/);

  // Even under delegate autonomy, a breakout proposal is only a proposal.
  await f.service.saveSettings("p1", { autonomy: "delegate", maxWorkers: 2 });
  const before = (await f.db.one<any>(`select count(*)::int as n from project_tasks where project_id='p1'`))?.n;
  const proposed = await f.service.tool(token, action("ticket", { kind: "create_task", title: "Adopt the ordered import path", objective: "Choose and document the safer import approach." }));
  const actionId = (proposed.result as any).actionId;
  assert.equal((proposed.result as any).status, "pending");
  assert.equal((await f.db.one<any>(`select status from planning_actions where id=$1`, [actionId]))?.status, "pending");
  assert.equal((await f.db.one<any>(`select count(*)::int as n from project_tasks where project_id='p1'`))?.n, before);
  assert.equal((await f.db.one<any>(`select count(*)::int as n from runs`))?.n, 0);
});

test("returning findings links them from the PM thread and keeps approval explicit", async t => {
  const f = await fixture();
  t.after(f.close);
  const opened = await f.service.createBreakout("p1", { parentConversationId: f.conversation.id, problem: "Decide whether the import can be simplified." });
  const lease = (await f.service.lease("rt", ["codex"]))!;
  const token = lease.tools!.token as string;
  const note = await f.service.tool(token, { tool: "note", input: { operation: "create", requestKey: "finding", notes: [{ title: "Import finding", body: "Both paths share the parser." }] } });
  const noteId = (note.result as any).created[0].noteId;
  const first = await f.service.tool(token, action("ticket-one", { kind: "create_task", title: "Simplify the import", objective: "Ship one simpler import path." }));
  const firstId = (first.result as any).actionId;
  const second = await f.service.tool(token, action("ticket-two", { kind: "create_task", title: "Not returned", objective: "This proposal is intentionally left out." }));
  const secondId = (second.result as any).actionId;

  const before = (await f.db.one<any>(`select count(*)::int as n from project_tasks where project_id='p1'`))?.n;
  const returned = await f.service.returnBreakout(opened.breakout.id, {
    summary: "Returning only the one outcome the breakout recommends.",
    noteIds: [noteId],
    actionIds: [firstId],
  });
  assert.equal(returned.ok, true);
  assert.equal(returned.breakout.status, "returned");
  assert.equal((await f.db.one<any>(`select count(*)::int as n from project_tasks where project_id='p1'`))?.n, before);
  assert.equal((await f.db.one<any>(`select count(*)::int as n from runs`))?.n, 0);
  assert.equal((await f.db.one<any>(`select status from planning_actions where id=$1`, [secondId]))?.status, "superseded");

  const pm = await f.service.detail(f.conversation.id);
  assert.equal(pm.breakouts?.[0]?.status, "returned");
  const receipt = pm.events.find(event => event.type === "breakout.returned" && event.payload.breakoutId === opened.breakout.id);
  assert.ok(receipt, "the PM transcript records the returned outcome");
  assert.equal(receipt?.payload.summary, "Returning only the one outcome the breakout recommends.");
  assert.deepEqual(receipt?.payload.noteIds, [noteId]);
  assert.deepEqual(receipt?.payload.actionIds, [firstId]);
  assert.equal(pm.returnedProposals?.length, 1);
  assert.equal(pm.returnedProposals?.[0]?.id, firstId);
  assert.equal(pm.returnedProposals?.[0]?.status, "pending");

  const breakout = await f.service.detail(opened.breakout.id);
  assert.equal(breakout.breakout?.status, "returned");
  assert.equal(breakout.breakout?.summary, "Returning only the one outcome the breakout recommends.");
  assert.equal(breakout.breakoutNotes?.length, 1);
  await assert.rejects(f.service.message(opened.breakout.id, { text: "One more thought", requestId: "after-return" }), /returned/);
  await assert.rejects(f.service.returnBreakout(opened.breakout.id, { summary: "Again", noteIds: [], actionIds: [] }), /already returned/);

  // Approval still happens in the breakout conversation, through the same
  // apply path as every other PM proposal.
  const applied = await f.service.applyAction(firstId);
  assert.equal(applied.ok, true);
  assert.equal((await f.db.one<any>(`select count(*)::int as n from project_tasks where project_id='p1'`))?.n, before + 1);
  assert.equal((await f.db.one<any>(`select count(*)::int as n from runs`))?.n, 0);
});

test("return validates that notes and proposals are this breakout's own findings", async t => {
  const f = await fixture();
  t.after(f.close);
  const opened = await f.service.createBreakout("p1", { parentConversationId: f.conversation.id, problem: "Check the constraints." });
  await f.db.rows(`insert into project_notes(id,project_id,title,body) values('outside','p1','Outside note','Not from this breakout')`);
  await assert.rejects(f.service.returnBreakout(opened.breakout.id, { summary: "Return a note that is not a finding", noteIds: ["outside"], actionIds: [] }), /finding filed by this breakout/);
  await assert.rejects(f.service.returnBreakout(opened.breakout.id, { summary: "Return someone else's proposal", noteIds: [], actionIds: ["missing"] }), /belong to this breakout/);
});
