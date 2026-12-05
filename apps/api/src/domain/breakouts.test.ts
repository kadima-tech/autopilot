import assert from "node:assert/strict";
import test from "node:test";
import { PGlite } from "@electric-sql/pglite";
import { SCHEMA, MIGRATIONS } from "@autopilot/contracts/database";
import type { Db } from "../db";
import { seedAccounts } from "../db/testing";
import { PlanningService, conversationToolRole } from "./planning";
import { EventStore } from "./store";
import { CommandService } from "./commands";

async function fixture() {
  const client = new PGlite();
  await client.waitReady;
  await client.exec(SCHEMA);
  for (const migration of MIGRATIONS) await client.exec(migration);
  const db: Db = {
    rows: async <T>(sql: string, params: unknown[] = []) => (await client.query<T>(sql, params as any[])).rows,
    one: async <T>(sql: string, params: unknown[] = []) => (await client.query<T>(sql, params as any[])).rows[0] ?? null,
    exec: async (sql) => { await client.exec(sql); },
    tx: async (fn) => {
      await client.exec("BEGIN");
      try { const value = await fn(db); await client.exec("COMMIT"); return value; }
      catch (error) { await client.exec("ROLLBACK"); throw error; }
    },
    close: () => client.close(),
  };
  await seedAccounts(db);
  await db.rows(`insert into projects(id,name,slug) values('p1','One','one'),('p2','Two','two')`);
  await db.rows(`insert into project_tasks(id,project_id,title) values('task1','p1','First task')`);
  await db.rows(
    `insert into runtimes(id,name,token,status,capabilities) values('rt','Runtime','secret','online',$1::jsonb)`,
    [JSON.stringify({ adapters: ["codex"], models: ["codex/default"] })],
  );
  const store = new EventStore(db);
  const commands = new CommandService(db, store, {} as any, {} as any);
  const service = new PlanningService(db, store, commands, "/tmp/autopilot-breakout-tests", "http://localhost");
  const pm = await service.create("p1", "Project manager");
  return { db, service, commands, pm, close: () => db.close() };
}

const action = (requestKey: string, input: unknown) => ({
  tool: "action",
  input: { requestKey, reason: "Focused breakout proposal", action: input },
});

test("a breakout opens from a PM thread, links back and cannot nest", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const breakout = await f.service.openBreakout(f.pm.id, {
    title: "Pricing model",
    problem: "Decide how usage pricing should work before the next release.",
  });
  assert.equal(breakout.status, "open");
  assert.equal(breakout.projectId, "p1");
  assert.equal(breakout.parentConversationId, f.pm.id);
  assert.equal(breakout.parentConversationTitle, "Project manager");
  assert.notEqual(breakout.conversationId, f.pm.id);

  const pmDetail = await f.service.detail(f.pm.id);
  assert.equal(pmDetail.conversation.kind, "pm");
  assert.equal(pmDetail.breakouts.length, 1);
  assert.equal(pmDetail.breakouts[0]?.id, breakout.id);
  const opened = pmDetail.events.find((event) => event.type === "breakout.opened");
  assert.equal(opened?.payload.breakoutId, breakout.id);
  assert.equal(opened?.payload.conversationId, breakout.conversationId);
  assert.match(String(opened?.payload.problem), /usage pricing/);

  const detail = await f.service.detail(breakout.conversationId);
  assert.equal(detail.conversation.kind, "breakout");
  assert.equal(detail.breakout?.id, breakout.id);
  assert.equal(detail.breakout?.parentConversationId, f.pm.id);
  assert.equal(detail.events[0]?.type, "breakout.linked");
  assert.match(String(detail.events[0]?.payload.problem), /usage pricing/);

  assert.deepEqual((await f.service.listBreakouts("p1")).map((item) => item.id), [breakout.id]);
  assert.deepEqual(await f.service.listBreakouts("p2"), []);
  await assert.rejects(
    f.service.openBreakout(breakout.conversationId, { title: "Nested", problem: "Not allowed" }),
    /project-manager conversation/,
  );
});

