import assert from "node:assert/strict";
import { mkdtempSync, rmSync } from "node:fs";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { storedChat } from "../testing";
import { deliveryNote, type ChatRef } from "@autopilot/contracts";
import type { Db } from "../../db";
import { openMemoryDb, seedAccounts } from "../../db/testing";
import { CommandService } from "../commands";
import { PlanningService } from "../planning";
import { EventStore } from "../store";
import { configureAttachmentStore } from "../attachments";
import { createChatEngine } from "./create-engine";
import { ChatError, STEER_REASON } from "./engine";
import { until } from "../../test-support";

type Row = Record<string, any>;

async function fixture(t: { after: (fn: () => Promise<void>) => void }) {
  const db = await seedAccounts(await openMemoryDb());
  await db.exec(`
    insert into projects (id, name, slug) values ('p1', 'One', 'one');
    insert into runtimes (id, name, token, status, capabilities)
      values ('rt', 'Runtime', 'secret', 'online', '{"adapters":["codex","claude"],"models":["codex/default"]}');
  `);
  const built = build(db);
  const conversation = await built.planning.create("p1");
  t.after(() => db.close());
  return { db, ...built, conversation, pm: { surface: "planning", id: conversation.id } as ChatRef };
}

/** The services over `db`; a second call is the same data after a restart. */
function build(db: Db) {
  const store = new EventStore(db);
  const commands = new CommandService(db, store, {} as any, {} as any);
  const planning = new PlanningService(db, store, commands, "/tmp/autopilot-pending-tests", "http://localhost");
  const engine = createChatEngine({ db, store, commands, planning, runtime: { wake() {}, cancelPlanningRun() {}, cancelTurn: async () => null } as any });
  return { store, planning, engine };
}

type Fixture = Awaited<ReturnType<typeof fixture>>;

/** Lease the queued PM turn as the runtime would; returns the lease. */
async function lease(f: Pick<Fixture, "planning">) {
  const granted = await f.planning.lease("rt", ["codex", "claude"]);
  assert.ok(granted, "a PM turn was waiting");
  return granted!;
}

async function complete(f: Pick<Fixture, "planning">, granted: Awaited<ReturnType<typeof lease>>, status: "completed" | "failed" = "completed") {
  await f.planning.handle("rt", {
    type: "planning.complete", runId: granted.runId, leaseId: granted.leaseId, epoch: granted.epoch, status, summary: status === "completed" ? "Done." : "",
    ...(status === "failed" ? { error: "The harness crashed." } : {}),
  });
}

/** User messages as the PM transcript stores them, oldest first. */
async function userMessages(db: Db, chatId: string) {
  return (await db.rows<Row>(`select payload, turn_id from events where chat_id = $1 and type = 'user.message' order by seq`, [chatId]))
    .map((row) => ({ text: String(row.payload.text), delivery: row.payload.delivery ?? null, turnId: row.turn_id }));
}

test("messages sent during a PM turn are accepted at once, shown pending and delivered one per turn in send order, exactly once", async (t) => {
  const f = await fixture(t);
  await f.engine.send(f.pm, { text: "Plan the release", requestKey: "m0" });
  const first = await lease(f);

  const a = await f.engine.send(f.pm, { text: "Also check the docs", requestKey: "m1" });
  const b = await f.engine.send(f.pm, { text: "And the changelog", requestKey: "m2" });
  assert.equal(a.queued, true);
  assert.equal(b.queued, true);
  const retry = await f.engine.send(f.pm, { text: "Also check the docs", requestKey: "m1" });
  assert.equal(retry.duplicate, true, "a retried send is not recorded twice");

  let view = await storedChat(f.db, f.engine, f.pm);
  assert.deepEqual(view.pending.map((p) => [p.text, p.mode, p.status]), [["Also check the docs", "queue", "pending"], ["And the changelog", "queue", "pending"]]);
  assert.equal(view.turn?.status, "running", "the running turn is still reported as running");
  assert.ok(!view.messages.some((e) => e.text === "Also check the docs"), "a pending message is not rendered as delivered");

  await complete(f, first);
  // The next message is delivered as its own turn after the first completes,
  // asynchronously: wait for that turn rather than read the view at once.
  await until(async () => (await storedChat(f.db, f.engine, f.pm)).turn?.status === "queued");
  view = await storedChat(f.db, f.engine, f.pm);
  assert.deepEqual(view.pending.map((p) => p.text), ["And the changelog"]);
  assert.equal(view.turn?.status, "queued");
  const second = await lease(f);
  await complete(f, second);
  const third = await lease(f);
  await complete(f, third);

  const messages = await userMessages(f.db, f.conversation.id);
  assert.deepEqual(messages.map((m) => m.text), ["Plan the release", "Also check the docs", "And the changelog"]);
  assert.equal(new Set(messages.map((m) => m.turnId)).size, 3, "one turn per message, none merged");
  assert.equal(messages[0]!.delivery, null);
  assert.equal(messages[1]!.delivery.mode, "queue");
  assert.ok(Date.parse(messages[1]!.delivery.sentAt) > 0, "the transcript keeps when it was sent");
  const entry = (await storedChat(f.db, f.engine, f.pm)).messages.find((e) => e.text === "Also check the docs");
  assert.equal(entry?.delivery?.mode, "queue", "the delivered entry says it waited");
  assert.equal((await storedChat(f.db, f.engine, f.pm)).pending.length, 0);
});

