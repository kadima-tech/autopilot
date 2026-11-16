import type { AdapterContext } from "../../workers/runtime-agent/src/adapters/types";
import { APPROVAL_WAIT_MS } from "../../workers/runtime-agent/src/tools";

/** Claude tools that need a permission in `acceptEdits` mode; edits and reads never do. */
const CLAUDE_APPROVAL_MATCHER = "Bash|WebFetch|WebSearch|mcp__.*";

/**
 * Claude Code settings that route permission-gated tool calls through
 * `autopilot approval hook` (on PATH via `agentToolEnv`). Null when the run has
 * no approval endpoint, which leaves Claude's own permission mode in charge.
 */
export function claudeApprovalSettings(ctx: AdapterContext): Record<string, unknown> | null {
  if (!ctx.tools?.approvalUrl) return null;
  return {
    hooks: {
      PreToolUse: [
        {
          matcher: CLAUDE_APPROVAL_MATCHER,
          // Seconds; longer than the hook's own wait so it can answer before Claude gives up.
          hooks: [{ type: "command", command: "autopilot approval hook", timeout: APPROVAL_WAIT_MS / 1000 + 60 }],
        },
      ],
    },
  };
}
