import { z } from "zod";

/**
 * Environment inventory and guarded production releases.
 *
 * A project declares the environments it is supposed to have (production,
 * staging, preview, …). The control plane records what a provider last
 * reported for each one and never invents state it could not read: missing
 * readings stay `unknown`, and old readings stay visible but `stale`.
 *
 * This module is the shared vocabulary for the API, the native project page
 * and the tests. It deliberately carries no provider-specific code.
 */

export const ENVIRONMENT_NAME_MAX = 80;
export const ENVIRONMENT_URL_MAX = 500;
export const ENVIRONMENT_KEY_MAX = 80;
export const ENVIRONMENT_LABEL_MAX = 120;
export const ENVIRONMENT_REQUIREMENTS_MAX = 20;
export const ENVIRONMENT_VERSION_MAX = 120;
export const ENVIRONMENT_FLOW_VALUE_MAX = 120;

/** How long a reading stays fresh before the surface calls it stale. */
export const ENVIRONMENT_STALE_AFTER_MS = 15 * 60 * 1000;

export const EnvironmentKind = z.enum([
  "production",
  "staging",
  "preview",
  "development",
  "custom",
]);
export type EnvironmentKind = z.infer<typeof EnvironmentKind>;

export const ENVIRONMENT_KINDS: EnvironmentKind[] = [
  "production",
  "staging",
  "preview",
  "development",
  "custom",
];

export const EnvironmentHealth = z.enum(["healthy", "degraded", "down", "unknown"]);
export type EnvironmentHealth = z.infer<typeof EnvironmentHealth>;

export const EnvironmentCheckState = z.enum(["passed", "failed", "pending", "unknown"]);
export type EnvironmentCheckState = z.infer<typeof EnvironmentCheckState>;

/**
 * Where the displayed state came from. `last-known` is a stored reading that
 * the configured provider did not replace on this read; `unknown` means
 * nothing has ever reported this environment's state.
 */
export const EnvironmentStateSource = z.enum(["provider", "last-known", "unknown"]);
export type EnvironmentStateSource = z.infer<typeof EnvironmentStateSource>;

export const EnvironmentBlockerKind = z.enum([
  "state",
  "check",
  "flag",
  "dependent_feature",
  "candidate",
  "release",
]);
export type EnvironmentBlockerKind = z.infer<typeof EnvironmentBlockerKind>;

export const ReleaseStatus = z.enum(["blocked", "running", "succeeded", "failed"]);
export type ReleaseStatus = z.infer<typeof ReleaseStatus>;

/**
 * What one entry of a release's record is: the tracked deployment status read
 * before or after, a pre-release check, or a step of the runbook.
 */
export const ReleaseStepKind = z.enum(["status", "check", "step"]);
export type ReleaseStepKind = z.infer<typeof ReleaseStepKind>;

export const ReleaseStepState = z.enum(["passed", "failed", "skipped", "info"]);
export type ReleaseStepState = z.infer<typeof ReleaseStepState>;

/** A check or flag an environment requires before a production release. */
export const EnvironmentRequirementSchema = z.object({
  key: z.string().trim().min(1).max(ENVIRONMENT_KEY_MAX),
  label: z.string().trim().min(1).max(ENVIRONMENT_LABEL_MAX),
});
export type EnvironmentRequirement = z.infer<typeof EnvironmentRequirementSchema>;

/**
 * How a deployed version and state are read for an environment.
 *
 * `deployment` follows the forge's deployment records for one named
 * environment, `workflow` follows the newest finished run of one CI workflow,
 * `tag` follows the newest release tag and `branch` follows the head of one
 * branch. Each flow may also name the branch, tag pattern and workflow that
 * mark a release, which is what a release review is computed against.
 */
export const EnvironmentReadFrom = z.enum(["deployment", "workflow", "tag", "branch"]);
export type EnvironmentReadFrom = z.infer<typeof EnvironmentReadFrom>;

