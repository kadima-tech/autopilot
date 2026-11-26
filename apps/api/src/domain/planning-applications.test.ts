import assert from "node:assert/strict";
import test from "node:test";
import { PLANNING_RULES, PLANNING_TOOLS, PlanningActionSchema } from "@autopilot/contracts";
import { openMemoryDb, seedAccounts } from "../db/testing";
import { ticketApplication } from "./applications";
import { CommandService } from "./commands";
import { PlanningService, applicationNeedsApproval, canvasTicketBrief } from "./planning";
import { setForges, type RepoProvider, type RepositoryChoice } from "./providers";
import { EventStore } from "./store";

const choice = (fullName: string): RepositoryChoice => {
  const [owner, name] = fullName.split("/");
  return { forge: "fake", fullName, owner, name, private: false, defaultBranch: "main", description: null, remoteUrl: `https://fake.test/${fullName}.git` };
};

/** A project with one repository, the PM on "board" autonomy, and a fake forge that can see autopilot-web. */
async function fixture(configuration: Record<string, unknown> = { planning: { autonomy: "board" } }) {
  const db = await seedAccounts(await openMemoryDb());
  await db.rows(`insert into projects(id,name,slug,configuration) values('p1','Autopilot','autopilot',$1::jsonb)`, [JSON.stringify(configuration)]);
  await db.rows(
    `insert into repos(id,project_id,name,mirror_path,remote_url,default_branch) values('repo_app','p1','autopilot','/tmp/autopilot','https://fake.test/kadima-tech/autopilot.git','main')`,
  );
  await db.rows(`insert into runtimes(id,name,token,status,capabilities) values('rt','Runtime','secret','online',$1::jsonb)`, [JSON.stringify({ adapters: ["codex"] })]);
  setForges([{
    id: "fake",
    label: "Fake",
    matchesRemote: (host: string) => host === "fake.test",
    repositories: {
      async list() { return { repositories: [choice("kadima-tech/autopilot-web")], truncated: false }; },
      async create() { throw new Error("not used"); },
    },
  } as unknown as RepoProvider]);
  const store = new EventStore(db);
  const commands = new CommandService(db, store, { mirrorPath: (id: string) => `/tmp/${id}` } as any, {} as any);
  const service = new PlanningService(db, store, commands, "/tmp/autopilot-pm-application-tests", "http://localhost");
  const conversation = await service.create("p1");
  await service.message(conversation.id, { text: "We need a landing page for Autopilot", requestId: "first" });
  const lease = (await service.lease("rt", ["codex"]))!;
  const token = lease.tools!.token;
  const propose = async (requestKey: string, action: unknown) =>
    (await service.tool(token, { tool: "action", input: { requestKey, reason: "A landing page is its own product", action } })).result as any;
  const context = async () => (await service.tool(token, { tool: "context", input: {} })).result as any;
  const applications = async () => (await db.one<any>(`select configuration from projects where id='p1'`)).configuration.applications ?? [];
  return { db, service, propose, context, applications, close: async () => { setForges([]); await db.close(); } };
}

