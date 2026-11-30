import { z } from "zod";
import { Id } from "./attachments";
import { BUG_REPORT_LABEL, BUG_REPORT_MARKER } from "./bug-report";

/**
 * This module is imported as `@autopilot/contracts/discovery`, not through the
 * package index: the types reach clients through `ProjectTaskCard`, and the
 * one command (`projectTask.decideDiscovery`) is declared with the others.
 *
 * Discovery: the judgement before an engineering run.
 *
 * A project can opt into a discovery node that records this before engineering
 * starts. Otherwise, when an engineering ticket starts, the agent inspects the
 * system before it writes code, records what it found on the ticket and reaches one conclusion:
 * proceed (the run continues into implementation), split (the run stops and the
 * user decides) or blocked (it could not see what it needs to judge). The
 * record lives on the ticket, so the board, the ticket page and the run
 * conversation read one state.
 *
 * For a bug, discovery also records a Reproduction: how the failure was
 * observed before anything changed. The hand-off (the pull request) then shows
 * the same reproduction passing, so "fixed" is evidence and not a claim.
 */
export const DISCOVERY_STATUSES = [
  "discovering",
  "blocked",
  "proceed",
  "split_proposed",
  "risk_accepted",
  "split_recorded",
  "needs_human",
] as const;
export type DiscoveryStatus = (typeof DISCOVERY_STATUSES)[number];

/** States in which nothing may be implemented: the run waits on the user. */
export const DISCOVERY_OPEN_STATUSES: readonly DiscoveryStatus[] = ["blocked", "split_proposed", "needs_human"];

/**
 * The approval a blocked discovery opens: the agent's request for the access
 * it named. Its run holds until the user answers it, and the answer goes back
 * to the agent.
 */
export const DISCOVERY_ACCESS_ACTION = "discovery_access";

export const DISCOVERY_PACKAGES_MAX = 8;
export const DISCOVERY_LIST_MAX = 20;
export const DISCOVERY_ITEM_MAX = 1000;
export const DISCOVERY_PACKAGE_TITLE_MAX = 200;
export const DISCOVERY_PACKAGE_RISK_MAX = 2000;

export const REPRODUCTION_COMMAND_MAX = 2000;
export const REPRODUCTION_OUTPUT_MAX = 8000;

/** How a failure was observed: an `autopilot investigate run`, a tool call, or a test that fails before the change. */
export const REPRODUCTION_HOWS = ["investigate", "tool", "test"] as const;
export type ReproductionHow = (typeof REPRODUCTION_HOWS)[number];

/** The words for each way, as the ticket, the conversation and the hand-off say it. */
export const REPRODUCTION_HOW_LABELS: Record<ReproductionHow, string> = {
  investigate: "an investigate run",
  tool: "a tool call",
  test: "a test that fails before the change",
};

/** A recorded reproduction: what showed the failure, and later what showed it gone. */
export interface ProjectTaskReproduction {
  how: ReproductionHow;
  /** The investigation target (or computer) it ran on, for an investigate run. */
  target: string | null;
  /** What was run; the hand-off runs the same thing again. */
  command: string;
  /** The output that showed the failure, before the change. */
  before: string;
  /** The same reproduction's output after the change; null until the hand-off. */
  after: string | null;
  provedAt: string | null;
}

export interface DiscoveryPackage {
  title: string;
  /** The risk this package removes. */
  risk: string;
  /** The repository this package targets, when discovery named one. */
  repoId?: string;
  repoName?: string;
}

export type DiscoveryDecisionKind = "split" | "accept_risk";

/** What the user decided, by whom and when. Stays on the ticket. */
export interface ProjectTaskDiscoveryDecision {
  kind: DiscoveryDecisionKind;
  decidedBy: string;
  decidedAt: string;
  /** The risks the user accepted; empty for a split. */
  accepted: string[];
  /** The packages recorded as tickets; empty when the risk was accepted. */
  packages: DiscoveryPackage[];
  /** The tickets the split created, in package order. */
  createdTaskIds: string[];
}

/** A ticket's discovery result, as the board and the ticket page read it. */
export interface ProjectTaskDiscovery {
  status: DiscoveryStatus;
  /** What the agent inspected. */
  inspected: string[];
  /** What it could not inspect; a proceed recommendation requires this to be empty. */
  couldNotInspect: string[];
  risks: string[];
  summary: string;
  /** Null until the agent can inspect: no recommendation is recorded on an unverified picture. */
  recommendation: "proceed" | "split" | null;
  /** The access that is missing, when blocked. */
  missingAccess: string | null;
  /**
   * The access the agent asked for during this discovery (`autopilot
   * investigate request`), each with how it ended. A block needs one: an
   * agent asks before it says it has no access.
   */
  asked: string[];
  /** Why no access request can give what is missing, when the agent asked for nothing. */
  unrequestable: string | null;
  /** The proposed split, with the risk each package removes. */
  packages: DiscoveryPackage[];
  /** The ticket reports a failure, so discovery must reproduce it (or say what access it lacks to). */
  bug: boolean;
  /** How the failure was observed, and after the hand-off how it was shown gone. */
  reproduction: ProjectTaskReproduction | null;
  decision: ProjectTaskDiscoveryDecision | null;
  workstreamId: string | null;
  updatedAt: string;
  /**
   * The discovery step itself failed (its agent turn could not run or finish,
   * e.g. the harness is not assigned) rather than asking a person something.
   * Such a record is never briefed to an agent as a decision waiting on the user.
   */
  failed: boolean;
  /** The state in words: one wording for the board, the ticket and the conversation. */
  label: string;
  /** True while the run waits on the user and nothing may be implemented. */
  open: boolean;
}

