import assert from "node:assert/strict";
import test from "node:test";
import Fastify from "fastify";
import type { ChatRef } from "@autopilot/contracts";
import { registerChatRoutes } from "../../chat-routes";
import { openMemoryDb, seedAccounts } from "../../db/testing";
import { registerPlanningRoutes } from "../../planning-routes";
import { registerRoutes } from "../../routes";
import { CommandService } from "../commands";
import { DesignAgentService } from "../design-agent";
import { PlanningService } from "../planning";
import { EventStore, type StreamMessage } from "../store";
import { createChatEngine, type ChatRuntime } from "./create-engine";
import { ChatError } from "./engine";

type Row = Record<string, any>;

async function fixture(t: { after: (fn: () => Promise<void>) => void }) {
  const db = await seedAccounts(await openMemoryDb());
  await db.exec(`
    insert into projects (id, name, slug) values ('p1', 'One', 'one');
    insert into runtimes (id, name, token, status, capabilities)
      values ('rt', 'Runtime', 'secret', 'online', '{"adapters":["codex","claude","scripted"],"models":["codex/default"]}');
    insert into workstreams (id, project_id, title, branch) values ('ws1', 'p1', 'Work', 'b1');
    insert into tasks (id, workstream_id, title) values ('task0', 'ws1', 'First');
    insert into runs (id, task_id, workstream_id, adapter, status, finished_at) values ('run0', 'task0', 'ws1', 'scripted', 'completed', now());
    insert into design_reviews (id, project_id, title, brief, mode) values ('dr1', 'p1', 'Checkout', 'Brief', 'annotated-spec');
  `);
  const store = new EventStore(db);
  const commands = new CommandService(db, store, {} as any, {} as any);
  const planning = new PlanningService(db, store, commands, "/tmp/autopilot-engine-tests", "http://localhost");
  const design = new DesignAgentService(db, store, "/tmp/autopilot-engine-tests");
  const calls: string[] = [];
  const runtime: ChatRuntime = {
    wake: () => calls.push("wake"),
    cancelPlanningRun: (runId) => calls.push(`cancelPlanningRun:${runId}`),
    cancelTurn: async (surface, turnId) => {
      calls.push(`cancelTurn:${surface}:${turnId}`);
      return design.cancel(turnId);
    },
  };
  const engine = createChatEngine({ db, store, commands, planning, design, runtime });
  const hints: Array<{ surface: string; id: string }> = [];
  store.bus.on("message", (msg: StreamMessage) => {
    if (msg.kind === "chat" && !msg.event) hints.push({ surface: msg.surface, id: msg.id });
  });
  const conversation = await planning.create("p1");
  t.after(() => db.close());
  return { db, store, commands, planning, design, engine, calls, hints, conversation, pm: { surface: "planning", id: conversation.id } as ChatRef };
}

const count = async (db: { one: (sql: string, params?: unknown[]) => Promise<Row | null> }, sql: string, params: unknown[] = []) =>
  Number((await db.one(`select count(*)::int as n from (${sql}) q`, params))?.n ?? 0);

test("a request key makes a retried send return the first result, even when both race", async (t) => {
  const f = await fixture(t);
  const first = await f.engine.send(f.pm, { text: "Plan the week", requestKey: "k1" });
  const again = await f.engine.send(f.pm, { text: "Plan the week", requestKey: "k1" });
  assert.ok(first.turnId);
  assert.deepEqual(again, { ...first, duplicate: true });

  await f.engine.stop(f.pm);
  const [a, b] = await Promise.all([
    f.engine.send(f.pm, { text: "Second", requestKey: "k2" }),
    f.engine.send(f.pm, { text: "Second", requestKey: "k2" }),
  ]);
  assert.equal(a.turnId, b.turnId);
  assert.equal(await count(f.db, `select 1 from chat_turns where conversation_id = $1`, [f.conversation.id]), 2);
  assert.equal(await count(f.db, `select 1 from events where chat_id = $1 and type = 'user.message'`, [f.conversation.id]), 2);
});