test("a steer stops the running turn, is delivered next ahead of queued messages, and tells the PM it is a change of course", async (t) => {
  const f = await fixture(t);
  await f.engine.send(f.pm, { text: "Draft the Q3 plan", requestKey: "s0" });
  const first = await lease(f);
  await f.engine.send(f.pm, { text: "Then summarise", requestKey: "s1" });
  const steered = await f.engine.send(f.pm, { text: "Stop — focus on Q4 instead", requestKey: "s2", interrupt: true });
  assert.equal(steered.queued, false, "the steer was delivered as soon as the turn stopped");
  assert.ok(steered.turnId);

  const stopped = await f.db.one<Row>(`select status, error from chat_turns where id = $1`, [first.runId]);
  assert.equal(stopped?.status, "cancelled");
  assert.equal(stopped?.error, STEER_REASON);
  const view = await storedChat(f.db, f.engine, f.pm);
  assert.deepEqual(view.pending.map((p) => [p.text, p.mode]), [["Then summarise", "queue"]], "the queued message keeps waiting");

  const steerTurn = await lease(f);
  assert.equal(steerTurn.runId, steered.turnId);
  const objective = String(steerTurn.task.objective);
  assert.match(objective, /"delivery": "steer"/);
  assert.ok(objective.includes(deliveryNote({ mode: "steer", sentAt: "" })!), "the PM is told to acknowledge the change of course");
  const steerEntry = view.messages.find((e) => e.text === "Stop — focus on Q4 instead");
  assert.equal(steerEntry?.delivery?.mode, "steer", "a steered message is marked differently from a queued one");

  await complete(f, steerTurn);
  const next = await lease(f);
  assert.match(String(next.task.objective), /"delivery": "queue"/);
});

