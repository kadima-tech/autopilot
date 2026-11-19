import assert from "node:assert/strict";
import test from "node:test";
import { openMemoryDb, seedAccounts } from "../db/testing";
import { CommandService } from "./commands";
import { PlanningService } from "./planning";
import { setForges, RepositoryCatalogError, type RepoProvider, type RepositoryChoice } from "./providers";
import { EventStore } from "./store";
import { repositorySearchTool } from "../../../../plugins/github/repository-tool";
import { startBuiltinPlugins } from "../plugins/testing";
import { PLUGIN_TOOL_PATH, checkToolAccess, setPluginTools } from "./tools";

const REPOSITORY_SEARCH = "autopilot.github.repository.search";

const choice = (fullName: string): RepositoryChoice => {
  const [owner, name] = fullName.split("/");
  return { forge: "fake", fullName, owner, name, private: true, defaultBranch: "trunk", description: null, remoteUrl: `https://fake.test/${fullName}.git` };
};

async function fixture() {
  const db = await seedAccounts(await openMemoryDb());
  // Autonomy "delegate" and tool auto-approve are both on: neither may skip the approval.
  await db.rows(
    `insert into projects(id,name,slug,configuration) values('p1','One','one',$1::jsonb)`,
    [JSON.stringify({ autoApproveTools: true, planning: { autonomy: "delegate" } })],
  );
  await db.rows(`insert into runtimes(id,name,token,status,capabilities) values('rt','Runtime','secret','online',$1::jsonb)`, [JSON.stringify({ adapters: ["codex"] })]);
  const calls = { list: [] as string[], create: [] as unknown[] };
  const state = { createError: null as Error | null, created: choice("acme/new-thing") };
  const forge = {
    id: "fake",
    label: "Fake",
    matchesRemote: (host: string) => host === "fake.test",
    repositories: {
      async list(_project: string, query?: string) {
        calls.list.push(query ?? "");
        return { repositories: [choice("acme/billing")], truncated: false };
      },
      async create(input: unknown) {
        calls.create.push(input);
        if (state.createError) throw state.createError;
        return state.created;
      },
    },
  } as unknown as RepoProvider;
  setForges([forge]);
  const store = new EventStore(db);
  const commands = new CommandService(db, store, { mirrorPath: (id: string) => `/tmp/${id}` } as any, {} as any);
  const service = new PlanningService(db, store, commands, "/tmp/autopilot-pm-repo-tests", "http://localhost");
  const conversation = await service.create("p1");
  await service.message(conversation.id, { text: "We need a repo", requestId: "first" });
  const lease = (await service.lease("rt", ["codex"]))!;
  const token = lease.tools!.token;
  const propose = (requestKey: string, action: unknown) =>
    service.tool(token, { tool: "action", input: { requestKey, reason: "The project needs a repository", action } });
  const repos = async () => (await db.rows<any>(`select remote_url from repos where project_id='p1'`)).map((r) => r.remote_url);
  return { db, service, calls, state, propose, repos, close: async () => { setForges([]); await db.close(); } };
}

test("repository proposals always wait for the user, even with auto-approve and delegate autonomy", async (t) => {
  const f = await fixture();
  t.after(f.close);

  await t.test("linking an existing repository stops for approval naming the exact repository, then links it", async () => {
    const res = (await f.propose("link", { kind: "add_repository", forge: "fake", fullName: "acme/billing" })).result as any;
    assert.equal(res.status, "pending");
    assert.deepEqual(await f.repos(), []);
    const stored = await f.db.one<any>(`select action from planning_actions where id=$1`, [res.actionId]);
    assert.equal(stored.action.remoteUrl, "https://fake.test/acme/billing.git");
    assert.equal(stored.action.defaultBranch, "trunk");
    const applied = await f.service.applyAction(res.actionId);
    assert.equal(applied.ok, true);
    assert.deepEqual(await f.repos(), ["https://fake.test/acme/billing.git"]);
  });

  await t.test("a repository the account cannot reach is refused before any approval exists", async () => {
    await assert.rejects(f.propose("hidden", { kind: "add_repository", forge: "fake", fullName: "other/secret" }), /not among the repositories/);
    assert.equal((await f.db.one<any>(`select count(*)::int as n from planning_actions where request_key='hidden'`)).n, 0);
  });

  await t.test("denying creates and links nothing, and a retry is a fresh approval", async () => {
    const first = (await f.propose("make", { kind: "create_repository", forge: "fake", owner: "acme", name: "new-thing", visibility: "private" })).result as any;
    assert.equal(first.status, "pending");
    assert.deepEqual(f.calls.create, []);
    await f.service.dismiss(first.actionId);
    assert.deepEqual(f.calls.create, []);
    assert.equal((await f.repos()).length, 1);
    const retry = (await f.propose("make", { kind: "create_repository", forge: "fake", owner: "acme", name: "new-thing", visibility: "private" })).result as any;
    assert.equal(retry.status, "pending");
    assert.notEqual(retry.actionId, first.actionId);
    await assert.rejects(f.service.applyAction(first.actionId), /dismissed/);
  });

  await t.test("GitHub refusing the creation reports the real reason and leaves the project unchanged", async () => {
    f.state.createError = new RepositoryCatalogError("refused", "GitHub rejected the request: Repository creation failed. (name already exists on this account)");
    const res = (await f.propose("refused", { kind: "create_repository", forge: "fake", name: "dupe", visibility: "public" })).result as any;
    const outcome = await f.service.applyAction(res.actionId);
    assert.equal(outcome.ok, false);
    assert.match(String((outcome as { error?: string }).error), /not created.*name already exists/);
    assert.equal((await f.repos()).length, 1);
    f.state.createError = null;
  });

  await t.test("an approved creation exists on the forge and is linked", async () => {
    const res = (await f.propose("ok", { kind: "create_repository", forge: "fake", owner: "acme", name: "new-thing", visibility: "private" })).result as any;
    assert.equal((await f.service.applyAction(res.actionId)).ok, true);
    assert.deepEqual(f.calls.create.at(-1), { owner: "acme", name: "new-thing", visibility: "private", description: undefined });
    assert.ok((await f.repos()).includes("https://fake.test/acme/new-thing.git"));
  });

  await t.test("creation that succeeds but cannot link names the new repository", async () => {
    // The created repository's remote is already part of the project, so linking is refused.
    f.state.created = choice("acme/billing");
    const res = (await f.propose("halfway", { kind: "create_repository", forge: "fake", name: "billing", visibility: "private" })).result as any;
    const outcome = await f.service.applyAction(res.actionId);
    assert.equal(outcome.ok, false);
    assert.match(String((outcome as { error?: string }).error), /Created acme\/billing .*linking it to the project failed/);
  });
});

