// The workstreams area (docs/api/workstreams.yaml) against the running API.
import assert from "node:assert/strict";
import { existsSync } from "node:fs";
import path from "node:path";
import test from "node:test";
import { contract } from "./harness";
import { connectWorker } from "./worker";

test("workstream routes answer as documented", async (t) => {
  const api = await contract(t, ["workstreams"]);
  // Commands are the core area's route; sent raw so this test holds only its own area to the reference.

  // A workstream without a worker: its run stays queued, which is enough for the reads.
  const created = await api.command("task.create", { projectId: "proj_notes", title: "Add search" });
  assert.equal(created.status, 200);
  const id: string = created.body.result.workstreamId;
  const runId: string = created.body.result.runId;
  const ws = (route: string, options: Parameters<typeof api.call>[2] = {}, method = "get") =>
    api.call(method, `/api/workstreams/{id}${route}`, { ...options, params: { id, ...options.params } });
  const unknown = { params: { id: "ws_nope" } };

  // The workstream and its log.
  assert.equal((await api.call("get", "/api/workstreams")).status, 200);
  assert.equal((await ws("")).status, 200);
  assert.equal((await ws("", unknown)).status, 404);
  const events = await ws("/events", { query: { limit: 1 } });
  assert.equal(events.body.events.length, 1);
  assert.equal(events.body.hasMore, true);
  assert.equal((await ws("/events", { query: { before: events.body.events[0].seq } })).status, 200);
  assert.equal((await ws("/task-snapshot")).status, 200);
  assert.equal((await ws("/task-snapshot", unknown)).status, 404);
  assert.equal((await ws("/investigations/watches")).status, 200);
  assert.equal((await ws("/verify-status")).status, 200);

  // Changes: nothing to read yet, and no change request.
  assert.equal((await ws("/diff")).body.state, "unavailable");
  assert.equal((await ws("/diff", unknown)).status, 404);
  assert.equal((await api.call("get", "/api/runs/{id}/diff", { params: { id: runId } })).status, 200);
  assert.equal((await api.call("get", "/api/runs/{id}/diff", { params: { id: "run_nope" } })).status, 404);
  assert.equal((await ws("/change")).status, 404);

  // CI: unconfigured, then assigned to a provider that is not connected, then cleared.
  assert.equal((await ws("/ci")).body.state, "unconfigured");
  assert.equal((await ws("/ci", unknown)).status, 404);
  assert.equal((await ws("/ci/runs/{runId}", { params: { runId: "1" } })).status, 502);
  assert.equal((await ws("/ci/runs/{runId}", { params: { id: "ws_nope", runId: "1" } })).status, 404);
  assert.equal((await ws("/ci-source", { body: { provider: "nope", target: "x" } }, "put")).status, 400);
  assert.equal((await ws("/ci-source", { ...unknown, body: { provider: null } }, "put")).status, 404);
  assert.equal((await ws("/ci-source", { body: { provider: "github", target: "acme/notes-api" } }, "put")).body.state, "connection_required");
  assert.equal((await ws("/ci/runs/{runId}", { params: { runId: "1" } })).status, 409);
  assert.equal((await ws("/ci-source", { body: { provider: null } }, "put")).status, 200);

  // Verify steps need a checkout on this machine; there is none before a run is leased.
  await api.command("project.update", { projectId: "proj_notes", configuration: { playbook: { test: "echo verified", build: "sleep 30" } } });
  assert.equal((await ws("/verify-steps", unknown)).status, 404);
  assert.equal((await ws("/verify-steps/{step}/run", { params: { step: "test" } }, "post")).status, 400);
  assert.equal((await ws("/verify-steps/{step}/run", { params: { id: "ws_nope", step: "test" } }, "post")).status, 404);
  // Autopilot prepares the checkout itself, so a terminal opens even before a lease.
  const early = await ws("/terminals", { body: {} }, "post");
  assert.equal(early.status, 200);
  await api.call("delete", "/api/terminals/{id}", { params: { id: early.body.terminal.id } });
  assert.equal((await ws("/terminals", { ...unknown, body: {} }, "post")).status, 404);
  assert.equal((await ws("/terminals", unknown)).status, 404);
  // A worker's lease puts the workstream's checkout on this machine.
  const worker = await connectWorker(t, api, { capabilities: { adapters: ["scripted"], models: ["scripted/deterministic"], cwdWorktrees: true, protocol: 2, desktop: true, desktopKinds: ["container"] } });
  await worker.lease(() => true, "the run's lease");
  assert.ok(existsSync(path.join(api.api.dataDir, "worktrees", id, "home")), "the lease prepared the checkout");
  assert.equal((await ws("/verify-steps")).body.unavailable, null);

  // Step runs.
  const step = await ws("/verify-steps/{step}/run", { params: { step: "test" } }, "post");
  assert.equal(step.status, 200);
  assert.equal((await ws("/verify-steps/{step}/run", { params: { step: "run" } }, "post")).status, 400);
  const stepRun = (method: string, stepId: string, query?: Record<string, number>) =>
    api.call(method, "/api/step-runs/{id}", { params: { id: stepId }, query });
  for (let attempt = 0; attempt < 50; attempt += 1) {
    const read = await stepRun("get", step.body.run.id, { after: 0 });
    if (read.body.run.status !== "running") break;
    await new Promise((resolve) => setTimeout(resolve, 100));
  }
  assert.match((await stepRun("get", step.body.run.id, { after: 0 })).body.output, /verified/);
  const long = await ws("/verify-steps/{step}/run", { params: { step: "build" } }, "post");
  assert.equal((await stepRun("delete", long.body.run.id)).body.run.status, "stopping");
  assert.equal((await stepRun("get", "step_nope")).status, 404);
  assert.equal((await stepRun("delete", "step_nope")).status, 404);

  // Terminals.
  const opened = await ws("/terminals", { body: { name: "Tests", cols: 100, rows: 30 } }, "post");
  assert.equal(opened.status, 200);
  const terminal = { params: { id: opened.body.terminal.id } };
  assert.equal((await ws("/terminals")).body.terminals.length, 1);
  assert.equal((await api.call("post", "/api/terminals/{id}/input", { ...terminal, body: { data: "echo hi\n" } })).status, 200);
  assert.equal((await api.call("post", "/api/terminals/{id}/input", { ...terminal, body: { data: "" } })).status, 400);
  assert.equal((await api.call("post", "/api/terminals/{id}/input", { params: { id: "term_nope" }, body: { data: "x" } })).status, 404);
  const output = await api.call("get", "/api/terminals/{id}/output", { ...terminal, stream: true });
  assert.match(output.body, /"type":"snapshot"/);
  assert.equal((await api.call("get", "/api/terminals/{id}/output", { params: { id: "term_nope" } })).status, 404);
  assert.equal((await api.call("post", "/api/terminals/{id}/resize", { ...terminal, body: { cols: 120, rows: 40 } })).status, 200);
  assert.equal((await api.call("post", "/api/terminals/{id}/resize", { params: { id: "term_nope" }, body: { cols: 120, rows: 40 } })).status, 404);
  assert.equal((await api.call("delete", "/api/terminals/{id}", terminal)).status, 200);
  assert.equal((await api.call("delete", "/api/terminals/{id}", terminal)).status, 404);

  // Planning-view terminals work in a repository's main-branch checkout.
  const repo = { params: { id: "repo_notes" } };
  const repoUnknown = { params: { id: "repo_nope" } };
  assert.equal((await api.call("get", "/api/repositories/{id}/terminals", repo)).status, 200);
  assert.equal((await api.call("get", "/api/repositories/{id}/terminals", repoUnknown)).status, 404);
  assert.equal((await api.call("post", "/api/repositories/{id}/terminals", { ...repoUnknown, body: {} })).status, 404);
  const mainShell = await api.call("post", "/api/repositories/{id}/terminals", { ...repo, body: { name: "Main", cols: 100, rows: 30 } });
  assert.equal(mainShell.status, 200);
  await api.call("delete", "/api/terminals/{id}", { params: { id: mainShell.body.terminal.id } });

  // The kept virtual desktop: nothing is kept yet, so the viewer is told so, and the computer answers what it is asked.
  const answerDesktop = async (route: string, op: string, reply: Record<string, unknown>, options: Parameters<typeof api.call>[2] = {}, method = "get") => {
    const seen = worker.messages.length;
    const call = ws(route, options, method);
    const request = await worker.waitFor(() => worker.messages.slice(seen).find((message) => message.type === "desktop.exec" && message.op === op), `the desktop ${op}`);
    assert.equal(request.workstreamId, id, "a viewer operation names the workstream, not a run");
    assert.equal(request.runId, "");
    worker.send({ type: "workspace.exec.result", requestId: request.requestId, ok: true, ...reply });
    return { call: await call, request };
  };
  const none = await answerDesktop("/desktop", "state", { detail: "No desktop is kept for this workstream.", output: '{"state":"none"}' });
  assert.deepEqual(none.call.body, { state: "none", detail: "No desktop is kept for this workstream." });
  assert.equal((await ws("/desktop", unknown)).status, 404);
  const opening = await answerDesktop("/desktop/resume", "resume", { detail: "The desktop is open.", output: '{"state":"running"}' }, {}, "post");
  assert.equal(opening.call.body.state, "running");
  const frame = await answerDesktop("/desktop/frame", "frame", { detail: "1440×900", screenshot: { name: "desktop.png", mimeType: "image/png", data: "iVBORw0KGgo=" } });
  assert.equal(frame.call.status, 200);
  const input = await answerDesktop("/desktop/input", "input", { detail: "Sent 2 input events." }, { body: { events: [{ type: "pointer", x: 5, y: 6, buttons: 1 }, { type: "key", key: "return" }] } }, "post");
  assert.equal(input.request.args.events.length, 2);
  assert.equal((await ws("/desktop/input", { body: { events: [{ type: "exec" }] } }, "post")).status, 400);
  assert.equal((await ws("/desktop/input", { body: {} }, "post")).status, 400);
  const suspended = await answerDesktop("/desktop/suspend", "suspend", { detail: "Suspended the desktop.", output: '{"state":"suspended"}' }, {}, "post");
  assert.equal(suspended.call.body.state, "suspended");
  assert.equal((await ws("/desktop/resume", unknown, "post")).status, 404);
  for (const [route, op, method, options] of [
    ["/desktop/resume", "resume", "post", {}],
    ["/desktop/suspend", "suspend", "post", {}],
    ["/desktop/frame", "frame", "get", {}],
    ["/desktop/input", "input", "post", { body: { events: [{ type: "key", key: "return" }] } }],
  ] as const) {
    // The computer refuses (nothing is kept, or it is suspended): a conflict, with its words.
    const refused = await answerDesktop(route, op, { ok: false, detail: "No desktop is kept for this workstream." }, options, method);
    assert.equal(refused.call.status, 409, route);
    assert.equal(refused.call.body.error, "No desktop is kept for this workstream.");
    if (route !== "/desktop/resume") assert.equal((await ws(route, { ...unknown, ...options }, method)).status, 404, route);
  }

  // Archive and restore.
  assert.equal((await ws("/archive", {}, "post")).body.result.archived, true);
  const released = await worker.waitFor(() => worker.messages.find((message) => message.type === "desktops.release"), "the kept desktop's release");
  assert.deepEqual(released.workstreamIds, [id], "archiving deletes the workstream's kept desktop");
  assert.equal((await api.call("get", "/api/workstreams", { query: { archived: "1" } })).body.workstreams[0].id, id);
  assert.equal((await ws("/unarchive", {}, "post")).body.result.archived, false);
  assert.equal((await ws("/archive", unknown, "post")).status, 400);
  assert.equal((await ws("/unarchive", unknown, "post")).status, 400);

  api.done();
});