export const EnvironmentReleaseFlowSchema = z.object({
  readFrom: EnvironmentReadFrom,
  /** The branch a release is cut from or deployed from. */
  branch: z.string().trim().max(ENVIRONMENT_FLOW_VALUE_MAX).nullable().optional(),
  /** A tag name or glob (`v*`) that marks a release. */
  tag: z.string().trim().max(ENVIRONMENT_FLOW_VALUE_MAX).nullable().optional(),
  /** The CI workflow (file name or display name) that deploys. */
  workflow: z.string().trim().max(ENVIRONMENT_FLOW_VALUE_MAX).nullable().optional(),
  /** The forge's deployment environment name (GitHub environments). */
  deployment: z.string().trim().max(ENVIRONMENT_FLOW_VALUE_MAX).nullable().optional(),
});
export type EnvironmentReleaseFlowInput = z.infer<typeof EnvironmentReleaseFlowSchema>;

export interface EnvironmentReleaseFlow {
  readFrom: EnvironmentReadFrom;
  branch: string | null;
  tag: string | null;
  workflow: string | null;
  deployment: string | null;
}

export const EnvironmentConfidence = z.enum(["high", "medium", "low"]);
export type EnvironmentConfidence = z.infer<typeof EnvironmentConfidence>;

/** What automatic detection found for an environment, and why it believes it. */
export interface EnvironmentDetection {
  confidence: EnvironmentConfidence;
  /** The strongest signal, in words: "GitHub deployments", "Release workflow". */
  source: string;
  /** Every signal that supports the finding, one sentence each. */
  evidence: string[];
  detectedAt: string;
}

export interface EnvironmentCheck {
  key: string;
  label: string;
  state: EnvironmentCheckState;
  detail: string | null;
}

export interface EnvironmentFlag {
  key: string;
  label: string;
  enabled: boolean;
}

export interface EnvironmentStateView {
  health: EnvironmentHealth;
  version: string | null;
  commit: string | null;
  deployedAt: string | null;
  /** When the reading was taken; null when nothing has been read. */
  checkedAt: string | null;
  source: EnvironmentStateSource;
  stale: boolean;
  detail: string | null;
  checks: EnvironmentCheck[];
  flags: EnvironmentFlag[];
}

export interface EnvironmentBlocker {
  kind: EnvironmentBlockerKind;
  /** Stable within one ledger: a check key, flag key, task id or state name. */
  key: string;
  label: string;
  detail: string;
}

export interface EnvironmentView {
  id: string;
  projectId: string;
  name: string;
  kind: EnvironmentKind;
  url: string | null;
  /** The integration that reports state, or `none` when nothing is connected. */
  provider: string;
  protected: boolean;
  /** True when the inventory was derived on first read instead of declared. */
  derived: boolean;
  /** The application (repository) this environment belongs to, when it has one. */
  repositoryId: string | null;
  repositoryName: string | null;
  /** How its deployed version is read; null while nothing is detected or configured. */
  releaseFlow: EnvironmentReleaseFlow | null;
  /** Set when the environment was found automatically rather than declared. */
  detection: EnvironmentDetection | null;
  sortOrder: number;
  requiredChecks: EnvironmentRequirement[];
  requiredFlags: EnvironmentRequirement[];
  state: EnvironmentStateView;
  /** Empty for non-production environments; production lists what blocks a release. */
  blockers: EnvironmentBlocker[];
  createdAt: string;
  updatedAt: string;
}

/** One change included in the production candidate. */
export interface EnvironmentCandidateFeature {
  id: string;
  title: string;
  status: string;
}

export interface ReleaseCandidateView {
  /** A short commit/version label, e.g. `a1b2c3d`; null when nothing is ready. */
  version: string | null;
  commit: string | null;
  source: "repository" | "unknown";
  detectedAt: string | null;
  features: EnvironmentCandidateFeature[];
}

