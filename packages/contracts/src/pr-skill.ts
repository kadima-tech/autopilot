import type { DesignHandoffReference } from "./design-review";

/**
 * The portable pull-request contract.
 *
 * Every LLM adapter receives this same text in its prompt, so an agent does not
 * have to discover the rules from whichever harness happens to be running. The
 * checked-in copy at `skills/pull-request/SKILL.md` is the human/agent-discoverable
 * mirror; a test keeps the two from drifting.
 */
export interface AgentPromptInput {
  title: string;
  objective: string;
  worktree: string;
  /** The run branch this agent is working on. */
  branch: string;
  /** The branch the workstream will merge into (main, master, …). */
  baseBranch?: string;
  /** The workstream branch this run branch was forked from. */
  workstreamBranch?: string;
  /** The approved, pinned design this ticket must implement, when one is attached. */
  design?: DesignHandoffReference | null;
}
