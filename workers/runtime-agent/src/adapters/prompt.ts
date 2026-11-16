import { composePrompt, type ComposedPrompt } from "@autopilot/contracts/prompt-parts";
import type { LeaseChat } from "@autopilot/contracts/worker-protocol";
import type { AdapterContext } from "./types";

export {
  AUTOPILOT_RULES,
  BREAKOUT_RULES,
  CONFLICT_FIX_RULES,
  DESIGN_RULES,
  IMAGE_TOOL_PROMPT,
  PLANNING_RULES,
} from "@autopilot/contracts/prompt-parts";

export type PromptInput = Partial<Pick<AdapterContext, "task" | "worktree" | "branch" | "baseBranch" | "workstreamBranch">>;

/** The prompt for one lease: its granted parts, with tool text only for tools it was granted. */
export function composeRunPrompt(chat: Pick<LeaseChat, "promptParts" | "toolGrants" | "instructions">, input: PromptInput = {}): ComposedPrompt {
  const granted = (id: string) => chat.toolGrants.find((grant) => grant.id === id)?.url ?? null;
  return composePrompt(chat.promptParts, {
    task: input.task,
    tools: { openChangeUrl: granted("pr.open"), imageUrl: granted("image.add"), memoryUrl: granted("memory.propose") },
    pluginInstructions: chat.instructions,
    pluginTools: chat.toolGrants.flatMap((grant) => (grant.usage ? [{ id: grant.id, usage: grant.usage }] : [])),
    workspace: {
      worktree: input.worktree as string,
      branch: input.branch as string,
      baseBranch: input.baseBranch,
      workstreamBranch: input.workstreamBranch,
    },
  });
}
