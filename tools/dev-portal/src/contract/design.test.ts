// The design area (docs/api/design.yaml) against the running API.
import assert from "node:assert/strict";
import test from "node:test";
import { contract } from "./harness";

test("design and canvas routes answer as documented", async (t) => {
  const api = await contract(t, ["design"]);
  const project = { projectId: "proj_notes" };
  // Commands set state up. They are sent raw: what they answer is the core area's to document, not this one's.
  const command = async (type: string, payload: unknown) => {
    const response = await fetch(`${api.api.base}/api/commands`, { method: "POST", headers: { "content-type": "application/json" }, body: JSON.stringify({ type, payload }) });
    const body = await response.json();
    assert.equal(body.ok, true, `${type}: ${body.error}`);
    return body.result;
  };

  // A feature ticket that needs design gets a design ticket and its review.
  const designTicket = async (title: string): Promise<string> => {
    const created = await command("projectTask.create", { projectId: "proj_notes", title, needsDesign: true });
    return created.task.designTicket.id;
  };
  const ticketId = await designTicket("Search page");

  // Design reviews and capabilities.
  assert.equal((await api.call("get", "/api/design/capabilities", { query: { projectId: "proj_notes" } })).status, 200);
  assert.equal((await api.call("get", "/api/design/capabilities")).status, 400);
  assert.equal((await api.call("get", "/api/design/capabilities", { query: { projectId: "nope" } })).status, 404);
  const reviews = await api.call("get", "/api/design/reviews", { query: { projectId: "proj_notes", projectTaskId: ticketId } });
  assert.equal(reviews.status, 200);
  assert.equal(reviews.body.reviews.length, 1);
  const id: string = reviews.body.reviews[0].id;
  assert.equal((await api.call("get", "/api/design/reviews/{id}", { params: { id } })).status, 200);
  assert.equal((await api.call("get", "/api/design/reviews/{id}", { params: { id: "dreview_nope" } })).status, 404);

  // The canvas, its agent, and edits.
  assert.equal((await api.call("get", "/api/canvas/{projectId}", { params: project })).status, 200);
  assert.equal((await api.call("get", "/api/canvas/{projectId}", { params: { projectId: "nope" } })).status, 404);
  assert.equal((await api.call("post", "/api/canvas/{projectId}/agent", { params: project })).status, 200);
  assert.equal((await api.call("post", "/api/canvas/{projectId}/agent", { params: { projectId: "nope" } })).status, 404);
  const ops = (body: unknown, projectId = "proj_notes") => api.call("post", "/api/canvas/{projectId}/ops", { params: { projectId }, body });
  assert.equal((await ops({ ops: [{ op: "room.add", id: "app", title: "App", role: "app" }, { op: "frame.add", id: "home", room: "app", name: "Home" }] })).status, 200);
  assert.equal((await ops({ ops: [] })).status, 400);
  assert.equal((await ops({ ops: [{ op: "frame.remove", frame: "missing" }] })).status, 400);
  assert.equal((await ops({ ops: [{ op: "frame.remove", frame: "home" }] }, "nope")).status, 404);

  // A draft waits as the pending change; a later edit makes it stale.
  const pending = (decision: string) => api.call("post", "/api/canvas/{projectId}/pending/{decision}", { params: { ...project, decision } });
  assert.equal((await ops({ ops: [{ op: "frame.add", id: "search", room: "app", name: "Search" }], draft: true })).status, 200);
  const withPreview = await api.call("get", "/api/canvas/{projectId}", { params: project });
  assert.ok(withPreview.body.preview, "a pending change has a preview");
  assert.equal((await ops({ ops: [{ op: "frame.update", frame: "home", note: "Start here" }] })).status, 200);
  assert.equal((await pending("accept")).status, 409);
  assert.equal((await pending("refresh")).status, 200);
  assert.equal((await pending("accept")).status, 200);
  assert.equal((await pending("dismiss")).status, 400);
  assert.equal((await pending("bogus")).status, 400);

  // History.
  assert.equal((await api.call("get", "/api/canvas/{projectId}/versions/{revision}", { params: { ...project, revision: "1" } })).status, 200);
  assert.equal((await api.call("get", "/api/canvas/{projectId}/versions/{revision}", { params: { ...project, revision: "99" } })).status, 404);
  const restore = (body: unknown) => api.call("post", "/api/canvas/{projectId}/restore", { params: project, body });
  assert.equal((await restore({ revision: 1, title: "Back to the start" })).status, 200);
  assert.equal((await restore({ revision: 99 })).status, 400);
  assert.equal((await restore({ revision: -1 })).status, 400);

  // A design ticket: refused before pickup, then picked up, edited, chosen and approved.
  const ticket = (action: string, body?: unknown, params: Record<string, string> = { ...project, ticketId }) =>
    api.call("post", `/api/canvas/{projectId}/tickets/{ticketId}/${action}`, { params, body });
  const roundOne = { ops: [{ op: "room.add", id: "r1", title: "Round 1" }, { op: "frame.add", id: "p1", room: "r1", name: "Search" }] };
  assert.equal((await api.call("get", "/api/canvas/{projectId}/tickets/{ticketId}", { params: { ...project, ticketId } })).status, 200);
  assert.equal((await api.call("get", "/api/canvas/{projectId}/tickets/{ticketId}", { params: { ...project, ticketId: "ptask_nope" } })).status, 404);
  assert.equal((await ticket("ops", roundOne)).status, 400);
  assert.equal((await ticket("reset")).status, 400);
  assert.equal((await ticket("pickup", { view: "missing" })).status, 400);
  assert.equal((await ticket("pickup", undefined, { ...project, ticketId: "ptask_nope" })).status, 404);
  const picked = await ticket("pickup", { view: "home" });
  assert.equal(picked.status, 200);
  assert.equal(picked.body.firstPickup, true);
  assert.equal((await ticket("pickup")).body.firstPickup, false);
  assert.equal((await ticket("ops", roundOne)).status, 200);
  assert.equal((await ticket("ops", { ops: [{ op: "room.add", title: "App", role: "app" }] })).status, 400);
  assert.equal((await ticket("ops", roundOne, { ...project, ticketId: "ptask_nope" })).status, 404);
  assert.equal((await ticket("approve")).status, 400, "nothing is chosen yet");
  assert.equal((await ticket("choose", { frame: "missing" })).status, 400);
  assert.equal((await ticket("choose", { frame: "p1" }, { ...project, ticketId: "ptask_nope" })).status, 404);
  assert.equal((await ticket("choose", { frame: "p1" })).status, 200);
  assert.equal((await ticket("approve", undefined, { ...project, ticketId: "ptask_nope" })).status, 404);
  assert.equal((await ticket("approve")).status, 200);
  assert.equal((await ticket("reset")).status, 400, "an approved ticket cannot start over");

  // Reset a second ticket once it is picked up.
  const second = { ...project, ticketId: await designTicket("Profile") };
  assert.equal((await ticket("pickup", { view: null }, second)).status, 200);
  assert.equal((await ticket("reset", undefined, second)).status, 200);
  assert.equal((await ticket("reset", undefined, { ...project, ticketId: "ptask_nope" })).status, 404);

  // Turned off, the plugin's routes answer 404.
  await command("plugin.disable", { pluginId: "autopilot.canvas" });
  const off = { ...project, ticketId, decision: "accept", revision: "1" };
  for (const [method, path, body] of [
    ["get", "/api/canvas/{projectId}"],
    ["post", "/api/canvas/{projectId}/pending/{decision}"],
    ["post", "/api/canvas/{projectId}/restore", { revision: 0 }],
    ["get", "/api/canvas/{projectId}/versions/{revision}"],
  ] as const) {
    const answer = await api.call(method, path, { params: off, body });
    assert.equal(answer.status, 404, `${method} ${path} while the plugin is off`);
    assert.equal(answer.body.error, "The plugin that serves this is turned off.");
  }

  api.done();
});