test("a breakout agent gets a focused lease and narrower tools", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const breakout = await f.service.openBreakout(f.pm.id, {
    title: "Onboarding research",
    problem: "Find out why new users abandon onboarding.",
  });
  await f.service.saveSettings("p1", { autonomy: "delegate", maxWorkers: 2 });
  await f.service.message(breakout.conversationId, { text: "Start with the available evidence", requestId: "b1" });
  const lease = (await f.service.lease("rt", ["codex"]))!;
  assert.equal(lease.purpose, "breakout");
  assert.match(lease.task.title, /Breakout: Onboarding research/);
  assert.match(lease.task.objective, /Find out why new users abandon onboarding/);
  assert.match(lease.task.objective, /Pricing|Onboarding research/);
  assert.match(lease.task.message ?? "", /Start with the available evidence/, "the user's message is in the prompt as well as the brief file");
  const token = lease.tools!.token;

  const context = await f.service.tool(token, { tool: "context" });
  assert.equal((context.result as any).breakout.id, breakout.id);
  await f.service.tool(token, { tool: "focus", input: { panel: "board", reason: "Review the board" } });

  await assert.rejects(f.service.tool(token, { tool: "plan", input: { body: "Changed", expectedRevision: 0, summary: "No" } }), /breakout can only capture/);
  await assert.rejects(f.service.tool(token, { tool: "refine", input: { operation: "start" } }), /cannot start one/);
  await assert.rejects(f.service.tool(token, action("delegate", { kind: "delegate", taskId: "task1", objective: "Build it" })), /only propose new tickets/);
  await assert.rejects(f.service.tool(token, action("update", { kind: "update_task", taskId: "task1", title: "Move it" })), /only propose new tickets/);

  const note = await f.service.tool(token, {
    tool: "note",
    input: { operation: "create", requestKey: "findings", notes: [{ title: "Abandonment", body: "First-run setup is too long." }] },
  });
  assert.equal((note.result as any).created.length, 1);
  const noteId = (note.result as any).created[0].noteId as string;
  const long = "First-run setup is too long. ".repeat(40);
  const filed = await f.service.tool(token, {
    tool: "note",
    input: { operation: "create", requestKey: "long", notes: [{ title: "Long", body: long }] },
  });
  const read = await f.service.tool(token, {
    tool: "note",
    input: { operation: "read", noteId: (filed.result as any).created[0].noteId },
  });
  assert.equal((read.result as any).note.body, long, "read returns the whole body, not an excerpt");
  await assert.rejects(f.service.tool(token, { tool: "note", input: { operation: "read", noteId: "nope" } }), /Unknown note/);

  const proposal = await f.service.tool(token, action("ticket", {
    kind: "create_task",
    title: "Shorten first-run setup",
    objective: "New users reach the first meaningful screen without a long setup.",
    status: "backlog",
    designDecision: "required",
    designReason: "The setup flow is a designed surface.",
  }));
  const actionId = (proposal.result as any).actionId as string;
  assert.equal((proposal.result as any).status, "pending", "delegate autonomy still requires explicit approval in a breakout");
  assert.equal((await f.db.one<any>(`select count(*)::int as n from project_tasks where project_id='p1'`))?.n, 1);
  assert.equal((await f.db.one<any>(`select count(*)::int as n from runs`))?.n, 0);

  // The returned proposal is still only pending until the user approves it.
  await f.service.applyAction(actionId);
  // The required design decision also creates its one linked design ticket.
  assert.equal((await f.db.one<any>(`select count(*)::int as n from project_tasks where project_id='p1'`))?.n, 3);
  assert.equal((await f.db.one<any>(`select count(*)::int as n from runs`))?.n, 0);
  assert.ok(noteId);
});

