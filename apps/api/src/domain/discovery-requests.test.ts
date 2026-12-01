import assert from "node:assert/strict";
import test from "node:test";
import { openMemoryDb, seedAccounts } from "../db/testing";
import { CommandService } from "./commands";
import { saveConfigurationValue } from "./configuration";
import { requestForTicket, requestsOf, ticketAccessChanged } from "./discovery-requests";
import { PlanningService } from "./planning";
import { setForges, type RepoProvider } from "./providers";
import { EventStore } from "./store";

const repoRequest = { kind: "repository", forge: "fake", fullName: "acme/billing" } as const;
const configRequest = { kind: "config", key: "STRIPE_API_KEY", name: "Stripe API key", purpose: "Charge cards", scope: "project", secret: true } as const;

async function fixture() {
  const db = await seedAccounts(await openMemoryDb());
  await db.rows(`insert into projects(id,name,slug,configuration) values('p1','One','one','{}'::jsonb)`);
  for (const id of ["t1", "t2"]) {
    await db.rows(
      `insert into project_tasks(id,project_id,title,objective,status,sort_order,discovery)
       values ($1,'p1','Ticket','Do it','planned',0,$2::jsonb)`,
      [id, JSON.stringify({ status: "blocked", missingAccess: "Needs access", asked: [] })],
    );
  }
  setForges([
    {
      id: "fake",
      label: "Fake",
      matchesRemote: (host: string) => host === "fake.test",
      repositories: {
        async list() {
          return { repositories: [{ forge: "fake", fullName: "acme/billing", owner: "acme", name: "billing", private: true, defaultBranch: "main", description: null, remoteUrl: "https://fake.test/acme/billing.git" }], truncated: false };
        },
      },
    } as unknown as RepoProvider,
  ]);
  const store = new EventStore(db);
  const commands = new CommandService(db, store, { mirrorPath: (id: string) => `/tmp/${id}` } as any, {} as any);
  const started: string[] = [];
  commands.startProjectTask = (async (taskId: string) => {
    started.push(taskId);
    return { ok: true };
  }) as typeof commands.startProjectTask;
  const service = new PlanningService(db, store, commands, "/tmp/autopilot-discovery-requests-tests", "http://localhost");
  await service.create("p1");
  return { db, service, started, close: async () => { setForges([]); await db.close(); } };
}

test("a blocker's requests are read from the verdict payload", () => {
  assert.deepEqual(requestsOf([{ summary: "x" }, { request: repoRequest }, { request: configRequest }, { request: { kind: "repository" } }]), [repoRequest, configRequest]);
});

test("a ticket blocked on a repository and a value starts once both are granted", async (t) => {
  const f = await fixture();
  t.after(f.close);

  const asked = await requestForTicket(f.db, "p1", "t1", [repoRequest, configRequest]);
  assert.deepEqual(asked, ["Link repository acme/billing", "Value requested: Stripe API key"]);
  const task = await f.db.one<any>(`select discovery from project_tasks where id='t1'`);
  assert.deepEqual(task.discovery.asked, asked);

  const action = await f.db.one<any>(`select id, status, action from planning_actions where project_task_id='t1'`);
  assert.equal(action.status, "pending", "the repository waits for the user's approval");
  assert.equal(action.action.remoteUrl, "https://fake.test/acme/billing.git");
  const config = await f.db.one<any>(`select id, status from configuration_requests where project_task_id='t1'`);
  assert.equal(config.status, "pending");

  // Asking again does not raise a second approval.
  await requestForTicket(f.db, "p1", "t1", [repoRequest]);
  assert.equal((await f.db.one<any>(`select count(*)::int as n from planning_actions where project_task_id='t1'`)).n, 1);

  assert.equal((await f.service.applyAction(action.id)).ok, true);
  assert.deepEqual(f.started, [], "the value is still missing");

  await saveConfigurationValue(f.db, { requestId: config.id, value: "sk_test", scope: "project", actorId: "user" });
  await ticketAccessChanged("p1");
  assert.deepEqual(f.started, ["t1"]);

  await ticketAccessChanged("p1");
  assert.deepEqual(f.started, ["t1"], "a later grant does not start it a second time");
});

test("declining the repository leaves the ticket unstarted with the reason", async (t) => {
  const f = await fixture();
  t.after(f.close);

  await requestForTicket(f.db, "p1", "t2", [repoRequest]);
  const action = await f.db.one<any>(`select id from planning_actions where project_task_id='t2'`);
  await f.service.dismiss(action.id);
  await ticketAccessChanged("p1");

  assert.deepEqual(f.started, []);
  const task = await f.db.one<any>(`select discovery from project_tasks where id='t2'`);
  assert.equal(task.discovery.status, "blocked");
  assert.match(task.discovery.missingAccess, /declined linking acme\/billing/);
});

test("a repository the connected account cannot reach is reported, not silently dropped", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const asked = await requestForTicket(f.db, "p1", "t1", [{ kind: "repository", forge: "fake", fullName: "other/secret" }]);
  assert.match(asked[0] ?? "", /^Could not ask for other\/secret: .*not among the repositories/);
  assert.equal((await f.db.one<any>(`select count(*)::int as n from planning_actions where project_task_id='t1'`)).n, 0);
});
