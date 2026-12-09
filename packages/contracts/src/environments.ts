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

export const EnvironmentKind = z.enum([
  "production",
  "staging",
  "preview",
  "development",
  "custom",
]);
export type EnvironmentKind = z.infer<typeof EnvironmentKind>;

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

/** `a1b2c3d` for a full sha, unchanged for an ordinary version string. */
export function shortCommit(commit: string | null | undefined, length = 7): string | null {
  const value = commit?.trim();
  if (!value) return null;
  return /^[0-9a-f]{7,40}$/i.test(value) ? value.slice(0, length) : value;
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
