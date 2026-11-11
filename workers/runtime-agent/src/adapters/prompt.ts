import { composePrompt, type ComposedPrompt, type PromptPartId } from "@autopilot/contracts/prompt-parts";
import type { AdapterContext } from "./types";

export {
  AUTOPILOT_RULES,
  BREAKOUT_RULES,
  CONFLICT_FIX_RULES,
  DESIGN_RULES,
  IMAGE_TOOL_PROMPT,
  PLANNING_RULES,
} from "@autopilot/contracts/prompt-parts";

type PromptInput = Partial<Pick<AdapterContext, "task" | "tools" | "purpose" | "conflictFix" | "worktree" | "branch" | "baseBranch" | "workstreamBranch">>;

/** The prompt parts a run of this purpose is granted. */
export function promptPartsFor(ctx?: Pick<PromptInput, "purpose" | "conflictFix">): PromptPartId[] {
  if (ctx?.purpose === "design") return ["role.design"];
  if (ctx?.purpose === "breakout") return ["role.breakout", "tool.planning.breakout"];
  if (ctx?.purpose === "planning") return ["role.pm", "tool.planning.pm"];
  return ["rules.worktree", ...(ctx?.conflictFix ? (["rules.conflict-fix"] as const) : []), "design.handoff", "tool.pr", "tool.image"];
}

export function composeRunPrompt(ctx?: PromptInput): ComposedPrompt {
  return composePrompt(promptPartsFor(ctx), {
    task: ctx?.task,
    tools: ctx?.tools,
    workspace: { worktree: ctx?.worktree as string, branch: ctx?.branch as string, baseBranch: ctx?.baseBranch, workstreamBranch: ctx?.workstreamBranch },
  });
}

/** Rules for this run; conflict-fix runs get the one documented exception. */
export function rulesFor(ctx?: Pick<AdapterContext, "conflictFix">): string {
  return composeRunPrompt({ conflictFix: ctx?.conflictFix }).system;
}

/** The task-specific half of the prompt. Kept separate so it can be sent as the user message. */
export function buildTaskPrompt(ctx: Pick<AdapterContext, "task" | "tools" | "purpose" | "conflictFix">): string {
  return composeRunPrompt(ctx).task;
}

/** The rules as a standalone system prompt, for harnesses with a real system-prompt channel. */
export function buildSystemPrompt(ctx?: Pick<AdapterContext, "purpose" | "conflictFix">): string {
  return composeRunPrompt(ctx).system;
}

/** The single prompt used by harnesses without a separate system channel. */
export function buildCombinedPrompt(ctx: AdapterContext): string {
  return composeRunPrompt(ctx).combined;
}
