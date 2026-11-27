// The tool library (docs/api/tools.yaml) against the running API.
import assert from "node:assert/strict";
import test from "node:test";
import { contract } from "./harness";

test("tool library routes answer as documented", async (t) => {
  const api = await contract(t, ["tools"]);
  const projectId = "proj_notes";

  assert.equal((await api.call("get", "/api/tools/roles")).status, 200);
  assert.equal((await api.call("get", "/api/tools/secrets", { query: { projectId } })).status, 200);

  // Create a definition; a second one with the same key is refused.
  const definition = {
    key: "contract.search",
    name: "Contract search",
    description: "Finds things",
    permission: "search:read",
    parameters: [{ name: "query", type: "string", description: "What to find", required: true }],
  };
  const created = await api.call("post", "/api/tools", { body: definition });
  assert.equal(created.status, 200);
  const id: string = created.body.tool.id;
  assert.equal((await api.call("post", "/api/tools", { body: definition })).status, 400);

  // Edit it: a new version, then the same edit again changes nothing.
  const edit = { name: "Contract search v2" };
  const edited = await api.call("put", "/api/tools/{id}", { params: { id }, body: edit });
  assert.equal(edited.status, 200);
  assert.equal(edited.body.currentVersion, 2);
  assert.equal((await api.call("put", "/api/tools/{id}", { params: { id }, body: edit })).status, 400);
  assert.equal((await api.call("put", "/api/tools/{id}", { params: { id: "tool_missing" }, body: edit })).status, 404);

  // Grants: to the project at version 1, refusals, then revoke.
  const grants = "/api/tools/{id}/grants";
  const granted = await api.call("post", grants, { params: { id }, body: { scopeKind: "project", scopeId: projectId, version: 1 } });
  assert.equal(granted.status, 200);
  const grantId: string = granted.body.grant.id;
  assert.equal((await api.call("post", grants, { params: { id }, body: { scopeKind: "role", scopeId: "design", version: 9 } })).status, 400);
  assert.equal((await api.call("post", grants, { params: { id: "tool_missing" }, body: { scopeKind: "role", scopeId: "pm" } })).status, 404);

  const effective = await api.call("get", "/api/tools/effective", { query: { projectId, role: "pm" } });
  assert.equal(effective.status, 200);
  assert.ok(effective.body.grants.some((grant: { key: string }) => grant.key === "contract.search"), "a project grant applies to every role");
  assert.equal((await api.call("get", "/api/tools/effective", { query: { projectId, role: "nobody" } })).status, 400);

  assert.equal((await api.call("delete", "/api/tools/{id}/grants/{grantId}", { params: { id, grantId } })).status, 200);
  assert.equal((await api.call("delete", "/api/tools/{id}/grants/{grantId}", { params: { id, grantId: "toolg_missing" } })).status, 404);

  const listed = await api.call("get", "/api/tools", { query: { projectId } });
  assert.equal(listed.status, 200);
  assert.ok(listed.body.tools.some((tool: { id: string }) => tool.id === id));

  api.done();
});
