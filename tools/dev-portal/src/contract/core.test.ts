// The core area (docs/api/core.yaml) against the running API. The API runs
// with the operator token required, so the worker route's 401 can be seen.
import assert from "node:assert/strict";
import test from "node:test";
import { contract, type CallOptions } from "./harness";

const TOKEN = "contract-test-operator-token-0123456789";
// A 1×1 PNG.
const PNG = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

test("core routes answer as documented", async (t) => {
  const api = await contract(t, ["core"], { AUTOPILOT_API_TOKEN: TOKEN });
  const call = (method: string, path: string, options: CallOptions = {}) => api.call(method, path, { token: TOKEN, ...options });
  const command = (type: string, payload: unknown, headers: Record<string, string> = {}) => api.command(type, payload, { token: TOKEN, headers });

  // Commands: one that runs (with an image, to read back below), and refusals.
  const created = await command("task.create", {
    projectId: "proj_notes",
    title: "Pin notes",
    objective: "Let a note be pinned.",
    attachments: [{ name: "dot.png", mimeType: "image/png", data: PNG }],
  });
  assert.equal(created.status, 200);
  const workstreamId: string = created.body.result.workstreamId;
  assert.equal((await command("project.rename", {})).status, 400);
  assert.equal((await command("projectNote.create", {})).status, 400);
  assert.equal((await call("post", "/api/commands", { body: "{" })).body.statusCode, 400);

  // Idempotency: the second request with the key gets the first answer back.
  const key = { "x-idempotency-key": "contract-core-1" };
  const first = await command("projectNote.create", { projectId: "proj_notes", title: "Pinning", body: "Pin notes to the top." }, key);
  const again = await command("projectNote.create", { projectId: "proj_notes", title: "Other" }, key);
  assert.equal(again.body.result.noteId, first.body.result.noteId);
  const noteId: string = first.body.result.noteId;

  // Chats.
  const chat = "/api/chat/{surface}/{id}";
  const page = await call("get", chat, { params: { surface: "workstream", id: workstreamId }, query: { limit: 50 } });
  assert.equal(page.status, 200);
  assert.equal((await call("get", chat, { params: { surface: "workstream", id: workstreamId }, query: { limit: 0 } })).status, 400);
  assert.equal((await call("get", chat, { params: { surface: "workstream", id: "ws_missing" } })).status, 404);
  assert.equal((await call("get", chat, { params: { surface: "nope", id: "x" } })).status, 404);

  // The image the task carried, by the id its chat entry names.
  const attachment = page.body.entries.flatMap((entry: { attachments?: Array<{ id: string }> }) => entry.attachments ?? [])[0];
  const image = await call("get", "/api/attachments/{id}", { params: { id: attachment.id } });
  assert.equal(image.status, 200);
  assert.equal(image.headers.get("content-type"), "image/png");
  assert.equal((await call("get", "/api/attachments/{id}", { params: { id: "att_missing" } })).status, 404);

  // References.
  const references = await call("get", "/api/references", { query: { ids: `${workstreamId},${noteId},x_1` } });
  assert.deepEqual(references.body.references.map((reference: { id: string }) => reference.id), [workstreamId, noteId]);
  const tooMany = Array.from({ length: 101 }, (_, index) => `ws_${index}`).join(",");
  assert.equal((await call("get", "/api/references", { query: { ids: tooMany } })).status, 400);

  // Snapshot, stream and workspace.
  const snapshot = await call("get", "/api/snapshot");
  assert.equal(snapshot.status, 200);
  assert.equal((await call("get", "/api/stream", { query: { cursor: snapshot.body.cursor }, stream: true })).status, 200);
  assert.equal((await call("get", "/api/stream", { headers: { "last-event-id": "1" }, stream: true })).status, 200);
  assert.equal((await call("get", "/api/workspace")).status, 200);

  // The worker's socket: a plain GET is not served, and without the token it is refused first.
  assert.equal((await call("get", "/api/worker")).status, 404);
  assert.equal((await api.call("get", "/api/worker")).status, 401);
  // The worker hub's link is never reachable on the public port.
  assert.equal((await call("get", "/api/internal/worker-hub")).status, 404);
  assert.equal((await api.call("get", "/api/internal/worker-hub")).status, 401);
  // The plugin host's link takes only the secret the server gave its TypeScript API, whatever the operator token.
  assert.equal((await call("post", "/api/internal/plugin-host", { body: { pluginId: "x", method: "tool", params: {} } })).status, 401);
  // Nor is preparing a terminal's checkout, which only the server asks the TypeScript API for.
  for (const area of ["workstreams", "repositories"]) {
    const route = `/api/internal/checkouts/${area}/{id}`;
    assert.equal((await call("post", route, { params: { id: "ws_1" } })).status, 404);
    assert.equal((await api.call("post", route, { params: { id: "ws_1" } })).status, 401);
  }

  api.done();
});
