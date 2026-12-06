import assert from "node:assert/strict";
import test from "node:test";
import type { ToolRole } from "@autopilot/contracts";
import { openMemoryDb } from "../../apps/plugin-host/src/db/testing";
import { resolveLeaseToolGrants } from "../../apps/plugin-host/src/domain/tools";
import { memoryStorage, startBuiltinPlugins } from "../../apps/plugin-host/src/plugins/testing";
import { graphqlOperationTypes, linearAgentTools } from "./agent-tools";
import type { FetchLike } from "./linear";

const READ = "autopilot.linear.read";
const COMMENT = "autopilot.linear.comment";
const WRITE = "autopilot.linear.write";

async function fixture() {
  const db = await openMemoryDb();
  await db.rows(`insert into projects(id,name,slug) values('p1','Alpha','alpha'),('p2','Beta','beta')`);
  // Alpha has Linear connected; Beta has none.
  await db.rows(
    `insert into project_integrations (id, project_id, provider, name, config)
     values ('int1','p1','linear','Linear','{"apiKey":"lin_api_secret","teamId":"team_1"}')`,
  );
  const runtime = await startBuiltinPlugins(db);
  return { db, runtime, close: () => db.close() };
}

async function leased(db: Awaited<ReturnType<typeof fixture>>["db"], projectId: string, role: ToolRole): Promise<string[]> {
  const resolved = await resolveLeaseToolGrants(db, { projectId, role, endpoints: {}, apiBaseUrl: "http://api" });
  return resolved.grants.map((grant) => grant.id).filter((id) => id.startsWith("autopilot.linear."));
}

test("a project's Linear connection reaches its agents, with access by role", async (t) => {
  const f = await fixture();
  t.after(f.close);

  // The engineer reads and comments; it cannot change the board.
  assert.deepEqual((await leased(f.db, "p1", "engineering")).sort(), [COMMENT, READ]);
  // The project manager reads and writes.
  assert.deepEqual((await leased(f.db, "p1", "pm")).sort(), [COMMENT, READ, WRITE]);
  // A project without a Linear connection is not offered tools it cannot use.
  assert.deepEqual(await leased(f.db, "p2", "engineering"), []);
  assert.deepEqual(await leased(f.db, "p2", "pm"), []);
});

function fakeLinearApi() {
  const sent: Array<{ authorization: string; query: string; variables: Record<string, unknown> }> = [];
  const fetchImpl: FetchLike = async (_url, init) => {
    const body = JSON.parse(init?.body ?? "{}");
    sent.push({ authorization: String(init?.headers?.authorization ?? ""), query: body.query, variables: body.variables });
    let data: unknown = { viewer: { id: "u1" } };
    if (/CommentIssue/.test(body.query)) data = { issue: body.variables.id === "ENG-404" ? null : { id: "uuid-12", identifier: "ENG-12" } };
    if (/commentCreate/.test(body.query)) data = { commentCreate: { success: true, comment: { id: "c1", url: "https://linear.app/c1" } } };
    return { ok: true, status: 200, json: async () => ({ data }) };
  };
  return { sent, fetchImpl };
}

const context = (projectId: string, role: string) => ({ projectId, role, workstreamId: null, storage: memoryStorage(), log() {} });

test("the tools pass the project's own key through and keep read separate from write", async (t) => {
  const f = await fixture();
  t.after(f.close);
  const api = fakeLinearApi();
  const [read, comment, write] = linearAgentTools(f.db, api.fetchImpl);

  assert.deepEqual(await read!.handler({ query: "{ viewer { id } }" }, context("p1", "engineering")), { data: { viewer: { id: "u1" } } });
  assert.equal(api.sent[0]!.authorization, "lin_api_secret");

  const refused = (await read!.handler(
    { query: "# a comment\nmutation Up { issueUpdate(id: \"x\", input: {}) { success } }" },
    context("p1", "engineering"),
  )) as { state: string };
  assert.equal(refused.state, "refused");
  assert.equal(api.sent.length, 1, "a refused mutation never reaches Linear");

  assert.deepEqual(await comment!.handler({ issue: "ENG-12", body: "Looked into it." }, context("p1", "engineering")), {
    issue: "ENG-12",
    comment: { id: "c1", url: "https://linear.app/c1" },
  });
  assert.deepEqual(api.sent.at(-1)!.variables, { input: { issueId: "uuid-12", body: "Looked into it." } });
  assert.equal(((await comment!.handler({ issue: "ENG-404", body: "x" }, context("p1", "engineering"))) as { state: string }).state, "not_found");

  await write!.handler({ query: "mutation { issueUpdate(id: \"x\", input: {}) { success } }" }, context("p1", "pm"));
  assert.match(api.sent.at(-1)!.query, /issueUpdate/);

  assert.equal(((await read!.handler({ query: "{ viewer { id } }" }, context("p2", "engineering"))) as { state: string }).state, "no_connection");
});

test("only top-level operations count as mutations", () => {
  assert.deepEqual([...graphqlOperationTypes("{ issue(id: \"mutation\") { title } }")], ["query"]);
  assert.deepEqual([...graphqlOperationTypes("query Q { mutation: issue(id: \"a\") { title } }")], ["query"]);
  assert.deepEqual([...graphqlOperationTypes('query A { a } """doc""" mutation B { b }')].sort(), ["mutation", "query"]);
  assert.deepEqual([...graphqlOperationTypes("fragment F on Issue { id } subscription S { s }")], ["subscription"]);
});
