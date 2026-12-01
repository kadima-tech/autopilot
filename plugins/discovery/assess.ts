/**
 * Whether a work package may be handed to engineering.
 *
 * The function is pure: it judges a snapshot of what was read (every
 * repository in the project, not one target) and returns one auditable
 * outcome. It does not fetch, start a worker, or create tickets. A project
 * opts into that by listing a node whose capability is `discovery`.
 *
 * Precedence, first match: blocked, then needs a person, then split, then
 * options (materially different approaches the user chooses among), then
 * ready. A later verdict does not drop the earlier findings; a blocked
 * package still carries a split it would have proposed.
 */

import {
  DISCOVERY_ITEM_MAX,
  DISCOVERY_LIST_MAX,
  DISCOVERY_PACKAGE_RISK_MAX,
  DISCOVERY_PACKAGE_TITLE_MAX,
  DISCOVERY_PACKAGES_MAX,
  REPRODUCTION_COMMAND_MAX,
  REPRODUCTION_HOWS,
  REPRODUCTION_OUTPUT_MAX,
  DISCOVERY_OPTIONS_MAX,
  DISCOVERY_OPTIONS_MIN,
  DiscoveryOptionSchema,
  normalizedViolations,
  userConstraints,
  type DiscoveryOption,
  type ReproductionHow,
} from "@autopilot/contracts/discovery";

export const DISCOVERY_VERDICTS = ["ready", "split", "options", "blocked", "needs_human"] as const;
export type DiscoveryVerdict = (typeof DISCOVERY_VERDICTS)[number];

export const DISCOVERY_CAPABILITY = "discovery";
export const DISCOVERY_AGENT = "autopilot.discovery/agent";

/** What the agent that fills a snapshot is told. The verdict is computed, not chosen. */
export const DISCOVERY_INSTRUCTIONS = `## Discovery

You are judging a work package before any engineer changes code. You do not implement, open a pull request, or choose the verdict. You record what you observed; the decision is computed from that record.

Read every repository in the project, not only the one the package names. A repository you could not read stays unread, with the reason.

Record what you inspected, which repositories the work touches, dependencies on other tickets or work in flight, missing access or credentials, missing designs or decisions, the default branch's CI, whether contracts are intact, and work that conflicts with this package. For a bug, record the reproduction (an investigate run, a tool call, or a test that fails before the change).

A split lists at least two packages. Each one names the repository it targets and the risk it removes. You do not create those packages.

When there are materially different ways to solve the package, list them as \`options\` so the user chooses; you do not choose. Materially different means one leaves manual steps for a person (database operations, console clicks, a runbook) where another does not, or they carry clearly different risk or scope. Each option is \`{"title","changes","manualSteps":[every step a person still does by hand],"repositories":[every repository it touches],"size":"small|medium|large","risk","violates":[a constraint the ticket states that it breaks, quoted exactly]}\`. List at least two, or none: a single clear approach is no option.

When the work needs a repository the project does not have, or a credential or access you lack, record it as a gap and attach what the user can grant, so it is requested before work starts: \`{"kind":"repository","summary","unblock","request":{"kind":"repository","forge":"github","fullName":"owner/name"}}\` for a repository, or \`{"kind":"credential","summary","unblock","request":{"kind":"config","key":"STRIPE_API_KEY","name":"Stripe API key","purpose":"why","scope":"project","secret":true}}\` for a value.`;

const CI = ["green", "red", "pending", "none", "unknown"] as const;
const CONTRACTS = ["ok", "broken", "none", "unknown"] as const;
const READ = ["read", "unreadable", "not_tried"] as const;
const SUMMARY_MAX = 4000;

export type DiscoveryCi = (typeof CI)[number];
export type DiscoveryContracts = (typeof CONTRACTS)[number];

export interface DiscoveryRepo {
  id: string;
  name: string;
  read: (typeof READ)[number];
  unreadReason: string | null;
  /** Default-branch CI. `none` means no CI was supplied. `unknown` means a check exists and was not read. */
  ci: DiscoveryCi;
  /** `none` means no contract check was supplied. `unknown` means a check exists and was not read. */
  contracts: DiscoveryContracts;
}

export interface DiscoveryTouch {
  repoId: string;
  summary: string;
  dependsOnRepoIds: string[];
}

export interface DiscoveryProposalPackage {
  title: string;
  summary: string;
  risk: string;
  repoId: string;
  /** Titles of other proposed packages this one waits for. */
  dependsOn: string[];
}

/**
 * What the user can grant from the app, so the request reaches them before
 * the work starts: a repository to link (the existing add-repository
 * approval) or a named value to supply (the existing configuration request).
 */
export type DiscoveryRequest =
  | { kind: "repository"; forge: string; fullName: string }
  | { kind: "config"; key: string; name: string; purpose: string; scope: "project" | "account"; secret: boolean };

export interface DiscoveryGap {
  kind: "credential" | "access" | "repository" | "decision";
  summary: string;
  unblock: string | null;
  request?: DiscoveryRequest;
}

