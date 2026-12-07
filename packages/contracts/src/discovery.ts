import { z } from "zod";
import { Id } from "./attachments";
import { BUG_REPORT_LABEL, BUG_REPORT_MARKER } from "./bug-report";
import { PROPOSE_ACCESS_COMMAND } from "./investigate";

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

/** States in which nothing may be implemented: the run waits on the user. */
export const DISCOVERY_OPEN_STATUSES: readonly DiscoveryStatus[] = ["blocked", "split_proposed", "needs_human", "options_proposed"];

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

/** A choice needs at least two approaches; one clear approach simply proceeds. */
export const DISCOVERY_OPTIONS_MIN = 2;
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

/** The words the ticket, the board and the conversation share for a state. */
export const DISCOVERY_STATE_LABELS: Record<DiscoveryStatus, string> = {
  discovering: "Discovering",
  blocked: "Needs you · Missing access",
  proceed: "Implementing",
  split_proposed: "Needs you · Decide how to proceed",
  risk_accepted: "Implementing · Risk accepted",
  split_recorded: "Split recorded",
  needs_human: "Needs you · A person decides",
  options_proposed: "Needs you · Choose an approach",
  option_chosen: "Implementing · Approach chosen",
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
    case "options_proposed":
      return {
        title: "Discovery needs your choice",
        detail: "Discovery found materially different approaches. Choose one in this workstream, or write your own.",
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
  if (discovery.options.length) {
    if (discovery.constraints.length) lines.push(`Your constraints: ${discovery.constraints.map((c) => `"${c}"`).join("; ")}`);
    lines.push(discovery.status === "options_proposed" ? "Approaches to choose from. Implementation is paused until you choose." : "Approaches discovery found:");
    discovery.options.forEach((option, index) => lines.push(discoveryOptionText(option, index)));
  }
  if (discovery.choice) lines.push(`Chosen: ${discoveryChoiceLine(discovery.choice)}`);
  return lines.join("\n");
}

/** An option's size in words. */
export const DISCOVERY_OPTION_SIZE_LABELS: Record<DiscoveryOptionSize, string> = {
  small: "Small",
  medium: "Medium",
  large: "Large",
};

/**
 * What an option leaves for a person, in one line: says so explicitly either
 * way, so "no manual steps" is a statement and not a missing field.
 */
export function discoveryOptionManualLine(option: Pick<DiscoveryOption, "manualSteps">): string {
  return option.manualSteps.length
    ? `You would still do by hand: ${option.manualSteps.join("; ")}`
    : "No manual steps: nothing is left for a person to do by hand.";
}

/** The constraints an option breaks, in one line, or null when it breaks none. */
export function discoveryOptionViolationLine(option: Pick<DiscoveryOption, "violates">): string | null {
  return option.violates.length ? `Breaks your constraint: ${option.violates.map((c) => `"${c}"`).join("; ")}` : null;
}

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

export function discoveryOptionCard(option: DiscoveryOption, index: number): DiscoveryOptionCard {
  return {
    number: index + 1,
    title: option.title,
    size: DISCOVERY_OPTION_SIZE_LABELS[option.size],
    changes: `Changes: ${option.changes}`,
    manual: discoveryOptionManualLine(option),
    hasManualSteps: option.manualSteps.length > 0,
    repositories: `Repositories: ${option.repositories.length ? option.repositories.join(", ") : "this repository only"}`,
    risk: option.risk ? `Risk: ${option.risk}` : null,
    breaks: discoveryOptionViolationLine(option),
  };
}

/** One option as the conversation and the agent read it: numbered, with every fact the choice needs. */
export function discoveryOptionText(option: DiscoveryOption, index: number): string {
  const card = discoveryOptionCard(option, index);
  const facts = [card.changes, card.manual, card.repositories, card.risk, card.breaks].filter((fact): fact is string => fact != null);
  return [`${card.number}. ${card.title} (${card.size})`, ...facts.map((fact) => `   ${fact}`)].join("\n");
}

/** The choice in one line: "2. Resolve mode in the migration runner" or the user's own approach. */
export function discoveryChoiceLine(choice: Pick<ProjectTaskDiscoveryChoice, "option" | "title" | "text">): string {
  if (choice.option == null) return `Your own approach: ${choice.text}`;
  const head = `${choice.option}. ${choice.title}`;
  return choice.text ? `${head} — ${choice.text}` : head;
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

export function discoveryView(discovery: ProjectTaskDiscovery): ProjectTaskDiscoveryView {
  return {
    ...discovery,
    optionCards: discovery.options.map(discoveryOptionCard),
    choiceLine: discovery.choice ? discoveryChoiceLine(discovery.choice) : null,
  };
}

/**
 * Why a choice cannot be taken, or null when it can: an option number that
 * names one of the options, or the user's own approach in words.
 */
export function discoveryChoiceProblem(options: readonly DiscoveryOption[], option: number | null | undefined, text: string | null | undefined): string | null {
  if (option == null) return text?.trim() ? null : "Choose one of the approaches, or write your own.";
  if (!Number.isInteger(option) || option < 1 || option > options.length) {
    return `There is no option ${option}; choose 1 to ${options.length}.`;
  }
  return null;
}

/** The choice the user made, as the ticket keeps it. */
export function discoveryChoice(
  options: readonly DiscoveryOption[],
  option: number | null | undefined,
  text: string | null | undefined,
  decidedBy: string,
  decidedAt: string,
): ProjectTaskDiscoveryChoice {
  const chosen = option == null ? null : options[option - 1] ?? null;
  return {
    option: chosen ? option! : null,
    title: chosen ? chosen.title : "Your own approach",
    text: text?.trim() ?? "",
    decidedBy,
    decidedAt,
  };
}

/**
 * What the agent is told once the user chose: the approach to implement, in
 * full, so it continues on that and nothing else.
 */
export function discoveryChoiceBrief(discovery: Pick<ProjectTaskDiscovery, "options" | "constraints">, choice: ProjectTaskDiscoveryChoice): string {
  const chosen = choice.option == null ? null : discovery.options[choice.option - 1];
  const lines = [
    chosen
      ? `The user chose option ${choice.option}:\n${discoveryOptionText(chosen, choice.option! - 1)}`
      : `The user chose none of the listed options and wrote their own approach:\n${choice.text}`,
  ];
  if (chosen && choice.text) lines.push(`The user added: ${choice.text}`);
  if (discovery.constraints.length) {
    lines.push(`Their constraints still hold: ${discovery.constraints.map((c) => `"${c}"`).join("; ")}`);
  }
  lines.push(
    "Implement this approach as the ticket's plan. Do not run discovery again and do not record another recommendation. If it turns out it cannot be done this way, say so and stop rather than switching to another approach.",
  );
  return lines.join("\n\n");
}

/* ------------------------------------------------------------------ */
/* Constraints the user stated, carried verbatim in the brief           */
/* ------------------------------------------------------------------ */

/** The reserved section of a brief that carries the user's constraints. */
export const USER_CONSTRAINTS_HEADING = "## Constraints you stated";
export const USER_CONSTRAINTS_MAX = 10;
export const USER_CONSTRAINT_MAX = 1000;

/** The constraints the PM carries from the user into a delegation, verbatim. */
export const UserConstraintsSchema = z.array(text(USER_CONSTRAINT_MAX)).max(USER_CONSTRAINTS_MAX);

const CONSTRAINTS_SECTION = /(?:^|\n\n)## Constraints you stated\n[\s\S]*?(?=\n\n## |$)/;
const CONSTRAINT_LINE = /^- "(.*)"$/;

/**
 * The brief with the user's constraints as its own section, each quoted
 * exactly as the user said it (on one line). Replaces an earlier section, so
 * a re-delegation never carries two.
 */
export function withUserConstraints(objective: string, constraints: readonly string[]): string {
  const base = objective.replace(CONSTRAINTS_SECTION, "").trim();
  const quoted = constraints.map((c) => c.replace(/\s+/g, " ").trim()).filter(Boolean);
  if (!quoted.length) return base;
  const section = [
    USER_CONSTRAINTS_HEADING,
    "",
    "The user stated these. They hold for every approach; an approach that breaks one is the user's call, never yours.",
    "",
    ...quoted.map((c) => `- "${c}"`),
  ].join("\n");
  return base ? `${base}\n\n${section}` : section;
}

/** The constraints a brief carries, as `withUserConstraints` wrote them. */
export function userConstraints(objective: string | null | undefined): string[] {
  const section = (objective ?? "").match(CONSTRAINTS_SECTION)?.[0] ?? "";
  return section
    .split("\n")
    .map((line) => line.trim().match(CONSTRAINT_LINE)?.[1]?.trim() ?? "")
    .filter(Boolean);
}

/**
 * Why an options record is not usable, or null when it is: it needs two or
 * more approaches, and an approach marked as breaking a constraint must quote
 * one the user stated.
 */
export function discoveryOptionsProblem(options: readonly DiscoveryOptionInput[], constraints: readonly string[]): string | null {
  if (options.length < DISCOVERY_OPTIONS_MIN) {
    return "Options need at least two materially different approaches. With one clear approach, record proceed.";
  }
  const known = new Set(constraints.map((c) => c.toLowerCase()));
  for (const [index, option] of options.entries()) {
    const unknown = option.violates.find((c) => !known.has(c.trim().replace(/^"|"$/g, "").toLowerCase()));
    if (unknown === undefined) continue;
    return constraints.length
      ? `Option ${index + 1} says it breaks "${unknown}", which is not one of the user's constraints. Quote the constraint exactly as the brief states it: ${constraints.map((c) => `"${c}"`).join("; ")}.`
      : `Option ${index + 1} says it breaks "${unknown}", but the brief states no constraints. Leave violates empty and say it in risk instead.`;
  }
  return null;
}

/** The constraints quoted the way the brief states them, for an option's `violates`. */
export function normalizedViolations(option: DiscoveryOptionInput, constraints: readonly string[]): string[] {
  const byKey = new Map(constraints.map((c) => [c.toLowerCase(), c]));
  return option.violates.map((c) => byKey.get(c.trim().replace(/^"|"$/g, "").toLowerCase()) ?? c);
}

/* ------------------------------------------------------------------ */
/* Recording: what `autopilot discovery record` may put on the ticket   */
/* ------------------------------------------------------------------ */

export const DISCOVERY_RECORD_COMMAND = "autopilot discovery record";
/** Keeps an agent waiting on its access request; the record command names the request's id. */
export const DISCOVERY_WAIT_COMMAND = "autopilot discovery wait";

/** A record in a state, with nothing found yet. */
export function freshDiscovery(status: DiscoveryStatus, workstreamId: string | null, bug: boolean, updatedAt: string): ProjectTaskDiscovery {
  return {
    status,
    inspected: [],
    couldNotInspect: [],
    risks: [],
    summary: "",
    recommendation: null,
    missingAccess: null,
    asked: [],
    unrequestable: null,
    packages: [],
    bug,
    reproduction: null,
    decision: null,
    options: [],
    constraints: [],
    choice: null,
    workstreamId,
    updatedAt,
    failed: false,
    label: DISCOVERY_STATE_LABELS[status],
    open: DISCOVERY_OPEN_STATUSES.includes(status),
  };
}

/**
 * Why a run may not record discovery on its ticket, or null when it may: the
 * ticket must be an engineering ticket whose discovery has started and is not
 * recorded yet.
 */
export function discoveryRecordBlock(applies: boolean, current: Pick<ProjectTaskDiscovery, "status" | "label"> | null): string | null {
  if (!applies) return "Discovery applies to engineering tickets only; this run is not on one.";
  if (current?.status === "discovering") return null;
  return current ? `Discovery is already recorded (${current.label}). It is recorded once per run.` : "Discovery has not started on this ticket.";
}

/** The rule behind "never judge an unverified picture"; null when the record is acceptable. */
export function discoveryRecordProblem(input: DiscoveryRecordInput, constraints: readonly string[] = []): string | null {
  if (input.recommendation === "blocked") {
    if (!input.missingAccess) return "A blocked discovery must name the missing access (missingAccess).";
    return null;
  }
  if (input.inspected.length === 0) return "Say what you inspected before recommending anything.";
  if (input.couldNotInspect.length > 0) {
    return "You listed something you could not inspect, so there is no verified picture to recommend on. Record recommendation \"blocked\" and name the missing access.";
  }
  if (input.recommendation === "split" && input.packages.length < 2) {
    return "A split recommendation needs at least two work packages, each with the risk it removes.";
  }
  if (input.recommendation === "options") return discoveryOptionsProblem(input.options, constraints);
  return null;
}

/**
 * Why a block is refused because the agent never asked for the access, or
 * null. An agent that can request access asks before it says it has none.
 */
export function unaskedBlockProblem(input: Pick<DiscoveryRecordInput, "recommendation" | "unrequestable">, asked: readonly string[]): string | null {
  if (input.recommendation !== "blocked" || asked.length > 0 || input.unrequestable) return null;
  return [
    "You have not asked for this access, so it is not missing yet. Ask for it first with `autopilot investigate request`; the user approves it and the command waits for their answer:",
    '- an app or a computer: --target "<app>" --computer <name> --scope "<what and why>" (also when the computer is offline now)',
    "- Autopilot's own runs, checkouts and tool errors: --kind control-plane --scope \"<why>\"",
    '- a database, API or deployment: --kind system --target "<name>" --grant <environment> --scope "<why>"',
    `- an environment no grant covers yet (a cloud project, a database, an API): ${PROPOSE_ACCESS_COMMAND}`,
    "- one of the user's logins: --kind login --login <gcloud|aws|…> --scope \"<why>\"",
    "Record blocked once the user declined, or the access they approved still cannot reach what you need (for example the computer is still offline). If no request can give this access, say why in unrequestable.",
  ].join("\n");
}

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

/**
 * The agent's record, parsed and checked: refuses anything that would put an
 * unverified picture on the ticket (a proceed or split with something left
 * uninspected, a block that does not name the access or was never asked for,
 * a split of fewer than two packages, options that are no real choice, a bug
 * with no reproduction).
 */
export function checkDiscoveryRecord(raw: unknown, context: DiscoveryRecordContext): DiscoveryRecordCheck {
  const parsed = DiscoveryRecordSchema.safeParse(raw);
  if (!parsed.success) {
    const issue = parsed.error.issues[0];
    return { ok: false, error: `Invalid discovery record: ${issue?.path.join(".") || "input"} ${issue?.message ?? ""}`.trim() };
  }
  const input = parsed.data;
  const problem =
    discoveryRecordProblem(input, context.constraints) ??
    reproductionProblem(input, context.bug) ??
    (context.canAsk ? unaskedBlockProblem(input, context.asked) : null);
  return problem ? { ok: false, error: problem } : { ok: true, input };
}

const RECORD_STATUS: Record<DiscoveryRecordInput["recommendation"], DiscoveryStatus> = {
  proceed: "proceed",
  split: "split_proposed",
  options: "options_proposed",
  blocked: "blocked",
};

/** What a checked record puts on the ticket. */
export function recordedDiscovery(
  input: DiscoveryRecordInput,
  context: Pick<DiscoveryRecordContext, "constraints" | "asked" | "bug">,
  workstreamId: string,
  updatedAt: string,
): ProjectTaskDiscovery {
  const blocked = input.recommendation === "blocked";
  return {
    ...freshDiscovery(RECORD_STATUS[input.recommendation], workstreamId, context.bug, updatedAt),
    inspected: input.inspected,
    couldNotInspect: input.couldNotInspect,
    risks: input.risks,
    summary: input.summary,
    // A block records no recommendation: it was not judged on a verified picture.
    recommendation: input.recommendation === "blocked" ? null : input.recommendation,
    missingAccess: blocked ? input.missingAccess ?? null : null,
    asked: [...context.asked],
    unrequestable: blocked ? input.unrequestable ?? null : null,
    packages: input.recommendation === "split" ? input.packages : [],
    options:
      input.recommendation === "options"
        ? input.options.map((option) => ({ ...option, violates: normalizedViolations(option, context.constraints) }))
        : [],
    constraints: [...context.constraints],
    reproduction: input.reproduction ? recordedReproduction(input.reproduction) : null,
  };
}

/** What the agent is told to do once its record is on the ticket. */
export function discoveryRecordNext(status: DiscoveryStatus): string {
  if (status === "proceed") return "Recorded. Continue into implementation.";
  if (status === "split_proposed") return "Recorded. The user decides whether to split. Stop now and do not implement anything.";
  if (status === "options_proposed") return "Recorded. The user is asked to choose an approach.";
  return "Recorded. The user is asked for this access.";
}

/** The approval card a recorded discovery opens. */
export interface DiscoveryRequest {
  action: typeof DISCOVERY_ACCESS_ACTION | typeof DISCOVERY_CHOICE_ACTION;
  title: string;
  detail: string;
  scope: Record<string, unknown>;
}

/**
 * The access request a block opens: the approval card the user answers. It
 * names its own actions, so the app shows "give access", "answer" and
 * "decline" rather than a generic approve/deny.
 */
export function discoveryAccessRequest(projectTaskId: string, discovery: ProjectTaskDiscovery): DiscoveryRequest {
  const missing = discovery.missingAccess ?? "Access it could not name";
  // The card shows the first lines: what it needs, then that the run waits.
  const lines = [`The agent needs: ${missing}`, "The run waits for you: give the access and continue, or answer with what it should know or do instead."];
  if (discovery.couldNotInspect.length) lines.push(`It could not inspect: ${discovery.couldNotInspect.join("; ")}`);
  return {
    action: DISCOVERY_ACCESS_ACTION,
    title: "The agent needs access to continue",
    detail: lines.join("\n"),
    scope: {
      projectTaskId,
      missingAccess: missing,
      approveLabel: "I've given the access, continue",
      answerLabel: "Answer",
      declineLabel: "Decline",
    },
  };
}

/**
 * The choice an options record opens: the approval card the workstream shows
 * with every option inline. Its scope carries the options and the user's
 * constraints, so the card renders them without reading the ticket.
 */
export function discoveryChoiceRequest(projectTaskId: string, discovery: ProjectTaskDiscovery): DiscoveryRequest {
  const lines = [
    discovery.summary || "Discovery found materially different ways to solve this ticket.",
    "The run waits for you: choose an approach, or write your own.",
  ];
  return {
    action: DISCOVERY_CHOICE_ACTION,
    title: "Choose how to solve this ticket",
    detail: lines.join("\n"),
    scope: {
      projectTaskId,
      // Each option in the words the card shows, so the app renders and never rewords them.
      options: discovery.options.map(discoveryOptionCard),
      constraints: discovery.constraints,
      answerLabel: "Write your own",
      approveLabel: "Choose",
      declineLabel: null,
    },
  };
}

/** The approval a recorded discovery opens, or null when it asks the user nothing. */
export function discoveryRequest(projectTaskId: string, discovery: ProjectTaskDiscovery): DiscoveryRequest | null {
  if (discovery.status === "blocked") return discoveryAccessRequest(projectTaskId, discovery);
  if (discovery.status === "options_proposed") return discoveryChoiceRequest(projectTaskId, discovery);
  return null;
}

/** What the agent is told while its access request or choice of approach waits on the user. */
export function discoveryWaiting(action: DiscoveryRequest["action"], approvalId: string): string {
  const what = action === DISCOVERY_CHOICE_ACTION ? "Nobody has chosen an approach yet." : "Nobody has answered the access request yet.";
  return `${what} Keep the run open: run \`${DISCOVERY_WAIT_COMMAND} ${approvalId}\` to keep waiting.`;
}
