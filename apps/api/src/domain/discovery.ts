import {
  DISCOVERY_OPEN_STATUSES,
  DISCOVERY_OPTION_SIZES,
  DiscoveryRecordSchema,
  discoveryChoice,
  discoveryChoiceBrief,
  discoveryChoiceLine,
  discoveryChoiceProblem,
  discoveryOptionCard,
  discoveryOptionText,
  discoveryOptionsProblem,
  discoveryView,
  normalizedViolations,
  userConstraints,
  REPRODUCTION_HOWS,
  discoveryAttention,
  discoveryMessage,
  recordedReproduction,
  reproductionAfterProblem,
  reproductionHandoff,
  reproductionProblem,
  ticketIsBug,
  type ProjectTaskReproduction,
  type ReproductionHow,
  type DiscoveryDecisionKind,
  type DiscoveryOption,
  type DiscoveryOptionSize,
  type DiscoveryPackage,
  type DiscoveryRecordInput,
  type ProjectTaskDiscoveryChoice,
  type ProjectTaskDiscoveryView,
  type DiscoveryStatus,
  type ProjectTaskDiscovery,
  type ProjectTaskDiscoveryDecision,
  DISCOVERY_STATE_LABELS,
} from "@autopilot/contracts/discovery";
import type { Db } from "../db";
import { PROPOSE_ACCESS_COMMAND } from "./investigate";

type Row = Record<string, any>;

/**
 * Discovery: the judgement before an engineering run.
 *
 * A project that lists a node with capability `discovery` runs that judgement
 * as its own step (`plugins/discovery`). A project that does not still starts
 * it inside the engineering run, which is what this module records.
 *
 * The record lives on the ticket (`project_tasks.discovery`), so the board, the
 * ticket page and the run conversation read one state. The agent writes it
 * with `autopilot discovery record`; the PM (or the ticket's own decision form)
 * resolves an open one, never the engineering agent. Nothing here starts,
 * splits or implements anything: the callers do, after the checks below.
 */

/** Only engineering (feature) tickets are discovered; design tickets run in Design. */
export function discoveryApplies(task: Row | null | undefined): boolean {
  return task != null && String(task.kind ?? "feature") !== "design";
}

function asJson(value: unknown): any {
  if (typeof value !== "string") return value;
  try {
    return JSON.parse(value);
  } catch {
    return null;
  }
}

/** Whether the ticket reports a failure (a bug label from its tracker, or a report filed from the app). */
export function taskIsBug(task: Row): boolean {
  return ticketIsBug({ labels: asJson(task.external_metadata)?.labels, objective: task.objective });
}

function asReproduction(value: any): ProjectTaskReproduction | null {
  if (!value || typeof value !== "object" || !REPRODUCTION_HOWS.includes(value.how)) return null;
  return {
    how: value.how as ReproductionHow,
    target: value.target ? String(value.target) : null,
    command: String(value.command ?? ""),
    before: String(value.before ?? ""),
    after: value.after == null ? null : String(value.after),
    provedAt: value.provedAt ? String(value.provedAt) : null,
  };
}

const asList = (value: unknown): string[] => (Array.isArray(value) ? value.map((item) => String(item)) : []);

function asPackages(value: unknown): DiscoveryPackage[] {
  if (!Array.isArray(value)) return [];
  return value.map((item) => ({
    title: String(item?.title ?? ""),
    risk: String(item?.risk ?? ""),
    ...(item?.repoId ? { repoId: String(item.repoId) } : {}),
    ...(item?.repoName ? { repoName: String(item.repoName) } : {}),
  }));
}

function asOptions(value: unknown): DiscoveryOption[] {
  if (!Array.isArray(value)) return [];
  return value.map((item) => ({
    title: String(item?.title ?? ""),
    changes: String(item?.changes ?? ""),
    manualSteps: asList(item?.manualSteps),
    repositories: asList(item?.repositories),
    size: DISCOVERY_OPTION_SIZES.includes(item?.size) ? (item.size as DiscoveryOptionSize) : "medium",
    risk: String(item?.risk ?? ""),
    violates: asList(item?.violates),
  }));
}

function asChoice(value: any): ProjectTaskDiscoveryChoice | null {
  if (!value || typeof value !== "object") return null;
  return {
    option: typeof value.option === "number" ? value.option : null,
    title: String(value.title ?? ""),
    text: String(value.text ?? ""),
    decidedBy: String(value.decidedBy ?? ""),
    decidedAt: String(value.decidedAt ?? ""),
  };
}

