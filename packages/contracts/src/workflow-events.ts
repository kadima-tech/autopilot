/*
 * How a project's nodes move work, without the platform naming a plugin.
 *
 * A plugin contributes node containers (`kind: "node"`). A container is one
 * agent: the chat it runs, the lease it is granted, the capability it
 * provides, and the event types it subscribes to and emits. Two plugins may
 * provide the same capability; a project opts into one by listing that
 * container's node. Nothing here adds a node to a project.
 *
 * The platform's event types are an open set of dotted names
 * (`ci.status_changed`, `pr.opened`, `work.state_changed`, and any name a
 * plugin emits that matches the same pattern). A link's `trigger` is one of
 * those names. `routeWorkflowEvent` follows the project's links and no others.
 *
 * `node-containers.json` is the built-in containers. Rust reads the same file.
 * A plugin container that is not built in is read from its contribution.
 */

import type { ChatSpec, ChatSurface, ComposerSpec, ToolGrantId } from "./chat";
import type { PromptPartId } from "./prompt-parts";
import type { NodeConfigValue, ProjectWorkflow, ProjectWorkflowLink, ProjectWorkflowNode } from "./project-workflow";
import catalog from "../../../crates/contracts/data/node-containers.json";

/** A dotted platform or plugin event name, such as `design.requested`. */
const WORKFLOW_EVENT_TYPE = /^[a-z][a-z0-9]*(\.[a-z0-9_]+)+$/;

/** A capability name. Two containers may share one. A single word is enough. */
const WORKFLOW_CAPABILITY = /^[a-z][a-z0-9]*(\.[a-z0-9_]+)*$/;

/**
 * Event types the platform itself emits. Not a closed set: a plugin event
 * that matches {@link WORKFLOW_EVENT_TYPE} is delivered the same way.
 */
export const WORKFLOW_EVENT_TYPES = [
  "ci.status_changed",
  "ci.failed",
  "pr.opened",
  "pr.updated",
  "pr.merged",
  "work.state_changed",
  "work.reported",
  "ticket.ready",
  "design.requested",
  "design.approved",
  "direction.proposed",
] as const;

/**
 * Labels on workflows saved before triggers existed. A link with an explicit
 * `trigger` does not consult this. The strings are flow names, not plugins.
 */
export const LEGACY_LINK_TRIGGERS: Readonly<Record<string, string>> = {
  "Engineering tickets": "ticket.ready",
  "Design tickets": "design.requested",
  "Product directions": "direction.proposed",
  "Approved designs": "design.approved",
};

/** How a node option is edited: on/off, a number in a range, or one of a list. */
export type NodeOptionKind = "toggle" | "number" | "choice";

/**
 * One setting a node container declares, so a project changes how the node
 * behaves without a new node type. The value is stored on the workflow node
 * (`config`) and reaches the container's workflow handler as
 * `delivery.config`.
 */
export interface NodeOption {
  id: string;
  title: string;
  kind: NodeOptionKind;
  /** One sentence on what it changes. */
  help?: string;
  default: NodeConfigValue;
  /** A number option's bounds. */
  min?: number;
  max?: number;
  /** A choice option's values, in order. */
  choices?: { value: string; title: string }[];
}

const OPTION_ID = /^[a-z0-9]+(?:[.-][a-z0-9]+)*$/;
const MAX_OPTIONS = 16;

function nodeOption(value: unknown): NodeOption | null {
  if (!value || typeof value !== "object") return null;
  const raw = value as Record<string, unknown>;
  if (typeof raw.id !== "string" || !OPTION_ID.test(raw.id)) return null;
  const title = typeof raw.title === "string" && raw.title.trim() ? raw.title.trim().slice(0, 80) : raw.id;
  const help = typeof raw.help === "string" && raw.help.trim() ? { help: raw.help.trim().slice(0, 240) } : {};
  if (raw.kind === "toggle") {
    return { id: raw.id, title, kind: "toggle", ...help, default: raw.default === true };
  }
  if (raw.kind === "number") {
    const min = typeof raw.min === "number" && Number.isFinite(raw.min) ? raw.min : undefined;
    const max = typeof raw.max === "number" && Number.isFinite(raw.max) ? raw.max : undefined;
    if (min !== undefined && max !== undefined && min > max) return null;
    const fallback = min ?? 0;
    const value = typeof raw.default === "number" && Number.isFinite(raw.default) ? raw.default : fallback;
    const clamped = Math.min(max ?? value, Math.max(min ?? value, value));
    return { id: raw.id, title, kind: "number", ...help, default: clamped, ...(min !== undefined ? { min } : {}), ...(max !== undefined ? { max } : {}) };
  }
  if (raw.kind === "choice") {
    const choices = (Array.isArray(raw.choices) ? raw.choices : [])
      .map((choice) => {
        if (typeof choice === "string") return { value: choice, title: choice };
        if (!choice || typeof choice !== "object") return null;
        const entry = choice as Record<string, unknown>;
        if (typeof entry.value !== "string") return null;
        return { value: entry.value, title: typeof entry.title === "string" && entry.title.trim() ? entry.title.trim() : entry.value };
      })
      .filter((choice): choice is { value: string; title: string } => !!choice && !!choice.value && choice.value.length <= 400);
    if (choices.length === 0) return null;
    const preferred = choices.find((choice) => choice.value === raw.default) ?? choices[0]!;
    return { id: raw.id, title, kind: "choice", ...help, default: preferred.value, choices };
  }
  return null;
}

