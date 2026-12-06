// The built-in plugin host: the process the Rust server (apps/server,
// `AUTOPILOT_PLUGIN_HOST=rust`) runs the trusted plugins in. It speaks the
// isolated-plugin protocol (`plugin-process.mjs`) over the IPC channel the
// server opens (NODE_CHANNEL_FD): JSON requests and responses by id, and
// `log` lines. See "The plugin host" in docs/server.md.
//
// Built-in plugins are trusted, so unlike an installed plugin's process this
// one has the server's environment and a connection to the database, and
// their `setup` gets the same `TrustedHost` the API's runtime gives them. The
// server decides which plugins are in effect and publishes what they provide;
// this process only runs their code.

import {
  STREAM_NOTIFY_CHANNEL,
  setHarnessDefinitions,
  type HarnessDefinition,
  type NodeTurnResult,
  type WorkflowDelivery,
} from "@autopilot/contracts";
import Fastify, { type FastifyReply, type FastifyRequest } from "fastify";
import { connectPg } from "../db";
import { notifyBranchCiFailed } from "../domain/ci-observation";
import { setCiResponderCommands } from "../domain/ci-responder";
import type { CommandResult } from "../domain/ci-responder";
import { setNodeTurnHandlers } from "../domain/chat/node-turns";
import { publishIntegrationViews } from "../domain/project-integrations";
import { setForges, type RepoProvider } from "../domain/providers";
import { EventStore } from "../domain/store";
import { forwardToStream } from "../domain/stream-bridge";
import { setAgentExtensions, setPluginTools } from "../domain/tools";
import { setTrackers, trackerForTask, type TrackerDriver } from "../domain/trackers";
import { setWorkflowDelivery, type WorkflowPublishResult } from "../domain/workflow-dispatch";
import { setPluginWorkflowHandlers } from "../domain/workflow-hooks";
import { builtinServerPlugins } from "./builtins";
import { pluginTrackerDriver } from "./plugin-tracker";
import {
  builtinModule,
  nothing,
  registerBuiltinPluginRoutes,
  setupTrustedPlugin,
  type LiveTool,
  type Provided,
  type ToolCaller,
} from "./runtime";

const url = process.env.DATABASE_URL?.trim();
if (!url || typeof process.send !== "function") {
  console.error("[plugin host] needs DATABASE_URL and an IPC channel from autopilot-server");
  process.exit(1);
}
const db = connectPg(url);
const store = new EventStore(db);
// What a plugin publishes reaches open clients and the API's consumers the way the Rust server's writes do.
store.forwardTo(forwardToStream(db, (message) => log("host", message), STREAM_NOTIFY_CHANNEL));

let nextId = 1;
const waiting = new Map<number, { resolve(value: unknown): void; reject(error: Error): void }>();
/** What each plugin's last `setup` registered, until `activate` puts it in effect or drops it. */
const staged = new Map<string, Provided>();
let tools = new Map<string, LiveTool>();
let forges: RepoProvider[] = [];
let trackers: TrackerDriver[] = [];
let active = new Map<string, Provided>();

function send(message: Record<string, unknown>): void {
  process.send?.(message);
}

function log(pluginId: string, message: string): void {
  send({ kind: "log", pluginId, message: String(message).slice(0, 2000) });
}

/** Ask the server something: an installed plugin's tickets, a workflow delivery, a command or a board start. */
function request(method: string, params: unknown): Promise<unknown> {
  const id = nextId++;
  return new Promise((resolve, reject) => {
    waiting.set(id, { resolve, reject });
    send({ kind: "request", id, method, params });
  });
}

setWorkflowDelivery(async (event) => (await request("workflow.deliver", event)) as WorkflowPublishResult);
// The CI responder opens and steers its fixes through the server's commands and board start.
setCiResponderCommands({
  execute: async (input, actorId) =>
    (await request("commands.execute", { type: input.type, payload: input.payload, actorId: actorId ?? "local-user" })) as CommandResult,
  startProjectTask: async (taskId, actorId, trigger, overrides) =>
    (await request("tasks.start", { taskId, actorId, trigger, overrides: overrides ?? {} })) as CommandResult,
});