function asDecision(value: any): ProjectTaskDiscoveryDecision | null {
  if (!value || typeof value !== "object") return null;
  return {
    kind: value.kind === "split" ? "split" : "accept_risk",
    decidedBy: String(value.decidedBy ?? ""),
    decidedAt: String(value.decidedAt ?? ""),
    accepted: asList(value.accepted),
    packages: asPackages(value.packages),
    createdTaskIds: asList(value.createdTaskIds),
  };
}

/** Discovery as the ticket view shows it: the record with its options and choice in words. */
export function discoveryViewFromRow(row: Row): ProjectTaskDiscoveryView | null {
  const discovery = discoveryFromRow(row);
  return discovery ? discoveryView(discovery) : null;
}

/** The stored record, or null when the ticket has none (or it does not apply). */
export function discoveryFromRow(row: Row): ProjectTaskDiscovery | null {
  if (!discoveryApplies(row)) return null;
  const raw = asJson(row.discovery);
  if (!raw || typeof raw !== "object") return null;
  const status = (DISCOVERY_STATE_LABELS as Record<string, string>)[raw.status] ? (raw.status as DiscoveryStatus) : null;
  if (!status) return null;
  return {
    status,
    inspected: asList(raw.inspected),
    couldNotInspect: asList(raw.couldNotInspect),
    risks: asList(raw.risks),
    summary: String(raw.summary ?? ""),
    recommendation: ["proceed", "split", "options"].includes(raw.recommendation) ? raw.recommendation : null,
    missingAccess: raw.missingAccess ? String(raw.missingAccess) : null,
    asked: asList(raw.asked),
    unrequestable: raw.unrequestable ? String(raw.unrequestable) : null,
    packages: asPackages(raw.packages),
    bug: raw.bug === true,
    reproduction: asReproduction(raw.reproduction),
    decision: asDecision(raw.decision),
    options: asOptions(raw.options),
    constraints: asList(raw.constraints),
    choice: asChoice(raw.choice),
    workstreamId: raw.workstreamId ? String(raw.workstreamId) : null,
    updatedAt: String(raw.updatedAt ?? ""),
    failed: raw.failed === true,
    label: DISCOVERY_STATE_LABELS[status],
    open: DISCOVERY_OPEN_STATUSES.includes(status),
  };
}

function toStored(discovery: ProjectTaskDiscovery): Omit<ProjectTaskDiscovery, "label" | "open"> {
  const { label: _label, open: _open, ...stored } = discovery;
  return stored;
}

async function save(db: Db, taskId: string, discovery: ProjectTaskDiscovery): Promise<void> {
  await db.rows(`update project_tasks set discovery = $2::jsonb, updated_at = now() where id = $1`, [
    taskId,
    JSON.stringify(toStored(discovery)),
  ]);
}

function fresh(status: DiscoveryStatus, workstreamId: string | null, bug: boolean): ProjectTaskDiscovery {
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
    updatedAt: new Date().toISOString(),
    failed: false,
    label: DISCOVERY_STATE_LABELS[status],
    open: DISCOVERY_OPEN_STATUSES.includes(status),
  };
}

/**
 * Why a worker may not start on this ticket yet, or null when it may.
 *
 * A split waiting on the user, or already recorded, never starts a worker: the
 * packages are the work. A blocked discovery may start again, which is how the
 * agent retries once the access it named is supplied, and so may one that
 * needs a person: starting it runs discovery again.
 */
export function discoveryStartBlock(row: Row): string | null {
  const discovery = discoveryFromRow(row);
  if (!discovery) return null;
  if (discovery.status === "split_proposed") {
    return "Discovery recommends splitting this ticket and is waiting on you. Split it, adjust the split or accept the risk before starting a worker.";
  }
  if (discovery.status === "split_recorded") {
    return "This ticket was split into work packages. Start one of the packages instead.";
  }
  if (discovery.status === "options_proposed") {
    return "Discovery found materially different approaches and is waiting for your choice. Choose one on the ticket before starting a worker.";
  }
  // A ticket discovery could not settle starts again: the start re-runs
  // discovery, which is how a person retries a failed or unanswered one.
  return null;
}

export const DISCOVERY_RECORD_COMMAND = "autopilot discovery record";
/** Keeps an agent waiting on its access request; the record command names the request's id. */
export const DISCOVERY_WAIT_COMMAND = "autopilot discovery wait";