const text = (max: number) => z.string().trim().min(1).max(max);
const list = z.array(text(DISCOVERY_ITEM_MAX)).max(DISCOVERY_LIST_MAX);

export const DiscoveryPackageSchema = z.object({
  title: text(DISCOVERY_PACKAGE_TITLE_MAX),
  risk: text(DISCOVERY_PACKAGE_RISK_MAX),
});

/** How the agent observed the failure, as it records it in discovery. */
export const ReproductionSchema = z.object({
  how: z.enum(REPRODUCTION_HOWS),
  target: z.string().trim().max(DISCOVERY_ITEM_MAX).optional(),
  command: text(REPRODUCTION_COMMAND_MAX),
  /** The output that shows the failure. */
  observed: text(REPRODUCTION_OUTPUT_MAX),
});
export type ReproductionInput = z.infer<typeof ReproductionSchema>;

/** What the engineering agent records with `autopilot discovery record`. */
export const DiscoveryRecordSchema = z.object({
  recommendation: z.enum(["proceed", "split", "blocked"]),
  summary: z.string().trim().max(4000).default(""),
  inspected: list.default([]),
  couldNotInspect: list.default([]),
  risks: list.default([]),
  missingAccess: z.string().trim().max(DISCOVERY_ITEM_MAX).optional(),
  /** For a block without an access request: why no `autopilot investigate request` can give the access. */
  unrequestable: z.string().trim().max(DISCOVERY_ITEM_MAX).optional(),
  packages: z.array(DiscoveryPackageSchema).max(DISCOVERY_PACKAGES_MAX).default([]),
  reproduction: ReproductionSchema.optional(),
});
export type DiscoveryRecordInput = z.infer<typeof DiscoveryRecordSchema>;

/** A user's decision on an open split recommendation (`projectTask.decideDiscovery`). */
export const DiscoveryDecisionSchema = z.object({
  taskId: Id,
  decision: z.enum(["split", "accept_risk"]),
  /** For a split: the packages to create, as suggested or adjusted. Empty means as suggested. */
  packages: z.array(DiscoveryPackageSchema).max(DISCOVERY_PACKAGES_MAX).default([]),
});

/** The words the ticket, the board and the conversation share for a state. */
export const DISCOVERY_STATE_LABELS: Record<DiscoveryStatus, string> = {
  discovering: "Discovering",
  blocked: "Needs you · Missing access",
  proceed: "Implementing",
  split_proposed: "Needs you · Decide how to proceed",
  risk_accepted: "Implementing · Risk accepted",
  split_recorded: "Split recorded",
  needs_human: "Needs you · A person decides",
};

/** Whether a recorded discovery stops the run until the user acts. */
export function discoveryIsOpen(discovery: Pick<ProjectTaskDiscovery, "status"> | null | undefined): boolean {
  return discovery != null && DISCOVERY_OPEN_STATUSES.includes(discovery.status);
}

/**
 * The needs-you item an open discovery puts on the workstream it reaches, or
 * null when nothing waits on the user. One wording for the projection and the
 * brief, so a run is never told a decision waits while the app shows none.
 */
export function discoveryAttention(status: DiscoveryStatus): { title: string; detail: string } | null {
  switch (status) {
    case "blocked":
      return {
        title: "Discovery blocked · Missing access",
        detail: "The agent could not inspect what it needs. Supply the access, then start the ticket again.",
      };
    case "split_proposed":
      return {
        title: "Discovery needs a decision",
        detail: "Discovery recommends splitting this ticket. Split it, adjust the split or accept the risk from the ticket.",
      };
    case "needs_human":
      return {
        title: "Discovery needs a person",
        detail: "Discovery could not settle this ticket on its own. Proceed anyway from the ticket, or start it again to re-run discovery.",
      };
    default:
      return null;
  }
}

const BUG_LABEL_WORDS = new Set([BUG_REPORT_LABEL, "defect", "regression"]);

/**
 * Whether a ticket reports a failure: a tracker label naming a bug ("bug",
 * "type: bug", "kind/bug", "defect", "regression") or a report filed from the
 * app. Labels are strings or `{ name }` objects, as trackers store them.
 */
