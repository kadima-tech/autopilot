import path from "node:path";
import { pathToFileURL } from "node:url";
import {
  activePlugins,
  harnessDefinitionsProblem,
  manifestProblem,
  setHarnessDefinitions,
  type HarnessDefinition,
  type InstalledPlugin,
  type PluginManifest,
  type PluginProvides,
  type PluginsInEffect,
  type PluginServerStatus,
  type PluginSource,
  ToolRole,
  type WorkerPluginPackage,
  containerFromContribution,
  setNodeContainers,
  type NodeContainer,
  type NodeTurnResult,
} from "@autopilot/contracts";
import {
  PERMISSION_AGENTS_EXTEND,
  PERMISSION_TASKS_WRITE,
  PERMISSION_WORKER_EXECUTE,
  pluginToolKey,
  type PluginTool,
} from "@autopilot/plugin-api";
import type { FastifyInstance } from "fastify";
import type { Db } from "../db";
import type { CaptureRuntimes } from "../domain/design-grounding";
import { forgesInEffect, setForges, type RepoProvider } from "../domain/providers";
import type { EventStore } from "../domain/store";
import { setTrackers, trackers as trackersInEffect, type TrackerDriver } from "../domain/trackers";
import { publishIntegrationViews } from "../domain/project-integrations";
import {
  AGENT_INSTRUCTIONS_MAX,
  registerPluginTools,
  setAgentExtensions,
  setPluginTools,
  type AgentExtensionEntry,
  type PluginToolEntry,
} from "../domain/tools";
import { listPlugins } from "../domain/workspace";
import { enqueueNodeTurn, setNodeTurnHandlers, type NodeTurnHandler } from "../domain/chat/node-turns";
import { setPluginWorkflowHandlers, type WorkflowHandler } from "../domain/workflow-hooks";
import { builtinServerPlugins } from "./builtins";
import { HostedPlugin, type PluginHostLink } from "./hosted";
import { IsolatedPlugin, type ToolDescriptor } from "./isolated";
import { pluginTrackerDriver } from "./plugin-tracker";
import { fetchPlugin, pluginDir, readPluginFiles } from "./source";
import { clearPluginStorage, pluginStorage } from "./storage";
import type { TrustedCore, TrustedHost, TrustedPlugin } from "./trusted";

/** Who is calling a plugin's tool, as the tool route resolved it from the lease. */
export interface ToolCaller {
  projectId: string;
  role: string;
  workstreamId: string | null;
  /** The planning conversation whose turn calls, when it is one. */
  conversationId?: string | null;
}

export interface LiveTool {
  entry: PluginToolEntry;
  call(input: unknown, caller: ToolCaller): Promise<unknown>;
}

/** What one plugin's `setup` registered. */
export interface Provided {
  tools: LiveTool[];
  trackers: TrackerDriver[];
  forges: RepoProvider[];
  harnesses: HarnessDefinition[];
  agents: AgentExtensionEntry[];
  workflow: WorkflowHandler[];
  turns: NodeTurnHandler[];
  /** The plugin's worker half, when it is installed and provides a harness. */
  worker?: WorkerPluginPackage;
}

export const nothing = (): Provided => ({ tools: [], trackers: [], forges: [], harnesses: [], agents: [], workflow: [], turns: [] });

/** One plugin's addition to an agent, checked: a known role and bounded, non-empty instructions. */
function agentExtension(pluginId: string, raw: unknown): AgentExtensionEntry {
  const given = (raw && typeof raw === "object" ? raw : {}) as Record<string, unknown>;
  const role = ToolRole.safeParse(given.role);
  if (!role.success) throw new Error(`It extends an agent this Autopilot does not have: ${String(given.role)}`);
  const instructions = typeof given.instructions === "string" ? given.instructions.trim() : "";
  if (!instructions) throw new Error("An agent extension needs instructions");
  if (instructions.length > AGENT_INSTRUCTIONS_MAX) {
    throw new Error(`Its instructions for the ${role.data} agent are over ${AGENT_INSTRUCTIONS_MAX} characters`);
  }
  return { pluginId, role: role.data, instructions };
}