const DISCOVERY_PROMPT = `## Discovery comes first

This is an engineering ticket, so this run starts with discovery. Do not write or change code yet.

1. Inspect the current state of the system and the access you have to it: read the relevant code, configuration, tests and anything the ticket depends on.
2. Record what you found, then act on your own conclusion:

    ${DISCOVERY_RECORD_COMMAND} --input '{"recommendation":"proceed","summary":"<what you found>","inspected":["<what you inspected>"],"risks":["<risk>"]}'

Recommendations:
- \`proceed\`: the ticket can be implemented as specified. Everything you needed was inspected (\`couldNotInspect\` must be empty). Record it, then continue straight into implementation in this run.
- \`options\`: there are materially different ways to solve it, and the user must choose. Materially different means one leaves manual steps for a person (database operations, console clicks, a runbook) where another does not, or they carry clearly different risk, scope or repositories. Add \`options\`: two or more objects \`{"title":"<approach>","changes":"<what it changes>","manualSteps":["<each step a person still does by hand>"],"repositories":["<every repository it touches>"],"size":"small|medium|large","risk":"<its risk>","violates":["<a constraint the user stated that it breaks, quoted exactly>"]}\`. List every manual step; leave \`manualSteps\` empty only when nothing is left by hand. Include an approach the brief recommends, but do not leave out a sound one because the brief prefers another. Recording it shows the options in the workstream and waits for the user's choice with the run still open: do not end your turn. When the command prints the choice, implement that approach. If it prints that nobody has chosen yet, run the \`${DISCOVERY_WAIT_COMMAND}\` command it names to keep waiting. A single clear approach is \`proceed\`: do not ask the user to confirm it.
- \`split\`: the ticket should be split into several work packages to de-risk it. Add \`packages\`: at least two objects \`{"title":"<package>","risk":"<the risk this package removes>"}\`. Record it, then stop: end this run with a short summary. Do not implement anything. You never create the packages and never start them; the user decides whether to split as suggested, adjust the split or accept the risk.
- \`blocked\`: you asked for access you need and still cannot inspect it. Add \`missingAccess\` naming exactly what access is missing and \`couldNotInspect\` listing what you could not see. Recording it asks the user for that access and waits for their answer with the run still open: do not end your turn. When the command prints the answer, continue with it: inspect what you could not, then record discovery again. If it prints that nobody has answered yet, run the \`${DISCOVERY_WAIT_COMMAND}\` command it names to keep waiting. Stop only when the user declines. Never guess and never judge on an unverified picture. Access the user approved carries their credentials (see "Investigate where it happens"): use it before you call yourself blocked, and never ask the user to paste a token or password.

Ask before you say you have no access. A computer, an app on it, a live system, a login or Autopilot's own control plane is access you request with \`autopilot investigate request\` (see "Investigate where it happens"); the user approves it and the command waits for them. Request a target on a computer even when it is offline now. "No target is approved yet" or "the computer is offline" is not missing access until you have asked. Record \`blocked\` only once the user declined your request, or the access they approved still cannot reach what you need; a block without a request is refused unless \`unrequestable\` says why no request can give the access.

Record exactly once. The record is the ticket's discovery result; keep \`inspected\`, \`couldNotInspect\` and \`risks\` short and specific.`;

/** What the run is told about the constraints its brief carries, so an option that breaks one is marked. */
function constraintsPrompt(constraints: string[]): string {
  if (!constraints.length) return "";
  return `\n\nThe user stated constraints (the brief's "Constraints you stated"). Every option that breaks one lists it in \`violates\`, quoted exactly:\n${constraints.map((c) => `- "${c}"`).join("\n")}`;
}

const REPRODUCTION_PROMPT = `## Reproduce it first

This ticket is a bug. Before you change anything, observe the failure yourself, the way the user saw it, and record how in discovery as \`reproduction\`:

    "reproduction":{"how":"investigate","target":"<target>","command":"<what you ran>","observed":"<the output that shows the failure>"}

- \`how\` is \`investigate\` (an \`autopilot investigate run\` on the computer or app where it happens), \`tool\` (a tool call) or \`test\` (a test that fails before the change).
- A test that mocks the condition in question does not count on its own: reproduce it against the real thing where you can.
- The report names the computer and app where it happened: ask for a target there with \`autopilot investigate request\` before deciding you cannot reproduce it.
- If you still cannot reproduce it, do not guess: record \`blocked\` and name in \`missingAccess\` the access you need to reproduce it. That asks the user for it and waits for their answer; then reproduce it with what they gave you.

When you hand off, run the same reproduction again and pass its output to the pull request, so it shows the failure gone:

    autopilot pr open --title "<title>" --body "<what changed>" --reproduced "<the reproduction's output now>"

The pull request then carries the reproduction's before and after output. It is refused without it, or when the output is unchanged.`;