/** The options a container or contribution declares. Malformed entries and repeated ids are dropped. */
export function nodeOptions(value: unknown): NodeOption[] {
  const options: NodeOption[] = [];
  for (const entry of Array.isArray(value) ? value : []) {
    const option = nodeOption(entry);
    if (option && !options.some((existing) => existing.id === option.id) && options.length < MAX_OPTIONS) options.push(option);
  }
  return options;
}

/** A stored value when it fits the option, otherwise the option's default. */
export function nodeOptionValue(option: NodeOption, stored: unknown): NodeConfigValue {
  switch (option.kind) {
    case "toggle":
      return typeof stored === "boolean" ? stored : option.default;
    case "number":
      return typeof stored === "number" &&
        Number.isFinite(stored) &&
        (option.min === undefined || stored >= option.min) &&
        (option.max === undefined || stored <= option.max)
        ? stored
        : option.default;
    case "choice":
      return typeof stored === "string" && (option.choices ?? []).some((choice) => choice.value === stored) ? stored : option.default;
  }
}

/** Every option the container declares, with the node's value or the default. */
export function nodeConfig(
  node: Pick<ProjectWorkflowNode, "config">,
  container: Pick<NodeContainer, "options"> | undefined,
): Record<string, NodeConfigValue> {
  const out: Record<string, NodeConfigValue> = {};
  for (const option of container?.options ?? []) out[option.id] = nodeOptionValue(option, node.config?.[option.id]);
  return out;
}

export interface NodeContainer {
  /** `<plugin>/<contribution>`. */
  id: string;
  plugin: string;
  title: string;
  /** The view this node opens, when it has one. */
  view?: string;
  /** Legacy chat surface for a built-in. A plugin container omits it and is addressed by `id`. */
  surface?: ChatSurface;
  /** What this container provides. Another plugin may provide the same capability. */
  capability: string;
  /** The actions (event types) it accepts as input. A link into it must carry one. */
  subscribes: string[];
  emits: string[];
  /** Settings a project can change on this node. */
  options: NodeOption[];
  /**
   * The node runs agent turns on a harness the project chooses per node on the
   * workflow screen (`node.harness`, `nodeHarnessChoice`). A built-in surface
   * with its own composer picker leaves it off.
   */
  harnessChoice: boolean;
  prompt: PromptPartId[];
  tools: ToolGrantId[];
  widgets: ChatSpec["widgets"];
  composer: ComposerSpec;
  harness: ChatSpec["harness"];
  workspace: ChatSpec["workspace"];
  session: ChatSpec["session"];
  /** Whether the lease keeps one harness session. The chat `session` and the lease have differed; both are recorded here so they cannot drift apart unnoticed. */
  leaseSession: boolean;
  activity: ChatSpec["activity"];
  contextFile?: { file: string; objective: string };
  output?: NonNullable<ChatSpec["output"]>;
}

const BUILTIN: readonly NodeContainer[] = catalog.containers.map((container) => ({
  ...container,
  harnessChoice: (container as { harnessChoice?: unknown }).harnessChoice === true,
  options: nodeOptions((container as { options?: unknown }).options),
})) as unknown as NodeContainer[];

/**
 * Plugin containers registered for this process. A built-in id is never stored
 * here: the catalog already has it. `leaseChat` finds a plugin node only after
 * its contribution is registered.
 */
let registered: readonly NodeContainer[] = [];

/** The built-in node containers. Contributing one does not put it in any project. */
export function builtinNodeContainers(): readonly NodeContainer[] {
  return BUILTIN;
}

/** Replace the plugin containers a lease can address. Built-in ids are ignored. */
export function setNodeContainers(containers: readonly NodeContainer[]): void {
  const builtin = new Set(BUILTIN.map((container) => container.id));
  registered = containers.filter((container) => !builtin.has(container.id));
}

/** Built-in containers plus the plugin containers registered for this process. */
export function nodeContainers(): readonly NodeContainer[] {
  return [...BUILTIN, ...registered];
}

export function containerForSurface(surface: string): NodeContainer | undefined {
  return nodeContainers().find((container) => container.surface === surface || container.id === surface);
}

