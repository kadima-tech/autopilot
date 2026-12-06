import assert from "node:assert/strict";
import { fileURLToPath } from "node:url";
import test from "node:test";
import Fastify from "fastify";
import { HARNESS_DEFINITIONS, PluginManifest, setHarnessDefinitions, type PluginsInEffect, type PublishedIntegration } from "@autopilot/contracts";
import type { AppUpdater } from "../domain/app-update";
import { CommandService } from "../domain/commands";
import type { RepoManager } from "../domain/repo-manager";
import { offeredCapabilities } from "../domain/runtime-capabilities";
import { EventStore } from "../domain/store";
import type { Db } from "../db";
import { openMemoryDb } from "../db/testing";
import { syncProjectIntegrations } from "../domain/integration-sync";
import { saveProjectIntegration } from "../domain/project-integrations";
import { pluginTool, resolveLeaseToolGrants } from "../domain/tools";
import { trackerDriver } from "../domain/trackers";
import { installPlugin, listPlugins, setPluginEnabled, uninstallPlugin } from "../domain/workspace";
import { permissionFlag } from "./isolated";
import { PluginRuntime } from "./runtime";

const PROBE = fileURLToPath(new URL("./fixtures/probe", import.meta.url));
const HELLO = fileURLToPath(new URL("../../../../examples/plugins/hello", import.meta.url));
const ECHO = fileURLToPath(new URL("../../../../examples/plugins/echo-harness", import.meta.url));
const OUTSIDE = fileURLToPath(new URL("../../package.json", import.meta.url));
const caller = { projectId: "proj_1", role: "engineering", workstreamId: "ws_1" };

/** What the last reload published for one plugin, as the Rust server serves it on `GET /api/workspace`. */
async function published(db: Db, pluginId: string) {
  const row = await db.one<{ provides: PluginsInEffect }>(`select provides from plugin_runtime where id = 'current'`);
  return row?.provides.plugins[pluginId];
}

async function runtimeWith(dir: string) {
  const db = await openMemoryDb();
  const runtime = new PluginRuntime(db, { dataDir: "/nonexistent", log: () => {} });
  const manifest = await runtime.prepare({ source: { kind: "path", path: dir } });
  const installed = await installPlugin(db, manifest);
  assert.ok(installed.ok);
  await runtime.reload();
  return { db, runtime, manifest };
}

// The isolation tests need Node's permission model; a Node without it refuses
// to start an installed plugin at all, which the last test covers.
const isolates = permissionFlag() !== null;

test("an installed plugin's tools join the library, are granted to their roles and run", { skip: !isolates }, async () => {
  const { db, runtime } = await runtimeWith(HELLO);
  assert.deepEqual((await published(db, "example.hello"))?.server, { state: "running" });

  const resolved = await resolveLeaseToolGrants(db, {
    projectId: "proj_1",
    role: "engineering",
    endpoints: {},
    apiBaseUrl: "http://control.test",
  });
  const grant = resolved.grants.find((entry) => entry.id === "example.hello.remember");
  assert.equal(grant?.url, "http://control.test/api/agent/tools/call/example.hello.remember");
  assert.match(grant?.usage ?? "", /Keep a fact/);
  const design = await resolveLeaseToolGrants(db, { projectId: "proj_1", role: "design", endpoints: {}, apiBaseUrl: "http://control.test" });
  assert.equal(design.grants.length, 0, "only the roles the plugin asked for");

  assert.deepEqual(await runtime.callTool("example.hello.remember", { text: "ship on Friday" }, caller), { saved: 1 });
  assert.deepEqual(await runtime.callTool("example.hello.recall", {}, caller), {
    notes: [{ text: "ship on Friday", role: "engineering" }],
  });
  const rows = await db.rows(`select plugin_id, collection, key from plugin_storage`);
  assert.deepEqual(rows, [{ plugin_id: "example.hello", collection: "notes", key: "proj_1" }]);
  runtime.stop();
  await db.close();
});

