/*
 * What a project's runs may do without asking: the one reading of the tool
 * approval policy, used both to decide a tool call and to record what a run
 * started with in its context snapshot.
 *
 * A run's declared capability is the default rules, the commands the
 * operator wrote in the project's playbook (how to run, build, test and
 * screenshot it) and what the user chose to "always allow". A playbook entry
 * an agent recorded grants nothing until an operator changes it, so a run
 * can never grant itself a command.
 *
 * Always-ask approvals (an environment identity, a write, execution of a
 * high-risk task, repository creation in the app) are not tool calls and
 * never read this.
 */

import {
  commandApprovalRules,
  DEFAULT_TOOL_APPROVAL_RULES,
  projectAutoApprovesTools,
  type RunContextApprovalRule,
  type ToolApprovalRuleSource,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { playbookRecords, projectPlaybook, type ProjectPlaybook } from "./project-playbook";

/** Playbook entries that are commands a run executes; `toolchains` is prose. */
const DECLARED_COMMAND_FIELDS = ["run", "runFake", "runReal", "build", "test", "capture", "captureFallback"] as const satisfies ReadonlyArray<
  keyof ProjectPlaybook
>;

export interface ToolApprovalPolicy {
  autoApprove: boolean;
  rules: RunContextApprovalRule[];
}

/** The rules the operator declared through the playbook's commands. */
export function playbookApprovalRules(configuration: unknown): RunContextApprovalRule[] {
  const playbook = projectPlaybook(configuration);
  const recorded: Partial<Record<string, unknown>> = playbookRecords(configuration);
  const out: RunContextApprovalRule[] = [];
  for (const field of DECLARED_COMMAND_FIELDS) {
    const command = playbook[field];
    if (!command || recorded[field]) continue;
    for (const rule of commandApprovalRules(command)) out.push({ rule, source: "playbook" });
  }
  return out;
}

/** Every rule in effect for a project, defaults first, each once with where it came from. */
export async function toolApprovalPolicy(db: Db, projectId: string, configuration: unknown): Promise<ToolApprovalPolicy> {
  const remembered = await db.rows<{ rule: string }>(
    `select rule from tool_approval_rules where project_id = $1 order by created_at asc, rule asc`,
    [projectId],
  );
  const rules = new Map<string, ToolApprovalRuleSource>();
  const add = (rule: string, source: ToolApprovalRuleSource) => {
    if (!rules.has(rule)) rules.set(rule, source);
  };
  for (const rule of DEFAULT_TOOL_APPROVAL_RULES) add(rule, "default");
  for (const entry of playbookApprovalRules(configuration)) add(entry.rule, entry.source);
  for (const row of remembered) add(row.rule, "project");
  return {
    autoApprove: projectAutoApprovesTools(configuration),
    rules: [...rules].map(([rule, source]) => ({ rule, source })),
  };
}