test("a key the surface already used before the engine existed returns that turn instead of a busy error", async (t) => {
  const f = await fixture(t);
  const sent = await f.planning.message(f.conversation.id, { text: "Before the upgrade", requestId: "legacy" });
  const retried = await f.engine.send(f.pm, { text: "Before the upgrade", requestKey: "legacy" });
  assert.equal(retried.turnId, sent.turnId);
});

test("a PM message sent during a turn is held as pending; stop holds it and an explicit deliver starts it", async (t) => {
  const f = await fixture(t);
  await f.engine.send(f.pm, { text: "One", requestKey: "a" });
  const queued = await f.engine.send(f.pm, { text: "Two", requestKey: "b" });
  assert.equal(queued.queued, true);
  assert.ok(queued.pendingId);
  const stopped = await f.engine.stop(f.pm);
  assert.equal(stopped.stopped, true);
  assert.ok(f.calls.includes(`cancelPlanningRun:${stopped.turnId}`));
  assert.equal((await f.db.one(`select status from chat_turns where id = $1`, [stopped.turnId]))?.status, "cancelled");
  assert.deepEqual(await f.engine.stop(f.pm), { stopped: false });
  assert.equal((await f.engine.view(f.pm)).pending.length, 1, "a stopped turn holds the queued message");
  await f.engine.deliverPending(f.pm);
  const view = await f.engine.view(f.pm);
  assert.equal(view.pending.length, 0);
  assert.equal(view.turn?.status, "queued");
  assert.ok(f.hints.some((hint) => hint.surface === "planning" && hint.id === f.conversation.id));
  assert.ok(f.calls.includes("wake"));
});

test("workstream: a follow-up starts a run, a busy turn queues the message, interrupt cancels it, stop cancels the run", async (t) => {
  const f = await fixture(t);
  const ref: ChatRef = { surface: "workstream", id: "ws1" };
  const started = await f.engine.send(ref, { text: "Add tests", requestKey: "w1" });
  assert.equal(started.queued, false);
  const run = await f.db.one<Row>(`select id, status from runs where workstream_id = 'ws1' order by created_at desc limit 1`);
  assert.notEqual(run?.id, "run0");
  assert.deepEqual(await f.engine.send(ref, { text: "Add tests", requestKey: "w1" }), { ...started, duplicate: true });
  assert.equal(await count(f.db, `select 1 from runs where workstream_id = 'ws1'`), 2, "the retry did not start another run");

  const queued = await f.engine.send(ref, { text: "Also docs", requestKey: "w2" });
  assert.equal(queued.queued, true);
  assert.equal((await f.engine.view(ref)).pending.map((message) => message.text).join(), "Also docs", "the queued message waits above the composer");
  assert.equal(await count(f.db, `select 1 from events where workstream_id = 'ws1' and type = 'user.message' and payload->>'text' = 'Also docs'`), 0, "and is not in the transcript yet");
  const interrupted = await f.engine.send(ref, { text: "Now", requestKey: "w3", interrupt: true });
  assert.equal(interrupted.queued, false, "a steer goes out as soon as the run it stopped is gone");
  assert.equal((await f.db.one(`select status from runs where id = $1`, [run!.id]))?.status, "cancelled");
  assert.equal(await count(f.db, `select 1 from events where workstream_id = 'ws1' and type = 'user.message' and payload->>'text' = 'Now'`), 1);
  assert.deepEqual((await f.engine.view(ref)).pending.map((message) => message.text), ["Also docs"], "the queued message still waits");

  const view = await f.engine.view(ref);
  assert.equal(view.spec.surface, "workstream");
  assert.notEqual(view.turn?.id, run!.id, "the steer started the next run");
  assert.ok(view.entries.some((entry) => entry.text === "Add tests"));

  await assert.rejects(f.engine.send(ref, { text: "x", requestKey: "w4", adapter: "codex" }), /keeps its harness/);
  await assert.rejects(f.engine.send({ surface: "workstream", id: "missing" }, { text: "x", requestKey: "w5" }), (err: unknown) => err instanceof ChatError && err.status === 404);
});

