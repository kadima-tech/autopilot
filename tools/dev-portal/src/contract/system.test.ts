// System and session (docs/api/system.yaml) against the running API.
import assert from "node:assert/strict";
import test from "node:test";
import { contract, type CallOptions } from "./harness";

/** The operator token the API runs with, so the auth routes answer as they do on a shared control plane. */
const TOKEN = "contract-operator-token-0123456789";

/** A bug report's `context` as the native app sends it. */
const reportContext = {
  reportedAt: "2026-11-27T10:00:00.000Z",
  view: { name: "board", label: "Board", route: "/board", url: "autopilot://board" },
  selection: { projectFilter: "", project: null, workstream: null, projectTask: null },
  app: { commit: "abc", branch: "main", startedAt: "2026-11-27T09:00:00.000Z", shell: "native", desktopPlatform: "linux" },
  runtime: { connection: "connected", runtimesOnline: 0, runtimes: [], harnesses: [], uiStall: null },
  environment: { userAgent: "contract", platform: "linux", language: "en", viewport: "1280x800", pixelRatio: 1, timeZone: "UTC" },
  errors: [],
};

test("system and session routes answer as documented", async (t) => {
  const api = await contract(t, ["system"], { AUTOPILOT_API_TOKEN: TOKEN });
  const call = (method: string, path: string, options: CallOptions = {}) => api.call(method, path, { token: TOKEN, ...options });

  // Public routes: health and the session, without and with credentials.
  assert.equal((await api.call("get", "/api/health")).status, 200);
  assert.deepEqual((await api.call("get", "/api/auth/session")).body, { required: true, authenticated: false });
  assert.equal((await call("get", "/api/auth/session")).body.authenticated, true);
  assert.equal((await api.call("post", "/api/auth/login", { body: { token: "not-the-token" } })).status, 401);
  const login = await api.call("post", "/api/auth/login", { body: { token: TOKEN } });
  assert.equal(login.status, 200);
  const cookie = (login.headers.get("set-cookie") ?? "").split(";")[0]!;
  assert.match(cookie, /^autopilot_session=/);
  assert.equal((await api.call("get", "/api/auth/session", { headers: { cookie } })).body.authenticated, true);
  assert.equal((await api.call("post", "/api/auth/logout")).status, 200);

  // The build and its updates: the checkout is a fresh repository with no origin.
  assert.equal((await call("get", "/api/version")).status, 200);
  const updates = await call("get", "/api/updates");
  assert.equal(updates.status, 200);
  assert.equal(updates.body.behind, false);
  assert.ok(updates.body.error, "a checkout without origin reports why it could not fetch");

  // Settings, through both write methods.
  assert.equal((await call("get", "/api/settings")).status, 200);
  assert.equal((await call("put", "/api/settings", { body: { autoUpdate: false } })).status, 200);
  assert.equal((await call("post", "/api/settings", { body: { autoUpdate: true } })).status, 200);
  assert.equal((await call("put", "/api/settings", { body: { harnessFallbackOrder: "claude" } })).status, 400);
  assert.equal((await call("post", "/api/settings", { body: {} })).status, 400);

  // A queued run to read back (made through the commands route, which is another area's).
  const made = await fetch(`${api.api.base}/api/commands`, {
    method: "POST",
    headers: { authorization: `Bearer ${TOKEN}`, "content-type": "application/json" },
    body: JSON.stringify({ type: "task.create", payload: { projectId: "proj_notes", title: "Contract run", objective: "Read back" } }),
  }).then((response) => response.json() as Promise<{ result: { runId: string; workstreamId: string } }>);
  const { runId, workstreamId } = made.result;

  const usage = await call("get", "/api/usage", { query: { projectId: "proj_notes", period: "week" } });
  assert.equal(usage.status, 200);
  assert.equal(usage.body.usage.totals.runs, 1);
  assert.equal((await call("get", "/api/usage", { query: { projectId: "nope" } })).status, 404);

  // Diagnostics.
  assert.equal((await call("get", "/api/debug/leases")).status, 200);
  assert.equal((await call("get", "/api/debug/memory")).status, 200);
  const projection = await call("get", "/api/debug/projection/{id}", { params: { id: workstreamId } });
  assert.equal(projection.body.workstream.id, workstreamId);
  assert.deepEqual((await call("get", "/api/debug/projection/{id}", { params: { id: "ws_missing" } })).body, { workstream: null, eventCount: 0 });
  const run = await call("get", "/api/debug/runs/{id}", { params: { id: runId } });
  assert.equal(run.status, 200);
  assert.equal(run.body.events[0].type, "run.queued");
  assert.equal((await call("get", "/api/debug/runs/{id}", { params: { id: "run_missing" } })).status, 404);

  // The GitHub-backed routes: the API has no GitHub credential here.
  assert.equal((await call("get", "/api/app-releases/dev")).status, 502);
  assert.equal((await call("get", "/api/app-releases/assets/{id}", { params: { id: "1007" } })).status, 502);
  assert.equal((await call("get", "/api/app-releases/assets/{id}", { params: { id: "latest" } })).status, 400);
  assert.equal((await call("post", "/api/bug-reports", { body: { title: " ", context: reportContext } })).status, 400);
  assert.equal((await call("post", "/api/bug-reports", { body: { title: "The board does not refresh", context: reportContext } })).status, 502);

  api.done();
});
