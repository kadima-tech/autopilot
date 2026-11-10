import assert from "node:assert/strict";
import test from "node:test";
import { PGlite } from "@electric-sql/pglite";
import {
  projectTaskDelivery,
  type ProjectIntegrationView,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { MIGRATIONS, SCHEMA } from "../db/schema";
import { CommandService } from "./commands";
import {
  advanceProjectTaskForDelivery,
  deliveryClosingPhrase,
  ticketForProjectTask,
  withDeliveryTicket,
} from "./delivery";
import { EventStore } from "./store";

function githubTask(overrides: Record<string, unknown> = {}) {
  return {
    external_source: "github",
    external_identifier: "acme/web#42",
    external_number: 42,
    external_url: "https://github.com/acme/web/issues/42",
    external_metadata: JSON.stringify({
      provider: "github",
      repository: { owner: "acme", repo: "web" },
    }),
    ...overrides,
  };
}

function integration(overrides: Partial<ProjectIntegrationView> = {}): ProjectIntegrationView {
  const now = new Date().toISOString();
  return {
    id: "int_1",
    projectId: "p1",
    provider: "github",
    name: "GitHub Issues",
    enabled: true,
    config: { repository: "acme/web" },
    configured: true,
    auth: { state: "connected", message: null, reconnectable: false },
    status: { state: "ok", message: null },
    lastSyncedAt: now,
    createdAt: now,
    updatedAt: now,
    ...overrides,
  };
}

async function makeDb(): Promise<{ db: Db; client: PGlite }> {
  const client = new PGlite();
  await client.waitReady;
  const db: Db = {
    rows: async <T>(sql: string, params: unknown[] = []) =>
      (await client.query(sql, params as any[])).rows as T[],
    one: async <T>(sql: string, params: unknown[] = []) => {
      const rows = (await client.query(sql, params as any[])).rows as T[];
      return rows[0] ?? null;
    },
    exec: async (sql: string) => {
      await client.exec(sql);
    },
    tx: async <T>(fn: (inner: Db) => Promise<T>) => fn(db),
    close: async () => {},
  };
  await db.exec(SCHEMA);
  for (const migration of MIGRATIONS) await db.exec(migration);
  return { db, client };
}

test("a GitHub PR keeps the short reference and closes the same-repository issue", () => {
  const ticket = ticketForProjectTask(githubTask(), "acme/web");
  assert.ok(ticket);
  assert.equal(ticket.reference, "#42");

  const change = withDeliveryTicket(
    { title: "Add note creation", body: "Implements the create endpoint.", draft: false },
    ticket,
    false,
  );

  assert.equal(change.title, "Add note creation (#42)");
  assert.match(change.body, /Ticket: \[#42\]\(https:\/\/github\.com\/acme\/web\/issues\/42\)/);
  assert.match(change.body, /^Closes #42$/m);
  assert.equal(deliveryClosingPhrase(ticket, false), "Closes #42");
});

test("a cross-repository GitHub issue uses its fully qualified closing reference", () => {
  const ticket = ticketForProjectTask(githubTask(), "acme/other");
  assert.ok(ticket);
  assert.equal(ticket.reference, "acme/web#42");

  const change = withDeliveryTicket({ title: "Add notes", body: "Body.", draft: false }, ticket, false);

  assert.equal(change.title, "Add notes (acme/web#42)");
  assert.match(change.body, /^Closes acme\/web#42$/m);
});

test("partial GitHub work never claims to close the issue", () => {
  const ticket = ticketForProjectTask(githubTask(), "acme/web");
  assert.ok(ticket);

  const change = withDeliveryTicket(
    { title: "Add notes", body: "First slice.\n\nCloses #42", draft: false },
    ticket,
    true,
  );

  assert.match(change.body, /^Part of #42$/m);
  assert.doesNotMatch(change.body, /^Closes #42$/m);
  assert.equal((change.body.match(/Part of #42/g) ?? []).length, 1);
});

test("a Linear PR uses the ticket key and the native Fixes phrase", () => {
  const ticket = ticketForProjectTask(
    {
      external_source: "linear",
      external_identifier: "ENG-123",
      external_url: "https://linear.app/acme/issue/ENG-123",
    },
    "acme/web",
  );
  assert.ok(ticket);

  const change = withDeliveryTicket(
    { title: "Ship onboarding", body: "Implements onboarding.", draft: false },
    ticket,
    false,
  );

  assert.equal(change.title, "Ship onboarding (ENG-123)");
  assert.match(change.body, /Ticket: \[ENG-123\]/);
  assert.match(change.body, /^Fixes ENG-123$/m);
  assert.equal(deliveryClosingPhrase(ticket, false), "Fixes ENG-123");
  assert.equal(deliveryClosingPhrase(ticket, true), "Refs ENG-123");
});

test("a task with no issue has no delivery ticket", () => {
  assert.equal(ticketForProjectTask({ external_source: null }, "acme/web"), null);
  assert.equal(ticketForProjectTask({ external_source: "jira" }, "acme/web"), null);
});

test("the platform owns delivery when no integration is configured", () => {
  const delivery = projectTaskDelivery({ externalSource: null }, []);
  assert.equal(delivery.source, "platform");
  assert.equal(delivery.active, false);
  assert.match(delivery.reason ?? "", /No issue tracker is configured/);
});

test("a working tracker owns delivery, and an unusable one falls back to the platform", () => {
  const active = projectTaskDelivery({ externalSource: "github" }, [integration()]);
  assert.equal(active.source, "github");
  assert.equal(active.label, "GitHub Issues");
  assert.equal(active.active, true);
  assert.equal(active.reason, null);

  for (const broken of [
    integration({ enabled: false }),
    integration({ configured: false }),
    integration({ status: { state: "error", message: "Bad credentials" } }),
  ]) {
    const delivery = projectTaskDelivery({ externalSource: "github" }, [broken]);
    assert.equal(delivery.source, "platform");
    assert.equal(delivery.active, false);
    assert.match(delivery.reason ?? "", /Autopilot board is the source of truth/);
  }
});

test("a credential that needs reauthorization says so and offers repair, not a generic failure", () => {
  const reauth = integration({
    auth: {
      state: "needs_reauth",
      message: "GitHub rejected the saved credential. Reconnect GitHub to authorize this project again.",
      reconnectable: true,
    },
    status: { state: "error", message: "Bad credentials" },
  });
  const delivery = projectTaskDelivery({ externalSource: "github" }, [reauth]);
  assert.equal(delivery.source, "platform");
  assert.equal(delivery.active, false);
  assert.equal(delivery.needsReauthorization, true);
  assert.match(delivery.reason ?? "", /needs reauthorization/i);
  assert.match(delivery.reason ?? "", /Reconnect GitHub/);
  assert.doesNotMatch(delivery.reason ?? "", /Bad credentials/);
});

test("a local card stays on the platform until a tracker adopts it", () => {
  const delivery = projectTaskDelivery({ externalSource: null }, [integration()]);
  assert.equal(delivery.source, "platform");
  assert.equal(delivery.provider, "github");
  assert.match(delivery.reason ?? "", /No ticket is linked yet/);
});

test("a finished workstream never marks its ticket done by itself", async (t) => {
  const { db, client } = await makeDb();
  t.after(() => client.close());
  await db.rows(`insert into projects (id, name, slug) values ('p1','One','one')`);
  await db.rows(
    `insert into project_tasks (id, project_id, title, status, sort_order)
     values ('task_1','p1','Ship it','in_progress',0)`,
  );
  await db.rows(
    `insert into workstreams
       (id, project_id, project_task_id, title, objective, status, branch, base_branch)
     values ('ws_1','p1','task_1','Ship it','Ship it','running','agent/ship-it','main')`,
  );
  await db.rows(
    `insert into tasks (id, workstream_id, title, objective, risk, status, requires_approval)
     values ('work_1','ws_1','Ship it','Ship it','low','running',false)`,
  );
  await db.rows(
    `insert into runs (id, task_id, workstream_id, attempt, status, adapter, model)
     values ('run_1','work_1','ws_1',1,'running','scripted','scripted/deterministic')`,
  );
  const commands = new CommandService(db, new EventStore(db), {} as any, {} as any);

  await commands.completeRun("run_1", "completed", "Done, but not merged.", undefined);

  const task = await db.one<Record<string, any>>(`select * from project_tasks where id = 'task_1'`);
  assert.equal(
    task?.status,
    "in_progress",
    "a completed run proves the branch exists, not that the change was delivered",
  );
});

test("delivery status only advances from a real review or merge", async (t) => {
  const { db, client } = await makeDb();
  t.after(() => client.close());
  await db.rows(`insert into projects (id, name, slug) values ('p1','One','one')`);
  await db.rows(
    `insert into project_tasks (id, project_id, title, status, sort_order)
     values ('task_1','p1','Ship it','in_progress',0),
            ('task_2','p1','Cancelled work','cancelled',0)`,
  );

  assert.equal(await advanceProjectTaskForDelivery(db, "task_1", "in_review"), true);
  let task = await db.one<Record<string, any>>(`select * from project_tasks where id = 'task_1'`);
  assert.equal(task?.status, "in_review");

  assert.equal(await advanceProjectTaskForDelivery(db, "task_1", "done"), true);
  task = await db.one<Record<string, any>>(`select * from project_tasks where id = 'task_1'`);
  assert.equal(task?.status, "done");

  // Repeating the same event, or trying to complete a cancelled card, is a no-op.
  assert.equal(await advanceProjectTaskForDelivery(db, "task_1", "done"), false);
  assert.equal(await advanceProjectTaskForDelivery(db, "task_2", "done"), false);
});