/** A harness as an installed plugin described it, or why it cannot be used. */
function pluginHarness(raw: unknown): HarnessDefinition {
  const given = (raw && typeof raw === "object" ? raw : {}) as Record<string, unknown>;
  const strings = (value: unknown) => (Array.isArray(value) ? value.filter((entry): entry is string => typeof entry === "string") : []);
  if (typeof given.id !== "string" || !/^[a-z][a-z0-9-]{1,39}$/.test(given.id)) {
    throw new Error("A harness id is 2 to 40 lowercase letters, digits or dashes");
  }
  if (typeof given.name !== "string" || !given.name.trim()) throw new Error(`Harness ${given.id} has no name`);
  return {
    ...(given as Partial<HarnessDefinition>),
    id: given.id,
    name: given.name.trim().slice(0, 80),
    binaries: strings(given.binaries),
    // A plugin's harness is run by the same plugin's worker module, under the harness's own id.
    adapter: given.id,
    homepage: typeof given.homepage === "string" ? given.homepage : "",
    versionArgs: strings(given.versionArgs),
  };
}

/**
 * Add built-in plugins' HTTP routes, whether each plugin is in effect or
 * not. Fastify can neither add a route once the server listens nor remove
 * one, so they answer 404 while their plugin is not in effect. Registering
 * them only when a plugin first started would leave a plugin turned on
 * later, or one that failed at start, without routes. The API's runtime and
 * the Rust server's built-in host (`host-process.ts`) both serve them this way.
 */
export async function registerBuiltinPluginRoutes(
  app: FastifyInstance,
  manifests: PluginManifest[],
  options: { core: TrustedCore; inEffect(pluginId: string): boolean; log(pluginId: string, message: string): void },
): Promise<void> {
  for (const manifest of manifests) {
    let plugin: TrustedPlugin | null;
    try {
      plugin = await builtinModule(manifest);
    } catch (error) {
      options.log(manifest.id, `routes not served: ${error instanceof Error ? error.message : String(error)}`);
      continue;
    }
    const routes = plugin?.routes?.bind(plugin);
    if (!routes) continue;
    const pluginId = manifest.id;
    void app.register(async (scope) => {
      scope.addHook("onRequest", async (_request, reply) => {
        if (!options.inEffect(pluginId)) {
          return reply.code(404).send({ ok: false, error: "The plugin that serves this is turned off." });
        }
      });
      routes(scope, options.core);
    });
  }
}

/**
 * Runs the server half of every plugin in effect.
 *
 * A built-in plugin's `setup` runs in this process. An installed plugin's
 * runs in its own (`IsolatedPlugin`). Either way the result is the same set
 * of registrations, which `reload` swaps in whole: what a plugin registered
 * last time is gone unless it registers it again, so turning a plugin off
 * removes everything it provided.
 */
export class PluginRuntime {
  private isolated = new Map<string, IsolatedPlugin | HostedPlugin>();
  private tools = new Map<string, LiveTool>();
  private status = new Map<string, PluginServerStatus>();
  private packages: WorkerPluginPackage[] = [];
  private reloading: Promise<void> = Promise.resolve();
  /** The built-in plugins whose routes are registered; routes cannot be removed, so each registers once. */
  private routed = new Set<string>();
  /** The plugins in effect, which a plugin's routes check before answering. */
  private inEffect = new Set<string>();

