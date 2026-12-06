import assert from "node:assert/strict";
import test from "node:test";
import { openMemoryDb } from "../db/testing";
import {
  configurationPresence,
  createConfigurationRequest,
  loadConfigurationRequest,
  loadConfigurationValue,
  revokeConfigurationValue,
  saveConfigurationValue,
} from "./configuration";

const SECRET = "sk-jev-super-secret";

async function fixture(t: { after: (fn: () => Promise<void>) => void }) {
  const db = await openMemoryDb();
  await db.exec(`
    insert into projects (id, name, slug) values ('p1', 'One', 'one'), ('p2', 'Two', 'two');
    insert into planning_conversations (id, project_id, title) values ('pm1', 'p1', 'Project manager');
  `);
  t.after(async () => db.close());
  return db;
}

async function request(
  db: Awaited<ReturnType<typeof fixture>>,
  overrides: { projectId?: string; conversationId?: string; key?: string; scope?: "project" | "account" } = {},
) {
  const result = await createConfigurationRequest(db, {
    projectId: overrides.projectId ?? "p1",
    conversationId: overrides.conversationId ?? "pm1",
    turnId: "turn_1",
    requestKey: overrides.key ?? "jev-api-key",
    name: "Jev API key",
    purpose: "Automatic model routing needs it.",
    destination: "Jev model routing",
    secret: true,
    required: true,
    scope: overrides.scope ?? "project",
  });
  if (!result.ok) throw new Error(result.error);
  return result;
}

test("a successful write stores the value and keeps only masked presence in the request", async (t) => {
  const db = await fixture(t);
  const created = await request(db);
  assert.equal(created.request.status, "pending");
  assert.equal(created.created, true);

  const saved = await saveConfigurationValue(db, {
    requestId: created.request.id,
    value: SECRET,
    scope: "project",
    actorId: "local-user",
  });
  assert.equal(saved.ok, true, saved.ok ? undefined : saved.error);
  if (!saved.ok) return;
  assert.equal(saved.request.status, "set");
  assert.equal(saved.request.valueScope, "project");
  assert.equal(saved.request.setBy, "local-user");
  assert.equal(await loadConfigurationValue(db, "p1", "jev-api-key", "project"), SECRET);

  // The view and its JSON never carry the value.
  const view = await loadConfigurationRequest(db, created.request.id);
  assert.ok(view);
  assert.equal(JSON.stringify(view).includes(SECRET), false);
  assert.equal("value" in (view as unknown as Record<string, unknown>), false);

  // Presence is masked metadata; the value itself is never returned.
  const presence = await configurationPresence(db, "p1", "jev-api-key");
  assert.deepEqual(
    { configured: presence.configured, scope: presence.scope, setBy: presence.setBy },
    { configured: true, scope: "project", setBy: "local-user" },
  );
  assert.equal(JSON.stringify(presence).includes(SECRET), false);
});

test("a project-scoped value is invisible to another project until account scope is chosen", async (t) => {
  const db = await fixture(t);
  await db.exec(`insert into planning_conversations (id, project_id, title) values ('pm2', 'p2', 'Project manager')`);

  const first = await request(db);
  await saveConfigurationValue(db, {
    requestId: first.request.id,
    value: SECRET,
    scope: "project",
    actorId: "local-user",
  });
  assert.equal((await configurationPresence(db, "p2", "jev-api-key")).configured, false);
  assert.equal(await loadConfigurationValue(db, "p2", "jev-api-key", "project"), null);

  // The user deliberately shares the value with the account.
  const second = await request(db, { projectId: "p2", conversationId: "pm2", key: "shared-key" });
  const shared = await saveConfigurationValue(db, {
    requestId: second.request.id,
    value: "account-secret",
    scope: "account",
    actorId: "local-user",
  });
  assert.equal(shared.ok, true, shared.ok ? undefined : shared.error);
  const other = await configurationPresence(db, "p1", "shared-key");
  assert.equal(other.configured, true);
  assert.equal(other.scope, "account");
  // The account value is visible to p1, but p1's own value is not leaked by it.
  assert.equal((await configurationPresence(db, "p2", "jev-api-key")).configured, false);
});