/** One entry of a release's record, in the order it happened. */
export interface ReleaseStep {
  kind: ReleaseStepKind;
  name: string;
  state: ReleaseStepState;
  detail: string | null;
  at: string;
}

export interface ReleaseView {
  id: string;
  environmentId: string;
  environmentName: string;
  /** Empty until the release agent reports the version it released. */
  version: string;
  commit: string | null;
  status: ReleaseStatus;
  triggeredBy: string;
  message: string;
  blockers: EnvironmentBlocker[];
  /** The release agent's workstream, when an agent carried this release out. */
  workstreamId: string | null;
  /** The status before, each check, each runbook step and the status after. */
  steps: ReleaseStep[];
  /** The runbook step a failed release stopped at. */
  failedStep: string | null;
  createdAt: string;
  finishedAt: string | null;
}

export interface EnvironmentLedger {
  projectId: string;
  environments: EnvironmentView[];
  /** The production environment, if the project declares one. */
  production: EnvironmentView | null;
  candidate: ReleaseCandidateView;
  /** Newest first; blocked and failed attempts stay in the record. */
  releases: ReleaseView[];
  /** Whether the project's playbook has a release runbook, which a release needs. */
  runbook: boolean;
}

export const ENVIRONMENT_READ_FROM_LABELS: Record<EnvironmentReadFrom, string> = {
  deployment: "Deployment records",
  workflow: "CI workflow",
  tag: "Release tag",
  branch: "Branch head",
};

/** One line saying how an environment's state is read: `Release tag v* on main`. */
export function releaseFlowLine(flow: EnvironmentReleaseFlow): string {
  const parts: string[] = [ENVIRONMENT_READ_FROM_LABELS[flow.readFrom]];
  const subject =
    flow.readFrom === "deployment"
      ? flow.deployment
      : flow.readFrom === "workflow"
        ? flow.workflow
        : flow.readFrom === "tag"
          ? flow.tag
          : flow.branch;
  if (subject) parts.push(subject);
  if (flow.readFrom !== "branch" && flow.branch) parts.push(`on ${flow.branch}`);
  return parts.join(" · ");
}

export const ENVIRONMENT_KIND_LABELS: Record<EnvironmentKind, string> = {
  production: "Production",
  staging: "Staging",
  preview: "Preview",
  development: "Development",
  custom: "Custom",
};

export const ENVIRONMENT_HEALTH_LABELS: Record<EnvironmentHealth, string> = {
  healthy: "Healthy",
  degraded: "Degraded",
  down: "Down",
  unknown: "Unknown",
};

export const ENVIRONMENT_CHECK_STATE_LABELS: Record<EnvironmentCheckState, string> = {
  passed: "Passed",
  failed: "Failed",
  pending: "Pending",
  unknown: "Unknown",
};

export const RELEASE_STATUS_LABELS: Record<ReleaseStatus, string> = {
  blocked: "Blocked",
  running: "Releasing",
  succeeded: "Released",
  failed: "Failed",
};

export function environmentKindLabel(kind: EnvironmentKind): string {
  return ENVIRONMENT_KIND_LABELS[kind];
}

export function environmentHealthLabel(health: EnvironmentHealth): string {
  return ENVIRONMENT_HEALTH_LABELS[health];
}

export function releaseStatusLabel(status: ReleaseStatus): string {
  return RELEASE_STATUS_LABELS[status];
}

/** `a1b2c3d` for a full sha, unchanged for an ordinary version string. */
export function shortCommit(commit: string | null | undefined, length = 7): string | null {
  const value = commit?.trim();
  if (!value) return null;
  return /^[0-9a-f]{7,40}$/i.test(value) ? value.slice(0, length) : value;
}