export function ticketIsBug(ticket: { labels?: unknown; objective?: unknown }): boolean {
  if (typeof ticket.objective === "string" && ticket.objective.includes(BUG_REPORT_MARKER)) return true;
  if (!Array.isArray(ticket.labels)) return false;
  return ticket.labels.some((label) => {
    const name = typeof label === "string" ? label : typeof label?.name === "string" ? label.name : "";
    return name
      .toLowerCase()
      .split(/[^a-z]+/)
      .some((word: string) => BUG_LABEL_WORDS.has(word));
  });
}

/**
 * Why a discovery record is missing its reproduction, or null when it is not.
 * A bug is reproduced before anything is recommended; when it cannot be, the
 * record is blocked and names the access it lacks, which asks the user.
 */
export function reproductionProblem(input: Pick<DiscoveryRecordInput, "recommendation" | "reproduction">, bug: boolean): string | null {
  if (!bug || input.recommendation === "blocked" || input.reproduction) return null;
  return "This ticket is a bug: reproduce the failure before recommending anything. Add reproduction {how, target?, command, observed} with the output that shows it (an investigate run, a tool call, or a test that fails before the change). If you cannot reproduce it, record recommendation \"blocked\" and name in missingAccess the access you need to.";
}

/** The reproduction as the ticket keeps it, before the hand-off. */
export function recordedReproduction(input: ReproductionInput): ProjectTaskReproduction {
  return { how: input.how, target: input.target || null, command: input.command, before: input.observed, after: null, provedAt: null };
}

/**
 * Why the hand-off's "after" does not show the recorded reproduction passing,
 * or null when it does: it must be given, and differ from the failure.
 */
export function reproductionAfterProblem(reproduction: ProjectTaskReproduction, after: string | null | undefined): string | null {
  const output = (after ?? "").trim();
  if (!output) {
    return `Discovery reproduced the failure with \`${reproduction.command}\`. Run that same reproduction again and pass its output with --reproduced (or --reproduced-file), so the pull request shows it passing.`;
  }
  if (output === reproduction.before.trim()) {
    return "The reproduction's output is the same as when it failed, so it does not show the failure gone. Fix it, run the reproduction again and pass the new output.";
  }
  return null;
}

/** A code fence longer than any backtick run inside the text, so output never breaks out of it. */
function fenced(text: string): string {
  const longest = Math.max(0, ...(text.match(/`+/g) ?? []).map((run) => run.length));
  const fence = "`".repeat(Math.max(3, longest + 1));
  return `${fence}\n${text.trim()}\n${fence}`;
}

/** How the reproduction was made, in one line: "an investigate run on MyApp". */
export function reproductionSource(reproduction: Pick<ProjectTaskReproduction, "how" | "target">): string {
  const how = REPRODUCTION_HOW_LABELS[reproduction.how];
  return reproduction.target ? `${how} on ${reproduction.target}` : how;
}

/**
 * The hand-off's Reproduction section: the same reproduction failing before
 * the change and passing after it. Appended to the pull request description.
 */
export function reproductionHandoff(reproduction: ProjectTaskReproduction, after: string): string {
  return [
    "## Reproduction",
    `Reproduced with ${reproductionSource(reproduction)}:`,
    fenced(reproduction.command),
    "**Before the change**",
    fenced(reproduction.before),
    "**After the change**",
    fenced(after),
  ].join("\n\n");
}

/**
 * The conversation's account of a recorded discovery: what was inspected, what
 * could not be, the risks, and the recommendation with its packages. One text,
 * so the run conversation and the ticket say the same thing.
 */
export function discoveryMessage(discovery: ProjectTaskDiscovery): string {
  const lines: string[] = [`Discovery · ${DISCOVERY_STATE_LABELS[discovery.status]}`];
  if (discovery.summary) lines.push(discovery.summary);
  if (discovery.status === "blocked") {
    lines.push(`Missing access: ${discovery.missingAccess ?? "not named"}`);
    if (discovery.asked.length) lines.push(`Asked for: ${discovery.asked.join("; ")}`);
    if (discovery.unrequestable) lines.push(`No access request can give it: ${discovery.unrequestable}`);
    lines.push("The run waits for your answer. No recommendation is recorded and nothing is implemented until it can inspect.");
  }
  if (discovery.reproduction) {
    lines.push(`Reproduced with ${reproductionSource(discovery.reproduction)}: ${discovery.reproduction.command}`);
  } else if (discovery.bug && discovery.status === "blocked") {
    lines.push("The failure could not be reproduced without that access.");
  }
  if (discovery.inspected.length) lines.push(`Inspected: ${discovery.inspected.join("; ")}`);
  if (discovery.couldNotInspect.length) lines.push(`Could not inspect: ${discovery.couldNotInspect.join("; ")}`);
  if (discovery.risks.length) lines.push(`Risks: ${discovery.risks.join("; ")}`);
  if (discovery.status === "split_proposed") {
    lines.push("Recommendation: split into work packages. Implementation is paused.");
    discovery.packages.forEach((pkg, index) => lines.push(`${index + 1}. ${pkg.title} — removes: ${pkg.risk}`));
    lines.push("Open the ticket to split as suggested, adjust the split, or accept the risk and proceed.");
  }
  return lines.join("\n");
}
