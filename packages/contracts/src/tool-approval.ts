/*
 * Tool approvals.
 *
 * A harness running headless has nobody to ask before a shell command, so its
 * own prompt either denies the call or stalls. Autopilot answers instead: a
 * request that matches an approval rule is allowed at once, and anything else
 * becomes an `approval.requested` the user decides from the app.
 *
 * A rule is `bash:<words>` (a command whose leading words match) or
 * `tool:<Name>` (every call of one tool). Rules come from
 * `DEFAULT_TOOL_APPROVAL_RULES`, the commands the project's playbook declares
 * (`commandApprovalRules`) and what the user chose to "always allow".
 *
 * Within one run a rule is decided once: a pending ask is shared, an approval
 * holds for the rest of the run and a denial is answered again without a new
 * ask, with `toolDenialMessage` naming the missing grant and where to give it.
 *
 * A project can also auto-approve: every tool call is allowed without asking,
 * and turning it on releases the calls already waiting.
 *
 * GitHub access is allowed by default (`bash:gh`), except the operations in
 * `GITHUB_INTERCEPTS` (`github-access.ts`): those carry an `intercept` and no
 * rule, and no rule or auto-approve allows them.
 */

import { type GithubInterceptMatch } from "./github-access";

export type ToolApprovalDecision = "allow" | "deny" | "pending";

/** The parsed request: what to show the user and the rule "always allow" would store. */
export interface ToolApprovalSubject {
  tool: string;
  /** One-line description for the approval title. */
  summary: string;
  /** The full command or input shown as the approval detail. */
  detail: string;
  /** The rule that "always allow" stores; null when no rule can be safe (e.g. a redirect). */
  rule: string | null;
  /** Shell command segments; empty for non-shell tools. */
  segments: string[][];
  /** The command does something no rule may cover (substitution, redirect to a file). */
  unsafe: boolean;
  /** An intercepted GitHub operation: refused for the platform, or always asked. */
  intercept: GithubInterceptMatch | null;
}

/** A shell command as the rules read it. */
export interface ShellCommand {
  /** The commands it runs, as word lists with quotes removed and leading `NAME=value` assignments dropped. */
  segments: string[][];
  /** Something no rule may cover: command or process substitution, a redirect to or from a file, an unclosed quote. */
  unsafe: boolean;
}
