// The MCP area (docs/api/mcp.yaml) against the running API.
import assert from "node:assert/strict";
import test from "node:test";
import { contract } from "./harness";

test("MCP routes answer as documented", async (t) => {
  const api = await contract(t, ["mcp"]);

  assert.equal((await api.call("get", "/api/mcp")).status, 200);

  // Clients: create one granted on the seeded project, and refuse what is invalid.
  const created = await api.call("post", "/api/mcp/clients", { body: { name: "Contract test", projectId: "proj_notes" } });
  assert.equal(created.status, 201);
  const id: string = created.body.client.id;
  const token: string = created.body.token;
  assert.equal((await api.call("post", "/api/mcp/clients", { body: { name: "" } })).status, 400);
  assert.equal((await api.call("get", "/api/mcp/clients")).status, 200);

  // The protocol itself.
  const rpc = (body: unknown, key = token) => api.call("post", "/api/mcp", { body, token: key });
  assert.equal((await rpc({ jsonrpc: "2.0", id: 1, method: "initialize", params: { protocolVersion: "2025-03-26" } })).status, 200);
  const tools = await rpc([{ jsonrpc: "2.0", id: 2, method: "tools/list" }, { jsonrpc: "2.0", method: "notifications/initialized" }]);
  assert.equal(tools.status, 200);
  assert.equal(tools.body.length, 1, "a notification in a batch gets no answer");
  const listed = await rpc({ jsonrpc: "2.0", id: 3, method: "tools/call", params: { name: "list_projects", arguments: {} } });
  assert.equal(listed.body.result.isError, false);
  assert.equal((await rpc({ jsonrpc: "2.0", method: "notifications/initialized" })).status, 202);
  assert.equal((await rpc([])).status, 400);
  assert.equal((await rpc({ jsonrpc: "2.0", id: 4, method: "ping" }, "apmcp_not-a-token")).status, 401);
  assert.equal((await api.call("post", "/api/mcp", { body: { jsonrpc: "2.0", id: 5, method: "ping" } })).status, 401);

  // Grants.
  assert.equal((await api.call("put", "/api/mcp/clients/{id}/grants/{projectId}", { params: { id, projectId: "proj_notes" }, body: { scopes: ["project:read"] } })).status, 200);
  assert.equal((await api.call("put", "/api/mcp/clients/{id}/grants/{projectId}", { params: { id, projectId: "nope" }, body: { scopes: [] } })).status, 400);
  assert.equal((await api.call("delete", "/api/mcp/clients/{id}/grants/{projectId}", { params: { id, projectId: "proj_notes" } })).status, 200);
  assert.equal((await api.call("delete", "/api/mcp/clients/{id}/grants/{projectId}", { params: { id, projectId: "proj_notes" } })).status, 404);

  // The audit log.
  assert.equal((await api.call("get", "/api/mcp/calls", { query: { clientId: id, limit: 10 } })).status, 200);

  // Rotate, then revoke; both refuse a client that is gone.
  assert.equal((await api.call("post", "/api/mcp/clients/{id}/rotate", { params: { id } })).status, 200);
  assert.equal((await api.call("post", "/api/mcp/clients/{id}/revoke", { params: { id } })).status, 200);
  assert.equal((await api.call("post", "/api/mcp/clients/{id}/revoke", { params: { id } })).status, 404);
  assert.equal((await api.call("post", "/api/mcp/clients/{id}/rotate", { params: { id } })).status, 404);

  api.done();
});
