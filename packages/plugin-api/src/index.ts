/*
 * What a server-side plugin is written against.
 *
 * A plugin's `server.entry` module default-exports `definePlugin({ setup })`.
 * `setup` receives a `PluginHost` and registers what the plugin provides, one
 * method per extension point. The control plane runs `setup` again whenever
 * the set of plugins in effect changes, so it must only register.
 *
 * Two kinds of plugin run through this same interface:
 *
 * - A built-in plugin (code in this repository) runs inside the API process
 *   and is trusted: its host also carries `core`.
 * - An installed plugin runs in its own process. Its host is a proxy: every
 *   call is a message to the control plane, it has no `core`, and its
 *   handlers receive only what the call needs.
 *
 * Staying compatible: this interface only grows. A new extension point is a
 * new optional member of `PluginHost`, so a plugin that does not use it is
 * unaffected, and a plugin checks for one it needs (`host.trackers?.…`)
 * rather than assuming it. `PLUGIN_API_VERSION` counts only changes that
 * cannot be made that way; a manifest states the version its server code was
 * written for (`server.api`), and a newer one is refused at install.
 */

import {
  PERMISSION_AGENTS_EXTEND,
  PERMISSION_WORKER_EXECUTE,
  SERVER_PLUGIN_API_VERSION,
  type HarnessDefinition,
  type NodeTurnResult,
  type ToolParameter,
  type ToolRole,
  type WorkflowDelivery,
} from "@autopilot/contracts";

export const PLUGIN_API_VERSION = SERVER_PLUGIN_API_VERSION;

/** A plugin's own data: JSON values in named collections. No other plugin, and no core table, is reachable through it. */
export interface PluginStorage {
  get(collection: string, key: string): Promise<unknown | null>;
  put(collection: string, key: string, value: unknown): Promise<void>;
  delete(collection: string, key: string): Promise<void>;
  list(collection: string): Promise<Array<{ key: string; value: unknown }>>;
}

/** Who is calling a tool: the run or turn whose lease holds the grant. */
export interface ToolCallContext {
  projectId: string;
  /** The agent role the grant was resolved for (`engineering`, `pm`, `breakout`, …). */
  role: string;
  workstreamId: string | null;
  /** The planning conversation (PM, breakout or canvas agent) whose turn calls; null or absent for a run. */
  conversationId?: string | null;
  storage: PluginStorage;
  log(message: string): void;
}

/** A tool an agent can call with `autopilot tool <plugin>.<id> '<json>'`. */
export interface PluginTool {
  /** Unique within the plugin; the tool's key is `<plugin id>.<id>`. */
  id: string;
  name: string;
  description: string;
  /** What the agent is told: when to call it and what to pass. */
  usage: string;
  /** The scope it acts in, as `<area>:<action>`, shown where grants are managed. */
  permission: string;
  parameters?: ToolParameter[];
  /** The agent roles granted the tool when it is first registered. A grant revoked later stays revoked. */
  roles: ToolRole[];
  /**
   * Whether a project can use the tool now, such as whether it has the
   * connection the tool works through. A run or turn in a project where it
   * answers false is not offered the tool. Omitted means always. Only a
   * built-in plugin's answer is asked; an installed plugin's tool is always offered.
   */
  available?(context: { projectId: string }): Promise<boolean>;
  handler(input: unknown, context: ToolCallContext): Promise<unknown>;
}

/** One ticket as a tracker reports it. The board keeps a card per ticket, matched by `id`. */
export interface TrackerTicket {
  /** The tracker's own stable id for the ticket. */
  id: string;
  /** What people call it (`ENG-12`, `#42`). */
  identifier?: string;
  title: string;
  description?: string;
  /** Where the card sits on the board; `backlog` when omitted. */
  status?: "backlog" | "planned" | "in_progress" | "in_review" | "done" | "cancelled";
  url?: string | null;
}

/**
 * A tracker: a service whose tickets a project's board imports. A project
 * connects it like any other tracker; its connection's settings, including
 * the credential the operator entered for it, are what `list` receives.
 * Needs the `tasks:write` permission.
 */
export interface PluginTracker {
  /** Unique within the plugin; the tracker's provider id is `<plugin id>.<id>`. */
  id: string;
  /** The name it is shown under. */
  label: string;
  /** The tickets of one project connection, as they are now. */
  list(context: {
    projectId: string;
    config: Record<string, unknown>;
    storage: PluginStorage;
    log(message: string): void;
  }): Promise<TrackerTicket[]>;
}

