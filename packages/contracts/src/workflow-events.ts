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

import type { ChatSpec,ChatSurface,ComposerSpec,ToolGrantId } from "./chat";
import type { NodeConfigValue,ProjectWorkflowNode } from "./project-workflow";
import type { PromptPartId } from "./prompt-parts";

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