test("workstream stop cancels the active run and records why", async (t) => {
  const f = await fixture(t);
  const ref: ChatRef = { surface: "workstream", id: "ws1" };
  await f.engine.send(ref, { text: "Go", requestKey: "s1" });
  const stopped = await f.engine.stop(ref);
  assert.equal((await f.db.one(`select status from runs where id = $1`, [stopped.turnId]))?.status, "cancelled");
  assert.equal(await count(f.db, `select 1 from events where run_id = $1 and type = 'run.cancelled'`, [stopped.turnId]), 1);
});

test("design: a busy review refuses a reply, stop cancels the stage without blocking the review, and decisions are validated", async (t) => {
  const f = await fixture(t);
  const ref: ChatRef = { surface: "design", id: "dr1" };
  await f.db.rows(
    `insert into chat_turns (id, surface, chat_id, review_id, adapter, data) values ('d1', 'design', 'dr1', 'dr1', 'claude', '{"stage":"brief","request":{}}'::jsonb)`,
  );
  await assert.rejects(f.engine.send(ref, { text: "Make it blue", requestKey: "d" }), /Wait for the design agent to finish/);
  const stopped = await f.engine.stop(ref);
  assert.equal(stopped.turnId, "d1");
  assert.ok(f.calls.includes("cancelTurn:design:d1"));
  assert.equal((await f.db.one(`select status from chat_turns where id = 'd1'`))?.status, "cancelled");
  assert.notEqual((await f.db.one(`select status from design_reviews where id = 'dr1'`))?.status, "blocked");

  await assert.rejects(f.engine.decide(ref, { widget: "design.gate", targetId: "nope", decision: "approved" }), /not found/);
  // A design run's tool approvals are decided here, but only this review's.
  await assert.rejects(f.engine.decide(ref, { widget: "approval", targetId: "x", decision: "approved" }), /Approval not found in this design/);
  await assert.rejects(f.engine.send(ref, { text: "x", requestKey: "img", attachments: [{}] }), /not a supported image type/);
  const view = await f.engine.view(ref);
  assert.equal(view.turn?.status, "cancelled");
  assert.equal(view.spec.output?.file, "design-artifact.json");
});

test("decide: workstream approvals and PM actions go through their existing paths and stay scoped to the chat", async (t) => {
  const f = await fixture(t);
  await f.db.rows(`insert into approvals (id, workstream_id, action, status) values ('ap1', 'ws1', 'pr.open', 'pending')`);
  const ws: ChatRef = { surface: "workstream", id: "ws1" };
  await assert.rejects(f.engine.decide({ surface: "workstream", id: "ws1" }, { widget: "approval", targetId: "ap1", decision: "maybe" }), /approved or denied/);
  await f.engine.decide(ws, { widget: "approval", targetId: "ap1", decision: "approved", note: "ok" });
  assert.equal((await f.db.one(`select status from approvals where id = 'ap1'`))?.status, "approved");

  await f.db.rows(
    `insert into planning_actions (id, conversation_id, turn_id, request_key, action, reason) values ('pa1', $1, 'none', 'r', $2::jsonb, 'why')`,
    [f.conversation.id, JSON.stringify({ kind: "create_task", title: "New", objective: "", status: "backlog" })],
  );
  const other = await f.planning.create("p1", "Other");
  await assert.rejects(f.engine.decide({ surface: "planning", id: other.id }, { widget: "planning.action", targetId: "pa1", decision: "dismiss" }), /not found/);
  await f.engine.decide(f.pm, { widget: "planning.action", targetId: "pa1", decision: "dismiss" });
  assert.equal((await f.db.one(`select status from planning_actions where id = 'pa1'`))?.status, "dismissed");
  await assert.rejects(f.engine.decide(f.pm, { widget: "planning.refinement", targetId: "nope", decision: "apply" }), /not found/);
});