  constructor(
    private readonly db: Db,
    private readonly options: {
      dataDir: string;
      log?(message: string): void;
      /** The event store, handed to built-in plugins. Absent in tests that need none. */
      store?: EventStore;
      /** The connected computers, handed to built-in plugins that run a playbook command on one. */
      runtimes?: CaptureRuntimes;
      /** The HTTP server built-in plugins add routes to. Without one their routes are not served. */
      app?: FastifyInstance;
      /** Called after each reload, once what the plugins provide is in effect. */
      onReload?(): void;
      /**
       * Write what the plugins provide (`plugin_runtime`, the tool library,
       * each connection's published view). False when the Rust server hosts
       * the plugins (`AUTOPILOT_PLUGIN_HOST=rust`) and publishes them itself;
       * this runtime then only keeps the registries for in-process callers.
       */
      publish?: boolean;
      /** The Rust server that runs the installed plugins' processes, which this runtime then calls instead of starting its own. */
      hosted?: PluginHostLink | null;
    },
  ) {}

  private log(pluginId: string, message: string): void {
    (this.options.log ?? console.log)(`[plugin ${pluginId}] ${message}`);
  }

  serverStatus(pluginId: string): PluginServerStatus | null {
    return this.status.get(pluginId) ?? null;
  }

  /** The worker halves of the installed plugins in effect, for approved workers to load. */
  workerPackages(): WorkerPluginPackage[] {
    return this.packages;
  }

  /**
   * Fetch a plugin's source and return its manifest, ready to be stored. A
   * pasted manifest that names server code is fetched too, so what runs is
   * what the source holds at that revision, not what was pasted.
   */
  async prepare(input: { manifest?: PluginManifest; source?: PluginSource }): Promise<PluginManifest> {
    const manifest =
      input.source || (input.manifest?.server && input.manifest.source.kind !== "builtin")
        ? await fetchPlugin(this.options.dataDir, (input.source ?? input.manifest?.source) as PluginSource)
        : input.manifest;
    if (!manifest) throw new Error("Give a manifest or a source");
    const problem = manifestProblem(manifest);
    if (problem) throw new Error(problem);
    return manifest;
  }

  /** Remove what an uninstalled plugin left behind. */
  async forget(pluginId: string): Promise<void> {
    this.isolated.get(pluginId)?.stop();
    this.isolated.delete(pluginId);
    await clearPluginStorage(this.db, pluginId);
  }

  /** Run `setup` for every plugin in effect and swap in what they register. One reload runs at a time. */
  reload(): Promise<void> {
    this.reloading = this.reloading.then(
      () => this.reloadNow(),
      () => this.reloadNow(),
    );
    return this.reloading;
  }