test("returning findings posts a summary to the PM thread and applies nothing", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const breakout = await f.service.openBreakout(f.pm.id, {
    title: "Retention experiment",
    problem: "Choose one retention experiment for the next cycle.",
  });
  await f.service.message(breakout.conversationId, { text: "Work the problem", requestId: "b2" });
  const lease = (await f.service.lease("rt", ["codex"]))!;
  const token = lease.tools!.token;
  const note = await f.service.tool(token, {
    tool: "note",
    input: { operation: "create", requestKey: "retention-findings", notes: [{ body: "Weekly digest is the strongest candidate." }] },
  });
  const noteId = (note.result as any).created[0].noteId as string;
  const proposal = await f.service.tool(token, action("retention-ticket", {
    kind: "create_task",
    title: "Ship weekly digest",
    objective: "Return a weekly digest to active users.",
    status: "backlog",
    designDecision: "not_required",
    designReason: "This is an existing surface with no new interaction.",
  }));
  const actionId = (proposal.result as any).actionId as string;
  assert.equal((await f.service.detail(breakout.conversationId)).breakout?.status, "open");

  const returned = await f.service.returnBreakout(breakout.id, {
    summary: "Decided to test the weekly digest first. One ticket proposal is pending approval.",
    noteIds: [noteId],
    actionIds: [actionId],
  });
  assert.equal(returned.status, "returned");
  assert.match(String(returned.summary), /weekly digest/);
  assert.deepEqual(returned.noteIds, [noteId]);
  assert.deepEqual(returned.actionIds, [actionId]);

  const pmDetail = await f.service.detail(f.pm.id);
  const event = pmDetail.events.filter((item) => item.type === "breakout.returned").at(-1)!;
  assert.match(String(event.payload.summary), /weekly digest/);
  assert.deepEqual(event.payload.noteIds, [noteId]);
  assert.deepEqual(event.payload.actionIds, [actionId]);
  assert.equal(pmDetail.breakouts[0]?.status, "returned");
  assert.equal(pmDetail.breakouts[0]?.summary, returned.summary);

  // Returning only writes the return record: no ticket, no worker, and the
  // proposal is still pending for an explicit approval.
  assert.equal((await f.db.one<any>(`select count(*)::int as n from project_tasks where project_id='p1'`))?.n, 1);
  assert.equal((await f.db.one<any>(`select count(*)::int as n from runs`))?.n, 0);
  assert.equal((await f.db.one<any>(`select status from planning_actions where id=$1`, [actionId]))?.status, "pending");
  await assert.rejects(
    f.service.returnBreakout(breakout.id, { summary: "Again", noteIds: [], actionIds: [] }),
    /already returned/,
  );
  assert.equal((await f.service.listBreakouts("p1"))[0]?.status, "returned");
});

test("a return cannot reference another project's note or another conversation's proposal", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const breakout = await f.service.openBreakout(f.pm.id, { title: "Scoped", problem: "Stay inside the project." });
  const foreignNote = await f.db.one<{ id: string }>(
    `insert into project_notes(id,project_id,title,body) values('foreign','p2','Other','No') returning id`,
  );
  await assert.rejects(
    f.service.returnBreakout(breakout.id, { summary: "Leak", noteIds: [foreignNote!.id], actionIds: [] }),
    /belong to this project/,
  );
  const other = await f.service.create("p1", "Other PM");
  const foreignAction = await f.db.one<{ id: string }>(
    `insert into chat_turns(id,surface,chat_id,conversation_id,request_key,status,adapter,model,finished_at)
     values('t-other','planning',$1,$1,'r','completed','mcp','mcp',now()) returning id`,
    [other.id],
  );
  await f.db.rows(
    `insert into planning_actions(id,conversation_id,turn_id,request_key,action,reason)
     values('a-other',$1,$2,'r',$3::jsonb,'other')`,
    [other.id, foreignAction!.id, JSON.stringify({ kind: "create_task", title: "Other", objective: "", status: "backlog" })],
  );
  await assert.rejects(
    f.service.returnBreakout(breakout.id, { summary: "Leak", noteIds: [], actionIds: ["a-other"] }),
    /from this breakout/,
  );
  assert.equal((await f.service.detail(breakout.conversationId)).breakout?.status, "open");
});