export interface DiscoverySnapshot {
  package: {
    id: string;
    title: string;
    objective: string;
    bug: boolean;
    kind: "engineering" | "design";
    repoId: string | null;
    requestedRepoName: string | null;
  };
  repositories: DiscoveryRepo[];
  inspected: string[];
  couldNotInspect: string[];
  summary: string;
  risks: string[];
  questions: string[];
  dependencies: Array<{ id: string; title: string; kind: "ticket" | "work"; blocks: boolean; repoId: string | null }>;
  conflicts: Array<{ id: string; title: string; kind: "same_ticket" | "overlapping_paths" | "same_repo"; repoId: string | null; summary: string }>;
  gaps: DiscoveryGap[];
  touches: DiscoveryTouch[];
  proposal: { reason: string; packages: DiscoveryProposalPackage[] } | null;
  design:
    | { status: "not_required" | "unknown" | "approved" | "skipped" | "missing" }
    | { status: "in_progress"; designTaskId: string; designTaskTitle: string; stage: string | null };
  reproduction: { how: ReproductionHow; target: string | null; command: string; observed: string } | null;
  /** Materially different approaches for the user to choose among; empty when there is one clear way. */
  options: DiscoveryOption[];
}

export interface DiscoveryFinding {
  code: string;
  summary: string;
  /** What clears a blocker. Null when the finding is only a note or the verdict itself. */
  unblock: string | null;
  effect: "blocked" | "needs_human" | "note";
  /** What to ask the user for, when the blocker is something they can grant. */
  request?: DiscoveryRequest;
}

export interface DiscoveryChild {
  title: string;
  summary: string;
  risk: string;
  repoId: string;
  repoName: string;
  dependsOn: string[];
}

export interface DiscoveryBrief {
  summary: string;
  inspected: string[];
  risks: string[];
  repoId: string;
  repoName: string;
  reproduction: DiscoverySnapshot["reproduction"];
  related: string[];
}

export interface DiscoveryOutcome {
  verdict: DiscoveryVerdict;
  headline: string;
  reasons: DiscoveryFinding[];
  brief: DiscoveryBrief | null;
  children: DiscoveryChild[] | null;
  blockers: DiscoveryFinding[];
  questions: string[];
  withheldSplit: DiscoveryChild[] | null;
  /** The approaches the user chooses among, on an `options` verdict. */
  options?: DiscoveryOption[];
}

export type DiscoveryAssessment = { ok: true; outcome: DiscoveryOutcome } | { ok: false; error: string };

type Target =
  | { kind: "split"; children: DiscoveryChild[]; repos: DiscoveryRepo[] }
  | { kind: "one"; repo: DiscoveryRepo }
  | { kind: "blocked"; finding: DiscoveryFinding }
  | { kind: "human"; finding: DiscoveryFinding };

function finding(code: string, summary: string, effect: DiscoveryFinding["effect"], unblock: string | null = null): DiscoveryFinding {
  return { code, summary, effect, unblock };
}

function fail(error: string): DiscoveryAssessment {
  return { ok: false, error };
}

function asRecord(value: unknown, label: string): Record<string, unknown> | string {
  if (!value || typeof value !== "object" || Array.isArray(value)) return `${label} must be an object.`;
  return value as Record<string, unknown>;
}

function asText(value: unknown, label: string, max: number, allowEmpty = false): string | null {
  if (typeof value !== "string") return null;
  const trimmed = value.trim();
  if ((!allowEmpty && !trimmed) || trimmed.length > max) return null;
  return trimmed;
}

function textError(value: unknown, label: string, max: number, allowEmpty = false): string | null {
  if (typeof value !== "string") return `${label} must be text.`;
  const trimmed = value.trim();
  if (!allowEmpty && !trimmed) return `${label} is required.`;
  if (trimmed.length > max) return `${label} must be at most ${max} characters.`;
  return null;
}

function stringList(value: unknown, label: string): string[] | string {
  if (!Array.isArray(value)) return `${label} must be a list.`;
  if (value.length > DISCOVERY_LIST_MAX) return `${label} lists at most ${DISCOVERY_LIST_MAX} items.`;
  const items: string[] = [];
  for (const entry of value) {
    const text = asText(entry, label, DISCOVERY_ITEM_MAX);
    if (text == null) return `Each ${label} entry is required text of at most ${DISCOVERY_ITEM_MAX} characters.`;
    items.push(text);
  }
  return items;
}

function oneOf<T extends string>(value: unknown, allowed: readonly T[], label: string): { ok: true; value: T } | { ok: false; error: string } {
  if (typeof value === "string" && (allowed as readonly string[]).includes(value)) return { ok: true, value: value as T };
  return { ok: false, error: `${label} must be one of ${allowed.join(", ")}.` };
}

function parseRepo(value: unknown): DiscoveryRepo | string {
  const row = asRecord(value, "A repository");
  if (typeof row === "string") return row;
  const id = asText(row.id, "id", 200);
  const name = asText(row.name, "name", 200);
  if (!id || !name) return "A repository needs an id and a name.";
  const read = oneOf(row.read, READ, "Repository read");
  if (!read.ok) return read.error;
  const ci = oneOf(row.ci, CI, "Repository CI");
  if (!ci.ok) return ci.error;
  const contracts = oneOf(row.contracts, CONTRACTS, "Repository contracts");
  if (!contracts.ok) return contracts.error;
  const unread = row.unreadReason == null || row.unreadReason === "" ? null : asText(row.unreadReason, "unreadReason", DISCOVERY_ITEM_MAX);
  if (row.unreadReason != null && row.unreadReason !== "" && unread == null) return "A repository's unread reason is too long.";
  return { id, name, read: read.value, unreadReason: unread, ci: ci.value, contracts: contracts.value };
}