function manifestOf(pluginId: string) {
  const builtin = builtinServerPlugins().find((entry) => entry.manifest.id === pluginId);
  if (!builtin) throw new Error(`"${pluginId}" is not a built-in plugin`);
  return builtin.manifest;
}

/** What the server needs to know about a forge without calling it. */
function forgeDescriptor(forge: RepoProvider) {
  return {
    id: forge.id,
    label: forge.label,
    remoteHostsContaining: [...(forge.remoteHostsContaining ?? [])],
    ciLabel: forge.ciLabel ?? null,
    changeNoun: forge.changeNoun ?? null,
    mergedState: forge.mergedState ?? null,
    ci: Boolean(forge.ci),
    ciDefaultTarget: typeof forge.ci?.defaultTarget === "function",
    owners: typeof forge.repositories?.owners === "function",
    repositories: Boolean(forge.repositories),
    deployments: Boolean(forge.deployments),
  };
}

async function setup(pluginId: string) {
  const manifest = manifestOf(pluginId);
  const plugin = await builtinModule(manifest);
  const provided = plugin
    ? await setupTrustedPlugin(plugin, manifest, { db, core: { db, store }, log: (message) => log(pluginId, message) })
    : nothing();
  staged.set(pluginId, provided);
  return {
    tools: provided.tools.map(({ entry: { available, ...entry } }) => ({ ...entry, ...(available ? { checksAvailability: true } : {}) })),
    trackers: provided.trackers.map((driver) => ({ id: driver.provider, label: driver.label })),
    forges: provided.forges.map(forgeDescriptor),
    harnesses: provided.harnesses,
    agents: provided.agents.map(({ role, instructions }) => ({ role, instructions })),
    workflow: provided.workflow.map(({ agent, capability, event }) => ({ agent, capability, event })),
    turns: provided.turns.map(({ agent }) => ({ agent })),
  };
}

/**
 * Swap in what the plugins the server put in effect registered, in its order,
 * plus a proxy for each installed plugin's tracker (its process is the
 * server's), so code here that reads the registries sees every tracker.
 */
function activate(params: { plugins?: string[]; isolatedTrackers?: Array<{ key: string; label: string }>; harnesses?: HarnessDefinition[] }) {
  const next = new Map<string, Provided>();
  for (const id of params.plugins ?? []) {
    const provided = staged.get(id) ?? active.get(id);
    if (provided) next.set(id, provided);
  }
  staged.clear();
  active = next;
  const all = [...active.values()];
  tools = new Map(all.flatMap((provided) => provided.tools.map((tool) => [tool.entry.key, tool] as const)));
  forges = all.flatMap((provided) => provided.forges);
  trackers = [
    ...all.flatMap((provided) => provided.trackers),
    ...(params.isolatedTrackers ?? []).map((tracker) =>
      pluginTrackerDriver(tracker.key, tracker.label, (projectId, config) => request("tracker.list", { key: tracker.key, projectId, config })),
    ),
  ];
  setPluginTools([...tools.values()].map((tool) => tool.entry));
  setTrackers(trackers);
  setForges(forges);
  setHarnessDefinitions(params.harnesses ?? all.flatMap((provided) => provided.harnesses));
  setAgentExtensions(all.flatMap((provided) => provided.agents));
  setPluginWorkflowHandlers(all.flatMap((provided) => provided.workflow));
  setNodeTurnHandlers(all.flatMap((provided) => provided.turns));
  return null;
}

/** A route the built-in plugins serve, as Fastify registered it (`/api/canvas/:projectId`). */
interface ServedRoute {
  method: string;
  url: string;
}

let served: Promise<{ url: string; routes: ServedRoute[] }> | null = null;

/** Hop-by-hop and length headers, which `fetch` sets for the request it makes. */
const NOT_FORWARDED = new Set(["host", "connection", "content-length", "transfer-encoding", "keep-alive", "upgrade"]);

