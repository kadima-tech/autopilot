import type { DesignHandoffReference } from "./design-review";

/**
 * Prompt text every Autopilot agent run is built from, keyed by part.
 *
 * A chat surface declares which parts it grants; `composePrompt` lays them out
 * for the harness. Harnesses with a real system-prompt channel take `system`
 * plus `task`; single-channel harnesses take `combined`.
 */
export type PromptPartId =
  | "rules.worktree"
  | "rules.conflict-fix"
  | "tool.pr"
  | "tool.image"
  | "tool.memory"
  | "role.supervisor"
  | "role.voice"
  | "role.pm"
  | "role.breakout"
  | "role.design"
  | "role.canvas"
  | "role.review"
  | "role.discovery"
  | "tool.planning.pm"
  | "tool.planning.breakout"
  | "design.handoff"
  | "context.file"
  | "ui.a2ui";

export interface PromptContext {
  task?: { title: string; objective: string; design?: DesignHandoffReference | null };
  tools?: { openChangeUrl?: string | null; imageUrl?: string | null; memoryUrl?: string | null } | null;
  /** Tools plugins provide that this run was granted, with what the agent is told about each. */
  pluginTools?: ReadonlyArray<{ id: string; usage: string }>;
  /** What plugins add to this agent's instructions. */
  pluginInstructions?: readonly string[];
  workspace?: { worktree: string; branch: string; baseBranch?: string; workstreamBranch?: string };
}

export interface ComposedPrompt {
  /** The rules alone, for harnesses with a system-prompt channel. */
  system: string;
  /** The message sent alongside `system`. */
  task: string;
  /** Everything in one message, for single-channel harnesses. */
  combined: string;
}