test("a pending message can be edited, switched between queue and steer, or removed until delivery starts", async (t) => {
  const f = await fixture(t);
  await f.engine.send(f.pm, { text: "Start", requestKey: "e0" });
  const first = await lease(f);
  const a = await f.engine.send(f.pm, { text: "Typo hre", requestKey: "e1" });
  const b = await f.engine.send(f.pm, { text: "Drop me", requestKey: "e2" });
  const c = await f.engine.send(f.pm, { text: "Actually, change course", requestKey: "e3" });

  const edited = await f.engine.updatePending(f.pm, String(a.pendingId), { text: "Typo here" });
  assert.equal((edited.pending as Row).text, "Typo here");
  await f.engine.removePending(f.pm, String(b.pendingId));
  await assert.rejects(f.engine.updatePending({ surface: "planning", id: (await f.planning.create("p1", "Other")).id }, String(a.pendingId), { text: "x" }), /not found|removed|delivered/i);
  assert.deepEqual((await storedChat(f.db, f.engine, f.pm)).pending.map((p) => p.text), ["Typo here", "Actually, change course"]);

  // Switching to steer while the PM works stops the turn and delivers it now.
  await f.engine.updatePending(f.pm, String(c.pendingId), { mode: "steer" });
  assert.equal((await f.db.one<Row>(`select status from chat_turns where id = $1`, [first.runId]))?.status, "cancelled");
  await assert.rejects(f.engine.updatePending(f.pm, String(c.pendingId), { text: "too late" }), (err: unknown) =>
    err instanceof ChatError && err.status === 409 && /already been delivered/.test(err.message),
  );
  await assert.rejects(f.engine.removePending(f.pm, String(c.pendingId)), /already been delivered/);

  const messages = await userMessages(f.db, f.conversation.id);
  assert.deepEqual(messages.map((m) => m.text), ["Start", "Actually, change course"]);
  assert.ok(!messages.some((m) => m.text === "Drop me"), "a removed message is never delivered");
  assert.deepEqual((await storedChat(f.db, f.engine, f.pm)).pending.map((p) => [p.text, p.mode]), [["Typo here", "queue"]]);

  // A steer that could not be delivered stays a steer until the user switches it back.
  await f.db.rows(`update runtimes set status = 'offline'`);
  const stuck = await f.engine.send(f.pm, { text: "Steer that fails", requestKey: "e4", mode: "steer" });
  const failed = (await storedChat(f.db, f.engine, f.pm)).pending.find((p) => p.id === stuck.pendingId);
  assert.deepEqual([failed?.mode, failed?.status], ["steer", "failed"]);
  await f.engine.updatePending(f.pm, String(stuck.pendingId), { mode: "queue" });
  const switched = (await storedChat(f.db, f.engine, f.pm)).pending.find((p) => p.id === stuck.pendingId);
  assert.deepEqual([switched?.mode, switched?.status], ["queue", "failed"], "switching mode never promotes or retries silently");
});

test("a reload or restart keeps pending messages, and delivers the ones waiting behind a completed turn", async (t) => {
  const f = await fixture(t);
  await f.engine.send(f.pm, { text: "First", requestKey: "r0" });
  const first = await lease(f);
  await f.engine.send(f.pm, { text: "Waiting", requestKey: "r1" });

  const restarted = build(f.db);
  assert.deepEqual((await storedChat(f.db, restarted.engine, f.pm)).pending.map((p) => p.text), ["Waiting"], "a reopened chat shows it");

  // The turn completed while nothing was listening (the old process died).
  await f.db.rows(`update chat_turns set status = 'completed', finished_at = now() where id = $1`, [first.runId]);
  // A delivery cut off mid-way is retried, and its request key prevents a second turn.
  await f.db.rows(`update chat_pending_messages set status = 'delivering' where request_key = 'r1'`);
  assert.equal(await restarted.engine.resumePending(), 1);
  assert.equal(await restarted.engine.resumePending(), 0);
  const messages = await userMessages(f.db, f.conversation.id);
  assert.deepEqual(messages.map((m) => m.text), ["First", "Waiting"]);
  assert.equal((await storedChat(f.db, restarted.engine, f.pm)).pending.length, 0);
});

test("a message sent exactly as the turn completes is delivered once, whichever side wins the race", async (t) => {
  const f = await fixture(t);
  await f.engine.send(f.pm, { text: "Go", requestKey: "c0" });
  const first = await lease(f);
  await Promise.all([complete(f, first), f.engine.send(f.pm, { text: "Racing", requestKey: "c1" })]);
  // The worst interleaving: the completion's delivery ran before the message
  // was recorded. The send's own delivery, and any repeat, still deliver once.
  await Promise.all([f.engine.deliverNext(f.pm), f.engine.deliverNext(f.pm), f.engine.turnEnded(f.pm, "completed")]);
  const racing = (await userMessages(f.db, f.conversation.id)).filter((m) => m.text === "Racing");
  assert.equal(racing.length, 1);
  assert.equal(await f.db.one<Row>(`select count(*)::int as n from chat_turns where conversation_id = $1`, [f.conversation.id]).then((r) => r?.n), 2);
  assert.equal((await storedChat(f.db, f.engine, f.pm)).pending.length, 0);

  // Another window starts a turn between this send's check and its enqueue:
  // the message queues behind that turn instead of failing.
  const next = await lease(f);
  await complete(f, next);
  const original = f.planning.message.bind(f.planning);
  let raced = false;
  f.planning.message = async (id, input, options) => {
    if (!raced) {
      raced = true;
      await original(id, { text: "Window A", requestId: "c2" });
    }
    return original(id, input, options);
  };
  const b = await f.engine.send(f.pm, { text: "Window B", requestKey: "c3" });
  assert.equal(b.queued, true);
  assert.deepEqual((await storedChat(f.db, f.engine, f.pm)).pending.map((p) => p.text), ["Window B"]);
});