/**
 * A request no built-in plugin registered, which a plugin made of its own app
 * (`app.inject`, as the canvas opens its agent's conversation), answered by
 * the server (`AUTOPILOT_SERVER_URL`) with the caller's own credentials, so
 * it is checked as any request is. The server forwards only the plugins'
 * paths here, so nothing comes back.
 */
async function forwardToServer(req: FastifyRequest, reply: FastifyReply) {
  const server = process.env.AUTOPILOT_SERVER_URL?.trim().replace(/\/+$/, "");
  if (!server) return reply.code(404).send({ message: `Route ${req.method}:${req.url} not found`, error: "Not Found", statusCode: 404 });
  const headers = new Headers();
  for (const [name, value] of Object.entries(req.headers)) {
    if (value !== undefined && !NOT_FORWARDED.has(name)) headers.set(name, Array.isArray(value) ? value.join(", ") : value);
  }
  const body = req.body == null ? undefined : typeof req.body === "string" ? req.body : JSON.stringify(req.body);
  const response = await fetch(`${server}${req.url}`, { method: req.method, headers, body });
  const type = response.headers.get("content-type");
  if (type) reply.header("content-type", type);
  return reply.code(response.status).send(Buffer.from(await response.arrayBuffer()));
}

/**
 * The built-in plugins' HTTP routes on a loopback port, which the server
 * forwards their paths to after checking the caller as it checks its own
 * routes. Every built-in plugin's routes are registered, answering 404 while
 * the plugin is not in effect, as in the API. Anything else goes to the
 * server (`forwardToServer`).
 */
function serveRoutes(): Promise<{ url: string; routes: ServedRoute[] }> {
  served ??= (async () => {
    const app = Fastify({ logger: false, bodyLimit: 24 * 1024 * 1024, forceCloseConnections: true });
    const routes: ServedRoute[] = [];
    app.addHook("onRoute", (route) => {
      for (const method of [route.method].flat()) if (method !== "HEAD") routes.push({ method, url: route.url });
    });
    await registerBuiltinPluginRoutes(app, builtinServerPlugins().map(({ manifest }) => manifest), {
      core: { db, store },
      inEffect: (pluginId) => active.has(pluginId),
      log,
    });
    app.setNotFoundHandler(forwardToServer);
    await app.listen({ port: 0, host: "127.0.0.1" });
    const address = app.server.address();
    const port = address && typeof address === "object" ? address.port : 0;
    return { url: `http://127.0.0.1:${port}`, routes };
  })();
  return served;
}

/**
 * A tracker's method with what only this process can pass: the database as
 * its first argument (`db`), and a `notify` callback on its last argument,
 * an options object, whose calls the answer reports (`{ result, notified }`).
 */
async function callTracker(tracker: TrackerDriver, params: Record<string, unknown>): Promise<unknown> {
  const args: unknown[] = Array.isArray(params.args) ? [...params.args] : [];
  if (params.db === true) args.unshift(db);
  if (params.notify !== true) return callPath(tracker, String(params.method ?? ""), args);
  let notified = false;
  const last = args.at(-1);
  const options = last && typeof last === "object" ? (args.pop() as Record<string, unknown>) : {};
  args.push({ ...options, notify: () => (notified = true) });
  const result = await callPath(tracker, String(params.method ?? ""), args);
  return { result, notified };
}

/** `method` on `target`, by a dotted path (`repositories.owners`), bound to the object that holds it. */
async function callPath(target: object, method: string, args: unknown[]): Promise<unknown> {
  const parts = method.split(".");
  let holder: unknown = target;
  for (const part of parts.slice(0, -1)) holder = (holder as Record<string, unknown> | undefined)?.[part];
  const name = parts.at(-1) ?? "";
  const fn = (holder as Record<string, unknown> | undefined)?.[name];
  if (typeof fn !== "function") throw new Error(`It has no ${method}`);
  return (await (fn as (...a: unknown[]) => unknown).apply(holder, args)) ?? null;
}