function parseSnapshot(input: unknown): DiscoverySnapshot | string {
  const row = asRecord(input, "Discovery");
  if (typeof row === "string") return row;
  const pkg = asRecord(row.package, "package");
  if (typeof pkg === "string") return pkg;
  const id = asText(pkg.id, "id", 200);
  const title = asText(pkg.title, "title", 300);
  const objectiveError = textError(pkg.objective ?? "", "objective", SUMMARY_MAX, true);
  if (!id || !title) return "The package needs an id and a title.";
  if (objectiveError) return objectiveError;
  if (pkg.kind !== "engineering" && pkg.kind !== "design") return "The package kind must be engineering or design.";
  if (typeof pkg.bug !== "boolean") return "The package must say whether it is a bug.";
  const repoId = pkg.repoId == null || pkg.repoId === "" ? null : asText(pkg.repoId, "repoId", 200);
  if (pkg.repoId != null && pkg.repoId !== "" && !repoId) return "The package repository id is too long.";
  const requestedRepoName = pkg.requestedRepoName == null || pkg.requestedRepoName === "" ? null : asText(pkg.requestedRepoName, "requestedRepoName", 200);
  if (pkg.requestedRepoName != null && pkg.requestedRepoName !== "" && !requestedRepoName) return "The requested repository name is too long.";

  if (!Array.isArray(row.repositories)) return "repositories must list every repository in the project.";
  if (row.repositories.length > DISCOVERY_LIST_MAX) return `A project lists at most ${DISCOVERY_LIST_MAX} repositories here.`;
  const repositories: DiscoveryRepo[] = [];
  const seen = new Set<string>();
  for (const entry of row.repositories) {
    const repo = parseRepo(entry);
    if (typeof repo === "string") return repo;
    if (seen.has(repo.id)) return `Repository ${repo.id} is listed twice.`;
    seen.add(repo.id);
    repositories.push(repo);
  }

  const inspected = stringList(row.inspected ?? [], "inspected");
  if (typeof inspected === "string") return inspected;
  const couldNotInspect = stringList(row.couldNotInspect ?? [], "couldNotInspect");
  if (typeof couldNotInspect === "string") return couldNotInspect;
  const risks = stringList(row.risks ?? [], "risks");
  if (typeof risks === "string") return risks;
  const questions = stringList(row.questions ?? [], "questions");
  if (typeof questions === "string") return questions;
  const summaryError = textError(typeof row.summary === "string" ? row.summary : "", "summary", SUMMARY_MAX, true);
  if (summaryError) return summaryError;

  const dependencies = parseDependencies(row.dependencies ?? []);
  if (typeof dependencies === "string") return dependencies;
  const conflicts = parseConflicts(row.conflicts ?? []);
  if (typeof conflicts === "string") return conflicts;
  const gaps = parseGaps(row.gaps ?? []);
  if (typeof gaps === "string") return gaps;
  const touches = parseTouches(row.touches ?? []);
  if (typeof touches === "string") return touches;
  const proposal = parseProposal(row.proposal ?? null);
  if (typeof proposal === "string") return proposal;
  const design = parseDesign(row.design);
  if (typeof design === "string") return design;
  const reproduction = parseReproduction(row.reproduction ?? null);
  if (typeof reproduction === "string") return reproduction;
  const objective = asText(pkg.objective ?? "", "objective", SUMMARY_MAX, true) ?? "";
  const options = parseOptions(row.options ?? [], userConstraints(objective));
  if (typeof options === "string") return options;

  return {
    package: {
      id,
      title,
      objective,
      bug: pkg.bug,
      kind: pkg.kind,
      repoId,
      requestedRepoName,
    },
    repositories,
    inspected,
    couldNotInspect,
    summary: (typeof row.summary === "string" ? row.summary : "").trim(),
    risks,
    questions,
    dependencies,
    conflicts,
    gaps,
    touches,
    proposal,
    design,
    reproduction,
    options,
  };
}

/**
 * The approaches to choose among, in the shape an engineering run records
 * them. A constraint an option breaks is quoted as the ticket states it. One
 * approach alone is no choice, so it is dropped and the package is judged as
 * if none were listed.
 */
function parseOptions(value: unknown, constraints: string[]): DiscoveryOption[] | string {
  if (!Array.isArray(value)) return "options must be a list.";
  if (value.length > DISCOVERY_OPTIONS_MAX) return `options lists at most ${DISCOVERY_OPTIONS_MAX} approaches.`;
  const options: DiscoveryOption[] = [];
  for (const [index, entry] of value.entries()) {
    const parsed = DiscoveryOptionSchema.safeParse(entry);
    if (!parsed.success) return `Option ${index + 1} needs a title, what it changes and a size (small, medium or large).`;
    options.push({ ...parsed.data, violates: normalizedViolations(parsed.data, constraints) });
  }
  return options.length >= DISCOVERY_OPTIONS_MIN ? options : [];
}