test("a failed turn holds pending messages; a failed delivery is reported, kept, and holds the queue until retried", async (t) => {
  const f = await fixture(t);
  await f.engine.send(f.pm, { text: "Go", requestKey: "f0" });
  const first = await lease(f);
  const held = await f.engine.send(f.pm, { text: "After the failure", requestKey: "f1" });
  const later = await f.engine.send(f.pm, { text: "Behind it", requestKey: "f2" });
  await complete(f, first, "failed");
  let view = await storedChat(f.db, f.engine, f.pm);
  assert.equal(view.turn?.status, "failed");
  assert.deepEqual(view.pending.map((p) => [p.text, p.status]), [["After the failure", "pending"], ["Behind it", "pending"]], "nothing was dropped");

  // Delivery now fails: no runtime can take the turn.
  await f.db.rows(`update runtimes set status = 'offline'`);
  await f.engine.deliverPending(f.pm);
  view = await storedChat(f.db, f.engine, f.pm);
  assert.equal(view.pending[0]?.id, held.pendingId);
  assert.equal(view.pending[0]?.status, "failed");
  assert.match(String(view.pending[0]?.error), /harness|runtime/i, "the reason is reported on the message");
  assert.equal(view.pending[1]?.id, later.pendingId);
  assert.equal(view.pending[1]?.status, "pending", "the message behind it is not promoted past it");
  assert.equal((await userMessages(f.db, f.conversation.id)).length, 1, "no message was delivered");

  await f.db.rows(`update runtimes set status = 'online'`);
  await f.engine.deliverPending(f.pm, String(held.pendingId));
  view = await storedChat(f.db, f.engine, f.pm);
  assert.deepEqual(view.pending.map((p) => p.text), ["Behind it"]);
  assert.deepEqual((await userMessages(f.db, f.conversation.id)).map((m) => m.text), ["Go", "After the failure"]);
});


test("a PM image is stored with the message, previewed while queued, and handed to the model on the turn", async (t) => {
  const store = mkdtempSync(path.join(os.tmpdir(), "autopilot-pm-attachments-"));
  configureAttachmentStore(store);
  t.after(() => rmSync(store, { recursive: true, force: true }));
  const f = await fixture(t);
  const image = { name: "checkout.png", mimeType: "image/png", data: Buffer.from("png").toString("base64") };
  await f.engine.send(f.pm, { text: "Start", requestKey: "i0" });
  const first = await lease(f);

  const queued = await f.engine.send(f.pm, { text: "Match this", attachments: [image], requestKey: "i1" });
  assert.equal(queued.queued, true);
  let view = await storedChat(f.db, f.engine, f.pm);
  assert.equal(view.pending[0]?.attachments.length, 1, "the waiting message keeps its image");
  assert.equal(view.pending[0]?.attachments[0]?.name, "checkout.png");

  await complete(f, first);
  const after = await storedChat(f.db, f.engine, f.pm);
  assert.deepEqual(after.pending.map((p) => [p.status, p.error]), [], "the image message was delivered, not held");
  const delivered = await lease(f);
  assert.deepEqual(delivered.task.attachments?.map((attachment) => attachment.name), ["checkout.png"]);
  assert.equal(Buffer.from(delivered.task.attachments![0]!.data, "base64").toString(), "png", "the model receives the bytes");

  view = await storedChat(f.db, f.engine, f.pm);
  const entry = view.messages.find((candidate) => candidate.text === "Match this");
  assert.equal(entry?.attachments?.[0]?.name, "checkout.png", "the transcript records the image");
  const stored = await f.db.one<Row>(`select id, size from attachments where name = 'checkout.png'`);
  assert.equal(entry?.attachments?.[0]?.id, stored?.id, "the entry references the stored image");
  assert.equal(Number(stored?.size), 3);
});

test("surfaces that keep their own queue are untouched: the engine refuses pending commands there", async (t) => {
  const f = await fixture(t);
  await assert.rejects(f.engine.deliverPending({ surface: "design", id: "x" }), /does not keep pending messages/);
});