export function containerById(id: string, containers: readonly NodeContainer[] = BUILTIN): NodeContainer | undefined {
  return containers.find((container) => container.id === id);
}

/** The chat spec of a built-in container. Plugin containers are addressed by {@link NodeContainer} directly. */
export function chatSpecFromContainer(container: NodeContainer): ChatSpec {
  return {
    surface: (container.surface ?? "workstream") as ChatSurface,
    harness: container.harness,
    tools: container.tools,
    prompt: container.prompt,
    widgets: container.widgets,
    composer: container.composer,
    workspace: container.workspace,
    session: container.session,
    ...(container.output ? { output: container.output } : {}),
    activity: container.activity,
  };
}

export interface LeaseTemplate {
  surface: string;
  prompt: PromptPartId[];
  tools: ToolGrantId[];
  workspace: ChatSpec["workspace"];
  session?: "harness-resume";
  contextFile?: { file: string; objective: string };
  output?: NonNullable<ChatSpec["output"]>;
  activity: ChatSpec["activity"];
}

/** The lease fields of a container. Tool endpoints and voice are applied by `leaseChat`. */
export function leaseTemplate(container: NodeContainer): LeaseTemplate {
  return {
    surface: container.surface ?? container.id,
    prompt: container.prompt,
    tools: container.tools,
    workspace: container.workspace,
    ...(container.leaseSession ? { session: "harness-resume" as const } : {}),
    ...(container.contextFile ? { contextFile: container.contextFile } : {}),
    ...(container.output ? { output: container.output } : {}),
    activity: container.activity,
  };
}

function stringList(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((entry): entry is string => typeof entry === "string") : [];
}

const defaultComposer: ComposerSpec = {
  attachments: false,
  queueWhileRunning: false,
  interrupt: false,
  stop: true,
  harnessPicker: false,
  placeholder: { idle: "Message the agent", running: "Working…", locked: "Unavailable" },
};

/**
 * A `kind: "node"` contribution as a container. A built-in id uses the catalog
 * (one profile). Anything else is the contribution's own profile, so a plugin
 * adds a node without a new enum entry. Returns null when it is not a node
 * or names no capability.
 */
export function containerFromContribution(pluginId: string, contribution: Record<string, unknown>): NodeContainer | null {
  if (contribution.kind !== "node" || typeof contribution.id !== "string") return null;
  const id = `${pluginId}/${contribution.id}`;
  const builtin = containerById(id);
  if (builtin) return builtin;
  const capability = typeof contribution.capability === "string" ? contribution.capability : "";
  if (!WORKFLOW_CAPABILITY.test(capability)) return null;
  const workspace = contribution.workspace === "git-worktree" ? "git-worktree" : "scratch";
  const session = contribution.session === "harness-resume" || contribution.session === "transcript-replay" ? contribution.session : "none";
  const activity =
    contribution.activity === "full" || contribution.activity === "progress-only" || contribution.activity === "intent-only"
      ? contribution.activity
      : "intent-only";
  const harness =
    contribution.harness && typeof contribution.harness === "object"
      ? (contribution.harness as ChatSpec["harness"])
      : { allowOpenShell: false, allowPerTurnOverride: true, inheritFromPreviousTurn: false };
  const composer =
    contribution.composer && typeof contribution.composer === "object" ? (contribution.composer as ComposerSpec) : defaultComposer;
  const context = contribution.contextFile;
  const output = contribution.output;
  return {
    id,
    plugin: pluginId,
    title: typeof contribution.title === "string" && contribution.title.trim() ? contribution.title.trim() : contribution.id,
    ...(typeof contribution.view === "string" ? { view: contribution.view } : {}),
    capability,
    subscribes: stringList(contribution.subscribes).filter((event) => WORKFLOW_EVENT_TYPE.test(event)),
    emits: stringList(contribution.emits).filter((event) => WORKFLOW_EVENT_TYPE.test(event)),
    options: nodeOptions(contribution.options),
    harnessChoice: contribution.harnessChoice === true,
    prompt: stringList(contribution.prompt) as PromptPartId[],
    tools: stringList(contribution.tools) as ToolGrantId[],
    widgets: stringList(contribution.widgets) as ChatSpec["widgets"],
    composer,
    harness,
    workspace,
    session,
    leaseSession: contribution.leaseSession === true,
    activity,
    ...(context && typeof context === "object" ? { contextFile: context as { file: string; objective: string } } : {}),
    ...(output && typeof output === "object" ? { output: output as NonNullable<ChatSpec["output"]> } : {}),
  };
}