  private async reloadNow(): Promise<void> {
    await this.registerBuiltinRoutes();
    const installed = await listPlugins(this.db);
    const active = new Set(activePlugins(installed).map((plugin) => plugin.manifest.id));
    const tools = new Map<string, LiveTool>();
    const trackers: TrackerDriver[] = [];
    const forges: RepoProvider[] = [];
    const harnesses: HarnessDefinition[] = [];
    const agents: AgentExtensionEntry[] = [];
    const workflow: WorkflowHandler[] = [];
    const turns: NodeTurnHandler[] = [];
    const status = new Map<string, PluginServerStatus>();
    const packages: WorkerPluginPackage[] = [];
    const provides = new Map<string, PluginProvides>();
    this.inEffect = active;

    for (const plugin of installed) {
      const { manifest } = plugin;
      if (!manifest.server) continue;
      if (!active.has(manifest.id)) {
        this.isolated.get(manifest.id)?.stop();
        this.isolated.delete(manifest.id);
        status.set(manifest.id, { state: "off" });
        continue;
      }
      try {
        const provided = plugin.builtin ? await this.setupBuiltin(manifest) : await this.setupIsolated(manifest);
        // Two plugins must not define the same harness; the later one fails
        // as a whole rather than half-registering.
        const clash = harnessDefinitionsProblem([...harnesses, ...provided.harnesses]);
        if (clash) throw new Error(clash);
        for (const tool of provided.tools) tools.set(tool.entry.key, tool);
        trackers.push(...provided.trackers);
        if (provided.trackers.length) {
          provides.set(manifest.id, { trackers: provided.trackers.map((driver) => ({ id: driver.provider, label: driver.label })) });
        }
        forges.push(...provided.forges);
        harnesses.push(...provided.harnesses);
        agents.push(...provided.agents);
        workflow.push(...provided.workflow);
        turns.push(...provided.turns);
        if (provided.worker) packages.push(provided.worker);
        status.set(manifest.id, { state: "running" });
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        this.log(manifest.id, `failed to start: ${message}`);
        status.set(manifest.id, { state: "failed", error: message });
      }
    }
    for (const [id, plugin] of this.isolated) {
      if (!installed.some((entry) => entry.manifest.id === id)) {
        plugin.stop();
        this.isolated.delete(id);
      }
    }

    const entries = [...tools.values()].map((tool) => tool.entry);
    const publishes = this.options.publish !== false;
    if (publishes) await registerPluginTools(this.db, entries);
    setPluginTools(entries);
    setTrackers(trackers);
    setForges(forges);
    if (publishes) {
      await recordPluginsInEffect(this.db, {
        tools: entries.map((entry) => entry.key),
        trackers: trackersInEffect().map((driver) => ({ provider: driver.provider, label: driver.label })),
        forges: forgesInEffect().map((forge) => ({ id: forge.id, label: forge.label, remoteHostsContaining: [...(forge.remoteHostsContaining ?? [])] })),
        plugins: Object.fromEntries(
          installed.map(({ manifest: { id } }) => {
            const server = status.get(id);
            const provided = provides.get(id);
            return [id, { ...(server ? { server } : {}), ...(provided ? { provides: provided } : {}) }];
          }),
        ),
      });
      await publishIntegrationViews(this.db);
    }
    setHarnessDefinitions(harnesses);
    setAgentExtensions(agents);
    setPluginWorkflowHandlers(workflow);
    setNodeTurnHandlers(turns);
    setNodeContainers(containersFrom(installed, active));
    this.tools = tools;
    this.status = status;
    this.packages = packages;
    this.options.onReload?.();
  }

  private core(): TrustedCore {
    return {
      db: this.db,
      store: this.options.store as EventStore,
      ...(this.options.runtimes ? { runtimes: this.options.runtimes } : {}),
    };
  }

  private async setupBuiltin(manifest: PluginManifest): Promise<Provided> {
    const plugin = await builtinModule(manifest);
    if (!plugin) return nothing();
    return setupTrustedPlugin(plugin, manifest, { db: this.db, core: this.core(), log: (message) => this.log(manifest.id, message) });
  }

  /** Add every built-in plugin's routes, once; they are all registered by the first reload, which runs before the server listens. */
  private async registerBuiltinRoutes(): Promise<void> {
    const app = this.options.app;
    if (!app) return;
    const pending = builtinServerPlugins().filter(({ manifest }) => !this.routed.has(manifest.id));
    for (const { manifest } of pending) this.routed.add(manifest.id);
    await registerBuiltinPluginRoutes(app, pending.map(({ manifest }) => manifest), {
      core: this.core(),
      inEffect: (pluginId) => this.inEffect.has(pluginId),
      log: (pluginId, message) => this.log(pluginId, message),
    });
  }