export interface PluginHost {
  readonly plugin: { id: string; version: string };
  readonly storage: PluginStorage;
  readonly tools: { register(tool: PluginTool): void };
  /** Present on hosts that support plugin trackers; check before using. */
  readonly trackers?: { register(tracker: PluginTracker): void };
  /**
   * Describe a harness the plugin's worker half runs. Present on hosts that
   * support plugin harnesses; check before using. The definition is data:
   * what is not JSON is dropped. Needs a worker half and the `worker:execute`
   * permission, because that half runs programs on worker computers.
   */
  readonly harnesses?: { define(definition: HarnessDefinition): void };
  /**
   * Add to an existing agent. Present on hosts that support it; check before
   * using. `instructions` is appended to what every run or turn in that role
   * is told, after the platform's own rules. To give the agent a tool, register
   * the tool with that role. An installed plugin needs the `agents:extend`
   * permission.
   */
  readonly agents?: { extend(extension: AgentExtension): void };
  /**
   * Subscribe a node container to a workflow event. Present on hosts that
   * deliver workflow events; check before using. The platform calls `handle`
   * when a project's link delivers `event` to `agent`. Another plugin may
   * register the same capability with a different `agent`; only the container
   * the project listed is called.
   *
   * The same handler receives *signals*, the user's actions, without any
   * link: `signal.pr.merged`, `signal.pr.closed`, `signal.ticket.moved` and
   * `signal.design.approved`. A container subscribed to one is called once
   * per action in every project whose workflow has that node. The payload
   * names the `workstreamId` or `taskId` it happened to, the `actorId`, and
   * what changed (`change` for a change request, `from`/`to` for a ticket);
   * `delivery.signal` is `true`.
   */
  readonly workflow?: { handle(handler: WorkflowEventHandler): void };
  /**
   * Queue an agent turn for a node container this plugin contributes, and
   * receive the worker's JSON output. Present on hosts that lease node turns;
   * check before using. The core does not name the plugin: `agent` is the
   * container id `<plugin>/<contribution>`.
   */
  readonly turns?: {
    enqueue(request: NodeTurnRequest): Promise<{ id: string }>;
    handle(handler: NodeTurnBinding): void;
  };
  log(message: string): void;
}

/** What a plugin asks the platform to run for one of its node containers. */
export interface NodeTurnRequest {
  /** `<plugin>/<contribution>`. A plugin can only queue its own containers. */
  agent: string;
  projectId: string;
  /** When set, the turn resumes the harness session of this workstream. */
  workstreamId?: string | null;
  /**
   * The ticket this turn is about, when it runs before any workstream exists
   * (Discovery). The workstream later started on that ticket shows the turn
   * as one of its stages.
   */
  projectTaskId?: string | null;
  adapter: string;
  model?: string;
  profileId?: string | null;
  title: string;
  objective: string;
  /** Appended to the container's prompt for this turn. */
  instructions?: string[];
}

/** The handler that receives the worker's parsed output. */
export interface NodeTurnBinding {
  agent: string;
  onResult(result: NodeTurnResult): Promise<unknown> | unknown;
}

/** A node container's reaction to one event type. */
export interface WorkflowEventHandler {
  /** `<plugin>/<contribution>`, the container the project opts into. */
  agent: string;
  /** The capability this container provides. Not unique to one plugin. */
  capability: string;
  /** An event type, such as `ci.status_changed` or `design.requested`. */
  event: string;
  handle?(ctx: {
    projectId: string;
    payload: Record<string, unknown>;
    /** The link that delivered the event, so a handler can emit the next one from this node. */
    delivery?: WorkflowDelivery;
    log(message: string): void;
  }): Promise<unknown>;
}

/** What a plugin adds to one agent role. */
export interface AgentExtension {
  /** The agent: `engineering` (a workstream's runs), `pm` or `breakout` (planning). */
  role: ToolRole;
  instructions: string;
}

export { PERMISSION_AGENTS_EXTEND, PERMISSION_WORKER_EXECUTE };

/** The permission a plugin's manifest must ask for to provide a tracker. */
export const PERMISSION_TASKS_WRITE = "tasks:write";

export interface ServerPlugin {
  setup(host: PluginHost): void | Promise<void>;
}

/** Marks a module's default export as a server plugin. */
export function definePlugin(plugin: ServerPlugin): ServerPlugin {
  return plugin;
}

/** The key of a plugin's tool in the tool library. */
export function pluginToolKey(pluginId: string, toolId: string): string {
  return `${pluginId}.${toolId}`;
}
