// The projects area (docs/api/projects.yaml) against the running API.
import assert from "node:assert/strict";
import test from "node:test";
import { contract } from "./harness";

test("project routes answer as documented", async (t) => {
  const api = await contract(t, ["projects"]);
  const project = { id: "proj_notes" };
  const unknown = { id: "proj_missing" };

  // Projects and what hangs off them.
  assert.equal((await api.call("get", "/api/projects")).status, 200);
  assert.equal((await api.call("get", "/api/projects/{id}", { params: project })).status, 200);
  assert.equal((await api.call("get", "/api/projects/{id}", { params: unknown })).status, 404);
  assert.equal((await api.call("get", "/api/projects/{id}/ci", { params: project })).status, 200);
  assert.deepEqual((await api.call("get", "/api/projects/{id}/ci", { params: unknown })).body, { repositories: [] });
  assert.equal((await api.call("get", "/api/projects/{id}/environments", { params: project })).status, 200);
  assert.equal((await api.call("get", "/api/projects/{id}/environments", { params: unknown })).status, 404);
  assert.equal((await api.call("get", "/api/projects/{id}/vault", { params: project })).status, 200);
  assert.equal((await api.call("get", "/api/projects/{id}/mcps", { params: project })).status, 200);
  assert.equal((await api.call("get", "/api/projects/{id}/mcps", { params: unknown })).status, 404);
  assert.equal((await api.call("get", "/api/projects/{id}/vault", { params: unknown })).status, 404);
  assert.equal((await api.call("get", "/api/projects/{id}/mcps", { params: project })).status, 200);
  assert.equal((await api.call("get", "/api/projects/{id}/mcps", { params: unknown })).status, 404);

  // The workflow: read the default, save it back, and refuse what is invalid.
  const workflow = await api.call("get", "/api/projects/{id}/workflow", { params: project });
  assert.equal(workflow.body.source, "default");
  assert.equal((await api.call("get", "/api/projects/{id}/workflow", { params: unknown })).status, 404);
  const saved = await api.call("put", "/api/projects/{id}/workflow", { params: project, body: { workflow: workflow.body.workflow } });
  assert.equal(saved.status, 200);
  assert.equal(saved.body.source, "saved");
  assert.equal((await api.call("put", "/api/projects/{id}/workflow", { params: project, body: { workflow: { version: 1 } } })).body.issues.length > 0, true);
  assert.equal((await api.call("put", "/api/projects/{id}/workflow", { params: project, body: {} })).status, 400);
  assert.equal((await api.call("put", "/api/projects/{id}/workflow", { params: unknown, body: { workflow: workflow.body.workflow } })).status, 404);

  // Integrations: a Linear connection without a key syncs with an error, not a failure.
  assert.equal((await api.call("get", "/api/projects/{id}/integrations", { params: unknown })).status, 404);
  const sync = "/api/projects/{id}/integrations/{integrationId}/sync";
  assert.equal((await api.call("post", sync, { params: { ...project, integrationId: "int_missing" } })).status, 400);
  const linear = await api.command("project.integration.save", { projectId: project.id, provider: "linear", name: "Linear", config: {} });
  const integrationId: string = linear.body.result.integration.id;
  assert.equal((await api.call("get", "/api/projects/{id}/integrations", { params: project })).body.integrations.length, 1);
  const synced = await api.call("post", sync, { params: { ...project, integrationId } });
  assert.equal(synced.status, 200);
  assert.equal(synced.body.result.errors.length, 1);

  // GitHub: without an OAuth app or a credential, each route refuses.
  assert.equal((await api.call("get", "/api/integrations/github/oauth/status")).body.available, false);
  assert.equal((await api.call("get", "/api/projects/{id}/integrations/github/repositories", { params: project, query: { query: "notes" } })).status, 400);
  assert.equal((await api.call("post", "/api/projects/{id}/integrations/github/oauth/start", { params: project, body: {} })).status, 400);
  assert.equal((await api.call("post", "/api/projects/{id}/integrations/github/oauth/start", { params: unknown, body: {} })).status, 400);
  assert.equal((await api.call("post", "/api/projects/{id}/integrations/github/oauth/{flowId}/poll", { params: { ...project, flowId: "ghflow_missing" } })).status, 400);

  // Tickets.
  const created = await api.command("projectTask.create", { projectId: project.id, title: "Pin notes", objective: "Let a note be pinned." });
  const taskId: string = created.body.result.task.id;
  assert.equal((await api.call("get", "/api/project-tasks")).body.tasks.length, 1);
  assert.equal((await api.call("get", "/api/project-tasks", { query: { projectId: unknown.id, projectIds: `${project.id},proj_other` } })).body.tasks.length, 1);
  assert.equal((await api.call("get", "/api/project-tasks/{id}", { params: { id: taskId } })).body.task.objective, "Let a note be pinned.");
  assert.equal((await api.call("get", "/api/project-tasks/{id}", { params: { id: "ptask_missing" } })).status, 404);

  // Notes.
  const note = await api.command("projectNote.create", { projectId: project.id, title: "Pinning", body: "Pin notes to the top." });
  const noteId: string = note.body.result.note.id;
  const notes = "/api/projects/{projectId}/notes";
  assert.equal((await api.call("get", notes, { params: { projectId: project.id }, query: { q: "Pin", status: "raw", includeArchived: "1", includeDismissed: "true" } })).body.notes.length, 1);
  assert.equal((await api.call("get", notes, { params: { projectId: project.id }, query: { status: "bogus" } })).status, 400);
  assert.equal((await api.call("get", notes, { params: { projectId: unknown.id } })).status, 404);
  const one = "/api/projects/{projectId}/notes/{noteId}";
  assert.equal((await api.call("get", one, { params: { projectId: project.id, noteId } })).body.note.body, "Pin notes to the top.");
  assert.equal((await api.call("get", one, { params: { projectId: project.id, noteId: "pnote_missing" } })).status, 404);
  assert.equal((await api.call("get", one, { params: { projectId: unknown.id, noteId } })).status, 404);

  // The capture tray: the only project, so the capture is filed there.
  const capture = await api.command("note.capture", { body: "Captured idea" });
  const captureId: string = capture.body.result.capture.id;
  assert.equal((await api.call("get", "/api/note-captures")).body.captures.length, 1);
  assert.equal((await api.call("get", "/api/note-captures/{id}", { params: { id: captureId } })).status, 200);
  assert.equal((await api.call("get", "/api/note-captures/{id}", { params: { id: "ncap_missing" } })).status, 404);

  // Conductor: none on this machine.
  assert.equal((await api.call("get", "/api/import/conductor")).body.available, false);

  api.done();
});