/** What a run on a ticket is told about discovery; a bug also gets the reproduction rule. */
export function discoveryPrompt(bug: boolean, constraints: string[] = []): string {
  const prompt = `${DISCOVERY_PROMPT}${constraintsPrompt(constraints)}`;
  return bug ? `${prompt}\n\n${REPRODUCTION_PROMPT}` : prompt;
}

/** What a later run on the ticket is told once the user chose an approach. */
function chosenPrompt(discovery: ProjectTaskDiscovery): string {
  return `## Discovery is done\n\n${discoveryChoiceBrief(discovery, discovery.choice!)}`;
}

function acceptedPrompt(discovery: ProjectTaskDiscovery): string {
  const accepted = discovery.decision?.accepted ?? [];
  const why =
    discovery.recommendation === "split"
      ? "Discovery recommended splitting this ticket. The user reviewed it and accepted the risk"
      : "Discovery could not settle this ticket on its own. The user reviewed it and chose to proceed";
  return `## Discovery is done

${why}, so implement the ticket as specified. Do not run discovery again and do not record a recommendation.${
    accepted.length ? `\n\nRisks accepted:\n${accepted.map((risk) => `- ${risk}`).join("\n")}` : ""
  }`;
}

/**
 * What a run is told while a split decision waits on the user. It names the
 * same item the run's workstream shows (`discoveryAttention`), so the agent
 * and the app describe one state.
 */
function openPrompt(discovery: ProjectTaskDiscovery): string {
  const attention = discoveryAttention(discovery.status)!;
  const packages = discovery.packages.length
    ? `\n\nProposed packages:\n${discovery.packages.map((pkg, index) => `${index + 1}. ${pkg.title}`).join("\n")}`
    : discovery.options.length
      ? `\n\nApproaches to choose from:\n${discovery.options.map(discoveryOptionText).join("\n")}`
      : "";
  return `## Discovery is open

${attention.title}: ${attention.detail}${discovery.summary ? `\n\nDiscovery found: ${discovery.summary}` : ""}${packages}

The decision is waiting on the user, and this workstream shows it as an action for them. Do not implement anything. Say that it is waiting and where the user decides, then stop.`;
}

/** The `discovery.recorded` payload that puts an open discovery on the run's workstream. */
export interface DiscoveryAttentionEvent {
  projectTaskId: string;
  status: DiscoveryStatus;
  message: string;
}

/**
 * What a run on this ticket is told about discovery, and the record it starts.
 *
 * Called when the lease is granted, so the ticket shows "Discovering" exactly
 * while a run is inspecting. Returns the text appended to the run's objective:
 * empty for a ticket that does not get discovery or that has already settled.
 */
export async function prepareDiscoveryRun(
  db: Db,
  projectTaskId: string | null | undefined,
  workstreamId: string,
  /** The run's brief, which carries the user's constraints. */
  objective = "",
): Promise<{ prompt: string; supersededWorkstreamId: string | null; attention: DiscoveryAttentionEvent | null }> {
  const none = { prompt: "", supersededWorkstreamId: null, attention: null };
  if (!projectTaskId) return none;
  const task = await db.one<Row>(`select * from project_tasks where id = $1`, [projectTaskId]);
  if (!discoveryApplies(task)) return none;
  const current = discoveryFromRow(task!);
  if (current?.status === "risk_accepted") return { ...none, prompt: `\n\n${acceptedPrompt(current)}` };
  if (current?.status === "option_chosen" && current.choice) return { ...none, prompt: `\n\n${chosenPrompt(current)}` };
  // A split or a choice of approach is a decision a run waits on, and the
  // run's workstream then carries it as a needs-you item: the brief never
  // says more than the app shows.
  if (current?.status === "split_proposed" || current?.status === "options_proposed") {
    return {
      ...none,
      prompt: `\n\n${openPrompt(current)}`,
      attention: { projectTaskId, status: current.status, message: discoveryMessage(current) },
    };
  }
  if (current && !["discovering", "blocked", "needs_human"].includes(current.status)) return none;
  // First run, a retry, or a re-run after access was supplied: discover again.
  // A block raised by an earlier run is superseded by this one. So is a
  // discovery that needed a person (often a turn that failed, such as an
  // unassigned harness): this run is the retry, and inspects for itself.
  const bug = taskIsBug(task!);
  const constraints = userConstraints(objective);
  await save(db, projectTaskId, { ...fresh("discovering", workstreamId, bug), constraints });
  return {
    ...none,
    prompt: `\n\n${discoveryPrompt(bug, constraints)}`,
    supersededWorkstreamId:
      (current?.status === "blocked" || current?.status === "needs_human") && current.workstreamId && current.workstreamId !== workstreamId
        ? current.workstreamId
        : null,
  };
}

