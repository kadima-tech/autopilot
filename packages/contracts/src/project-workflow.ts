/*
 * A project's workflow: the nodes the project opted into, the entry point,
 * and the links that carry events between those nodes. A node is a container
 * a plugin contributed (`workflow-events.ts`). Listing one here is the only
 * way it joins the project; installing a plugin does not add it.
 *
 * The document is stored with the project (`configuration.workflow`). A
 * project that never saved one reads `project-workflow.defaults.json`, the
 * same file `crates/contracts` reads; saving a workflow replaces that
 * fallback and nothing is added to it afterwards. Unknown fields are kept,
 * so an editor can add positions and notes without a new version.
 *
 * The entry point and the Project Lead are one node. `entry` names it. A
 * document saved before `entry` existed marks that node with `lead`.
 */

import { z } from "zod";
import { ContributionRef, LocalId, PluginId } from "./plugin-ids";
import defaults from "../../../crates/contracts/data/project-workflow.defaults.json";

/** Where a project's workflow is kept in its configuration. */
export const PROJECT_WORKFLOW_KEY = "workflow";
export const PROJECT_WORKFLOW_MAX_NODES = 32;
export const PROJECT_WORKFLOW_MAX_LINKS = 128;

/** A node option's value: a toggle, a number or a choice. */
const NodeConfigValue = z.union([z.boolean(), z.number(), z.string().max(400)]);
export type NodeConfigValue = z.infer<typeof NodeConfigValue>;

/** A dotted event type, such as `design.requested`. */
const EventType = z
  .string()
  .trim()
  .regex(/^[a-z][a-z0-9]*(\.[a-z0-9_]+)+$/, "A trigger is a dotted event type, such as design.requested")
  .max(80);

/**
 * The harness a plugin step runs its agent turns on, chosen on the workflow
 * screen. Absent means the project worker default (`nodeHarnessChoice`).
 * The account and model are optional: an unset account is the project's
 * assigned one, an unset model is the project's saved model or the harness
 * default.
 */
export const ProjectWorkflowNodeHarnessSchema = z.object({
  adapter: z.string().trim().min(1).max(80),
  model: z.string().trim().min(1).max(160).optional(),
  profileId: z.string().trim().min(1).max(160).optional(),
});
export type ProjectWorkflowNodeHarness = z.infer<typeof ProjectWorkflowNodeHarnessSchema>;

/** One node the project opted into: a plugin container and the view it opens. */
export const ProjectWorkflowNodeSchema = z.looseObject({
  /** Unique within the workflow; links name nodes by it. */
  id: LocalId,
  title: z.string().trim().min(1).max(80),
  /** The plugin that contributes this node's container. */
  plugin: PluginId,
  /**
   * The view it opens, as `<plugin>/<contribution>`. Absent when the container
   * has no screen of its own. Navigation does not list it.
   */
  view: ContributionRef.optional(),
  /**
   * The node container, as `<plugin>/<contribution>`. Absent on a document
   * saved before containers existed; the view still names the built-in one.
   */
  agent: ContributionRef.optional(),
  /** Its place among the Project view's sub-views, lowest first. */
  order: z.number().int().min(0).max(10_000),
  /**
   * The Project Lead, which is the entry point. At most one node has it.
   * A document that sets `entry` instead is read the same way.
   */
  lead: z.boolean().default(false),
  /**
   * Values for the options its container declares (`NodeOption`), by option
   * id. An option left out uses its default; a key the container no longer
   * declares is kept as written and ignored.
   */
  config: z.record(LocalId, NodeConfigValue).optional(),
  /**
   * The harness this step runs on, for a container that declares
   * `harnessChoice`. Absent means the project worker default.
   */
  harness: ProjectWorkflowNodeHarnessSchema.optional(),
});
export type ProjectWorkflowNode = z.infer<typeof ProjectWorkflowNodeSchema>;

/** An event flowing from one node the project listed to another. */
export const ProjectWorkflowLinkSchema = z.looseObject({
  from: LocalId,
  to: LocalId,
  /** What flows along it, such as "Design tickets". Kept for documents saved before triggers. */
  label: z.string().trim().min(1).max(120).optional(),
  /** The event type the link carries, such as `design.requested`. */
  trigger: EventType.optional(),
  /**
   * The event the target sends back to the source along this link, such as
   * `work.reported` answering `ticket.ready`. Routed like a link from `to` to
   * `from`, and drawn as a return line beside it.
   */
  response: EventType.optional(),
});
export type ProjectWorkflowLink = z.infer<typeof ProjectWorkflowLinkSchema>;

