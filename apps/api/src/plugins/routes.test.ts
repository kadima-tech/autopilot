import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { cpSync, mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import test from "node:test";
import Fastify from "fastify";
import type { Db } from "../db";
import { openMemoryDb } from "../db/testing";
import type { CommandService } from "../domain/commands";
import type { PlanningService } from "../domain/planning";
import { pinLeaseTools, resolveLeaseToolGrants } from "../domain/tools";
import { installPlugin } from "../domain/workspace";
import { permissionFlag } from "./isolated";
import { registerPluginRoutes } from "./routes";
import { PluginRuntime } from "./runtime";
import { fetchPlugin } from "./source";

const HELLO = fileURLToPath(new URL("../../../../examples/plugins/hello", import.meta.url));
const isolates = permissionFlag() !== null;

/** A control plane with the example plugin installed and one engineering lease holding its tools. */
async function controlPlane() {
  const db = await openMemoryDb();
  const runtime = new PluginRuntime(db, { dataDir: "/nonexistent", log: () => {} });
  assert.ok((await installPlugin(db, await runtime.prepare({ source: { kind: "path", path: HELLO } }))).ok);
  await runtime.reload();
  const resolved = await resolveLeaseToolGrants(db, {
    projectId: "proj_1",
    role: "engineering",
    endpoints: {},
    apiBaseUrl: "http://control.test",
  });
  await pinLeaseTools(db, "lease_1", resolved);

  const run = { leaseId: "lease_1", projectId: "proj_1", role: "engineering" as const, workstreamId: "ws_1" };
  const commands = { runToolCaller: async (token: string) => (token === "run-token" ? run : null) };
  const planning = { turnToolCaller: async () => null };
  const app = Fastify();
  registerPluginRoutes(app, {
    db,
    runtime,
    commands: commands as unknown as CommandService,
    planning: planning as unknown as PlanningService,
  });
  const call = (key: string, token: string | null, input: unknown) =>
    app.inject({
      method: "POST",
      url: `/api/agent/tools/call/${key}`,
      headers: token ? { authorization: `Bearer ${token}` } : {},
      payload: { input },
    });
  const close = async () => {
    runtime.stop();
    await app.close();
    await db.close();
  };
  return { db, call, close, app };
}

async function revoke(db: Db, key: string) {
  await db.rows(
    `update tool_grants set revoked_at = now() where tool_id = (select id from tool_definitions where key = $1)`,
    [key],
  );
}

test("a run calls a plugin's tool with its own token, and only while it holds the grant", { skip: !isolates }, async () => {
  const { db, call, close } = await controlPlane();

  const saved = await call("example.hello.remember", "run-token", { text: "use the staging database" });
  assert.equal(saved.statusCode, 200);
  assert.deepEqual(saved.json(), { ok: true, result: { saved: 1 } });

  assert.equal((await call("example.hello.remember", null, {})).statusCode, 401);
  assert.equal((await call("example.hello.remember", "someone-else", {})).statusCode, 401);
  assert.equal((await call("example.hello.missing", "run-token", {})).statusCode, 404);

  const refused = await call("example.hello.remember", "run-token", {});
  assert.equal(refused.statusCode, 502, "the plugin's own refusal comes back as an error");
  assert.match(refused.json().error, /needs text/);

  await revoke(db, "example.hello.recall");
  const revoked = await call("example.hello.recall", "run-token", {});
  assert.equal(revoked.statusCode, 403);
  assert.match(revoked.json().error, /revoked/);
  await close();
});

test("the served configuration says how each plugin's server half is doing", { skip: !isolates }, async () => {
  const { app, close } = await controlPlane();
  const workspace = (await app.inject({ method: "GET", url: "/api/workspace" })).json();
  const hello = workspace.plugins.find((plugin: { manifest: { id: string } }) => plugin.manifest.id === "example.hello");
  assert.deepEqual(hello.server, { state: "running" });
  assert.equal(hello.manifest.source.path, HELLO, "the stored source is where the code was read from");
  await close();
});

test("a plugin is fetched from a git source at a revision, without the control plane's environment", async () => {
  const work = mkdtempSync(path.join(tmpdir(), "autopilot-plugin-source-"));
  const repo = path.join(work, "repo");
  const git = (...args: string[]) =>
    execFileSync("git", args, {
      cwd: repo,
      env: { PATH: process.env.PATH ?? "", HOME: work, GIT_CONFIG_NOSYSTEM: "1" },
      stdio: "pipe",
    });
  try {
    cpSync(HELLO, repo, { recursive: true });
    git("init", "--quiet", "--initial-branch=main");
    git("add", ".");
    git("-c", "user.name=Test", "-c", "user.email=test@example.test", "commit", "--quiet", "-m", "plugin");
    const source = { kind: "git" as const, url: repo, rev: "main" };
    const manifest = await fetchPlugin(path.join(work, "data"), source);
    assert.equal(manifest.id, "example.hello");
    assert.deepEqual(manifest.source, source);
    await assert.rejects(
      fetchPlugin(path.join(work, "data"), { kind: "git", url: repo, rev: "no-such-branch" }),
      /Could not fetch/,
    );
  } finally {
    rmSync(work, { recursive: true, force: true });
  }
});