test("an installed plugin cannot read outside its folder, write, start a process or see a token", { skip: !isolates }, async () => {
  process.env.AUTOPILOT_API_TOKEN_FOR_TEST = "must-not-reach-a-plugin";
  const { db, runtime } = await runtimeWith(PROBE);
  const reach = (await runtime.callTool("test.probe.reach", { path: OUTSIDE }, caller)) as Record<string, unknown>;
  delete process.env.AUTOPILOT_API_TOKEN_FOR_TEST;
  assert.deepEqual(reach.env, []);
  assert.equal(reach.ownFolder, "allowed");
  assert.equal(reach.outsideRead, "ERR_ACCESS_DENIED");
  assert.equal(reach.write, "ERR_ACCESS_DENIED");
  assert.equal(reach.spawn, "ERR_ACCESS_DENIED");
  assert.equal(reach.worker, "ERR_ACCESS_DENIED");
  assert.match(String(reach.otherPlugin), /collection name/, "storage names cannot escape the plugin's rows");
  runtime.stop();
  await db.close();
});

test("a plugin that crashes fails its call and is started again for the next one", { skip: !isolates }, async () => {
  const { db, runtime } = await runtimeWith(PROBE);
  assert.equal(await runtime.callTool("test.probe.count", {}, caller), 1);
  await assert.rejects(runtime.callTool("test.probe.crash", {}, caller), /process stopped/);
  assert.equal(await runtime.callTool("test.probe.count", {}, caller), 2, "restarted, with its storage intact");
  runtime.stop();
  await db.close();
});

test("turning a plugin off withdraws its tools; uninstalling it removes its data", { skip: !isolates }, async () => {
  const { db, runtime } = await runtimeWith(PROBE);
  await runtime.callTool("test.probe.count", {}, caller);
  assert.ok(pluginTool("test.probe.count"));
  // The Rust server reads the tools in effect from this record.
  const recorded = async () =>
    ((await db.one<{ provides: { tools: string[] } }>(`select provides from plugin_runtime where id = 'current'`))?.provides.tools ?? []);
  assert.ok((await recorded()).includes("test.probe.count"));

  await setPluginEnabled(db, "test.probe", false);
  await runtime.reload();
  assert.equal(pluginTool("test.probe.count"), null);
  assert.ok(!(await recorded()).includes("test.probe.count"), "the record drops a plugin that is off");
  assert.deepEqual(runtime.serverStatus("test.probe"), { state: "off" });
  await assert.rejects(runtime.callTool("test.probe.count", {}, caller), /not running/);
  const resolved = await resolveLeaseToolGrants(db, { projectId: "proj_1", role: "engineering", endpoints: {}, apiBaseUrl: "http://control.test" });
  assert.deepEqual(
    resolved.grants.filter((grant) => grant.id.startsWith("test.probe.")),
    [],
    "a granted tool whose plugin is off is not advertised",
  );

  await setPluginEnabled(db, "test.probe", true);
  await runtime.reload();
  assert.equal(await runtime.callTool("test.probe.count", {}, caller), 2);

  assert.ok((await uninstallPlugin(db, "test.probe")).ok);
  await runtime.forget("test.probe");
  await runtime.reload();
  assert.equal((await db.rows(`select 1 from plugin_storage`)).length, 0);
  assert.equal(pluginTool("test.probe.count"), null);
  runtime.stop();
  await db.close();
});

test("a plugin that cannot start is reported as failed and does not stop the others", async () => {
  const db = await openMemoryDb();
  const runtime = new PluginRuntime(db, { dataDir: "/nonexistent", log: () => {} });
  const broken = PluginManifest.parse({
    id: "test.broken",
    name: "Broken",
    version: "1.0.0",
    source: { kind: "path", path: PROBE },
    server: { entry: "missing.mjs", api: 1 },
  });
  assert.ok((await installPlugin(db, broken)).ok);
  await runtime.reload();
  const status = runtime.serverStatus("test.broken");
  assert.equal(status?.state, "failed");
  assert.ok(status?.error);
  runtime.stop();
  await db.close();
});

test("a built-in plugin turned on after the server started answers on its routes", async () => {
  const db = await openMemoryDb();
  const app = Fastify();
  const runtime = new PluginRuntime(db, { dataDir: "/nonexistent", log: () => {}, store: new EventStore(db), app });
  assert.ok((await setPluginEnabled(db, "autopilot.canvas", false)).ok);
  await runtime.reload();
  await app.ready();
  const read = () => app.inject({ method: "GET", url: "/api/canvas/proj_missing" });
  const off = await read();
  assert.equal(off.statusCode, 404);
  assert.equal(off.json().error, "The plugin that serves this is turned off.");

  assert.ok((await setPluginEnabled(db, "autopilot.canvas", true)).ok);
  await runtime.reload();
  const on = await read();
  assert.equal(on.json().error, "Project not found", "the canvas's own route answers, not the server's bare Not Found");
  runtime.stop();
  await app.close();
  await db.close();
});