function parseDependencies(value: unknown): DiscoverySnapshot["dependencies"] | string {
  if (!Array.isArray(value)) return "dependencies must be a list.";
  if (value.length > DISCOVERY_LIST_MAX) return `dependencies lists at most ${DISCOVERY_LIST_MAX} items.`;
  const items: DiscoverySnapshot["dependencies"] = [];
  for (const entry of value) {
    const row = asRecord(entry, "A dependency");
    if (typeof row === "string") return row;
    const id = asText(row.id, "id", 200);
    const title = asText(row.title, "title", 300);
    if (!id || !title) return "A dependency needs an id and a title.";
    if (row.kind !== "ticket" && row.kind !== "work") return "A dependency kind must be ticket or work.";
    if (typeof row.blocks !== "boolean") return "A dependency must say whether it blocks.";
    const repoId = row.repoId == null || row.repoId === "" ? null : asText(row.repoId, "repoId", 200);
    if (row.repoId != null && row.repoId !== "" && !repoId) return "A dependency repository id is too long.";
    items.push({ id, title, kind: row.kind, blocks: row.blocks, repoId });
  }
  return items;
}

function parseConflicts(value: unknown): DiscoverySnapshot["conflicts"] | string {
  if (!Array.isArray(value)) return "conflicts must be a list.";
  if (value.length > DISCOVERY_LIST_MAX) return `conflicts lists at most ${DISCOVERY_LIST_MAX} items.`;
  const items: DiscoverySnapshot["conflicts"] = [];
  for (const entry of value) {
    const row = asRecord(entry, "A conflict");
    if (typeof row === "string") return row;
    const id = asText(row.id, "id", 200);
    const title = asText(row.title, "title", 300);
    const summary = asText(row.summary, "summary", DISCOVERY_ITEM_MAX);
    if (!id || !title || !summary) return "A conflict needs an id, a title and a summary.";
    if (row.kind !== "same_ticket" && row.kind !== "overlapping_paths" && row.kind !== "same_repo") {
      return "A conflict kind must be same_ticket, overlapping_paths or same_repo.";
    }
    const repoId = row.repoId == null || row.repoId === "" ? null : asText(row.repoId, "repoId", 200);
    items.push({ id, title, kind: row.kind, repoId, summary });
  }
  return items;
}

function parseGaps(value: unknown): DiscoverySnapshot["gaps"] | string {
  if (!Array.isArray(value)) return "gaps must be a list.";
  if (value.length > DISCOVERY_LIST_MAX) return `gaps lists at most ${DISCOVERY_LIST_MAX} items.`;
  const items: DiscoverySnapshot["gaps"] = [];
  for (const entry of value) {
    const row = asRecord(entry, "A gap");
    if (typeof row === "string") return row;
    const summary = asText(row.summary, "summary", DISCOVERY_ITEM_MAX);
    if (!summary) return "A gap needs a summary.";
    if (row.kind !== "credential" && row.kind !== "access" && row.kind !== "repository" && row.kind !== "decision") {
      return "A gap kind must be credential, access, repository or decision.";
    }
    const unblock = row.unblock == null || row.unblock === "" ? null : asText(row.unblock, "unblock", DISCOVERY_ITEM_MAX);
    if (row.unblock != null && row.unblock !== "" && !unblock) return "A gap's unblock text is too long.";
    const request = parseRequest(row.request, row.kind);
    if (typeof request === "string") return request;
    items.push({ kind: row.kind, summary, unblock, ...(request ? { request } : {}) });
  }
  return items;
}

const REQUEST_KEY = /^[A-Za-z][A-Za-z0-9_.-]{0,79}$/;

/** A gap's optional request: a repository gap names one to link, a credential or access gap names the value it needs. */
function parseRequest(value: unknown, gapKind: string): DiscoveryRequest | null | string {
  if (value == null) return null;
  const row = asRecord(value, "A gap's request");
  if (typeof row === "string") return row;
  if (row.kind === "repository" && gapKind === "repository") {
    const forge = asText(row.forge, "forge", 80);
    const fullName = asText(row.fullName, "fullName", 200);
    if (!forge || !fullName) return "A repository request needs a forge and a fullName (owner/name).";
    return { kind: "repository", forge, fullName };
  }
  if (row.kind === "config" && (gapKind === "credential" || gapKind === "access")) {
    const key = asText(row.key, "key", 80);
    const name = asText(row.name, "name", 120);
    if (!key || !REQUEST_KEY.test(key) || !name) return "A config request needs a key (letters, digits, _ . -) and a name.";
    return {
      kind: "config",
      key,
      name,
      purpose: asText(row.purpose ?? "", "purpose", 2000, true) ?? "",
      scope: row.scope === "account" ? "account" : "project",
      secret: row.secret !== false,
    };
  }
  return "A gap's request must be a repository request on a repository gap, or a config request on a credential or access gap.";
}