async function handle(method: string, params: Record<string, unknown>): Promise<unknown> {
  switch (method) {
    case "setup":
      return setup(String(params.pluginId ?? ""));
    case "activate":
      return activate(params);
    case "integrations.publish":
      await publishIntegrationViews(db, {
        ...(typeof params.id === "string" ? { id: params.id } : {}),
        ...(typeof params.provider === "string" ? { provider: params.provider } : {}),
      });
      return null;
    case "routes":
      return serveRoutes();
    case "forge.call": {
      const forge = forges.find((entry) => entry.id === params.forge);
      if (!forge) throw new Error(`No forge "${String(params.forge)}" is in effect`);
      const args: unknown[] = Array.isArray(params.args) ? [...params.args] : [];
      // `db: true`: the database goes on the first argument, an options object (`gitAuthFailure`).
      if (params.db === true) args[0] = { ...(args[0] && typeof args[0] === "object" ? args[0] : {}), db };
      return callPath(forge, String(params.method ?? ""), args);
    }
    case "tracker.call": {
      const tracker = trackers.find((entry) => entry.provider === params.provider);
      if (!tracker) throw new Error(`No tracker "${String(params.provider)}" is in effect`);
      return callTracker(tracker, params);
    }
    case "tracker.forTask": {
      const tracker = trackerForTask({ external_source: params.externalSource ?? null });
      return tracker ? { provider: tracker.provider, label: tracker.label, ticketNoun: tracker.ticketNoun } : null;
    }
    case "tool.available": {
      const available = tools.get(String(params.key ?? ""))?.entry.available;
      if (!available) return true;
      return await available(String(params.projectId ?? "")).catch(() => false);
    }
    case "ci.branchFailed":
      await notifyBranchCiFailed(String(params.workstreamId ?? ""));
      return null;
    case "tool": {
      const tool = tools.get(String(params.key ?? ""));
      if (!tool) throw new Error("This tool's plugin is not running.");
      return (await tool.call(params.input ?? {}, params.context as ToolCaller)) ?? null;
    }
    case "workflow.event": {
      // Every handler the named plugin subscribed to this container and event, one answer each.
      const handlers = (active.get(String(params.pluginId ?? ""))?.workflow ?? []).filter(
        (entry) => entry.agent === params.agent && entry.event === params.event,
      );
      if (!handlers.length) throw new Error(`No handler for ${String(params.event)} on ${String(params.agent)}`);
      const results: unknown[] = [];
      for (const handler of handlers) {
        results.push(
          (await handler.handle({
            db,
            projectId: String(params.projectId ?? ""),
            payload: (params.payload ?? {}) as Record<string, unknown>,
            delivery: params.delivery as WorkflowDelivery,
          })) ?? null,
        );
      }
      return results;
    }
    case "turns.result": {
      const handler = [...active.values()].flatMap((provided) => provided.turns).find((entry) => entry.agent === params.agent);
      if (!handler) throw new Error(`No turn handler for ${String(params.agent)}`);
      return (await handler.onResult(params.result as NodeTurnResult)) ?? null;
    }
    default:
      throw new Error(`Unknown request: ${method}`);
  }
}

process.on("message", (raw) => {
  const message = raw as Record<string, unknown>;
  if (message.kind === "response") {
    const entry = waiting.get(Number(message.id));
    if (!entry) return;
    waiting.delete(Number(message.id));
    if (message.error) entry.reject(new Error(String(message.error)));
    else entry.resolve(message.result);
    return;
  }
  if (message.kind !== "request") return;
  handle(String(message.method), (message.params ?? {}) as Record<string, unknown>).then(
    (result) => send({ kind: "response", id: message.id, result: result ?? null }),
    (error: unknown) =>
      send({
        kind: "response",
        id: message.id,
        error: error instanceof Error ? error.message : String(error),
        errorName: error instanceof Error ? error.name : null,
        // A forge's `RepositoryCatalogError` has a `state`, a `CiError` a `failure`: both say why to a client.
        errorState:
          error && typeof error === "object" && "state" in error
            ? (error as { state: unknown }).state
            : error && typeof error === "object" && "failure" in error
              ? (error as { failure: unknown }).failure
              : null,
      }),
  );
});

process.on("disconnect", () => {
  void db.close().finally(() => process.exit(0));
});

send({ kind: "ready" });