  private async setupIsolated(manifest: PluginManifest): Promise<Provided> {
    const dir = pluginDir(this.options.dataDir, manifest.id, manifest.source);
    if (!dir || !manifest.server) throw new Error("Its source cannot be run by this Autopilot");
    let plugin = this.isolated.get(manifest.id);
    if (!plugin || !plugin.matches(manifest.version, dir, manifest.server.entry)) {
      plugin?.stop();
      const hosted = this.options.hosted;
      plugin = hosted ? new HostedPlugin(this.db, hosted, { id: manifest.id, version: manifest.version, dir, entry: manifest.server.entry }) : new IsolatedPlugin({
        id: manifest.id,
        version: manifest.version,
        dir,
        entry: manifest.server.entry,
        storage: pluginStorage(this.db, manifest.id),
        log: (message) => this.log(manifest.id, message),
        enqueueTurn: async (input) => {
          const agent = String(input.agent ?? "");
          if (!agent.startsWith(`${manifest.id}/`)) throw new Error("A plugin can only queue a turn for its own node.");
          return enqueueNodeTurn(this.db, input as unknown as Parameters<typeof enqueueNodeTurn>[1]);
        },
      });
      this.isolated.set(manifest.id, plugin);
    }
    const running = plugin;
    const { tools, trackers, harnesses: described, agents: extended, workflow: subscribed, turns: bound } = await running.setup();
    if (extended.length && !manifest.permissions.includes(PERMISSION_AGENTS_EXTEND)) {
      throw new Error(`It adds to an agent's instructions but its manifest does not ask for the "${PERMISSION_AGENTS_EXTEND}" permission`);
    }
    const agents = extended.map((extension) => agentExtension(manifest.id, extension));
    const harnesses = described.map(pluginHarness);
    let worker: WorkerPluginPackage | undefined;
    if (harnesses.length) {
      // Stored manifests are checked at install; this guards one written before the rule.
      if (!manifest.worker || !manifest.permissions.includes(PERMISSION_WORKER_EXECUTE)) {
        throw new Error(`It provides a harness but its manifest has no worker code approved with "${PERMISSION_WORKER_EXECUTE}"`);
      }
      worker = { id: manifest.id, version: manifest.version, entry: manifest.worker.entry, files: await readPluginFiles(dir) };
    }
    if (trackers.length && !manifest.permissions.includes(PERMISSION_TASKS_WRITE)) {
      throw new Error(`It provides a tracker but its manifest does not ask for the "${PERMISSION_TASKS_WRITE}" permission`);
    }
    const live: LiveTool[] = tools.map((tool) => ({
      entry: toolEntry(manifest, tool),
      call: async (input, caller) => {
        // A plugin whose process died is started again for the next call
        // rather than staying dead until someone toggles it.
        if (!running.running) await running.setup();
        return running.callTool(tool.id, input, caller);
      },
    }));
    const drivers = trackers.map((tracker) =>
      pluginTrackerDriver(pluginToolKey(manifest.id, tracker.id), tracker.label, async (projectId, config) => {
        if (!running.running) await running.setup();
        return running.listTickets(tracker.id, projectId, config);
      }),
    );
    const workflow = subscribed.map((binding) => ({
      agent: binding.agent,
      capability: binding.capability,
      event: binding.event,
      handle: (ctx: { projectId: string; payload: Record<string, unknown>; delivery?: { to: { id: string } } }) => {
        return running.deliverWorkflowEvent(binding.agent, binding.event, ctx.projectId, ctx.payload, ctx.delivery);
      },
    }));
    const turns = (bound ?? []).map((binding) => ({
      agent: binding.agent,
      onResult: (result: NodeTurnResult) => running.deliverTurnResult(binding.agent, result),
    }));
    return { ...nothing(), tools: live, trackers: drivers, harnesses, agents, workflow, turns, worker };
  }

  /** Call a plugin's tool. The caller has already been checked against the lease's grants. */
  async callTool(key: string, input: unknown, caller: ToolCaller): Promise<unknown> {
    const tool = this.tools.get(key);
    if (!tool) throw new Error("This tool's plugin is not running.");
    return tool.call(input, caller);
  }

  stop(): void {
    for (const plugin of this.isolated.values()) plugin.stop();
    this.isolated.clear();
  }
}

/** A plugin tool as the tool library knows it. */
export function toolEntry(manifest: PluginManifest, tool: ToolDescriptor): PluginToolEntry {
  return {
    key: pluginToolKey(manifest.id, tool.id),
    pluginId: manifest.id,
    name: tool.name,
    description: tool.description,
    usage: tool.usage,
    permission: tool.permission,
    parameters: tool.parameters ?? [],
    roles: tool.roles ?? [],
  };
}