function parseTouches(value: unknown): DiscoveryTouch[] | string {
  if (!Array.isArray(value)) return "touches must be a list.";
  if (value.length > DISCOVERY_PACKAGES_MAX) return `touches lists at most ${DISCOVERY_PACKAGES_MAX} repositories.`;
  const items: DiscoveryTouch[] = [];
  for (const entry of value) {
    const row = asRecord(entry, "A touch");
    if (typeof row === "string") return row;
    const repoId = asText(row.repoId, "repoId", 200);
    const summary = asText(row.summary, "summary", DISCOVERY_ITEM_MAX);
    if (!repoId || !summary) return "A touch needs a repository id and a summary.";
    const depends = Array.isArray(row.dependsOnRepoIds) ? row.dependsOnRepoIds : [];
    if (depends.length > DISCOVERY_PACKAGES_MAX) return "A touch depends on too many repositories.";
    const dependsOnRepoIds: string[] = [];
    for (const id of depends) {
      const text = asText(id, "dependsOnRepoIds", 200);
      if (!text) return "A touch dependency must be a repository id.";
      dependsOnRepoIds.push(text);
    }
    items.push({ repoId, summary, dependsOnRepoIds });
  }
  return items;
}

function parseProposal(value: unknown): DiscoverySnapshot["proposal"] | string {
  if (value == null) return null;
  const row = asRecord(value, "proposal");
  if (typeof row === "string") return row;
  const reason = asText(row.reason, "reason", DISCOVERY_ITEM_MAX);
  if (!reason) return "A split proposal needs a reason.";
  if (!Array.isArray(row.packages)) return "A split proposal needs packages.";
  if (row.packages.length < 2) return "A split needs at least two work packages.";
  if (row.packages.length > DISCOVERY_PACKAGES_MAX) return `A split names at most ${DISCOVERY_PACKAGES_MAX} packages.`;
  const packages: DiscoveryProposalPackage[] = [];
  for (const entry of row.packages) {
    const pkg = asRecord(entry, "A package");
    if (typeof pkg === "string") return pkg;
    const title = asText(pkg.title, "title", DISCOVERY_PACKAGE_TITLE_MAX);
    const summary = asText(pkg.summary, "summary", DISCOVERY_ITEM_MAX);
    const risk = asText(pkg.risk, "risk", DISCOVERY_PACKAGE_RISK_MAX);
    const repoId = asText(pkg.repoId, "repoId", 200);
    if (!title || !summary || !risk || !repoId) return "Each proposed package needs a title, a summary, the risk it removes, and a repository.";
    const depends = Array.isArray(pkg.dependsOn) ? pkg.dependsOn : [];
    const dependsOn: string[] = [];
    for (const item of depends) {
      const text = asText(item, "dependsOn", DISCOVERY_PACKAGE_TITLE_MAX);
      if (!text) return "A package dependency must be the title of another package.";
      dependsOn.push(text);
    }
    packages.push({ title, summary, risk, repoId, dependsOn });
  }
  return { reason, packages };
}

function parseDesign(value: unknown): DiscoverySnapshot["design"] | string {
  const row = asRecord(value, "design");
  if (typeof row === "string") return row;
  const status = row.status;
  if (status === "not_required" || status === "unknown" || status === "approved" || status === "skipped" || status === "missing") {
    return { status };
  }
  if (status !== "in_progress") return "design status is not one this discovery understands.";
  const designTaskId = asText(row.designTaskId, "designTaskId", 200);
  const designTaskTitle = asText(row.designTaskTitle, "designTaskTitle", 300);
  if (!designTaskId || !designTaskTitle) return "An in-progress design needs its ticket id and title.";
  const stage = row.stage == null || row.stage === "" ? null : asText(row.stage, "stage", 80);
  if (row.stage != null && row.stage !== "" && !stage) return "The design stage name is too long.";
  return { status, designTaskId, designTaskTitle, stage };
}

function parseReproduction(value: unknown): DiscoverySnapshot["reproduction"] | string {
  if (value == null) return null;
  const row = asRecord(value, "reproduction");
  if (typeof row === "string") return row;
  if (typeof row.how !== "string" || !(REPRODUCTION_HOWS as readonly string[]).includes(row.how)) {
    return "reproduction.how must be investigate, tool or test.";
  }
  const command = asText(row.command, "command", REPRODUCTION_COMMAND_MAX);
  const observed = asText(row.observed, "observed", REPRODUCTION_OUTPUT_MAX);
  if (!command || !observed) return "A reproduction needs the command and the output that shows the failure.";
  const target = row.target == null || row.target === "" ? null : asText(row.target, "target", DISCOVERY_ITEM_MAX);
  if (row.target != null && row.target !== "" && !target) return "The reproduction target is too long.";
  return { how: row.how as ReproductionHow, target, command, observed };
}

function byId(repos: DiscoveryRepo[]): Map<string, DiscoveryRepo> {
  return new Map(repos.map((repo) => [repo.id, repo]));
}

function namedRepo(snapshot: DiscoverySnapshot, repos: Map<string, DiscoveryRepo>): DiscoveryRepo | null | "missing" {
  if (snapshot.package.repoId) {
    return repos.get(snapshot.package.repoId) ?? "missing";
  }
  const wanted = snapshot.package.requestedRepoName?.toLowerCase();
  if (!wanted) return null;
  for (const repo of repos.values()) {
    if (repo.name.toLowerCase() === wanted) return repo;
  }
  return "missing";
}