test("routes: chat.* commands, the view and the legacy aliases all reach the engine", async (t) => {
  const f = await fixture(t);
  const app = Fastify({ logger: false });
  registerRoutes(app, {
    db: f.db,
    store: f.store,
    commands: f.commands,
    repos: {} as any,
    updates: {} as any,
    changes: {} as any,
    terminals: {} as any,
    noteCaptures: {} as any,
    hub: { runtimeApproved() {}, disconnectRuntime() {} } as any,
  });
  registerPlanningRoutes(app, f.planning, f.engine);
  registerChatRoutes(app, { engine: f.engine });
  t.after(() => app.close());
  const command = (type: string, payload: unknown) => app.inject({ method: "POST", url: "/api/commands", payload: { type, payload } });

  const sent = await command("chat.send", { ref: f.pm, text: "Hello", requestKey: "r1" });
  assert.equal(sent.statusCode, 200);
  const turnId = sent.json().result.turnId;
  assert.ok(turnId);
  assert.equal((await command("chat.send", { ref: f.pm, text: "Hello" })).statusCode, 400, "chat.send requires a request key");
  const busy = await command("chat.send", { ref: f.pm, text: "Again", requestKey: "r2" });
  assert.equal(busy.statusCode, 200);
  assert.equal(busy.json().result.queued, true, "a busy PM queues the message");
  const pendingId = busy.json().result.pendingId;
  const edited = await command("chat.pending.update", { ref: f.pm, id: pendingId, text: "Again, edited" });
  assert.equal(edited.json().result.pending.text, "Again, edited");
  assert.equal((await command("chat.pending.remove", { ref: f.pm, id: pendingId })).json().result.removed, true);
  assert.match((await command("chat.pending.remove", { ref: f.pm, id: pendingId })).json().error, /removed/);

  const view = (await app.inject({ method: "GET", url: `/api/chat/planning/${f.conversation.id}` })).json();
  assert.equal(view.turn.id, turnId);
  assert.equal(view.turn.status, "queued");
  assert.equal(view.spec.surface, "planning");
  assert.equal((await app.inject({ method: "GET", url: `/api/chat/breakout/${f.conversation.id}` })).statusCode, 404);

  assert.equal((await command("chat.stop", { ref: f.pm })).json().result.stopped, true);
  const alias = await app.inject({ method: "POST", url: `/api/planning/conversations/${f.conversation.id}/messages`, payload: { text: "Via alias", requestId: "alias-1" } });
  assert.equal(alias.statusCode, 200);
  assert.deepEqual(Object.keys(alias.json()).sort(), ["ok", "queued", "turnId"]);
  const replay = await app.inject({ method: "POST", url: `/api/planning/conversations/${f.conversation.id}/messages`, payload: { text: "Via alias", requestId: "alias-1" } });
  assert.deepEqual(replay.json(), alias.json(), "the alias keeps its old idempotent response");
  assert.deepEqual((await app.inject({ method: "POST", url: `/api/planning/conversations/${f.conversation.id}/stop` })).json(), { ok: true });
  assert.equal((await f.db.one(`select status from chat_turns where id = $1`, [alias.json().turnId]))?.status, "cancelled");

  const wsAlias = await command("workstream.message", { workstreamId: "ws1", text: "Through the alias" });
  assert.equal(wsAlias.statusCode, 200);
  assert.equal(wsAlias.json().result.queued, false);
  assert.ok(f.hints.some((hint) => hint.surface === "workstream" && hint.id === "ws1"), "the alias went through the engine");

  const decided = await command("chat.decide", { ref: f.pm, widget: "design.gate", targetId: "x", decision: "approved" });
  assert.equal(decided.statusCode, 400);
  assert.match(decided.json().error, /no design.gate decisions/);
  assert.equal((await command("chat.decide", { ref: f.pm, widget: "spreadsheet", targetId: "x", decision: "a" })).statusCode, 400);
});

