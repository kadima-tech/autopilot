import type { AdapterContext } from "../../workers/runtime-agent/src/adapters/types";
import { APPROVAL_WAIT_MS } from "../../workers/runtime-agent/src/tools";

/** Claude tools that need a permission in `acceptEdits` mode; edits and reads never do. */
const CLAUDE_APPROVAL_MATCHER = "Bash|WebFetch|WebSearch|mcp__.*";

/**
 * Autopilot's own command, put on PATH by `agentToolEnv`. Every verb checks the
 * run's grants on the control plane, so Claude need not ask before running it.
 */
const AUTOPILOT_COMMAND_RULE = "Bash(autopilot:*)";

/**
 * Claude Code settings for a run that has Autopilot's tools.
 *
 * The run's own `autopilot` command is always allowed: a PM, design or Head
 * of Product turn has no approval endpoint, and headless Claude would refuse
 * the very commands the turn exists to run. When the run has an approval
 * endpoint, every other permission-gated call goes through
 * `autopilot approval hook`. Null when the run has no tools at all.
 */
export function claudeRunSettings(ctx: AdapterContext): Record<string, unknown> | null {
  if (!ctx.tools) return null;
  return {
    permissions: { allow: [AUTOPILOT_COMMAND_RULE] },
    ...(ctx.tools.approvalUrl
      ? {
          hooks: {
            PreToolUse: [
              {
                matcher: CLAUDE_APPROVAL_MATCHER,
                // Seconds; longer than the hook's own wait so it can answer before Claude gives up.
                hooks: [{ type: "command", command: "autopilot approval hook", timeout: APPROVAL_WAIT_MS / 1000 + 60 }],
              },
            ],
          },
        }
      : {}),
  };
}