/** Built-in containers plus node contributions plugins declared inline. */
export function containersInEffect(
  plugins: readonly { id: string; contributes?: readonly Record<string, unknown>[] }[] = [],
): NodeContainer[] {
  const extras: NodeContainer[] = [];
  for (const plugin of plugins) {
    for (const contribution of plugin.contributes ?? []) {
      const container = containerFromContribution(plugin.id, contribution as Record<string, unknown>);
      if (container && !containerById(container.id) && !extras.some((extra) => extra.id === container.id)) extras.push(container);
    }
  }
  return [...BUILTIN, ...extras];
}

/** The container a workflow node opted into, by its `agent` ref or, for a document saved before that field, its view. */
export function nodeAgentRef(
  node: Pick<ProjectWorkflowNode, "agent" | "view">,
  containers: readonly NodeContainer[] = BUILTIN,
): string | null {
  if (node.agent) return node.agent;
  if (!node.view) return null;
  return containers.find((container) => container.view === node.view)?.id ?? null;
}

export function nodeContainer(
  node: Pick<ProjectWorkflowNode, "agent" | "view">,
  containers: readonly NodeContainer[] = BUILTIN,
): NodeContainer | undefined {
  const id = nodeAgentRef(node, containers);
  return id ? containerById(id, containers) : undefined;
}

/** The event a link carries: its trigger, or the historical label it was saved under. */
export function linkTrigger(link: Pick<ProjectWorkflowLink, "trigger" | "label">): string | null {
  if (link.trigger && WORKFLOW_EVENT_TYPE.test(link.trigger)) return link.trigger;
  const label = link.label?.trim();
  return label ? LEGACY_LINK_TRIGGERS[label] ?? null : null;
}

/**
 * The Project Lead. `entry` names it; a document saved with only `lead`
 * names the same node.
 */
export function workflowEntry(workflow: ProjectWorkflow): ProjectWorkflowNode | null {
  if (workflow.entry) return workflow.nodes.find((node) => node.id === workflow.entry) ?? null;
  return workflow.nodes.find((node) => node.lead) ?? null;
}

export interface WorkflowEvent {
  type: string;
  /** The node that emitted it. Absent for an event that arrived from outside a node. */
  sourceNodeId?: string | null;
}

export interface WorkflowDelivery {
  trigger: string;
  from: ProjectWorkflowNode | null;
  to: ProjectWorkflowNode;
  /** The container the target node opted into. Null when this build does not know it. */
  agent: string | null;
  /** The target container's capability. Null when the container is not known. */
  capability: string | null;
  /** The target node's option values, defaults filled in. Empty when the container is not known. */
  config: Record<string, NodeConfigValue>;
  /** Whether the event answers the link it travels back along (`link.response`). */
  response: boolean;
}

/**
 * Where `event` goes in this project.
 *
 * A link matches when its trigger is the event type and, when the event names
 * the node that emitted it, the link leaves that node. A link whose
 * `response` is the event type matches the other way: the event leaves the
 * link's target and goes back to its source. An event with no source
 * matches every link of that type (it came from outside the graph). The
 * target must be a node the project listed. A known container on a link
 * receives the event only when it subscribes to that type. When no link
 * matches, the event is delivered to the entry node, the Project Lead.
 */
export function routeWorkflowEvent(
  workflow: ProjectWorkflow,
  event: WorkflowEvent,
  containers: readonly NodeContainer[] = BUILTIN,
): WorkflowDelivery[] {
  if (!WORKFLOW_EVENT_TYPE.test(event.type)) return [];
  const deliveries: WorkflowDelivery[] = [];
  let matched = false;
  const deliver = (fromId: string | null, toId: string, response: boolean) => {
    const to = workflow.nodes.find((node) => node.id === toId);
    if (!to) return;
    const agent = nodeAgentRef(to, containers);
    const container = agent ? containerById(agent, containers) : undefined;
    if (container && !container.subscribes.includes(event.type)) return;
    deliveries.push({
      trigger: event.type,
      from: fromId ? workflow.nodes.find((node) => node.id === fromId) ?? null : null,
      to,
      agent,
      capability: container?.capability ?? null,
      config: nodeConfig(to, container),
      response,
    });
  };
  for (const link of workflow.links) {
    if (linkTrigger(link) === event.type && (!event.sourceNodeId || link.from === event.sourceNodeId)) {
      matched = true;
      deliver(link.from, link.to, false);
    }
    if (link.response === event.type && (!event.sourceNodeId || link.to === event.sourceNodeId)) {
      matched = true;
      deliver(link.to, link.from, true);
    }
  }
  if (matched) return deliveries;
  const entry = workflowEntry(workflow);
  if (!entry) return [];
  const agent = nodeAgentRef(entry, containers);
  const container = agent ? containerById(agent, containers) : undefined;
  return [
    {
      trigger: event.type,
      from: null,
      to: entry,
      agent,
      capability: container?.capability ?? null,
      config: nodeConfig(entry, container),
      response: false,
    },
  ];
}