/** A breakout whose first turn is running and has proposed one new ticket. */
async function proposingBreakout(f: Awaited<ReturnType<typeof fixture>>, key: string) {
  const breakout = await f.service.openBreakout(f.pm.id, { title: `Refine ${key}`, problem: "Refine the notes one ticket at a time." });
  await f.service.message(breakout.conversationId, { text: "Start with the first note", requestId: `${key}-start` });
  const lease = (await f.service.lease("rt", ["codex"]))!;
  const proposal = await f.service.tool(lease.tools!.token, action(`${key}-ticket`, {
    kind: "create_task",
    title: `Ticket ${key}`,
    objective: "Deliver the first note's outcome.",
    status: "backlog",
    designDecision: "not_required",
    designReason: "No new screen.",
  }));
  const fence = { runId: lease.runId, leaseId: lease.leaseId, epoch: lease.epoch };
  const complete = (status: "completed" | "failed" | "cancelled" = "completed", which = fence) =>
    f.service.handle("rt", { type: "planning.complete", ...which, status, summary: "Tell me when this draft is ready to approve." });
  return { breakout, lease, fence, complete, actionId: (proposal.result as any).actionId as string };
}

const turnsOf = (f: Awaited<ReturnType<typeof fixture>>, conversationId: string) =>
  f.db.rows<any>(`select id,status,adapter,model,profile_id,data from chat_turns where conversation_id=$1 order by created_at, id`, [conversationId]);

test("approving a breakout proposal after its turn ended continues the breakout once, on the same harness", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const b = await proposingBreakout(f, "after");
  await b.complete();
  assert.equal((await turnsOf(f, b.breakout.conversationId)).length, 1, "the agent waits for the decision");

  await f.service.applyAction(b.actionId);
  const turns = await turnsOf(f, b.breakout.conversationId);
  assert.equal(turns.length, 2, "the approval starts a turn");
  assert.equal(turns[1].status, "queued");
  assert.equal(turns[1].adapter, turns[0].adapter);
  assert.equal(turns[1].model, turns[0].model);
  assert.equal(turns[1].profile_id, turns[0].profile_id);
  const detail = await f.service.detail(b.breakout.conversationId);
  assert.equal(detail.events.filter((event) => event.type === "user.message").length, 1, "no message is put in the user's mouth");

  const next = (await f.service.lease("rt", ["codex"]))!;
  assert.equal(next.runId, turns[1].id);
  assert.match(next.task.objective, /approved your proposal/);
  assert.match(next.task.objective, /action\.result/);
  await f.service.handle("rt", { type: "planning.complete", runId: next.runId, leaseId: next.leaseId, epoch: next.epoch, status: "completed", summary: "Next note." });
  assert.equal((await turnsOf(f, b.breakout.conversationId)).length, 2, "a continuation that saw the approval does not start another");

  // Approving again is a no-op for an applied ticket and starts nothing new.
  await f.service.applyAction(b.actionId);
  assert.equal((await turnsOf(f, b.breakout.conversationId)).length, 2);
});

test("an approval while the breakout turn runs continues once that turn completes", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const b = await proposingBreakout(f, "during");
  await f.service.applyAction(b.actionId);
  assert.equal((await turnsOf(f, b.breakout.conversationId)).length, 1, "the running turn keeps the chat");
  await b.complete();
  const turns = await turnsOf(f, b.breakout.conversationId);
  assert.equal(turns.length, 2, "the approval the running turn never saw starts the next turn");
  assert.equal(turns[1].data.continuation, "approval");
  assert.equal(turns[1].status, "queued");
});

