import { z } from "zod";
import { Id } from "./attachments";

/**
 * This module is imported as `@autopilot/contracts/discovery`, not through the
 * package index: the types reach clients through `ProjectTaskCard`, and the
 * one command (`projectTask.decideDiscovery`) is declared with the others.
 * The index re-exports `DiscoveryRecordSchema` so the conformance fixture covers it.
 *
 * Discovery: the judgement before an engineering run.
 *
 * A project can opt into a discovery node that records this before engineering
 * starts. Otherwise, when an engineering ticket starts, the agent inspects the
 * system before it writes code, records what it found on the ticket and reaches one conclusion:
 * proceed (the run continues into implementation), split (the run stops and the
 * user decides), options (materially different approaches: the run holds until
 * the user chooses one) or blocked (it could not see what it needs to judge). The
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
  "options_proposed",
  "option_chosen",
] as const;
export type DiscoveryStatus = (typeof DISCOVERY_STATUSES)[number];

/**
 * The approval a blocked discovery opens: the agent's request for the access
 * it named. Its run holds until the user answers it, and the answer goes back
 * to the agent.
 */
export const DISCOVERY_ACCESS_ACTION = "discovery_access";

/**
 * The approval an options record opens: the approaches discovery found, shown
 * inline in the workstream. The run holds until the user chooses one (or
 * writes their own), and the choice goes back to the agent.
 */
export const DISCOVERY_CHOICE_ACTION = "discovery_choice";
export const DISCOVERY_OPTIONS_MAX = 6;
export const DISCOVERY_OPTION_TEXT_MAX = 2000;
export const DISCOVERY_REPOSITORY_MAX = 200;
export const DISCOVERY_REPOSITORIES_MAX = 10;
/** A rough size, as an option states it. */
export const DISCOVERY_OPTION_SIZES = ["small", "medium", "large"] as const;
export type DiscoveryOptionSize = (typeof DISCOVERY_OPTION_SIZES)[number];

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

/**
 * One materially different approach discovery found: what it changes, what a
 * person would still do by hand, the repositories it touches, its rough size,
 * and the user's constraints it breaks.
 */
export interface DiscoveryOption {
  title: string;
  /** What this approach changes. */
  changes: string;
  /** What a person would still have to do by hand (database operations, console clicks, a runbook). Empty when nothing. */
  manualSteps: string[];
  /** Every repository it touches, by name. */
  repositories: string[];
  size: DiscoveryOptionSize;
  /** The risk it carries, when it differs from the others. */
  risk: string;
  /** The user's stated constraints it breaks, quoted as the brief states them. */
  violates: string[];
}

