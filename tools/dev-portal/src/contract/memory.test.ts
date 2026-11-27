// The memory area (docs/api/memory.yaml) against the running API.
import assert from "node:assert/strict";
import test from "node:test";
import { contract } from "./harness";

test("memory routes answer as documented", async (t) => {
  const api = await contract(t, ["memory"]);
  const projectId = "proj_notes";
  // A second project to share with. Created directly: commands are the core area's to check.
  const created = await fetch(`${api.api.base}/api/commands`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ type: "project.create", payload: { name: "Mobile app" } }),
  });
  const otherId: string = ((await created.json()) as { result: { projectId: string } }).result.projectId;

  // Search: an empty project, then the refusals.
  const search = await api.call("get", "/api/projects/{projectId}/memories", { params: { projectId }, query: { query: "export", status: "all", limit: 5 } });
  assert.equal(search.status, 200);
  assert.equal(search.body.state, "empty");
  assert.equal((await api.call("get", "/api/projects/{projectId}/memories", { params: { projectId }, query: { limit: 99 } })).status, 400);
  assert.equal((await api.call("get", "/api/projects/{projectId}/memories", { params: { projectId: "nope" } })).status, 404);

  // The index.
  assert.equal((await api.call("get", "/api/projects/{projectId}/memories/status", { params: { projectId } })).status, 200);
  assert.equal((await api.call("get", "/api/projects/{projectId}/memories/status", { params: { projectId: "nope" } })).status, 404);
  assert.equal((await api.call("post", "/api/projects/{projectId}/memories/rebuild-index", { params: { projectId } })).status, 200);
  assert.equal((await api.call("post", "/api/projects/{projectId}/memories/rebuild-index", { params: { projectId: "nope" } })).status, 404);

  // What workers proposed and what they were given.
  assert.equal((await api.call("get", "/api/projects/{projectId}/memories/candidates", { params: { projectId }, query: { status: "all" } })).status, 200);
  assert.equal((await api.call("get", "/api/projects/{projectId}/memories/candidates", { params: { projectId: "nope" } })).status, 404);
  assert.equal((await api.call("get", "/api/projects/{projectId}/memories/worker-contexts", { params: { projectId } })).status, 200);
  assert.equal((await api.call("get", "/api/projects/{projectId}/memories/worker-contexts", { params: { projectId: "nope" } })).status, 404);
  const context = await api.call("get", "/api/workstreams/{id}/memory-context", { params: { id: "ws_none" } });
  assert.equal(context.status, 200);
  assert.equal(context.body.context, null);

  // One memory: refusals only, since only a PM turn writes a memory.
  const id = "mem_missing";
  assert.equal((await api.call("get", "/api/projects/{projectId}/memories/{id}", { params: { projectId, id } })).status, 404);
  assert.equal((await api.call("patch", "/api/projects/{projectId}/memories/{id}", { params: { projectId, id }, body: {} })).status, 400);
  assert.equal((await api.call("patch", "/api/projects/{projectId}/memories/{id}", { params: { projectId, id }, body: { expectedRevision: 1 } })).status, 404);
  const share = (body: unknown, owner = projectId) => api.call("post", "/api/projects/{projectId}/memories/{id}/share", { params: { projectId: owner, id }, body });
  assert.equal((await share({ projectId })).status, 400, "a memory is already visible to its own project");
  assert.equal((await share({ projectId: otherId })).status, 400, "only the owner can share a memory");
  assert.equal((await share({ projectId: "nope" })).status, 404);
  assert.equal((await share({ projectId: otherId }, "nope")).status, 404);

  api.done();
});