test("a returned breakout, a stopped turn or a dismissal does not continue on its own", async (t) => {
  const f = await fixture();
  t.after(f.close);

  const returned = await proposingBreakout(f, "returned");
  await returned.complete();
  await f.service.returnBreakout(returned.breakout.id, { summary: "Done here.", noteIds: [], actionIds: [returned.actionId] });
  await f.service.applyAction(returned.actionId);
  assert.equal((await turnsOf(f, returned.breakout.conversationId)).length, 1, "a returned breakout stays returned");

  const stopped = await proposingBreakout(f, "stopped");
  await f.service.applyAction(stopped.actionId);
  await stopped.complete("cancelled");
  assert.equal((await turnsOf(f, stopped.breakout.conversationId)).length, 1, "a stopped turn holds, as queued messages do");

  const dismissed = await proposingBreakout(f, "dismissed");
  await dismissed.complete();
  await f.service.dismiss(dismissed.actionId);
  assert.equal((await turnsOf(f, dismissed.breakout.conversationId)).length, 1, "only an approval continues");
});

test("the canvas agent has its own conversation and surface, and each turn resumes its harness session", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const canvas = await f.service.openCanvas("p1", "Design canvas");
  assert.equal(canvas.kind, "canvas");
  assert.equal((await f.service.openCanvas("p1", "Design canvas")).id, canvas.id, "one per project");
  assert.ok(!(await f.service.list("p1")).some((conversation) => conversation.id === canvas.id), "Planning does not list it");
  assert.deepEqual(await f.service.listBreakouts("p1"), [], "it is not a PM breakout");

  await f.service.message(canvas.id, { text: "Show me the settings screen", requestId: "c1" });
  const first = (await f.service.lease("rt", ["codex"]))!;
  assert.equal(first.purpose, "canvas");
  assert.equal(first.chat?.surface, "canvas");
  assert.deepEqual(first.chat?.promptParts, ["role.canvas", "ui.a2ui"]);
  assert.equal(first.chat?.session, "harness-resume");
  assert.ok(!first.chat?.toolGrants.some((grant) => grant.id.startsWith("planning.")), "no planning tools");
  assert.equal(first.resumeSessionId, null);
  assert.match(first.task.objective, /Show me the settings screen/);
  assert.match(first.workspace.path, /canvas/);
  // Its plugin tools (the canvas plugin's capture and apply) are granted to the
  // canvas role only; a call checked as "pm" is refused as revoked.
  const caller = await f.service.turnToolCaller(first.tools?.token ?? "");
  assert.equal(caller?.role, "canvas", "the canvas agent's tool calls are checked under the canvas role");
  assert.equal(caller?.leaseId, first.runId);
  const fence = { runId: first.runId, leaseId: first.leaseId, epoch: first.epoch };
  await f.service.handle("rt", { type: "planning.event", ...fence, event: { type: "session.started", payload: { sessionId: "sess-1", resumable: true } } });
  await f.service.handle("rt", { type: "planning.complete", ...fence, status: "completed", summary: "Rendered it." });

  await f.service.message(canvas.id, { text: "Now propose two directions", requestId: "c2" });
  const second = (await f.service.lease("rt", ["codex"]))!;
  assert.equal(second.resumeSessionId, "sess-1");
  assert.equal(second.workspace.path, first.workspace.path, "the same directory, so the session resumes");
  assert.match(second.task.objective, /Now propose two directions/);
  assert.doesNotMatch(second.task.objective, /settings screen/, "a resumed session already holds the earlier turns");
  assert.match(second.task.message ?? "", /Now propose two directions/, "the message reaches the prompt, not only the context file");
  assert.doesNotMatch(second.task.message ?? "", /settings screen|Rendered it/);
  const detail = await f.service.detail(canvas.id);
  assert.equal(detail.conversation.kind, "canvas");
});