/** What the user chose among the options: one of them, or their own approach. */
export interface ProjectTaskDiscoveryChoice {
  /** The chosen option's number (1-based); null when the user wrote their own approach. */
  option: number | null;
  /** The chosen option's title, or "Your own approach". */
  title: string;
  /** What the user wrote: their own approach, or a note beside an option. */
  text: string;
  decidedBy: string;
  decidedAt: string;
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
  recommendation: "proceed" | "split" | "options" | null;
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
  /** The materially different approaches, when discovery found more than one. */
  options: DiscoveryOption[];
  /** The constraints the user stated, verbatim from the run's brief. */
  constraints: string[];
  /** The approach the user chose among the options; null until they choose. */
  choice: ProjectTaskDiscoveryChoice | null;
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

/** One approach, as the agent records it among the options. */
export const DiscoveryOptionSchema = z.object({
  title: text(DISCOVERY_PACKAGE_TITLE_MAX),
  changes: text(DISCOVERY_OPTION_TEXT_MAX),
  /** Every step a person would still do by hand; empty when the approach leaves none. */
  manualSteps: list.default([]),
  repositories: z.array(text(DISCOVERY_REPOSITORY_MAX)).max(DISCOVERY_REPOSITORIES_MAX).default([]),
  size: z.enum(DISCOVERY_OPTION_SIZES),
  risk: z.string().trim().max(DISCOVERY_OPTION_TEXT_MAX).default(""),
  /** The user's constraints from the brief it breaks, quoted exactly. */
  violates: list.default([]),
});
export type DiscoveryOptionInput = z.infer<typeof DiscoveryOptionSchema>;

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
  recommendation: z.enum(["proceed", "split", "options", "blocked"]),
  summary: z.string().trim().max(4000).default(""),
  inspected: list.default([]),
  couldNotInspect: list.default([]),
  risks: list.default([]),
  missingAccess: z.string().trim().max(DISCOVERY_ITEM_MAX).optional(),
  /** For a block without an access request: why no `autopilot investigate request` can give the access. */
  unrequestable: z.string().trim().max(DISCOVERY_ITEM_MAX).optional(),
  packages: z.array(DiscoveryPackageSchema).max(DISCOVERY_PACKAGES_MAX).default([]),
  /** For options: the materially different approaches the user chooses among. */
  options: z.array(DiscoveryOptionSchema).max(DISCOVERY_OPTIONS_MAX).default([]),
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

/**
 * The user's choice among discovery's options from the ticket page
 * (`projectTask.chooseDiscoveryOption`): one option by number, or their own
 * approach in `text`. While a run waits on the choice it reaches that run,
 * exactly as choosing on the workstream's card does.
 */
export const DiscoveryChoiceSchema = z.object({
  taskId: Id,
  /** The chosen approach (1-based). Leave it out and give `text` to choose your own approach. */
  option: z.number().int().min(1).max(DISCOVERY_OPTIONS_MAX).optional(),
  /** The user's own approach, or a note beside the chosen option. */
  text: z.string().trim().max(DISCOVERY_OPTION_TEXT_MAX).optional(),
});

/**
 * One option in words, as the workstream's choice card shows it and the
 * conversation and the agent read it. The server sends these lines with the
 * card, so every surface says the same thing.
 */
export interface DiscoveryOptionCard {
  /** 1-based, the number the user chooses by. */
  number: number;
  title: string;
  size: string;
  changes: string;
  /** What is left by hand, or that nothing is. */
  manual: string;
  /** Whether the option leaves anything for a person to do by hand. */
  hasManualSteps: boolean;
  repositories: string;
  risk: string | null;
  /** The constraints it breaks, or null. */
  breaks: string | null;
}

/**
 * Discovery as a ticket view carries it: the record plus each option in the
 * words the workstream's choice card shows, and the choice in one line, so
 * the ticket page renders them and never rewords them.
 */
export interface ProjectTaskDiscoveryView extends ProjectTaskDiscovery {
  optionCards: DiscoveryOptionCard[];
  /** The approach the user chose, in one line; null until they choose. */
  choiceLine: string | null;
}
export const USER_CONSTRAINTS_MAX = 10;
export const USER_CONSTRAINT_MAX = 1000;

/** The constraints the PM carries from the user into a delegation, verbatim. */
export const UserConstraintsSchema = z.array(text(USER_CONSTRAINT_MAX)).max(USER_CONSTRAINTS_MAX);

/** What the ticket's discovery holds when a record is checked against it. */
export interface DiscoveryRecordContext {
  /** The constraints the run's brief carries. */
  constraints: readonly string[];
  /** The access the agent asked for while discovering. */
  asked: readonly string[];
  bug: boolean;
  /** The run may request access, so a block must follow a request. */
  canAsk: boolean;
}

export type DiscoveryRecordCheck = { ok: true; input: DiscoveryRecordInput } | { ok: false; error: string };

/** The approval card a recorded discovery opens. */
export interface DiscoveryRequest {
  action: typeof DISCOVERY_ACCESS_ACTION | typeof DISCOVERY_CHOICE_ACTION;
  title: string;
  detail: string;
  scope: Record<string, unknown>;
}