test("the search tool reports each honest state", async () => {
  const ok = { list: async () => ({ repositories: [choice("acme/billing")], truncated: false }), create: async () => choice("a/b") };
  const tool = repositorySearchTool(() => ok);
  const ctx = { projectId: "p1", role: "pm", workstreamId: null } as any;
  assert.equal(((await tool.handler({ query: "bill" }, ctx)) as any).state, "ok");
  const failing = (error: Error | null) => repositorySearchTool(() => ({ ...ok, list: async () => { if (error) throw error; return { repositories: [], truncated: false }; } }));
  assert.equal(((await failing(null).handler({ query: "zzz" }, ctx)) as any).state, "no_matches");
  assert.equal(((await failing(new RepositoryCatalogError("no_connection", "Connect GitHub")).handler({}, ctx)) as any).state, "no_connection");
  assert.equal(((await failing(new RepositoryCatalogError("needs_reauthorization", "expired")).handler({}, ctx)) as any).state, "needs_reauthorization");
});

test("the PM's lease carries the repository search tool, so it can find repositories itself", async (t) => {
  const db = await seedAccounts(await openMemoryDb());
  await db.rows(`insert into projects(id,name,slug) values('p1','One','one')`);
  await db.rows(`insert into runtimes(id,name,token,status,capabilities) values('rt','Runtime','secret','online',$1::jsonb)`, [JSON.stringify({ adapters: ["codex"] })]);
  await startBuiltinPlugins(db);
  t.after(async () => {
    setPluginTools([]);
    setForges([]);
    await db.close();
  });
  const store = new EventStore(db);
  const commands = new CommandService(db, store, { mirrorPath: (id: string) => `/tmp/${id}` } as any, {} as any);
  const service = new PlanningService(db, store, commands, "/tmp/autopilot-pm-repo-tests", "http://localhost");

  const conversation = await service.create("p1");
  await service.message(conversation.id, { text: "Is there already a repo for this?", requestId: "search" });
  const lease = (await service.lease("rt", ["codex"]))!;
  const search = lease.chat!.toolGrants.find((grant) => grant.id === REPOSITORY_SEARCH);
  assert.ok(search, "the PM is granted repository search");
  assert.equal(search.url, `http://localhost${PLUGIN_TOOL_PATH}/${REPOSITORY_SEARCH}`);
  assert.match(search.usage ?? "", /autopilot tool autopilot\.github\.repository\.search/);
  assert.ok(lease.chat!.toolGrants.some((grant) => grant.id === "planning.action"), "the planning verbs stay");
  assert.equal(
    (await checkToolAccess(db, { leaseId: lease.runId, projectId: "p1", role: "pm", toolKey: REPOSITORY_SEARCH })).ok,
    true,
    "a call from this turn is allowed",
  );

  // Revoking the grant takes effect on the next call, without a new lease.
  await db.rows(`update tool_grants set revoked_at = now() where tool_id = (select id from tool_definitions where key = $1)`, [REPOSITORY_SEARCH]);
  assert.equal(
    (await checkToolAccess(db, { leaseId: lease.runId, projectId: "p1", role: "pm", toolKey: REPOSITORY_SEARCH })).ok,
    false,
  );
});
