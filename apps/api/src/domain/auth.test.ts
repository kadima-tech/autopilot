import test from "node:test";
import assert from "node:assert/strict";
import { mkdtemp, rm, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import Fastify from "fastify";
import { DEFAULT_PROFILE_ID } from "@autopilot/contracts";
import {
  actingProfile,
  assertSafeBind,
  authorize,
  isLoopbackHost,
  loadAuthConfig,
  registerAuth,
  sessionValue,
  workerAuthorized,
  type AuthConfig,
} from "./auth";
import { ensureInstallId } from "./install-id";

const TOKEN = "t".repeat(32);
const WORKER = "w".repeat(32);
const ON: AuthConfig = { apiToken: TOKEN, workerToken: WORKER };
const OFF: AuthConfig = { apiToken: null, workerToken: null };

const req = (method: string, url: string, headers: Record<string, string> = {}) => ({ method, url, headers });

test("loopback detection covers the forms a bind address takes", () => {
  for (const host of ["127.0.0.1", "127.1.2.3", "localhost", "::1", "[::1]"]) assert.ok(isLoopbackHost(host), host);
  for (const host of ["0.0.0.0", "::", "192.0.2.66", "autopilot.local"]) assert.ok(!isLoopbackHost(host), host);
});

test("a network bind without a token refuses to start", () => {
  assert.doesNotThrow(() => assertSafeBind("127.0.0.1", OFF));
  assert.throws(() => assertSafeBind("0.0.0.0", OFF), /AUTOPILOT_API_TOKEN/);
  assert.doesNotThrow(() => assertSafeBind("0.0.0.0", ON));
});

test("config reads tokens from env or files, and the worker token defaults to the API token", async () => {
  assert.deepEqual(loadAuthConfig({}), OFF);
  assert.deepEqual(loadAuthConfig({ AUTOPILOT_API_TOKEN: TOKEN }), { apiToken: TOKEN, workerToken: TOKEN });
  assert.throws(() => loadAuthConfig({ AUTOPILOT_API_TOKEN: "short" }), /at least 24/);
  const dir = await mkdtemp(path.join(os.tmpdir(), "autopilot-auth-"));
  try {
    const file = path.join(dir, "token");
    await writeFile(file, `${WORKER}\n`);
    assert.deepEqual(loadAuthConfig({ AUTOPILOT_API_TOKEN: TOKEN, AUTOPILOT_WORKER_TOKEN_FILE: file }), ON);
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});

test("with auth off every route is public", () => {
  assert.equal(authorize(req("POST", "/api/commands"), OFF), "public");
});

test("operator routes need the bearer token or a session cookie", () => {
  assert.equal(authorize(req("GET", "/api/snapshot"), ON), "denied");
  assert.equal(authorize(req("GET", "/api/snapshot", { authorization: `Bearer ${TOKEN}` }), ON), "bearer");
  assert.equal(authorize(req("GET", "/api/snapshot", { authorization: "Bearer nope" }), ON), "denied");
  assert.equal(authorize(req("GET", "/api/snapshot", { authorization: `Bearer ${WORKER}` }), ON), "denied");
  const cookie = `other=1; autopilot_session=${sessionValue(TOKEN)}`;
  assert.equal(authorize(req("GET", "/api/stream?cursor=4", { cookie }), ON), "session");
  assert.equal(authorize(req("GET", "/api/snapshot", { cookie: "autopilot_session=forged" }), ON), "denied");
});

test("cookie-authenticated writes must be same-origin", () => {
  const cookie = `autopilot_session=${sessionValue(TOKEN)}`;
  const host = "autopilot.example";
  assert.equal(authorize(req("POST", "/api/commands", { cookie, host, origin: `https://${host}` }), ON), "session");
  assert.equal(authorize(req("POST", "/api/commands", { cookie, host, origin: "https://evil.example" }), ON), "forbidden");
  assert.equal(
    authorize(req("POST", "/api/commands", { cookie, host: "api:3001", "x-forwarded-host": host, origin: `https://${host}` }), ON),
    "session",
  );
});

test("routes with their own scoped tokens stay reachable", () => {
  for (const [method, url] of [
    ["GET", "/api/health"],
    ["POST", "/api/auth/login"],
    ["POST", "/api/agent/tools/open-change"],
    ["POST", "/api/planning/tools"],
    ["POST", "/api/broker/mint"],
    ["POST", "/api/mcp"],
    ["POST", "/api/hooks/ci"],
    ["GET", "/"],
    ["GET", "/assets/index-abc.js"],
  ]) {
    assert.equal(authorize(req(method, url), ON), "public", `${method} ${url}`);
  }
  for (const [method, url] of [
    ["GET", "/api/hooks/ci"],
    ["GET", "/api/mcp/clients"],
    ["POST", "/api/mcp/clients"],
    ["GET", "/api/planning/conversations/x"],
    ["GET", "/api/agent"],
    ["POST", "/api/broker/accounts"],
    ["GET", "/api/broker/settings"],
  ]) {
    assert.equal(authorize(req(method, url), ON), "denied", `${method} ${url}`);
  }
});

test("every request let through acts as the default profile, and none other does", async () => {
  assert.equal(actingProfile("bearer"), DEFAULT_PROFILE_ID);
  assert.equal(actingProfile("session"), DEFAULT_PROFILE_ID);
  assert.equal(actingProfile("public"), DEFAULT_PROFILE_ID);
  assert.equal(actingProfile("denied"), null);
  assert.equal(actingProfile("forbidden"), null);

  const app = Fastify();
  registerAuth(app, ON);
  app.get("/api/whoami", async (req) => ({ profileId: req.profileId }));
  try {
    const seen = await app.inject({ method: "GET", url: "/api/whoami", headers: { authorization: `Bearer ${TOKEN}` } });
    assert.deepEqual(seen.json(), { profileId: DEFAULT_PROFILE_ID });
  } finally {
    await app.close();
  }
});

test("a worker is admitted by the enrollment secret when auth is on, by its stored token otherwise", () => {
  assert.ok(workerAuthorized(ON, WORKER, null));
  assert.ok(!workerAuthorized(ON, "dev-local-token", "dev-local-token"));
  assert.ok(workerAuthorized(OFF, "dev-local-token", "dev-local-token"));
  assert.ok(!workerAuthorized(OFF, "anything", null));
});

test("login sets a session cookie that then authorizes requests", async () => {
  const app = Fastify();
  registerAuth(app, ON);
  app.get("/api/snapshot", async () => ({ ok: true }));
  try {
    const denied = await app.inject({ method: "GET", url: "/api/snapshot" });
    assert.equal(denied.statusCode, 401);
    assert.equal(denied.headers["x-autopilot-auth"], "required");

    const wrong = await app.inject({ method: "POST", url: "/api/auth/login", payload: { token: "x".repeat(32) } });
    assert.equal(wrong.statusCode, 401);

    const login = await app.inject({
      method: "POST",
      url: "/api/auth/login",
      headers: { "x-forwarded-proto": "https" },
      payload: { token: TOKEN },
    });
    assert.equal(login.statusCode, 200);
    const setCookie = String(login.headers["set-cookie"]);
    assert.match(setCookie, /HttpOnly/);
    assert.match(setCookie, /Secure/);
    const cookie = setCookie.split(";")[0]!;

    const ok = await app.inject({ method: "GET", url: "/api/snapshot", headers: { cookie } });
    assert.equal(ok.statusCode, 200);
    const session = await app.inject({ method: "GET", url: "/api/auth/session", headers: { cookie } });
    assert.deepEqual(session.json(), { required: true, authenticated: true, profileId: DEFAULT_PROFILE_ID });
    const anonymous = await app.inject({ method: "GET", url: "/api/auth/session" });
    assert.deepEqual(anonymous.json(), { required: true, authenticated: false, profileId: null });
  } finally {
    await app.close();
  }
});

test("the install id is created once and then stable", async () => {
  const dir = await mkdtemp(path.join(os.tmpdir(), "autopilot-install-"));
  try {
    const first = await ensureInstallId(dir);
    const second = await ensureInstallId(dir);
    assert.equal(first.id, second.id);
    assert.equal(first.path, path.join(dir, "install-id"));
  } finally {
    await rm(dir, { recursive: true, force: true });
  }
});
