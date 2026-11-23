/*
 * A project's workflow: the plugins (agent types) the project uses, each with
 * the view it contributes and its place in the project's navigation, and the
 * links showing how information flows between them. Exactly one node is the
 * Project Lead, the project's Planning view.
 *
 * The workflow is a self-contained, named document stored with the project
 * (`configuration.workflow`), so a later version can offer previous, built-in
 * or community workflows at project creation. Unknown fields are kept as
 * written, so a later editor can add its own (positions, notes) without a new
 * version.
 *
 * `project-workflow.defaults.json` is the workflow of a project that never
 * saved one. `crates/contracts` reads the same file.
 */

import { z } from "zod";
import { ContributionRef, LocalId, PluginId } from "./plugin-ids";
import defaults from "./project-workflow.defaults.json";

/** Where a project's workflow is kept in its configuration. */
export const PROJECT_WORKFLOW_KEY = "workflow";
export const PROJECT_WORKFLOW_MAX_NODES = 32;
export const PROJECT_WORKFLOW_MAX_LINKS = 128;

/** One plugin the project uses and the view it contributes to the Project view. */
export const ProjectWorkflowNodeSchema = z.looseObject({
  /** Unique within the workflow; links name nodes by it. */
  id: LocalId,
  title: z.string().trim().min(1).max(80),
  /** The plugin (agent type) this node is, such as `autopilot.engineering`. */
  plugin: PluginId,
  /** The view it provides, as `<plugin>/<contribution>`. */
  view: ContributionRef,
  /** Its place among the Project view's sub-views, lowest first. */
  order: z.number().int().min(0).max(10_000),
  /** The Project Lead: the project's Planning view. Exactly one node has it. */
  lead: z.boolean().default(false),
});
export type ProjectWorkflowNode = z.infer<typeof ProjectWorkflowNodeSchema>;

/** Information flowing from one node to another. */
export const ProjectWorkflowLinkSchema = z.looseObject({
  from: LocalId,
  to: LocalId,
  /** What flows along it, such as "Design tickets". */
  label: z.string().trim().min(1).max(120).optional(),
});
export type ProjectWorkflowLink = z.infer<typeof ProjectWorkflowLinkSchema>;

/** The one rule a workflow is held to: exactly one Project Lead. */
export function projectWorkflowLeadError(nodes: readonly { id: string; lead: boolean }[]): string | null {
  const leads = nodes.filter((node) => node.lead);
  if (leads.length === 1) return null;
  if (leads.length === 0) return "A workflow needs exactly one Project Lead; no node is marked as the lead.";
  return `A workflow needs exactly one Project Lead; ${leads.length} nodes are marked as the lead (${leads
    .map((node) => node.id)
    .join(", ")}).`;
}

export const ProjectWorkflowSchema = z
  .looseObject({
    version: z.literal(1),
    name: z.string().trim().min(1).max(80),
    description: z.string().trim().max(400).default(""),
    nodes: z.array(ProjectWorkflowNodeSchema).max(PROJECT_WORKFLOW_MAX_NODES),
    links: z.array(ProjectWorkflowLinkSchema).max(PROJECT_WORKFLOW_MAX_LINKS).default([]),
  })
  .superRefine((workflow, ctx) => {
    const message = projectWorkflowLeadError(workflow.nodes);
    if (message) ctx.addIssue({ code: "custom", path: ["nodes"], message });
  });
export type ProjectWorkflow = z.infer<typeof ProjectWorkflowSchema>;

/** The workflow of a project that never saved one: today's views, Planning leading. */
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
 * The workflow a project's configuration holds, or the default when it holds
 * none (or one this build cannot read, which is never written by the API).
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