export type DiscoveryRecordResult =
  | { ok: true; discovery: ProjectTaskDiscovery; message: string; next: string }
  | { ok: false; error: string };

/**
 * The agent's record of what it found. Refuses anything that would put an
 * unverified picture on the ticket: a proceed or split with something left
 * uninspected, a block that does not name the access, a split of fewer than
 * two packages, or a second record once discovery has settled.
 */
export async function recordDiscovery(
  db: Db,
  projectTaskId: string | null | undefined,
  workstreamId: string,
  rawInput: unknown,
  options: { canAsk: boolean } = { canAsk: false },
): Promise<DiscoveryRecordResult> {
  const task = projectTaskId ? await db.one<Row>(`select * from project_tasks where id = $1`, [projectTaskId]) : null;
  if (!task || !discoveryApplies(task)) {
    return { ok: false, error: "Discovery applies to engineering tickets only; this run is not on one." };
  }
  const current = discoveryFromRow(task);
  if (!current || current.status !== "discovering") {
    return {
      ok: false,
      error: current
        ? `Discovery is already recorded (${current.label}). It is recorded once per run.`
        : "Discovery has not started on this ticket.",
    };
  }
  const parsed = DiscoveryRecordSchema.safeParse(rawInput);
  if (!parsed.success) {
    const issue = parsed.error.issues[0];
    return { ok: false, error: `Invalid discovery record: ${issue?.path.join(".") || "input"} ${issue?.message ?? ""}`.trim() };
  }
  const input: DiscoveryRecordInput = parsed.data;
  const bug = current.bug || taskIsBug(task);
  const problem =
    discoveryRecordProblem(input, current.constraints) ??
    reproductionProblem(input, bug) ??
    (options.canAsk ? unaskedBlockProblem(input, current.asked) : null);
  if (problem) return { ok: false, error: problem };

  const status: DiscoveryStatus =
    input.recommendation === "blocked"
      ? "blocked"
      : input.recommendation === "split"
        ? "split_proposed"
        : input.recommendation === "options"
          ? "options_proposed"
          : "proceed";
  const discovery: ProjectTaskDiscovery = {
    ...fresh(status, workstreamId, bug),
    inspected: input.inspected,
    couldNotInspect: input.couldNotInspect,
    risks: input.risks,
    summary: input.summary,
    // A block records no recommendation: it was not judged on a verified picture.
    recommendation: input.recommendation === "blocked" ? null : input.recommendation,
    missingAccess: input.recommendation === "blocked" ? input.missingAccess ?? null : null,
    asked: current.asked,
    unrequestable: input.recommendation === "blocked" ? input.unrequestable ?? null : null,
    packages: input.recommendation === "split" ? input.packages : [],
    options:
      input.recommendation === "options"
        ? input.options.map((option) => ({ ...option, violates: normalizedViolations(option, current.constraints) }))
        : [],
    constraints: current.constraints,
    reproduction: input.reproduction ? recordedReproduction(input.reproduction) : null,
  };
  await save(db, String(task.id), discovery);
  const next =
    status === "proceed"
      ? "Recorded. Continue into implementation."
      : status === "split_proposed"
        ? "Recorded. The user decides whether to split. Stop now and do not implement anything."
        : status === "options_proposed"
          ? "Recorded. The user is asked to choose an approach."
          : "Recorded. The user is asked for this access.";
  return { ok: true, discovery, message: discoveryMessage(discovery), next };
}