export function environmentIsStale(
  checkedAt: string | null | undefined,
  now: number,
  staleAfterMs = ENVIRONMENT_STALE_AFTER_MS,
): boolean {
  if (!checkedAt) return false;
  const at = Date.parse(checkedAt);
  if (!Number.isFinite(at)) return true;
  return now - at > staleAfterMs;
}

/**
 * What a state line can honestly say: deployed identity first, health second.
 * Missing values are named, never guessed.
 */
export function environmentStateLine(state: EnvironmentStateView): string {
  const identity = shortCommit(state.commit) ?? state.version ?? "No deployed version";
  const health =
    state.source === "unknown"
      ? "state unknown"
      : environmentHealthLabel(state.health).toLowerCase();
  return `${identity} · ${health}`;
}

/**
 * A production candidate's identity, e.g. `a1b2c3d`, or the reason there is
 * none. The release dialog and the inventory use the same sentence.
 */
export function candidateLabel(candidate: ReleaseCandidateView): string {
  if (candidate.version && candidate.commit) return candidate.version;
  if (candidate.version) return candidate.version;
  return "No merged change is ready";
}

/** One line for a blocker, used by the native panel and by error messages. */
const RELEASE_STEP_KIND_LABELS: Record<ReleaseStepKind, string> = { status: "Status", check: "Check", step: "Step" };
const RELEASE_STEP_STATE_LABELS: Record<ReleaseStepState, string> = {
  passed: "Passed",
  failed: "Failed",
  skipped: "Skipped",
  info: "Noted",
};

/** One line for an entry of a release's record: `Check · Tests: Passed — 212 passed`. */
export function releaseStepLine(step: ReleaseStep): string {
  const head = `${RELEASE_STEP_KIND_LABELS[step.kind]} · ${step.name}: ${RELEASE_STEP_STATE_LABELS[step.state]}`;
  const detail = step.detail?.trim();
  return detail ? `${head} — ${detail}` : head;
}

export function environmentBlockerLine(blocker: EnvironmentBlocker): string {
  return `${blocker.label}: ${blocker.detail}`;
}

/** The short sentence under an environment's name. */
export function environmentSummary(environment: EnvironmentView): string {
  if (environment.state.source === "unknown") {
    return `${environmentKindLabel(environment.kind)} · state unknown`;
  }
  if (environment.state.stale) {
    return `${environmentKindLabel(environment.kind)} · ${environmentStateLine(environment.state)} · stale`;
  }
  return `${environmentKindLabel(environment.kind)} · ${environmentStateLine(environment.state)}`;
}

/**
 * The confirmation a release needs before the server will send it.
 *
 * The client sends both names back exactly as they were shown. Comparing them
 * on the server is what makes "confirmation" mean the same environment and
 * version the user saw, not merely that some dialog was dismissed.
 */
export interface ReleaseConfirmationInput {
  environmentName: string;
  version: string;
  confirmEnvironment: string;
  confirmVersion: string;
  confirmed: boolean;
}

export function releaseConfirmationIssue(input: ReleaseConfirmationInput): string | null {
  if (!input.confirmed) return "Confirm the release before sending it.";
  if (input.confirmEnvironment.trim() !== input.environmentName) {
    return `Type the environment name exactly (${input.environmentName}) to confirm.`;
  }
  if (input.confirmVersion.trim() !== input.version) {
    return `Type the version exactly (${input.version}) to confirm.`;
  }
  return null;
}

/**
 * Whether a release attempt may proceed. Blockers are returned in a stable
 * order so a snapshot test can compare them without sorting.
 */
export function releaseBlocked(blockers: EnvironmentBlocker[]): boolean {
  return blockers.length > 0;
}

/** Newest first, then by id so two releases in one millisecond stay stable. */
export function sortReleases<T extends { createdAt: string; id: string }>(releases: T[]): T[] {
  return [...releases].sort((a, b) =>
    b.createdAt === a.createdAt
      ? a.id.localeCompare(b.id)
      : b.createdAt.localeCompare(a.createdAt),
  );
}