test("a manifest for a newer server plugin API is refused before anything is stored", async () => {
  const db = await openMemoryDb();
  const runtime = new PluginRuntime(db, { dataDir: "/nonexistent", log: () => {} });
  const manifest = PluginManifest.parse({
    id: "test.future",
    name: "Future",
    version: "1.0.0",
    source: { kind: "builtin" },
    server: { entry: "server.mjs", api: 99 },
  });
  await assert.rejects(runtime.prepare({ manifest }), /server plugin API 99/);
  await db.close();
});

test("an installed plugin's tracker imports and refreshes cards; the plugin only lists tickets", { skip: !isolates }, async () => {
  const { db, runtime } = await runtimeWith(PROBE);
  const provider = "test.probe.tickets";
  assert.equal(trackerDriver(provider)?.label, "Probe tickets");
  assert.deepEqual((await published(db, "test.probe"))?.provides, {
    trackers: [{ id: provider, label: "Probe tickets" }],
  });
  await db.rows(`insert into projects (id, name, slug) values ('proj_1','Checkout','checkout')`);
  const connect = (config: unknown) =>
    db.rows(
      `insert into project_integrations (id, project_id, provider, name, config) values ('int_1','proj_1',$1,'Probe',$2::jsonb)
       on conflict (id) do update set config = excluded.config`,
      [provider, JSON.stringify(config)],
    );
  const cards = () =>
    db.rows(`select title, status, external_id, external_url from project_tasks where external_source = $1 order by external_id`, [provider]);

  await connect({
    token: "secret-for-the-tracker",
    tickets: [
      { id: "T-1", title: "Fix checkout", status: "planned", url: "https://tracker.test/T-1" },
      { id: "T-2", title: "Add export", status: "nonsense", url: "javascript:alert(1)" },
      { id: "", title: "No id" },
    ],
  });
  const first = await syncProjectIntegrations(db, "proj_1");
  assert.deepEqual(first.errors, []);
  assert.deepEqual(await cards(), [
    { title: "Fix checkout", status: "planned", external_id: "T-1", external_url: "https://tracker.test/T-1" },
    { title: "Add export", status: "backlog", external_id: "T-2", external_url: null },
  ]);

  await connect({ tickets: [{ id: "T-1", title: "Fix checkout totals", status: "in_progress" }] });
  await syncProjectIntegrations(db, "proj_1");
  const after = await cards();
  assert.deepEqual(after[0], { title: "Fix checkout totals", status: "in_progress", external_id: "T-1", external_url: null });
  assert.equal(after.length, 2, "a ticket the tracker stopped listing keeps its card");

  // A card the user moves on the board stays put while the tracker still
  // reports the old status, and follows the tracker once it moves there.
  await db.rows(`update project_tasks set status = 'in_review' where external_id = 'T-1'`);
  await syncProjectIntegrations(db, "proj_1");
  await syncProjectIntegrations(db, "proj_1");
  assert.equal((await cards())[0]?.status, "in_review", "a sync does not snap a moved card back");
  await connect({ tickets: [{ id: "T-1", title: "Fix checkout totals", status: "done" }] });
  await syncProjectIntegrations(db, "proj_1");
  assert.equal((await cards())[0]?.status, "done");

  await connect({ fail: true });
  const failed = await syncProjectIntegrations(db, "proj_1");
  assert.match(failed.errors[0] ?? "", /tracker is down/);
  const status = await db.one(`select status from project_integrations where id = 'int_1'`);
  assert.equal((typeof status.status === "string" ? JSON.parse(status.status) : status.status).state, "error");

  const view = trackerDriver(provider)!.publicConfig({ token: "secret-for-the-tracker", team: "web" });
  assert.equal(JSON.stringify(view).includes("secret-for-the-tracker"), false, "a connection's credential is not sent to the app");
  runtime.stop();
  await db.close();
});

