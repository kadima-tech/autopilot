/*
 * Investigation: an agent looks where the user's problem happens.
 *
 * A target is a computer (a runtime) or an app on one (its logs, data
 * folder, process and port). The user approves a target once, with a reach:
 * this computer, or every computer the project uses. Later runs read inside
 * it without asking.
 *
 * Commands follow Claude Code's permission model:
 *  - rules are `allow`, `ask` or `deny` and name a tool with an optional
 *    pattern: `Run(git status)`, `Run(npm run test:*)` (a prefix ending where
 *    a word does), `Run(appctl clear-*)` (a glob), `Read(~/Library/Logs/**)`,
 *    `Fetch(domain:localhost)`. Deny beats ask, and ask beats allow;
 *  - reads inside the approved target, and a built-in set of read-only
 *    commands, never ask;
 *  - everything else asks, offering "don't ask again" for one command
 *    prefix, which writes an allow rule at the reach the user picks;
 *  - a compound command is checked part by part: in `a && b | c` every part
 *    must be allowed;
 *  - one mode per project: ask (the default), accept reads, or bypass;
 *  - a project hook decides before the defaults, like a PreToolUse hook.
 *
 * A write to a live system is not an investigation command: it is an
 * `access_write` approval and always asks (`accessApprovalCoveredByAutoApprove`).
 */


/** The approval actions investigation adds to `approvals.action`. Never decided by auto-approve. */
export const INVESTIGATE_APPROVAL_ACTIONS = ["investigate_target", "investigate_command"] as const;
export type InvestigateApprovalAction = (typeof INVESTIGATE_APPROVAL_ACTIONS)[number];

/* ------------------------------------------------------------------ */
/* Reach, levels and modes                                             */
/* ------------------------------------------------------------------ */

/** Where an approval applies: the computer it was asked for, or every computer the project uses. */
export type InvestigationReach = "computer" | "project";

/** Who a rule belongs to, merged like Claude Code's user, project and local settings. */
export type InvestigationRuleLevel = "user" | "project" | "computer";

export type InvestigationBehavior = "allow" | "ask" | "deny";

/** The project-wide default for commands no rule decides. Bypass is never the default. */
export type InvestigationMode = "ask" | "acceptReads" | "bypass";

/* ------------------------------------------------------------------ */
/* Rules                                                               */
/* ------------------------------------------------------------------ */

export type InvestigationTool = "Run" | "Read" | "Fetch";

export interface InvestigationRule {
  behavior: InvestigationBehavior;
  /** `Run(git status)`, `Read(~/Library/Logs/**)`, `Fetch(domain:localhost)`, or a bare tool name. */
  pattern: string;
}

export interface ParsedInvestigationRule {
  tool: InvestigationTool;
  /** The text in parentheses; null for a bare tool, which matches every use. */
  specifier: string | null;
}

/* ------------------------------------------------------------------ */
/* Live systems                                                        */
/* ------------------------------------------------------------------ */

/*
 * A live system is a database, an API or a deployment. A command reaches one
 * through an access grant (a live-system target, its credential in the
 * command's environment) or through one of the user's own logins on the
 * computer (`gcloud`, `aws`, `psql`, …). Reading it is retained; writing it
 * always asks, and no rule, hook or mode covers a write.
 *
 * Which commands only read is decided here, conservatively: a program this
 * module does not know, a query it cannot see (a file, standard input), or
 * one statement it cannot prove read-only makes the whole command a write.
 */

/** What a command does to a live system. */
export type LiveEffect = "read" | "write";

/** What the control plane answers: `investigate read --target "Autopilot control plane" <view>`. */
export const CONTROL_PLANE_VIEWS = ["runtimes", "checkouts", "tool-errors"] as const;
export type ControlPlaneView = (typeof CONTROL_PLANE_VIEWS)[number];

/* ------------------------------------------------------------------ */
/* The decision                                                        */
/* ------------------------------------------------------------------ */

export type InvestigationOp = "run" | "read" | "watch";

export interface InvestigationCheckInput {
  op: InvestigationOp;
  /** `run`/`watch`: the command. `read`: a path or a URL. */
  subject: string;
  rules: readonly InvestigationRule[];
  mode: InvestigationMode;
  /** The approved target's paths (logs, data folder); empty when it has none. */
  scope: readonly string[];
  /** Where relative paths resolve: the target's working folder. */
  cwd?: string | null;
  /** What the project's pre-command hook answered, when it has one. */
  hook?: InvestigationBehavior | null;
  /**
   * The target is a live system reached through a grant: a URL read is a
   * read of it, and every command that is not a known read (or a built-in
   * read-only one) writes to it.
   */
  liveSystem?: boolean;
}

export interface InvestigationPart {
  /** The part as written: one command of a compound, or the path read. */
  text: string;
  decision: InvestigationBehavior;
  /** Why, in a few words. */
  reason: string;
  /** The rule that decided it, when one did. */
  rule: string | null;
  /** Present when the part writes to a live system: it always asks, and nothing remembers it. */
  write?: true;
}

export interface InvestigationCheck {
  decision: InvestigationBehavior;
  parts: InvestigationPart[];
  /**
   * The allow rule "Yes, and don't ask again" writes; null when no single
   * rule can cover what asks (several programs, a substitution or redirect,
   * or an explicit ask rule, which an allow rule cannot outrank).
   */
  prefix: string | null;
  /** Whether a part writes to a live system: the approval is one write, never retained. */
  write: boolean;
}

/* ------------------------------------------------------------------ */
/* Read models                                                         */
/* ------------------------------------------------------------------ */

/**
 * A computer, an app on one, a live system reached through an access grant,
 * the Autopilot control plane itself, or one of the user's logins on a
 * computer (`gcloud`, `aws`, …), approved on first use.
 */
export type InvestigationTargetKind = "computer" | "app" | "system" | "control_plane" | "login";
export type InvestigationTargetState = "awaiting_approval" | "approved" | "declined" | "revoked";

export interface InvestigationTargetView {
  id: string;
  projectId: string;
  projectName: string;
  name: string;
  kind: InvestigationTargetKind;
  /** The computer it was asked for. */
  runtimeId: string;
  computer: string;
  /** What and why, in the agent's words. */
  scope: string;
  logs: string[];
  dataDir: string | null;
  process: string | null;
  port: number | null;
  /** Where relative paths resolve. */
  cwd: string | null;
  /** A live system: the grant its credential comes from, that grant's environment, and the variable it is in. */
  grantId: string | null;
  environment: string | null;
  envVar: string | null;
  /** A login target: which login (`gcloud`, `aws`, …). */
  login: string | null;
  reach: InvestigationReach;
  state: InvestigationTargetState;
  approvedBy: string | null;
  approvedAt: string | null;
  lastUsedAt: string | null;
  lastUsedFor: string | null;
  createdAt: string;
}

export interface InvestigationRuleView {
  id: string;
  level: InvestigationRuleLevel;
  behavior: InvestigationBehavior;
  pattern: string;
  /** Null: every project (a user or computer rule). */
  projectId: string | null;
  projectName: string | null;
  /** Null: every computer the rule's project uses. */
  runtimeId: string | null;
  computer: string | null;
  createdBy: string | null;
  createdAt: string;
}
