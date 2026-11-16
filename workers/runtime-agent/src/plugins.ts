import { createHash } from "node:crypto";
import { existsSync, readdirSync, readFileSync } from "node:fs";
import { mkdir, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";
import {
  PluginManifest,
  WORKER_PLUGIN_API_VERSION,
  harnessDefinitionsProblem,
  setHarnessDefinitions,
  type HarnessDefinition,
  type WorkerPluginPackage,
} from "@autopilot/contracts";
import { setWorkerHarnessModules, workerHarnessProblem, type WorkerHarnessModule } from "./harness-modules";

/**
 * What a plugin's worker half is written against. Its `worker.entry` module
 * default-exports `defineWorkerPlugin({ setup })`, and `setup` registers what
 * the plugin provides on a worker: a harness's definition and the module
 * that runs it.
 *
 * It only grows: a new extension point is a new member of the host, and
 * `WORKER_PLUGIN_API_VERSION` counts only changes that cannot be made that
 * way.
 */
export { WORKER_PLUGIN_API_VERSION };

export interface WorkerPluginHost {
  readonly plugin: { id: string; version: string };
  readonly harnesses: {
    /** The harness as the catalog describes it; the same definition the control plane registers. */
    define(definition: HarnessDefinition): void;
    /** The code that runs the harness on this computer, by its adapter id. */
    module(module: WorkerHarnessModule): void;
  };
}

export interface WorkerPlugin {
  setup(host: WorkerPluginHost): void | Promise<void>;
}

export function defineWorkerPlugin(plugin: WorkerPlugin): WorkerPlugin {
  return plugin;
}

/** The repository's `plugins/` folder. */
const BUILTIN_PLUGINS_DIR = fileURLToPath(new URL("../../../plugins", import.meta.url));

/** What a set of plugins registered. */
interface Registered {
  definitions: HarnessDefinition[];
  modules: WorkerHarnessModule[];
}

const none = (): Registered => ({ definitions: [], modules: [] });
let builtin = none();
let installed = none();

/** What is wrong with a set of registrations, or null. */
function problemWith(set: Registered): string | null {
  return harnessDefinitionsProblem(set.definitions) ?? workerHarnessProblem(set.definitions, set.modules);
}

function merged(...sets: Registered[]): Registered {
  return { definitions: sets.flatMap((set) => set.definitions), modules: sets.flatMap((set) => set.modules) };
}

function putInEffect(): void {
  const all = merged(builtin, installed);
  setHarnessDefinitions(all.definitions);
  setWorkerHarnessModules(all.modules);
}

/** Load one plugin's worker entry and return what its `setup` registers. */
async function setup(plugin: { id: string; version: string }, entry: string): Promise<Registered> {
  const loaded = (await import(pathToFileURL(entry).href)) as { default?: WorkerPlugin };
  if (typeof loaded.default?.setup !== "function") {
    throw new Error(`Plugin ${plugin.id}: its worker entry does not default-export a plugin.`);
  }
  const registered = none();
  await loaded.default.setup({
    plugin,
    harnesses: {
      define: (definition) => void registered.definitions.push(definition),
      module: (module) => void registered.modules.push(module),
    },
  });
  return registered;
}

/**
 * Load every built-in plugin that has a worker half and put what they
 * register in effect. A worker loads them all: which harnesses are offered
 * is the control plane's decision, made from the plugins in effect there.
 */
export async function loadBuiltinWorkerPlugins(): Promise<void> {
  const loaded: Registered[] = [];
  const folders = existsSync(BUILTIN_PLUGINS_DIR) ? readdirSync(BUILTIN_PLUGINS_DIR).sort() : [];
  for (const folder of folders) {
    const file = path.join(BUILTIN_PLUGINS_DIR, folder, "plugin.json");
    if (!existsSync(file)) continue;
    const manifest = PluginManifest.parse(JSON.parse(readFileSync(file, "utf8")));
    if (!manifest.worker) continue;
    if (manifest.worker.api > WORKER_PLUGIN_API_VERSION) {
      throw new Error(`Plugin ${manifest.id} needs worker plugin API ${manifest.worker.api}; this worker provides ${WORKER_PLUGIN_API_VERSION}.`);
    }
    loaded.push(await setup({ id: manifest.id, version: manifest.version }, path.join(BUILTIN_PLUGINS_DIR, folder, manifest.worker.entry)));
  }
  const next = merged(...loaded);
  const problem = problemWith(next);
  if (problem) throw new Error(problem);
  builtin = next;
  putInEffect();
}

/** A folder name for a plugin id: an id is dotted lowercase words, but it arrives over the wire. */
function safe(value: string): string {
  return value.replace(/[^A-Za-z0-9._-]+/g, "_").replace(/^\.+/, "_").slice(0, 120) || "plugin";
}

/** Write a package's files under `root` and return the folder; a path that leaves it is refused. */
async function unpack(root: string, plugin: WorkerPluginPackage): Promise<string> {
  const digest = createHash("sha256");
  for (const file of plugin.files) digest.update(file.path).update("\0").update(file.content).update("\0");
  // A changed plugin gets a new folder: a module already imported cannot be loaded again from the same path.
  const dir = path.join(root, safe(plugin.id), digest.digest("hex").slice(0, 16));
  await rm(dir, { recursive: true, force: true });
  for (const file of plugin.files) {
    const target = path.resolve(dir, file.path);
    if (!target.startsWith(dir + path.sep)) throw new Error(`Plugin ${plugin.id} names a file outside its folder: ${file.path}`);
    await mkdir(path.dirname(target), { recursive: true });
    await writeFile(target, Buffer.from(file.content, "base64"));
  }
  return dir;
}

/**
 * Put the installed plugins the control plane sent in effect, replacing the
 * previous set. Each was approved there to run programs on worker computers,
 * and runs in this process with everything the worker can reach. One that
 * fails to load, or clashes with a harness already provided, is left out and
 * reported; the rest and the built-in ones are unaffected.
 */
export async function loadInstalledWorkerPlugins(
  dataDir: string,
  plugins: readonly WorkerPluginPackage[],
  log: (message: string) => void,
): Promise<void> {
  let next = none();
  for (const plugin of plugins) {
    try {
      const dir = await unpack(path.join(dataDir, "plugins"), plugin);
      const entry = path.resolve(dir, plugin.entry);
      if (!entry.startsWith(dir + path.sep)) throw new Error("its entry module is outside its folder");
      const given = await setup({ id: plugin.id, version: plugin.version }, entry);
      // As on the control plane: an installed plugin's harness is run by its own module, under the harness's id.
      const registered = { ...given, definitions: given.definitions.map((definition) => ({ ...definition, adapter: definition.id })) };
      const problem = problemWith(merged(builtin, next, registered));
      if (problem) throw new Error(problem);
      next = merged(next, registered);
      log(`loaded plugin ${plugin.id} ${plugin.version}`);
    } catch (err) {
      log(`could not load plugin ${plugin.id}: ${err instanceof Error ? err.message : String(err)}`);
    }
  }
  installed = next;
  putInEffect();
}