test("a design ticket gets a design sub-agent of its own, told its ticket and brief", async (t) => {
  const f = await fixture();
  t.after(f.close);
  await f.db.rows(`insert into project_tasks (id, project_id, title, kind, status) values ('task_d', 'p1', 'Redesign ticket detail', 'design', 'backlog')`);
  await f.db.rows(`insert into project_tasks (id, project_id, title, kind, status) values ('task_f', 'p1', 'A feature', 'feature', 'backlog')`);
  await f.db.rows(`insert into design_reviews (id, project_id, project_task_id, title, brief, mode) values ('dr1', 'p1', 'task_d', 'Redesign', 'Make the ticket detail calmer.', 'annotated-spec')`);
  const project = await f.service.openCanvas("p1", "Design canvas");
  const ticket = await f.service.openCanvas("p1", "Design: Redesign ticket detail", "task_d");
  assert.notEqual(ticket.id, project.id, "the ticket's agent is not the project's canvas agent");
  assert.equal(ticket.designTaskId, "task_d");
  assert.equal((await f.service.openCanvas("p1", "Design: again", "task_d")).id, ticket.id, "one per ticket");
  assert.equal((await f.service.openCanvas("p1", "Design canvas")).id, project.id, "the project's canvas agent is unchanged");
  await assert.rejects(f.service.openCanvas("p1", "Design", "task_f"), /Design ticket not found/);

  await f.service.message(ticket.id, { text: "Start", requestId: "d1" });
  const lease = (await f.service.lease("rt", ["codex"]))!;
  assert.equal(lease.purpose, "canvas");
  assert.equal(lease.task.title, "Design ticket: Redesign ticket detail");
  assert.match(lease.task.objective, /design sub-agent for design ticket/);
  assert.match(lease.task.objective, /Make the ticket detail calmer/);
  const caller = await f.service.turnToolCaller(lease.tools?.token ?? "");
  assert.equal(caller?.conversationId, ticket.id, "its tool calls name the conversation, so the canvas tools find the ticket");
  const fence = { runId: lease.runId, leaseId: lease.leaseId, epoch: lease.epoch };
  await f.service.handle("rt", { type: "planning.event", ...fence, event: { type: "session.started", payload: { sessionId: "sess-d", resumable: true } } });
  await f.service.handle("rt", { type: "planning.complete", ...fence, status: "completed", summary: "Round 1." });

  // Reset: a fresh conversation replaces it, so the agent starts over from the brief.
  const fresh = await f.service.openCanvas("p1", "Design: Redesign ticket detail", "task_d", true);
  assert.notEqual(fresh.id, ticket.id);
  assert.equal(fresh.designTaskId, "task_d");
  assert.equal((await f.service.openCanvas("p1", "Design: again", "task_d")).id, fresh.id, "still one per ticket");
  assert.equal(await f.service.turnToolCaller(lease.tools?.token ?? ""), null, "the old turn's tools stop working");
  assert.equal((await f.service.openCanvas("p1", "Design canvas")).id, project.id, "the project's canvas agent is untouched");
  await assert.rejects(f.service.openCanvas("p1", "Design canvas", null, true), /Only a design ticket/);
  await f.service.message(fresh.id, { text: "Start again", requestId: "d2" });
  const again = (await f.service.lease("rt", ["codex"]))!;
  assert.equal(again.resumeSessionId, null, "no earlier harness session resumes");
  assert.match(again.task.objective, /Make the ticket detail calmer/, "the brief is kept");
});

test("each conversation kind's tool calls are checked under its own role", () => {
  assert.equal(conversationToolRole("canvas"), "canvas");
  assert.equal(conversationToolRole("breakout"), "breakout");
  assert.equal(conversationToolRole("pm"), "pm");
  assert.equal(conversationToolRole("mcp"), "pm", "MCP conversations are the planning surface");
  assert.equal(conversationToolRole(undefined), "pm");
});