/** The rule behind "never judge an unverified picture"; null when the record is acceptable. */
export function discoveryRecordProblem(input: DiscoveryRecordInput, constraints: string[] = []): string | null {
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
export function unaskedBlockProblem(input: DiscoveryRecordInput, asked: string[]): string | null {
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

/** One access request as the ticket keeps it: what was asked for, and how it ended. */
export function accessRequestLine(body: Record<string, unknown>, result: { ok: boolean; error?: string } & Record<string, unknown>): string {
  const word = (value: unknown) => (typeof value === "string" ? value.trim() : "");
  const kind = word(body.kind).replace(/-/g, "_");
  const name = word(body.name) || word(body.target);
  const what =
    kind === "control_plane"
      ? "Autopilot control plane"
      : kind === "identity"
        ? `agent identity ${word(body.identity) || "(unnamed)"} for ${word(body.environment) || "an environment"}`
      : kind === "login"
        ? `${word(body.login) || name || "a"} login${word(body.computer) ? ` on ${word(body.computer)}` : ""}`
        : kind === "system"
          ? `${name || "a live system"} through ${word(body.grant) || "an environment"}`
          : `${name || "a target"}${word(body.computer) ? ` on ${word(body.computer)}` : ""}`;
  const outcome = !result.ok
    ? `refused: ${result.error ?? "no reason given"}`
    : result.state === "approved"
      ? "approved"
      : result.state === "pending"
        ? "asked the user"
        : word(result.state) || "asked";
  return `${what} · ${outcome}`;
}

/**
 * The agent asked for access while discovering (`autopilot investigate
 * request`): the ticket keeps what it asked for and how it ended, which a
 * block needs. Nothing is noted once discovery has been recorded.
 */
export async function noteAccessRequest(db: Db, projectTaskId: string, workstreamId: string, line: string): Promise<void> {
  const task = await db.one<Row>(`select * from project_tasks where id = $1`, [projectTaskId]);
  const current = task ? discoveryFromRow(task) : null;
  if (!current || current.status !== "discovering" || current.workstreamId !== workstreamId) return;
  await save(db, projectTaskId, { ...current, asked: [...current.asked, line.slice(0, 400)].slice(-20), updatedAt: new Date().toISOString() });
}

export type ReproductionProofResult = { ok: true; section: string | null } | { ok: false; error: string };

/**
 * The hand-off's proof: when discovery reproduced the failure, the pull
 * request must carry the same reproduction passing. Keeps the after output on
 * the ticket and returns the Reproduction section for the description; a
 * ticket without a recorded reproduction needs nothing (section null).
 */
export async function proveReproduction(
  db: Db,
  projectTaskId: string | null | undefined,
  after: string | null | undefined,
): Promise<ReproductionProofResult> {
  const task = projectTaskId ? await db.one<Row>(`select * from project_tasks where id = $1`, [projectTaskId]) : null;
  const discovery = task ? discoveryFromRow(task) : null;
  const reproduction = discovery?.reproduction;
  if (!discovery || !reproduction) return { ok: true, section: null };
  const problem = reproductionAfterProblem(reproduction, after);
  if (problem) return { ok: false, error: problem };
  const output = String(after).trim();
  const proved = { ...reproduction, after: output, provedAt: new Date().toISOString() };
  await save(db, String(task!.id), { ...discovery, reproduction: proved });
  return { ok: true, section: reproductionHandoff(proved, output) };
}

export type DiscoveryDecisionResult =
  | { ok: true; discovery: ProjectTaskDiscovery; message: string; workstreamId: string | null; kind: DiscoveryDecisionKind }
  | { ok: false; error: string };

/**
 * Why an open discovery cannot be decided, or null when it can.
 *
 * A split waiting on the user is a decision, and so is a discovery that needs
 * a person: they may proceed anyway (accept the risk), though there is no
 * split to record. A block is answered by supplying the access, and a settled
 * discovery is already recorded.
 */
export function discoveryDecisionBlock(
  discovery: ProjectTaskDiscovery | null,
  decision: DiscoveryDecisionKind = "accept_risk",
): string | null {
  if (!discovery) return "This ticket has no discovery to decide.";
  if (discovery.status === "blocked") {
    return "Discovery is blocked on missing access, so there is nothing to decide yet. Supply the access and start the ticket again.";
  }
  if (discovery.status === "needs_human") {
    return decision === "split"
      ? "Discovery proposed no split on this ticket. Proceed anyway (accept the risk), or start the ticket again to re-run discovery."
      : null;
  }
  if (discovery.status !== "split_proposed") {
    return `There is no split decision open on this ticket (${discovery.label}).`;
  }
  return null;
}

/** Why the packages of a split decision are not usable, or null when they are. */
export function discoverySplitProblem(packages: DiscoveryPackage[]): string | null {
  return packages.length < 2 ? "A split needs at least two work packages." : null;
}

/**
 * A human decides an open split recommendation.
 *
 * `split` creates the packages as ordinary backlog tickets through
 * `createPackage` (never started, never ordered); `accept_risk` records which
 * risks were accepted. Either way the decision, who made it and when stay on
 * the ticket. The caller starts the work for an accepted risk.
 */
export async function decideDiscovery(
  db: Db,
  input: { taskId: string; decision: DiscoveryDecisionKind; packages: DiscoveryPackage[] },
  actorId: string,
  createPackage: (task: Row, pkg: DiscoveryPackage) => Promise<string | null>,
): Promise<DiscoveryDecisionResult> {
  const task = await db.one<Row>(`select * from project_tasks where id = $1`, [input.taskId]);
  if (!task) return { ok: false, error: "Unknown planning task" };
  const current = discoveryFromRow(task);
  const blocked = discoveryDecisionBlock(current, input.decision);
  if (blocked) return { ok: false, error: blocked };
  const discovery = current!;
  const decidedAt = new Date().toISOString();
  let decision: ProjectTaskDiscoveryDecision;
  let status: DiscoveryStatus;
  let packages = discovery.packages;
  if (input.decision === "split") {
    packages = input.packages.length ? input.packages : discovery.packages;
    const problem = discoverySplitProblem(packages);
    if (problem) return { ok: false, error: problem };
    const createdTaskIds: string[] = [];
    for (const pkg of packages) {
      const id = await createPackage(task, pkg);
      if (!id) return { ok: false, error: `The work package "${pkg.title}" could not be created.` };
      createdTaskIds.push(id);
    }
    decision = { kind: "split", decidedBy: actorId, decidedAt, accepted: [], packages, createdTaskIds };
    status = "split_recorded";
  } else {
    const accepted = [...new Set([...discovery.risks, ...discovery.packages.map((pkg) => pkg.risk)])];
    decision = { kind: "accept_risk", decidedBy: actorId, decidedAt, accepted, packages: [], createdTaskIds: [] };
    status = "risk_accepted";
  }
  const next: ProjectTaskDiscovery = {
    ...discovery,
    status,
    packages,
    decision,
    updatedAt: decidedAt,
    label: DISCOVERY_STATE_LABELS[status],
    open: DISCOVERY_OPEN_STATUSES.includes(status),
  };
  await save(db, String(task.id), next);
  const message =
    input.decision === "split"
      ? `Split recorded by ${actorId}. Created ${packages.map((pkg) => pkg.title).join(" and ")}. The packages remain unstarted.`
      : `Risk accepted by ${actorId}: ${decision.accepted.join("; ") || "no specific risk named"}. Continuing implementation.`;
  return { ok: true, discovery: next, message, workstreamId: discovery.workstreamId, kind: input.decision };
}

/* ------------------------------------------------------------------ */
/* A block asks the user and holds the run                             */
/* ------------------------------------------------------------------ */

/**
 * The access request a block opens: the approval card the user answers. It
 * names its own actions, so the app shows "give access", "answer" and
 * "decline" rather than a generic approve/deny.
 */
export function discoveryAccessRequest(projectTaskId: string, discovery: ProjectTaskDiscovery): {
  title: string;
  detail: string;
  scope: Record<string, unknown>;
} {
  const missing = discovery.missingAccess ?? "Access it could not name";
  // The card shows the first lines: what it needs, then that the run waits.
  const lines = [`The agent needs: ${missing}`, "The run waits for you: give the access and continue, or answer with what it should know or do instead."];
  if (discovery.couldNotInspect.length) lines.push(`It could not inspect: ${discovery.couldNotInspect.join("; ")}`);
  return {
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

/** What the agent is told while its access request is still open. */
export function discoveryAccessWaiting(approvalId: string): string {
  return `Nobody has answered the access request yet. Keep the run open: run \`${DISCOVERY_WAIT_COMMAND} ${approvalId}\` to keep waiting.`;
}

/** What the agent is told once the user answered its access request. */
export function discoveryAccessAnswer(decision: "approved" | "denied", note: string | null | undefined): string {
  const said = note?.trim() ? `\n\nThe user said: ${note.trim()}` : "";
  if (decision === "denied") {
    return `The user declined the access request.${said}\n\nStop now: nothing is implemented until the access is supplied.`;
  }
  const lead = note?.trim() ? "The user answered your access request." : "The user gave the access you asked for.";
  return `${lead}${said}\n\nDiscovery is open again on this run: inspect what you could not before, then record discovery again with \`${DISCOVERY_RECORD_COMMAND}\`.`;
}

/**
 * The user answered a block while its run waits: discovery opens again on the
 * same run, so the agent inspects with the access and records once more.
 * Nothing changes when discovery has moved on since.
 */
export async function reopenDiscovery(db: Db, projectTaskId: string, workstreamId: string): Promise<ProjectTaskDiscovery | null> {
  const task = await db.one<Row>(`select * from project_tasks where id = $1`, [projectTaskId]);
  const current = task ? discoveryFromRow(task) : null;
  if (!current || current.status !== "blocked") return null;
  // What it asked for stays: the answer was to that request.
  const reopened = { ...fresh("discovering", workstreamId, current.bug), asked: current.asked };
  await save(db, projectTaskId, reopened);
  return reopened;
}

/* ------------------------------------------------------------------ */
/* Options ask the user to choose and hold the run                     */
/* ------------------------------------------------------------------ */

/**
 * The choice an options record opens: the approval card the workstream shows
 * with every option inline. Its scope carries the options and the user's
 * constraints, so the card renders them without reading the ticket.
 */
export function discoveryChoiceRequest(projectTaskId: string, discovery: ProjectTaskDiscovery): {
  title: string;
  detail: string;
  scope: Record<string, unknown>;
} {
  const lines = [
    discovery.summary || "Discovery found materially different ways to solve this ticket.",
    "The run waits for you: choose an approach, or write your own.",
  ];
  return {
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

/** What the agent is told while its options wait for the user's choice. */
export function discoveryChoiceWaiting(approvalId: string): string {
  return `Nobody has chosen an approach yet. Keep the run open: run \`${DISCOVERY_WAIT_COMMAND} ${approvalId}\` to keep waiting.`;
}

/** What the agent is told once the user answered its options. */
export function discoveryChoiceAnswer(discovery: ProjectTaskDiscovery | null, decision: "approved" | "denied", note: string | null | undefined): string {
  if (decision === "denied" || !discovery?.choice) {
    const said = note?.trim() ? `\n\nThe user said: ${note.trim()}` : "";
    return `The user did not choose an approach.${said}\n\nStop now: nothing is implemented until an approach is chosen.`;
  }
  return discoveryChoiceBrief(discovery, discovery.choice);
}

export type DiscoveryChoiceResult = { ok: true; discovery: ProjectTaskDiscovery; message: string } | { ok: false; error: string };

/**
 * The user chose among the options: one of them by number, or their own
 * approach in words. The choice, who made it and when stay on the ticket and
 * discovery settles; the caller tells the run.
 */
export async function chooseDiscoveryOption(
  db: Db,
  projectTaskId: string,
  input: { option?: number | null; text?: string | null },
  actorId: string,
): Promise<DiscoveryChoiceResult> {
  const task = await db.one<Row>(`select * from project_tasks where id = $1`, [projectTaskId]);
  const current = task ? discoveryFromRow(task) : null;
  if (!current || current.status !== "options_proposed") {
    return { ok: false, error: current ? `There is no choice of approach open on this ticket (${current.label}).` : "This ticket has no discovery to choose on." };
  }
  const problem = discoveryChoiceProblem(current.options, input.option, input.text);
  if (problem) return { ok: false, error: problem };
  const decidedAt = new Date().toISOString();
  const choice = discoveryChoice(current.options, input.option, input.text, actorId, decidedAt);
  const status: DiscoveryStatus = "option_chosen";
  const next: ProjectTaskDiscovery = {
    ...current,
    status,
    choice,
    updatedAt: decidedAt,
    label: DISCOVERY_STATE_LABELS[status],
    open: DISCOVERY_OPEN_STATUSES.includes(status),
  };
  await save(db, projectTaskId, next);
  return { ok: true, discovery: next, message: `Discovery · You chose ${discoveryChoiceLine(choice)}. The agent continues with it.` };
}
