import assert from "node:assert/strict";
import { mkdtemp, readdir, readFile, rm } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import test from "node:test";
import { fileURLToPath } from "node:url";
import { HARNESS_DEFINITIONS, type WorkerPluginPackage } from "@autopilot/contracts";
import { harnessAdapters, workerHarness } from "./harness-modules";
import { loadBuiltinWorkerPlugins, loadInstalledWorkerPlugins } from "./plugins";

const ECHO = fileURLToPath(new URL("../../../examples/plugins/echo-harness", import.meta.url));

async function echoPackage(): Promise<WorkerPluginPackage> {
  const files = await Promise.all(
    (await readdir(ECHO)).map(async (name) => ({ path: name, content: (await readFile(path.join(ECHO, name))).toString("base64") })),
  );
  return { id: "example.echo-harness", version: "0.1.0", entry: "worker.mjs", files };
}

const moduleFile = (source: string) => ({ path: "worker.mjs", content: Buffer.from(source).toString("base64") });

test("installed plugins join the built-in harnesses, and the set sent last is the set in effect", async (t) => {
  const dir = await mkdtemp(path.join(os.tmpdir(), "autopilot-worker-plugins-"));
  t.after(async () => {
    await loadBuiltinWorkerPlugins();
    await rm(dir, { recursive: true, force: true });
  });
  const builtin = Object.keys(harnessAdapters()).sort();
  const logs: string[] = [];

  await loadInstalledWorkerPlugins(dir, [await echoPackage()], (message) => logs.push(message));
  assert.equal(typeof workerHarness("echo")?.adapter, "function");
  assert.ok(HARNESS_DEFINITIONS.some((definition) => definition.id === "echo"));
  assert.deepEqual(Object.keys(harnessAdapters()).sort(), [...builtin, "echo"].sort());
  assert.match(logs.join("\n"), /loaded plugin example\.echo-harness/);

  await loadInstalledWorkerPlugins(dir, [], () => {});
  assert.equal(workerHarness("echo"), null);
  assert.deepEqual(Object.keys(harnessAdapters()).sort(), builtin);
});

test("a plugin that clashes, will not load or reaches outside its folder is left out; the others stay", async (t) => {
  const dir = await mkdtemp(path.join(os.tmpdir(), "autopilot-worker-plugins-"));
  t.after(async () => {
    await loadBuiltinWorkerPlugins();
    await rm(dir, { recursive: true, force: true });
  });
  const taken = Object.keys(harnessAdapters())[0]!;
  const clash = moduleFile(
    `export default { setup(host) { const d = { id: ${JSON.stringify(taken)}, name: "Other", binaries: [], adapter: ${JSON.stringify(taken)}, homepage: "", versionArgs: [] }; host.harnesses.define(d); host.harnesses.module({ id: d.id, adapter: async () => ({ summary: "" }) }); } };`,
  );
  const logs: string[] = [];
  await loadInstalledWorkerPlugins(
    dir,
    [
      { id: "bad.clash", version: "1", entry: "worker.mjs", files: [clash] },
      { id: "bad.broken", version: "1", entry: "worker.mjs", files: [moduleFile("throw new Error('boom');")] },
      { id: "bad.escape", version: "1", entry: "worker.mjs", files: [{ path: "../../escaped.mjs", content: "" }] },
      await echoPackage(),
    ],
    (message) => logs.push(message),
  );
  const said = logs.join("\n");
  assert.match(said, /could not load plugin bad\.clash/);
  assert.match(said, /could not load plugin bad\.broken: boom/);
  assert.match(said, /could not load plugin bad\.escape: .*outside its folder/);
  assert.equal(typeof workerHarness("echo")?.adapter, "function");
  assert.notEqual(HARNESS_DEFINITIONS.find((definition) => definition.id === taken)?.name, "Other");
});