function childFromRepo(snapshot: DiscoverySnapshot, repo: DiscoveryRepo, summary: string, dependsOn: string[]): DiscoveryChild {
  return {
    title: `${snapshot.package.title} · ${repo.name}`.slice(0, DISCOVERY_PACKAGE_TITLE_MAX),
    summary,
    risk: `Changes stay in ${repo.name}.`,
    repoId: repo.id,
    repoName: repo.name,
    dependsOn,
  };
}

function cycleAmong(children: DiscoveryChild[]): string | null {
  const titles = new Map(children.map((child) => [child.title, child]));
  const visiting = new Set<string>();
  const visited = new Set<string>();
  const walk = (title: string): boolean => {
    if (visited.has(title)) return false;
    if (visiting.has(title)) return true;
    visiting.add(title);
    for (const next of titles.get(title)?.dependsOn ?? []) {
      if (titles.has(next) && walk(next)) return true;
    }
    visiting.delete(title);
    visited.add(title);
    return false;
  };
  for (const child of children) {
    if (walk(child.title)) return child.title;
  }
  return null;
}

function planTarget(snapshot: DiscoverySnapshot): Target {
  const repos = byId(snapshot.repositories);
  const named = namedRepo(snapshot, repos);
  if (named === "missing") {
    const label = snapshot.package.requestedRepoName || snapshot.package.repoId || "the named repository";
    return {
      kind: "blocked",
      finding: finding(
        "repo_missing",
        `${label} is not a repository of this project.`,
        "blocked",
        `Add ${label} to the project, or retarget the package.`,
      ),
    };
  }

  if (snapshot.proposal) {
    const missing = snapshot.proposal.packages.find((pkg) => !repos.has(pkg.repoId));
    if (missing) {
      return {
        kind: "blocked",
        finding: finding(
          "repo_missing",
          `The proposed package "${missing.title}" targets ${missing.repoId}, which is not a repository of this project.`,
          "blocked",
          `Add that repository to the project, or retarget "${missing.title}".`,
        ),
      };
    }
    const covered = new Set(snapshot.proposal.packages.map((pkg) => pkg.repoId));
    const uncovered = snapshot.touches.filter((touch) => !covered.has(touch.repoId));
    if (uncovered.length) {
      const names = uncovered.map((touch) => repos.get(touch.repoId)?.name ?? touch.repoId).join(", ");
      return {
        kind: "human",
        finding: finding(
          "split_incomplete",
          `The proposed split does not cover ${names}.`,
          "needs_human",
          "Include every repository the work touches, or drop it from the work.",
        ),
      };
    }
    const children: DiscoveryChild[] = snapshot.proposal.packages.map((pkg) => {
      const repo = repos.get(pkg.repoId)!;
      return { title: pkg.title, summary: pkg.summary, risk: pkg.risk, repoId: repo.id, repoName: repo.name, dependsOn: pkg.dependsOn };
    });
    const unknown = children.flatMap((child) => child.dependsOn.filter((title) => !children.some((other) => other.title === title)));
    if (unknown.length) {
      return {
        kind: "human",
        finding: finding("split_dependency", `The split depends on ${unknown.join(", ")}, which is not one of the packages.`, "needs_human"),
      };
    }
    const loop = cycleAmong(children);
    if (loop) {
      return { kind: "human", finding: finding("split_cycle", `The split's dependencies cycle through "${loop}".`, "needs_human") };
    }
    return { kind: "split", children, repos: [...covered].map((id) => repos.get(id)!) };
  }

  const unknownTouch = snapshot.touches.find((touch) => !repos.has(touch.repoId));
  if (unknownTouch) {
    return {
      kind: "blocked",
      finding: finding(
        "repo_missing",
        `The work touches ${unknownTouch.repoId}, which is not a repository of this project.`,
        "blocked",
        "Add that repository to the project, or drop it from the work.",
      ),
    };
  }
  const touchRepos = [...new Map(snapshot.touches.map((touch) => [touch.repoId, repos.get(touch.repoId)!])).values()];
  if (touchRepos.length > DISCOVERY_PACKAGES_MAX) {
    return {
      kind: "human",
      finding: finding(
        "split_too_wide",
        `This work touches ${touchRepos.length} repositories. A split can name at most ${DISCOVERY_PACKAGES_MAX} packages.`,
        "needs_human",
        "Group the repositories into fewer packages.",
      ),
    };
  }
  if (touchRepos.length >= 2) {
    if (named && !touchRepos.some((repo) => repo.id === named.id)) {
      return {
        kind: "human",
        finding: finding(
          "repo_conflict",
          `The package names ${named.name}, but the work touches ${touchRepos.map((repo) => repo.name).join(", ")}.`,
          "needs_human",
        ),
      };
    }
    const titleByRepo = new Map<string, string>();
    const children = touchRepos.map((repo) => {
      const touch = snapshot.touches.find((item) => item.repoId === repo.id)!;
      const child = childFromRepo(snapshot, repo, touch.summary, []);
      titleByRepo.set(repo.id, child.title);
      return child;
    });
    for (const child of children) {
      const touch = snapshot.touches.find((item) => item.repoId === child.repoId)!;
      child.dependsOn = touch.dependsOnRepoIds.map((id) => titleByRepo.get(id)).filter((title): title is string => Boolean(title));
    }
    const loop = cycleAmong(children);
    if (loop) {
      return { kind: "human", finding: finding("split_cycle", `The split's dependencies cycle through "${loop}".`, "needs_human") };
    }
    return { kind: "split", children, repos: touchRepos };
  }

  if (touchRepos.length === 1 && named && touchRepos[0]!.id !== named.id) {
    return {
      kind: "human",
      finding: finding(
        "repo_conflict",
        `The package names ${named.name}, but the work inspected is in ${touchRepos[0]!.name}.`,
        "needs_human",
      ),
    };
  }
  if (named) return { kind: "one", repo: named };
  if (touchRepos.length === 1) return { kind: "one", repo: touchRepos[0]! };
  if (snapshot.repositories.length === 1) return { kind: "one", repo: snapshot.repositories[0]! };
  if (snapshot.repositories.length === 0) {
    return {
      kind: "blocked",
      finding: finding("repo_absent", "The project has no repository to read.", "blocked", "Add a repository to the project."),
    };
  }
  const names = snapshot.repositories.map((repo) => repo.name).join(", ");
  return {
    kind: "human",
    finding: finding("repo_ambiguous", `Which repository should this target? The project has ${names}.`, "needs_human"),
  };
}