test("a plugin that provides a tracker without asking for the permission does not start", { skip: !isolates }, async () => {
  const db = await openMemoryDb();
  const runtime = new PluginRuntime(db, { dataDir: "/nonexistent", log: () => {} });
  const manifest = await runtime.prepare({ source: { kind: "path", path: PROBE } });
  assert.ok((await installPlugin(db, { ...manifest, permissions: [] })).ok);
  await runtime.reload();
  assert.equal(runtime.serverStatus("test.probe")?.state, "failed");
  assert.match(runtime.serverStatus("test.probe")?.error ?? "", /tasks:write/);
  assert.equal(trackerDriver("test.probe.tickets"), undefined);
  assert.equal(pluginTool("test.probe.count"), null, "none of its contributions are in effect");
  runtime.stop();
  await db.close();
});

test("an installed plugin's harness needs its worker code approved, then joins the catalog and is handed to workers", { skip: !isolates }, async (t) => {
  const builtin = [...HARNESS_DEFINITIONS];
  t.after(() => setHarnessDefinitions(builtin));
  const db = await openMemoryDb();
  let reloads = 0;
  const runtime = new PluginRuntime(db, { dataDir: "/nonexistent", log: () => {}, onReload: () => void reloads++ });
  const commands = new CommandService(db, new EventStore(db), {} as RepoManager, {} as AppUpdater);
  commands.attachPlugins(runtime);
  const install = (approve?: string[]) =>
    commands.execute({
      type: "plugin.install",
      idempotencyKey: `install-${approve?.join() ?? "none"}`,
      payload: { source: { kind: "path", path: ECHO }, ...(approve ? { approve } : {}) },
    } as Parameters<CommandService["execute"]>[0]);

  const refused = await install();
  assert.equal(refused.ok, false);
  assert.match(String((refused as { error?: string }).error), /runs its own programs on your worker computers/);
  assert.equal((await listPlugins(db)).some((plugin) => plugin.manifest.id === "example.echo-harness"), false);

  assert.ok((await install(["worker:execute"])).ok);
  assert.ok(reloads > 0);
  assert.deepEqual(runtime.serverStatus("example.echo-harness"), { state: "running" });
  const echo = HARNESS_DEFINITIONS.find((definition) => definition.id === "echo");
  assert.equal(echo?.adapter, "echo");
  assert.deepEqual(offeredCapabilities({ adapters: ["scripted", "echo", "mystery"] }).adapters, ["scripted", "echo"]);

  const [handed] = runtime.workerPackages();
  assert.equal(handed?.id, "example.echo-harness");
  assert.equal(handed?.entry, "worker.mjs");
  assert.deepEqual(handed?.files.map((file) => file.path).sort(), ["autopilot-plugin.json", "definition.mjs", "server.mjs", "worker.mjs"]);

  assert.ok((await setPluginEnabled(db, "example.echo-harness", false)).ok);
  await runtime.reload();
  assert.deepEqual(runtime.workerPackages(), []);
  assert.equal(HARNESS_DEFINITIONS.some((definition) => definition.id === "echo"), false);
  runtime.stop();
  await db.close();
});

test("a plugin's instructions for an agent reach that role's lease, and only with the permission", { skip: !isolates }, async (t) => {
  const { db, runtime } = await runtimeWith(HELLO);
  // A failed assertion must not leave the plugin's process holding the test run open.
  t.after(async () => {
    runtime.stop();
    await db.close();
  });
  const lease = (role: "engineering" | "pm") => resolveLeaseToolGrants(db, { projectId: "proj_1", role, endpoints: {}, apiBaseUrl: "http://control.test" });
  const engineering = await lease("engineering");
  assert.equal(engineering.instructions.length, 1);
  assert.match(engineering.instructions[0]!, /keeps notes between runs/);
  // Built-in plugins may extend the PM; this plugin's text must not reach it.
  assert.equal((await lease("pm")).instructions.some((text) => /keeps notes between runs/.test(text)), false);

  assert.ok((await setPluginEnabled(db, "example.hello", false)).ok);
  await runtime.reload();
  assert.deepEqual((await lease("engineering")).instructions, []);

  const manifest = await runtime.prepare({ source: { kind: "path", path: HELLO } });
  assert.ok((await installPlugin(db, { ...manifest, permissions: [] })).ok);
  assert.ok((await setPluginEnabled(db, "example.hello", true)).ok);
  await runtime.reload();
  const status = runtime.serverStatus("example.hello");
  assert.equal(status?.state, "failed");
  assert.match(status?.error ?? "", /agents:extend/);
  assert.deepEqual((await lease("engineering")).instructions, []);
});