/** At most one Project Lead. The entry point is that same node. */
export function projectWorkflowLeadError(nodes: readonly { id: string; lead: boolean }[]): string | null {
  const leads = nodes.filter((node) => node.lead);
  if (leads.length <= 1) return null;
  return `A workflow can mark at most one Project Lead; ${leads.length} nodes are marked as the lead (${leads
    .map((node) => node.id)
    .join(", ")}).`;
}

/**
 * The entry and the Project Lead are one node. `entry` names it; a document
 * that only sets `lead` names it that way. Returns the error, or null.
 */
export function projectWorkflowEntryError(workflow: {
  entry?: string;
  nodes: readonly { id: string; lead: boolean }[];
}): string | null {
  const leads = workflow.nodes.filter((node) => node.lead);
  if (leads.length > 1) return null;
  if (
    workflow.entry &&
    leads.length === 1 &&
    leads[0]!.id !== workflow.entry &&
    workflow.nodes.some((node) => node.id === workflow.entry)
  ) {
    return `The entry point and the Project Lead must be the same node ("${workflow.entry}" is the entry and "${leads[0]!.id}" is marked as the lead).`;
  }
  if (workflow.nodes.length > 0 && !workflow.entry && leads.length === 0) {
    return "A workflow with nodes needs an entry point, the Project Lead.";
  }
  return null;
}

export const ProjectWorkflowSchema = z
  .looseObject({
    version: z.literal(1),
    name: z.string().trim().min(1).max(80),
    description: z.string().trim().max(400).default(""),
    /** The Project Lead: the node new work starts at. A `lead` flag names the same node. */
    entry: LocalId.optional(),
    nodes: z.array(ProjectWorkflowNodeSchema).max(PROJECT_WORKFLOW_MAX_NODES),
    links: z.array(ProjectWorkflowLinkSchema).max(PROJECT_WORKFLOW_MAX_LINKS).default([]),
  })
  .superRefine((workflow, ctx) => {
    const message = projectWorkflowLeadError(workflow.nodes);
    if (message) ctx.addIssue({ code: "custom", path: ["nodes"], message });
    const entryMessage = projectWorkflowEntryError(workflow);
    if (entryMessage) ctx.addIssue({ code: "custom", path: ["entry"], message: entryMessage });
    const ids = new Set(workflow.nodes.map((node) => node.id));
    if (workflow.entry && !ids.has(workflow.entry)) {
      ctx.addIssue({
        code: "custom",
        path: ["entry"],
        message: `The entry point "${workflow.entry}" is not one of this workflow's nodes.`,
      });
    }
    workflow.links.forEach((link, index) => {
      if (!ids.has(link.from) || !ids.has(link.to)) {
        ctx.addIssue({
          code: "custom",
          path: ["links", index],
          message: `The link from "${link.from}" to "${link.to}" names a node this workflow does not have.`,
        });
      }
    });
  });
export type ProjectWorkflow = z.infer<typeof ProjectWorkflowSchema>;

/** The workflow a project reads until it saves its own. */
export const DEFAULT_PROJECT_WORKFLOW: ProjectWorkflow = ProjectWorkflowSchema.parse(defaults);

/** Whether a project's workflow is one it saved or the default it falls back to. */
export type ProjectWorkflowSource = "saved" | "default";

/** `GET /api/projects/:id/workflow`. */
export interface ProjectWorkflowView {
  workflow: ProjectWorkflow;
  source: ProjectWorkflowSource;
}

function asRecord(value: unknown): Record<string, unknown> {
  let parsed = value;
  if (typeof parsed === "string") {
    try {
      parsed = JSON.parse(parsed);
    } catch {
      return {};
    }
  }
  return parsed && typeof parsed === "object" && !Array.isArray(parsed) ? (parsed as Record<string, unknown>) : {};
}

/**
 * The workflow a project's configuration holds. Nothing stored, or a document
 * this build cannot read, is the default. A saved workflow is used as stored:
 * nodes are not added to it.
 */
export function projectWorkflow(configuration: unknown): ProjectWorkflowView {
  const stored = asRecord(configuration)[PROJECT_WORKFLOW_KEY];
  const parsed = stored === undefined ? null : ProjectWorkflowSchema.safeParse(stored);
  return parsed?.success
    ? { workflow: parsed.data, source: "saved" }
    : { workflow: DEFAULT_PROJECT_WORKFLOW, source: "default" };
}

/**
 * `next` with the workflow `previous` stored. The workflow is written only
 * through its own route, which validates it, so a configuration saved as a
 * whole (`project.update`) can neither drop it nor bypass that check.
 */
export function keepProjectWorkflow(previous: unknown, next: unknown): Record<string, unknown> {
  const out = { ...asRecord(next) };
  const stored = asRecord(previous)[PROJECT_WORKFLOW_KEY];
  if (stored === undefined) delete out[PROJECT_WORKFLOW_KEY];
  else out[PROJECT_WORKFLOW_KEY] = stored;
  return out;
}
