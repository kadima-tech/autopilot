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
import type { ProjectWorkflow, ProjectWorkflowLink, ProjectWorkflowNode } from "./project-workflow";
import catalog from "./node-containers.json";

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
  "pr.opened",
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
  subscribes: string[];
  emits: string[];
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

const BUILTIN: readonly NodeContainer[] = catalog.containers as NodeContainer[];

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
}

/**
 * Where `event` goes in this project.
 *
 * A link matches when its trigger is the event type and, when the event names
 * the node that emitted it, the link leaves that node. An event with no source
 * matches every link of that trigger (it came from outside the graph). The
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
  for (const link of workflow.links) {
    if (linkTrigger(link) !== event.type) continue;
    if (event.sourceNodeId && link.from !== event.sourceNodeId) continue;
    matched = true;
    const to = workflow.nodes.find((node) => node.id === link.to);
    if (!to) continue;
    const agent = nodeAgentRef(to, containers);
    const container = agent ? containerById(agent, containers) : undefined;
    if (container && !container.subscribes.includes(event.type)) continue;
    deliveries.push({
      trigger: event.type,
      from: workflow.nodes.find((node) => node.id === link.from) ?? null,
      to,
      agent,
      capability: container?.capability ?? null,
    });
  }
  if (matched) return deliveries;
  const entry = workflowEntry(workflow);
  if (!entry) return [];
  const agent = nodeAgentRef(entry, containers);
  const container = agent ? containerById(agent, containers) : undefined;
  return [{ trigger: event.type, from: null, to: entry, agent, capability: container?.capability ?? null }];
}
