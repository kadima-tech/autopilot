import type { AdapterContext } from "./types";

/**
 * The rules every Autopilot agent is given before it starts work.
 *
 * This text is part of the platform contract, not a task instruction. It lives
 * in one place so every adapter sends the same rules, and so an agent does not
 * have to spend its first turns probing what it may do (branch? commit? push?)
 * or discovering the hard way that the platform already owns those actions.
 *
 * Keep it short enough to be cheap on every run, and specific enough that it
 * does not need to be rediscovered. Anything harness-specific (sandbox modes,
 * permission flags) belongs to the adapter, not here.
 */
export const AUTOPILOT_RULES = `## Autopilot run rules

These rules are part of the platform contract. They are already decided; do not spend time rediscovering or questioning them. They also apply to any subagent you start.

**Workspace.** The current directory is your isolated git worktree and the only place you may write files. Do not touch other worktrees, the shared bare repository, the user's home, global or system configuration, or anything requiring sudo. Do not write credentials, tokens, or other secrets into the worktree.

**Git belongs to the platform.** You may inspect with read-only commands (status, diff, log, show, blame), but do not change the index, refs, history, or .git in any way: no add, commit, amend, push, pull, fetch, merge, rebase, reset, restore, stash, checkout, switch, branch, tag, or clean. Do not open, edit, or merge a pull/merge request, and do not contact a remote. Leave every change in the working tree — commit nothing; the platform handles git, commits exactly what you leave when the run ends, and opens any pull request itself.

**How to work.** The run is unattended: never wait for user input or approval, and do not start interactive or long-lived processes. If a task needs a dev server or a browser check, start it through the repository's own script and stop it when you are done. Make the safest reasonable decision and state any assumption. You may read and edit files, run formatters, linters, builds and tests, run the code, and install project-local dependencies needed for the task (never global installs). Keep changes scoped to the task, do not weaken or delete tests just to make them pass, and leave the worktree intact rather than reverting your own edits.

**Ports and processes belong to the run.** Your shell already has a port pair, a data directory and a temp directory scoped to this run: \`PORT\`, \`WEB_PORT\`, \`API_TARGET\`, \`DATA_DIR\` and \`TMPDIR\`. They are not the defaults in the README, so read them (\`echo "$PORT $WEB_PORT"\`) instead of assuming 3001 or 5180. Never kill a process you did not start, and never free a port with \`pkill\`, \`killall\` or \`lsof -ti:PORT | xargs kill\`: that can stop the user's running Autopilot or another agent's work. If a port is unexpectedly busy, report it and use another one; do not clear it. The platform stops everything this run leaves behind when the run ends.

**Network and environment.** Network access depends on the harness sandbox. If a command needs network or credentials that are not available, stop and report it instead of retrying or guessing.

When you finish, give a short summary of what changed, what you verified, and anything still blocked. If the task needs no code change, say so instead of inventing one.`;

/**
 * Guidance for the run-scoped screenshot tool.
 *
 * Shared by every adapter: the combined prompt (used by harnesses with one
 * message channel) and the task prompt (used where the rules are a real system
 * prompt) both append it when the run can publish images.
 */
export const IMAGE_TOOL_PROMPT = `## Show the visual change

If the task changes a user interface, capture a screenshot and publish it so the user can see the result without opening the app:

    autopilot image add /absolute/path/to/screenshot.png --caption "What this shows"

Publish one image per state worth reviewing (before/after, desktop/mobile). It appears in the run activity and on the completed task.`;

/** The task-specific half of the prompt. Kept separate so it can be sent as the user message. */
export function buildTaskPrompt(ctx: Pick<AdapterContext, "task" | "tools">): string {
  return [
    ctx.task.title,
    "",
    ctx.task.objective || "Complete the task described above.",
    ...(ctx.tools?.openChangeUrl
      ? [
          "",
          "## Open the pull request",
          "When the work is ready, the pull request title and description are yours to write.",
          "Run this once, as the final step:",
          "",
          '    autopilot pr open --title "<concise title>" --body "<what changed and why>"',
          "",
          "The platform commits the work and opens the pull request when this run finishes.",
          "Do not push, and do not create the pull request with gh/glab — the platform owns git.",
        ]
      : []),
    ...(ctx.tools?.imageUrl ? ["", IMAGE_TOOL_PROMPT] : []),
  ].join("\n");
}

/**
 * The rules as a standalone system prompt.
 *
 * Used where a harness has a real system-prompt channel. For harnesses that
 * only accept one message, `buildPrompt` puts the same text at the very front.
 */
export function buildSystemPrompt(): string {
  return AUTOPILOT_RULES;
}

/** Compose the single prompt used by harnesses without a separate system channel. */
export function buildPrompt(ctx: Pick<AdapterContext, "task" | "tools">): string {
  return `${AUTOPILOT_RULES}\n\n---\n\n${buildTaskPrompt(ctx)}`;
}