/** A built-in plugin's entry module; null when it has no server half. */
export async function builtinModule(manifest: PluginManifest): Promise<TrustedPlugin | null> {
  const builtin = builtinServerPlugins().find((entry) => entry.manifest.id === manifest.id);
  if (!builtin || !manifest.server) return null;
  const module = (await import(pathToFileURL(path.join(builtin.dir, manifest.server.entry)).href)) as {
    default?: TrustedPlugin;
  };
  if (typeof module.default?.setup !== "function") {
    throw new Error("Its entry module does not default-export a plugin");
  }
  return module.default;
}

/**
 * Run a built-in plugin's `setup` with the trusted host and collect what it
 * registers. The API's runtime and the plugin host process (`host-process.ts`)
 * both use it.
 */
export async function setupTrustedPlugin(
  plugin: TrustedPlugin,
  manifest: PluginManifest,
  deps: { db: Db; core: TrustedCore; log(message: string): void },
): Promise<Provided> {
  const { db, log } = deps;
  const storage = pluginStorage(db, manifest.id);
  const registered: PluginTool[] = [];
  const provided = nothing();
  const workflow: WorkflowHandler[] = [];
  const turns: NodeTurnHandler[] = [];
  const host: TrustedHost = {
    plugin: { id: manifest.id, version: manifest.version },
    storage,
    tools: { register: (tool) => void registered.push(tool) },
    trackers: { register: (driver) => void provided.trackers.push(driver) },
    forges: { register: (provider) => void provided.forges.push(provider) },
    harnesses: { define: (definition) => void provided.harnesses.push(definition) },
    agents: { extend: (extension) => void provided.agents.push(agentExtension(manifest.id, extension)) },
    workflow: {
      handle: (binding) => {
        if (typeof binding.handle !== "function") return;
        const call = binding.handle;
        workflow.push({
          agent: binding.agent,
          capability: binding.capability,
          event: binding.event,
          handle: (ctx) => call({ projectId: ctx.projectId, payload: ctx.payload, delivery: ctx.delivery, log }),
        });
      },
    },
    turns: {
      enqueue: (request) => {
        if (!request.agent.startsWith(`${manifest.id}/`)) {
          return Promise.reject(new Error("A plugin can only queue a turn for its own node."));
        }
        return enqueueNodeTurn(db, request);
      },
      handle: (binding) => {
        if (typeof binding.onResult !== "function" || !binding.agent.startsWith(`${manifest.id}/`)) return;
        const call = binding.onResult;
        turns.push({ agent: binding.agent, onResult: (result) => call(result) });
      },
    },
    core: deps.core,
    log,
  };
  await plugin.setup(host);
  provided.workflow = workflow;
  provided.turns = turns;
  provided.tools = registered.map((tool) => ({
    entry: {
      ...toolEntry(manifest, tool),
      ...(typeof tool.available === "function" ? { available: (projectId: string) => tool.available!({ projectId }) } : {}),
    },
    call: (input, caller) => tool.handler(input, { ...caller, storage, log }),
  }));
  return provided;
}

/** Node containers the active plugins contribute, so a lease can address them. */
function containersFrom(installed: readonly InstalledPlugin[], active: ReadonlySet<string>): NodeContainer[] {
  const containers: NodeContainer[] = [];
  for (const plugin of installed) {
    if (!active.has(plugin.manifest.id)) continue;
    for (const contribution of plugin.manifest.contributes) {
      const container = containerFromContribution(plugin.manifest.id, contribution as unknown as Record<string, unknown>);
      if (container) containers.push(container);
    }
  }
  return containers;
}

/**
 * What the plugins in effect provide, written after every reload for the Rust
 * server (apps/server), which reads it instead of running the plugins itself.
 */
async function recordPluginsInEffect(db: Db, provides: PluginsInEffect): Promise<void> {
  await db.rows(
    `insert into plugin_runtime (id, provides, updated_at) values ('current', $1::jsonb, now())
     on conflict (id) do update set provides = excluded.provides, updated_at = now()`,
    [JSON.stringify(provides)],
  );
}