function scopeOf(snapshot: DiscoverySnapshot, target: Target): DiscoveryRepo[] {
  if (target.kind === "one") return [target.repo];
  if (target.kind === "split") return target.repos;
  if (target.kind === "human" && target.finding.code === "repo_ambiguous") return snapshot.repositories;
  return [];
}

function criticalFindings(snapshot: DiscoverySnapshot, scope: DiscoveryRepo[]): DiscoveryFinding[] {
  const scoped = new Set(scope.map((repo) => repo.id));
  const found: DiscoveryFinding[] = [];
  for (const repo of snapshot.repositories) {
    const inScope = scoped.has(repo.id);
    // CI on main, read or not, does not hold the next workstream. It is
    // assumed fixed by the time the work starts, including on a repository
    // this package does not touch.
    if (repo.ci === "red") {
      found.push(finding("ci_red", `CI on the default branch of ${repo.name} is red.`, "note"));
    } else if (repo.ci === "unknown") {
      found.push(finding("ci_unknown", `CI on the default branch of ${repo.name} could not be read.`, "note"));
    } else if (repo.ci === "pending" && inScope) {
      found.push(finding("ci_pending", `CI on the default branch of ${repo.name} has not finished.`, "note"));
    }
    if (repo.contracts === "broken") {
      found.push(
        inScope
          ? finding("contracts_broken", `Contracts in ${repo.name} are broken.`, "blocked", `Repair the contracts in ${repo.name}, then run discovery again.`)
          : finding("contracts_broken_elsewhere", `Contracts in ${repo.name} are broken. This package does not target it.`, "note"),
      );
    } else if (repo.contracts === "unknown" && inScope) {
      found.push(finding("contracts_unknown", `Contract status for ${repo.name} was not read.`, "blocked", `Read whether ${repo.name}'s contracts are intact.`));
    }
  }
  return found;
}