test("revoking deletes the stored value so dependent work reports it missing", async (t) => {
  const db = await fixture(t);
  const created = await request(db);
  await saveConfigurationValue(db, {
    requestId: created.request.id,
    value: SECRET,
    scope: "project",
    actorId: "local-user",
  });

  const revoked = await revokeConfigurationValue(db, created.request.id);
  assert.equal(revoked.ok, true, revoked.ok ? undefined : revoked.error);
  if (!revoked.ok) return;
  assert.equal(revoked.request.status, "revoked");
  assert.equal(revoked.request.valueScope, null);
  assert.equal(await loadConfigurationValue(db, "p1", "jev-api-key", "project"), null);
  assert.equal((await configurationPresence(db, "p1", "jev-api-key")).configured, false);
});

test("a blank value fails, stores nothing and leaves the request pending", async (t) => {
  const db = await fixture(t);
  const created = await request(db);
  const failed = await saveConfigurationValue(db, {
    requestId: created.request.id,
    value: "   ",
    scope: "project",
    actorId: "local-user",
  });
  assert.equal(failed.ok, false);
  if (failed.ok) return;
  assert.match(failed.error, /enter a value/i);
  assert.equal(failed.error.includes(SECRET), false);
  assert.equal(await loadConfigurationValue(db, "p1", "jev-api-key", "project"), null);
  const view = await loadConfigurationRequest(db, created.request.id);
  assert.equal(view?.status, "pending");
});

test("replacing at another scope removes the old copy", async (t) => {
  const db = await fixture(t);
  const created = await request(db);
  await saveConfigurationValue(db, {
    requestId: created.request.id,
    value: "project-secret",
    scope: "project",
    actorId: "local-user",
  });
  const moved = await saveConfigurationValue(db, {
    requestId: created.request.id,
    value: "account-secret",
    scope: "account",
    actorId: "local-user",
  });
  assert.equal(moved.ok, true, moved.ok ? undefined : moved.error);
  assert.equal(await loadConfigurationValue(db, "p1", "jev-api-key", "project"), null);
  assert.equal(await loadConfigurationValue(db, "p1", "jev-api-key", "account"), "account-secret");
  const presence = await configurationPresence(db, "p1", "jev-api-key");
  assert.equal(presence.scope, "account");
});

test("a repeated request key returns the original request instead of a second card", async (t) => {
  const db = await fixture(t);
  const first = await request(db);
  const second = await request(db);
  assert.equal(second.created, false);
  assert.equal(second.request.id, first.request.id);
  const count = await db.one<{ n: number }>(
    `select count(*)::int as n from configuration_requests where conversation_id = 'pm1'`,
  );
  assert.equal(Number(count?.n), 1);
});

test("a configuration request cannot be made from a breakout conversation", async (t) => {
  const db = await fixture(t);
  await db.exec(
    `insert into planning_conversations (id, project_id, title, kind) values ('bo1', 'p1', 'Breakout', 'breakout')`,
  );
  const result = await createConfigurationRequest(db, {
    projectId: "p1",
    conversationId: "bo1",
    turnId: "turn_1",
    requestKey: "key",
    name: "Key",
    purpose: "",
    destination: "Here",
    secret: true,
    required: true,
    scope: "project",
  });
  assert.equal(result.ok, false);
  if (!result.ok) assert.match(result.error, /PM conversation/);
});

test("the command returns masked presence and records one update event", async (t) => {
  const db = await fixture(t);
  const { CommandService } = await import("./commands");
  const { EventStore } = await import("./store");
  const store = new EventStore(db);
  const commands = new CommandService(db, store, {} as any, {} as any);
  const created = await request(db);

  const saved = await commands.execute({
    type: "config.value.save",
    payload: { requestId: created.request.id, value: SECRET, scope: "project" },
  });
  assert.equal(saved.ok, true);
  assert.equal(JSON.stringify(saved).includes(SECRET), false);
  assert.equal((saved.result as any).request.status, "set");
  assert.equal((saved.result as any).request.valueScope, "project");

  const page = await store.readChat({ surface: "planning", id: "pm1" });
  const updates = page.events.filter((event) => event.type === "config.updated");
  assert.equal(updates.length, 1);
  assert.equal(updates[0]!.payload.requestId, created.request.id);
  assert.equal(updates[0]!.payload.status, "set");
  assert.equal(JSON.stringify(updates).includes(SECRET), false);

  const revoked = await commands.execute({
    type: "config.value.revoke",
    payload: { requestId: created.request.id },
  });
  assert.equal(revoked.ok, true);
  assert.equal((revoked.result as any).request.status, "revoked");
  assert.equal(JSON.stringify(revoked).includes(SECRET), false);
  const after = await store.readChat({ surface: "planning", id: "pm1" });
  assert.equal(after.events.filter((event) => event.type === "config.updated").length, 2);
});