test("the Project Lead sets up autopilot-web as the project's second application", async (t) => {
  const f = await fixture();
  t.after(f.close);

  await t.test("a single-app project shows no applications to the PM", async () => {
    assert.deepEqual((await f.context()).project.applications, []);
  });

  await t.test("naming the existing product follows board autonomy", async () => {
    const res = await f.propose("name-existing", { kind: "save_application", name: "Autopilot" });
    assert.equal(res.status, "applied");
    assert.deepEqual(await f.applications(), [{ id: "autopilot", name: "Autopilot" }]);
  });

  await t.test("linking it to its repository waits for the user's approval", async () => {
    const res = await f.propose("link-existing", { kind: "save_application", applicationId: "autopilot", repoId: "repo_app" });
    assert.equal(res.status, "pending");
    const stored = (await f.db.one<any>(`select action from planning_actions where id=$1`, [res.actionId])).action;
    assert.equal(stored.applicationName, "Autopilot");
    assert.equal(stored.repoName, "autopilot");
    assert.deepEqual(await f.applications(), [{ id: "autopilot", name: "Autopilot" }]);
    assert.equal((await f.service.applyAction(res.actionId)).ok, true);
    assert.deepEqual(await f.applications(), [{ id: "autopilot", name: "Autopilot", repoId: "repo_app" }]);
  });

  await t.test("an application cannot be linked to a repository the project does not have", async () => {
    await assert.rejects(f.propose("bad-repo", { kind: "save_application", name: "Web", repoId: "repo_missing" }), /not linked to this project.*add_repository/);
  });

  let webRepo = "";
  await t.test("autopilot-web is linked to the project, then added as an application in it", async () => {
    const link = await f.propose("link-web-repo", { kind: "add_repository", forge: "fake", fullName: "kadima-tech/autopilot-web" });
    assert.equal(link.status, "pending");
    assert.equal((await f.service.applyAction(link.actionId)).ok, true);
    webRepo = String((await f.db.one<any>(`select id from repos where project_id='p1' and name='autopilot-web'`)).id);

    const add = await f.propose("add-web", { kind: "save_application", name: "Autopilot web", repoId: webRepo });
    assert.equal(add.status, "pending", "linking a repository is never automatic");
    assert.equal((await f.service.applyAction(add.actionId)).ok, true);
    assert.deepEqual(await f.applications(), [
      { id: "autopilot", name: "Autopilot", repoId: "repo_app" },
      { id: "autopilot-web", name: "Autopilot web", repoId: webRepo },
    ]);
    assert.deepEqual((await f.context()).project.applications, [
      { id: "autopilot", name: "Autopilot", repository: { id: "repo_app", name: "autopilot" } },
      { id: "autopilot-web", name: "Autopilot web", repository: { id: webRepo, name: "autopilot-web" } },
    ]);
  });

  let ticket = "";
  await t.test("a ticket for the new application records it, and an unknown application is refused", async () => {
    await assert.rejects(f.propose("bad-app", { kind: "create_task", title: "Landing page", applicationId: "store" }), /not one of this project's applications/);
    const res = await f.propose("landing", { kind: "create_task", title: "Landing page", objective: "A landing page for Autopilot", applicationId: "autopilot-web" });
    assert.equal(res.status, "applied");
    ticket = String((await f.db.one<any>(`select id from project_tasks where title='Landing page'`)).id);
    const tasks = (await f.context()).tasks as Array<{ id: string; applicationId: string | null }>;
    assert.equal(tasks.find((task) => task.id === ticket)?.applicationId, "autopilot-web");
  });

  await t.test("starting its worker goes to the application's repository without naming one", async () => {
    const res = await f.propose("start-landing", { kind: "delegate", taskId: ticket, objective: "Build the landing page" });
    const stored = (await f.db.one<any>(`select action from planning_actions where id=$1`, [res.actionId])).action;
    assert.equal(stored.repoId, webRepo);
  });

  await t.test("its design ticket inherits the application, and the canvas agent is told which one", async () => {
    await f.db.rows(`insert into project_tasks(id,project_id,title,kind,design_for_task_id) values('ptask_design','p1','Design: Landing page','design',$1)`, [ticket]);
    const found = await ticketApplication(f.db, "ptask_design");
    assert.equal(found?.application.id, "autopilot-web");
    assert.equal(found?.repo?.name, "autopilot-web");
    const brief = canvasTicketBrief({ id: "ptask_design", title: "Design: Landing page", brief: "", application: { id: "autopilot-web", name: "Autopilot web", repository: "autopilot-web" } });
    assert.match(brief, /for the application "Autopilot web" \(id autopilot-web\)/);
    assert.match(brief, /application is "autopilot-web"/);
    assert.match(brief, /repository "autopilot-web"/);
  });

  await t.test("removing an application waits for approval and clears it from its tickets", async () => {
    const res = await f.propose("remove-web", { kind: "save_application", applicationId: "autopilot-web", remove: true });
    assert.equal(res.status, "pending");
    assert.equal((await f.service.applyAction(res.actionId)).ok, true);
    assert.deepEqual((await f.applications()).map((app: { id: string }) => app.id), ["autopilot"]);
    assert.equal((await f.db.one<any>(`select application_id from project_tasks where id=$1`, [ticket])).application_id, null);
  });
});

test("a single-app project is unaffected: tickets carry no application and the brief names none", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const res = await f.propose("plain", { kind: "create_task", title: "Fix login" });
  assert.equal(res.status, "applied");
  const task = (await f.context()).tasks.find((row: { title: string }) => row.title === "Fix login");
  assert.equal(task.applicationId, null);
  assert.equal(await ticketApplication(f.db, task.id), null);
  assert.doesNotMatch(canvasTicketBrief({ id: task.id, title: "Fix login", brief: "" }), /This design is for the application/);
});

test("application changes that need approval are exactly linking a repository and removing one", () => {
  const parse = (action: unknown) => PlanningActionSchema.parse(action);
  assert.equal(applicationNeedsApproval(parse({ kind: "save_application", name: "Web" })), false);
  assert.equal(applicationNeedsApproval(parse({ kind: "save_application", applicationId: "web", name: "Website" })), false);
  assert.equal(applicationNeedsApproval(parse({ kind: "save_application", name: "Web", repoId: "repo_1" })), true);
  assert.equal(applicationNeedsApproval(parse({ kind: "save_application", applicationId: "web", repoId: null })), true);
  assert.equal(applicationNeedsApproval(parse({ kind: "save_application", applicationId: "web", remove: true })), true);
  assert.equal(applicationNeedsApproval(parse({ kind: "create_task", title: "x" })), false);
});

test("the Project Lead is told to recognise a separate application and how to set it up", () => {
  assert.match(PLANNING_RULES, /should not live in an existing application/);
  assert.match(PLANNING_RULES, /Never silently put such work into the wrong application/);
  assert.match(PLANNING_RULES, /first add one for the existing product/);
  assert.match(PLANNING_TOOLS, /"kind":"save_application"/);
});