test("an installed plugin keeps running across reloads that restart its process", { skip: !isolates }, async () => {
  const { db, runtime } = await runtimeWith(HELLO);
  for (let round = 0; round < 5; round++) {
    await runtime.reload();
    assert.deepEqual(runtime.serverStatus("example.hello"), { state: "running" }, `reload ${round + 1}`);
  }
  assert.deepEqual(await runtime.callTool("example.hello.recall", {}, caller), { notes: [] });
  runtime.stop();
  await db.close();
});

test("the record names the trackers and forges in effect, and each connection's view is published on its row", async () => {
  const db = await openMemoryDb();
  await db.rows(`insert into projects (id, name, slug) values ('proj_pub', 'Pub', 'pub')`);
  const runtime = new PluginRuntime(db, { dataDir: "/nonexistent", log: () => {} });
  await runtime.reload();
  const { provides } = (await db.one<{ provides: PluginsInEffect }>(`select provides from plugin_runtime where id = 'current'`))!;
  assert.deepEqual(
    provides.trackers.find((tracker) => tracker.provider === "linear"),
    { provider: "linear", label: "Linear" },
  );
  assert.deepEqual(
    provides.forges.find((forge) => forge.id === "github"),
    { id: "github", label: "GitHub", remoteHostsContaining: ["github"] },
  );

  const expiresAt = new Date(Date.now() + 120_000).toISOString();
  const saved = await saveProjectIntegration(db, {
    projectId: "proj_pub",
    provider: "github",
    enabled: true,
    config: { token: "ghp_secret_value", repository: "acme/web", oauthConnectedAt: "2026-01-01T00:00:00.000Z", oauthExpiresAt: expiresAt },
  });
  assert.ok(saved.ok);
  const row = await db.one<{ published: PublishedIntegration }>(`select published from project_integrations where id = $1`, [saved.integration.id]);
  assert.ok(!JSON.stringify(row!.published).includes("ghp_secret_value"), "never a secret");
  assert.equal(row!.published.configured, true);
  assert.equal(row!.published.auth.state, "connected");
  assert.equal(row!.published.authFrom?.at, new Date(Date.parse(expiresAt) - 60_000).toISOString(), "the token stops working a minute early");
  assert.equal(row!.published.authFrom?.auth.state, "needs_reauth");
  runtime.stop();
  await db.close();
});

test("with the Rust server hosting, an installed plugin is not started again: its registrations are read and its calls go to the server", async () => {
  const db = await openMemoryDb();
  const asked: Array<{ token: unknown; body: unknown }> = [];
  const link = Fastify();
  link.post("/api/internal/plugin-host", async (req) => {
    asked.push({ token: req.headers["x-autopilot-plugin-host"], body: req.body });
    return { result: { saved: 1 } };
  });
  const url = await link.listen({ port: 0, host: "127.0.0.1" });
  const runtime = new PluginRuntime(db, { dataDir: "/nonexistent", log: () => {}, publish: false, hosted: { url, token: "link-secret" } });
  const manifest = await runtime.prepare({ source: { kind: "path", path: HELLO } });
  assert.ok((await installPlugin(db, manifest)).ok);
  const setup = {
    tools: [{ id: "remember", name: "Remember a note", description: "Keeps a note.", permission: "notes:write", roles: ["engineering"] }],
    trackers: [],
    harnesses: [],
    agents: [{ role: "engineering", instructions: "Read the notes first." }],
    workflow: [],
    turns: [],
  };
  await db.rows(`insert into plugin_runtime (id, provides) values ('installed', $1::jsonb)`, [JSON.stringify({ "example.hello": setup })]);
  await runtime.reload();

  assert.deepEqual(runtime.serverStatus("example.hello"), { state: "running" });
  assert.equal(pluginTool("example.hello.remember")?.name, "Remember a note");
  assert.deepEqual(await runtime.callTool("example.hello.remember", { text: "hi" }, caller), { saved: 1 });
  assert.deepEqual(asked, [
    { token: "link-secret", body: { pluginId: "example.hello", method: "tool", params: { id: "remember", input: { text: "hi" }, context: caller } } },
  ]);

  await db.rows(`delete from plugin_runtime where id = 'installed'`);
  await runtime.reload();
  assert.equal(runtime.serverStatus("example.hello")?.state, "failed", "a plugin the server did not start is not started here either");
  runtime.stop();
  await link.close();
  await db.close();
});