test("a harness chosen for a chat is kept, shown in its view and runs every turn sent without one, never rerouted", async (t) => {
  const f = await fixture(t);
  const turnAdapter = async (turnId: unknown) =>
    (await f.db.one<Row>(`select adapter from chat_turns where id = $1`, [turnId]))?.adapter;

  assert.equal((await f.engine.view(f.pm)).harness, null, "no choice: the default routing");
  await f.engine.selectHarness(f.pm, { adapter: "claude", model: null });
  assert.ok(f.hints.some((hint) => hint.id === f.pm.id), "every client is told the chat changed");
  assert.deepEqual((await f.engine.view(f.pm)).harness, { adapter: "claude", profileId: null, model: null });

  // Turn after turn, a message that names no harness runs on the choice.
  const first = await f.engine.send(f.pm, { text: "One", requestKey: "h1" });
  assert.equal(await turnAdapter(first.turnId), "claude");
  await f.engine.stop(f.pm);
  const second = await f.engine.send(f.pm, { text: "Two", requestKey: "h2" });
  assert.equal(await turnAdapter(second.turnId), "claude");
  await f.engine.stop(f.pm);
  assert.deepEqual((await f.engine.view(f.pm)).harness?.adapter, "claude", "finishing turns keeps it");

  // A choice nothing can run is kept and refuses the send instead of rerouting it.
  await f.engine.selectHarness(f.pm, { adapter: "grok" });
  await assert.rejects(f.engine.send(f.pm, { text: "Three", requestKey: "h3" }));
  assert.equal(await count(f.db, `select 1 from chat_turns where conversation_id = $1`, [f.conversation.id]), 2);
  assert.equal((await f.engine.view(f.pm)).harness?.adapter, "grok");

  // No adapter returns the chat to its default routing.
  await f.engine.selectHarness(f.pm, { adapter: null });
  assert.equal((await f.engine.view(f.pm)).harness, null);
  const third = await f.engine.send(f.pm, { text: "Four", requestKey: "h4" });
  assert.ok(third.turnId);

  // Another chat keeps its own routing.
  const other = await f.planning.create("p1");
  assert.equal((await f.engine.view({ surface: "planning", id: other.id })).harness, null);
});

test("the canvas design agent runs on the harness chosen in its composer, over the project's PM harness", async (t) => {
  const f = await fixture(t);
  await f.db.rows(`update projects set configuration = jsonb_set(configuration, '{planning}', '{"adapter":"dsh"}'::jsonb) where id = 'p1'`);
  const canvas = await f.planning.openCanvas("p1", "Design canvas");
  const ref = { surface: "canvas", id: canvas.id } as ChatRef;
  assert.equal((await f.engine.view(ref)).spec.composer.harnessPicker, true);
  await assert.rejects(f.engine.send(ref, { text: "Map the app", requestKey: "c0" }), /dsh/, "the PM harness is offline");
  await f.engine.selectHarness(ref, { adapter: "claude", model: null });
  assert.deepEqual((await f.engine.view(ref)).harness, { adapter: "claude", profileId: null, model: null });
  const sent = await f.engine.send(ref, { text: "Map the app", requestKey: "c1" });
  assert.deepEqual(await f.db.one(`select adapter, surface from chat_turns where id = $1`, [sent.turnId]), { adapter: "claude", surface: "canvas" });
  // The conversation it once ran in as a breakout is not this chat.
  const breakout = await f.planning.create("p1", "Old design agent");
  await f.db.rows(`update planning_conversations set kind = 'breakout' where id = $1`, [breakout.id]);
  await assert.rejects(f.engine.selectHarness({ surface: "canvas", id: breakout.id }, { adapter: "claude" }), /not found/);
});

test("a chat that keeps its harness refuses a harness choice", async (t) => {
  const f = await fixture(t);
  await assert.rejects(f.engine.selectHarness({ surface: "workstream", id: "ws1" }, { adapter: "claude" }), ChatError);
  assert.equal((await f.engine.view({ surface: "workstream", id: "ws1" })).harness, null);
});

test("a workstream chat says the workstream version its page holds; other chats do not", async (t) => {
  const f = await fixture(t);
  await f.store.append("ws1", [{ type: "workstream.created", payload: { projectId: "p1", title: "Work", goal: "", branch: "b1", baseBranch: "main", repoId: "repo_1" } }]);
  const stored = Number((await f.db.one<Row>(`select version from workstreams where id = 'ws1'`))?.version);
  assert.ok(stored > 0);
  const view = await f.engine.view({ surface: "workstream", id: "ws1" });
  assert.equal(view.version, stored);
  assert.equal((await f.engine.view(f.pm)).version, undefined);
});