function decide(snapshot: DiscoverySnapshot): DiscoveryOutcome {
  if (snapshot.package.kind === "design") {
    const reason = finding("design_ticket", "Discovery judges engineering packages. This one is a design ticket.", "needs_human");
    return {
      verdict: "needs_human",
      headline: reason.summary,
      reasons: [reason],
      brief: null,
      children: null,
      blockers: [],
      questions: [reason.summary],
      withheldSplit: null,
    };
  }

  const target = planTarget(snapshot);
  const reasons: DiscoveryFinding[] = [];
  if (snapshot.repositories.length === 0 && !reasons.some((item) => item.code === "repo_absent")) {
    reasons.push(finding("repo_absent", "The project has no repository to read.", "blocked", "Add a repository to the project."));
  }
  for (const repo of snapshot.repositories) {
    if (repo.read === "read") continue;
    const why = repo.unreadReason ? ` ${repo.unreadReason}` : "";
    reasons.push(
      repo.read === "not_tried"
        ? finding("repo_not_read", `${repo.name} was not read.`, "blocked", `Read ${repo.name} and run discovery again.`)
        : finding("repo_unreadable", `${repo.name} could not be read.${why}`, "blocked", `Grant read access to ${repo.name} and run discovery again.`),
    );
  }
  if (snapshot.inspected.length === 0) {
    reasons.push(finding("uninspected", "Discovery has not recorded what it inspected.", "blocked", "Inspect the repositories and record what was read."));
  }
  for (const item of snapshot.couldNotInspect) {
    reasons.push(finding("could_not_inspect", `Could not inspect ${item}.`, "blocked", "Inspect it, or name the access that would make it readable."));
  }
  if (target.kind === "blocked" || target.kind === "human") {
    if (!reasons.some((item) => item.code === target.finding.code && item.summary === target.finding.summary)) reasons.push(target.finding);
  }
  reasons.push(...criticalFindings(snapshot, scopeOf(snapshot, target)));

  for (const dependency of snapshot.dependencies) {
    if (!dependency.blocks) continue;
    reasons.push(
      finding(
        "dependency",
        `${dependency.title} is still in the way.`,
        "blocked",
        `Finish ${dependency.title}, or drop the dependency, before this package starts.`,
      ),
    );
  }
  if (snapshot.design.status === "missing") {
    reasons.push(finding("design_missing", "This package needs a design and none is linked.", "blocked", "Approve and pin a design, or record that the package does not need one."));
  } else if (snapshot.design.status === "in_progress") {
    const where = snapshot.design.stage ? ` (stage ${snapshot.design.stage})` : "";
    reasons.push(
      finding(
        "design_missing",
        `This package is blocked by design "${snapshot.design.designTaskTitle}"${where}.`,
        "blocked",
        `Approve "${snapshot.design.designTaskTitle}" and pin its spec, or skip the design with a reason.`,
      ),
    );
  } else if (snapshot.design.status === "unknown") {
    reasons.push(finding("design_undecided", "Decide whether this package needs a design before engineering.", "needs_human"));
  }
  for (const gap of snapshot.gaps) {
    if (gap.kind === "decision" || !gap.unblock) {
      reasons.push(finding("decision", gap.summary, "needs_human"));
    } else {
      reasons.push({
        ...finding(gap.kind === "credential" ? "credential" : "access_missing", gap.summary, "blocked", gap.unblock),
        ...(gap.request ? { request: gap.request } : {}),
      });
    }
  }
  for (const conflict of snapshot.conflicts) {
    if (conflict.kind === "same_repo") {
      reasons.push(finding("same_repo", conflict.summary, "note"));
      continue;
    }
    reasons.push(
      finding("conflict", conflict.summary, "blocked", `Wait until ${conflict.title} finishes, or stop it, before starting this package.`),
    );
  }
  if (snapshot.package.bug && !snapshot.reproduction) {
    reasons.push(
      finding(
        "bug_unreproduced",
        "This package reports a failure and it has not been reproduced.",
        "blocked",
        "Observe the failure with an investigate run, a tool call, or a test that fails before the change, and record that output.",
      ),
    );
  }
  for (const question of snapshot.questions) reasons.push(finding("question", question, "needs_human"));

  const blockers = reasons.filter((item) => item.effect === "blocked");
  const questions = reasons.filter((item) => item.effect === "needs_human").map((item) => item.summary);
  const children = target.kind === "split" ? target.children : null;
  const related = [
    ...snapshot.dependencies.filter((item) => !item.blocks).map((item) => item.title),
    ...snapshot.conflicts.filter((item) => item.kind === "same_repo").map((item) => item.title),
  ];

  if (blockers.length) {
    return {
      verdict: "blocked",
      headline: blockers[0]!.summary,
      reasons,
      brief: null,
      children: null,
      blockers,
      questions,
      withheldSplit: children,
    };
  }
  if (questions.length || target.kind === "human") {
    const humanSummary = target.kind === "human" ? target.finding.summary : "A person needs to decide.";
    return {
      verdict: "needs_human",
      headline: questions[0] ?? humanSummary,
      reasons,
      brief: null,
      children: null,
      blockers: [],
      questions: questions.length ? questions : [humanSummary],
      withheldSplit: children,
    };
  }
  if (target.kind === "split") {
    const reason = snapshot.proposal?.reason ?? `The work touches ${target.repos.map((repo) => repo.name).join(", ")} and should be one package per repository.`;
    reasons.push(finding("split", reason, "note"));
    return {
      verdict: "split",
      headline: reason,
      reasons,
      brief: null,
      children,
      blockers: [],
      questions: [],
      withheldSplit: null,
    };
  }
  if (!snapshot.summary) {
    const missing = finding("brief_missing", "A package handed to engineering needs a brief.", "blocked", "Record what was found, in a few sentences.");
    return {
      verdict: "blocked",
      headline: missing.summary,
      reasons: [...reasons, missing],
      brief: null,
      children: null,
      blockers: [missing],
      questions: [],
      withheldSplit: null,
    };
  }
  if (snapshot.options.length) {
    reasons.push(finding("options", snapshot.summary, "note"));
    return {
      verdict: "options",
      headline: snapshot.summary,
      reasons,
      brief: null,
      children: null,
      blockers: [],
      questions: [],
      withheldSplit: null,
      options: snapshot.options,
    };
  }
  const repo = target.kind === "one" ? target.repo : snapshot.repositories[0]!;
  const noteRisks = reasons.filter((item) => item.effect === "note").map((item) => item.summary);
  reasons.push(finding("ready", snapshot.summary, "note"));
  return {
    verdict: "ready",
    headline: snapshot.summary,
    reasons,
    brief: {
      summary: snapshot.summary,
      inspected: snapshot.inspected,
      risks: [...snapshot.risks, ...noteRisks.filter((risk) => !snapshot.risks.includes(risk))],
      repoId: repo.id,
      repoName: repo.name,
      reproduction: snapshot.reproduction,
      related,
    },
    children: null,
    blockers: [],
    questions: [],
    withheldSplit: null,
  };
}

/** Judge one snapshot. Malformed input is an error, not a verdict. */
export function assessDiscovery(input: unknown): DiscoveryAssessment {
  const snapshot = parseSnapshot(input);
  if (typeof snapshot === "string") return fail(snapshot);
  return { ok: true, outcome: decide(snapshot) };
}
