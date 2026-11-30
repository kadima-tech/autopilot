/*
 * The harness a workflow plugin step (Review, Discovery, …) runs its agent
 * turns on. The workflow screen saves the user's choice on the node
 * (`node.harness`); a node without one uses the project worker default
 * (`planning.workerAdapter` / `planning.workerModel`), else the project's
 * default harness. Nothing else is guessed: with none of the three the step
 * has no harness and says so. The editor shows the same answer this returns.
 */

import { projectHarnessPolicy, type ProjectHarnessPolicy } from "./index";
import type { ProjectWorkflowNodeHarness } from "./project-workflow";

/** Where a step's harness came from: its own choice, the project worker default, or the project's default harness. */
export type NodeHarnessSource = "node" | "worker" | "project";

export interface NodeHarnessChoice {
  adapter: string;
  /** Null leaves the model to the project's saved model, then the harness default. */
  model: string | null;
  /** Null is the project's assigned account for the harness. */
  profileId: string | null;
  source: NodeHarnessSource;
}

function text(value: unknown): string | null {
  return typeof value === "string" && value.trim() ? value.trim() : null;
}

function record(value: unknown): Record<string, unknown> {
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
 * What a step without its own choice runs on: the project worker default,
 * else the project's default harness. Null when the project has neither.
 * `configuration` is the project's configuration (its `planning` settings);
 * `policy` is the harness policy in effect, which may come from defaults.
 */
export function nodeHarnessDefault(
  configuration: unknown,
  policy: ProjectHarnessPolicy = projectHarnessPolicy(configuration),
): NodeHarnessChoice | null {
  const planning = record(record(configuration).planning);
  const worker = text(planning.workerAdapter);
  if (worker) return { adapter: worker, model: text(planning.workerModel), profileId: null, source: "worker" };
  if (policy.defaultHarness) return { adapter: policy.defaultHarness, model: null, profileId: null, source: "project" };
  return null;
}

/** The step's own choice when it saved one, else {@link nodeHarnessDefault}. */
export function nodeHarnessChoice(
  node: { harness?: ProjectWorkflowNodeHarness | null } | null | undefined,
  configuration: unknown,
  policy: ProjectHarnessPolicy = projectHarnessPolicy(configuration),
): NodeHarnessChoice | null {
  const adapter = text(node?.harness?.adapter);
  if (adapter) {
    return {
      adapter,
      model: text(node?.harness?.model),
      profileId: text(node?.harness?.profileId),
      source: "node",
    };
  }
  return nodeHarnessDefault(configuration, policy);
}

/** The sentence a step reports when it has no harness at all. */
export function nodeHarnessMissing(step: string): string {
  return `${step} has no harness: choose one for this step on the workflow screen, or set the project worker default.`;
}
