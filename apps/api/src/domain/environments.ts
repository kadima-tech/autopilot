import type {
  EnvironmentBlocker,
  EnvironmentCandidateFeature,
  EnvironmentCheck,
  EnvironmentCheckState,
  EnvironmentFlag,
  EnvironmentHealth,
  EnvironmentKind,
  EnvironmentConfidence,
  EnvironmentDetection,
  EnvironmentLedger,
  EnvironmentReadFrom,
  EnvironmentReleaseFlow,
  EnvironmentReleaseFlowInput,
  EnvironmentRequirement,
  EnvironmentStateView,
  EnvironmentView,
  ReleaseCandidateView,
  ReleaseStatus,
  ReleaseView,
  ProjectTaskSummary,
} from "@autopilot/contracts";
import {
  ENVIRONMENT_STALE_AFTER_MS,
  environmentIsStale,
  releaseConfirmationIssue,
  shortCommit,
  sortReleases,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { newId } from "./ids";
import { parseJson } from "./project-integrations";
import { listProjectTaskViews } from "./project-tasks";
import { REPOSITORY_ENVIRONMENT_PROVIDER, type RepositoryEnvironments } from "./environment-repository";
import type { DetectedEnvironment } from "./environment-detection";

type Row = Record<string, any>;

/** How long detection waits before it reads a repository's forge again. */
const DETECTION_INTERVAL_MS = 10 * 60 * 1000;

/** The state one provider read reports. Missing fields are `null`, never a guess. */
export interface EnvironmentObservation {
  health?: EnvironmentHealth;
  version?: string | null;
  commit?: string | null;
  deployedAt?: string | null;
  checkedAt?: string | null;
  detail?: string | null;
  checks?: Array<{
    key: string;
    label: string;
    state: EnvironmentCheckState;
    detail?: string | null;
  }>;
  flags?: Array<{ key: string; label: string; enabled: boolean }>;
}

/**
 * The seam a state integration implements.
 *
 * There is deliberately no default provider: without one, the environment is
 * `unknown`, which is the honest answer. A provider owns the network call and
 * the mapping; this module owns freshness, persistence and blockers.
 */
export interface EnvironmentProvider {
  id: string;
  observe(environment: EnvironmentRecord): Promise<EnvironmentObservation | null>;
}

export type EnvironmentReleaseOutcome =
  | { ok: true; message?: string; observation?: EnvironmentObservation }
  | { ok: false; message: string };

/**
 * The seam a release integration implements.
 *
 * No deploy pipeline is invented here. The default executor refuses, and a
 * project that connects a real one gets the same guard, record and progress
 * around it. A refusal is recorded as a failed release and leaves the last
 * observation untouched.
 */
export interface EnvironmentReleaseExecutor {
  id: string;
  execute(input: {
    projectId: string;
    environment: EnvironmentRecord;
    version: string;
    commit: string | null;
    triggeredBy: string;
  }): Promise<EnvironmentReleaseOutcome>;
}

export const unconfiguredEnvironmentExecutor: EnvironmentReleaseExecutor = {
  id: "none",
  async execute() {
    return {
      ok: false,
      message:
        "No release provider is connected for this project, so nothing was sent. The previous deployment is still live.",
    };
  },
};

export interface EnvironmentServiceOptions {
  /** Detects environments in a project's repositories and reads their deployed state. */
  repositories?: RepositoryEnvironments;
  providers?: EnvironmentProvider[] | Record<string, EnvironmentProvider>;
  executor?: EnvironmentReleaseExecutor;
  now?: () => number;
}

export interface EnvironmentRecord {
  id: string;
  projectId: string;
  name: string;
  kind: EnvironmentKind;
  url: string | null;
  provider: string;
  protected: boolean;
  derived: boolean;
  repositoryId: string | null;
  repositoryName: string | null;
  releaseFlow: EnvironmentReleaseFlow | null;
  detection: EnvironmentDetection | null;
  sortOrder: number;
  requiredChecks: EnvironmentRequirement[];
  requiredFlags: EnvironmentRequirement[];
  createdAt: string;
  updatedAt: string;
}

export interface DeclareEnvironmentInput {
  projectId: string;
  environmentId?: string;
  name: string;
  kind: EnvironmentKind;
  url?: string;
  provider: string;
  protected?: boolean;
  repositoryId?: string | null;
  /** How the deployed version is read; null clears it, undefined keeps what is stored. */
  releaseFlow?: EnvironmentReleaseFlowInput | null;
  requiredChecks: EnvironmentRequirement[];
  requiredFlags: EnvironmentRequirement[];
}

export interface ReleaseEnvironmentInput {
  projectId: string;
  environmentId: string;
  version: string;
  commit?: string;
  confirm: true;
  confirmEnvironment: string;
  confirmVersion: string;
  actorId: string;
}

export type ReleaseEnvironmentResult =
  | { ok: true; release: ReleaseView }
  | { ok: false; error: string; release?: ReleaseView; blockers?: EnvironmentBlocker[] };

const ENVIRONMENT_STATUSES = new Set(["healthy", "degraded", "down", "unknown"]);
const CHECK_STATES = new Set(["passed", "failed", "pending", "unknown"]);
const ENVIRONMENT_KINDS = new Set(["production", "staging", "preview", "development", "custom"]);
const RELEASE_STATUSES = new Set(["blocked", "running", "succeeded", "failed"]);

function text(value: unknown, fallback = ""): string {
  return value == null ? fallback : String(value);
}

function optionalText(value: unknown): string | null {
  if (value == null) return null;
  const result = String(value).trim();
  return result ? result : null;
}

function kindOf(value: unknown): EnvironmentKind {
  const kind = text(value, "custom");
  return (ENVIRONMENT_KINDS.has(kind) ? kind : "custom") as EnvironmentKind;
}

function healthOf(value: unknown): EnvironmentHealth {
  const health = text(value, "unknown");
  return (ENVIRONMENT_STATUSES.has(health) ? health : "unknown") as EnvironmentHealth;
}

function checkStateOf(value: unknown): EnvironmentCheckState {
  const state = text(value, "unknown");
  return (CHECK_STATES.has(state) ? state : "unknown") as EnvironmentCheckState;
}

function releaseStatusOf(value: unknown): ReleaseStatus {
  const status = text(value, "blocked");
  return (RELEASE_STATUSES.has(status) ? status : "blocked") as ReleaseStatus;
}

const READ_FROM = new Set(["deployment", "workflow", "tag", "branch"]);
const CONFIDENCES = new Set(["high", "medium", "low"]);

/** A stored or submitted release flow, or null when it names no way to read state. */
export function releaseFlowOf(value: unknown): EnvironmentReleaseFlow | null {
  const data = typeof value === "string" ? parseJson(value) : value;
  if (!data || typeof data !== "object") return null;
  const row = data as Record<string, unknown>;
  const readFrom = text(row.readFrom);
  if (!READ_FROM.has(readFrom)) return null;
  return {
    readFrom: readFrom as EnvironmentReadFrom,
    branch: optionalText(row.branch),
    tag: optionalText(row.tag),
    workflow: optionalText(row.workflow),
    deployment: optionalText(row.deployment),
  };
}

/** Why a release flow cannot be read, or null when it names what its source needs. */
export function releaseFlowIssue(flow: EnvironmentReleaseFlow): string | null {
  if (flow.readFrom === "deployment" && !flow.deployment) {
    return "Name the deployment environment to read deployed state from.";
  }
  if (flow.readFrom === "workflow" && !flow.workflow) return "Name the CI workflow that deploys.";
  if (flow.readFrom === "tag" && !flow.tag) return "Give the tag or tag pattern that marks a release, for example v*.";
  if (flow.readFrom === "branch" && !flow.branch) return "Name the branch whose head is deployed.";
  return null;
}

function detectionOf(value: unknown): EnvironmentDetection | null {
  const data = typeof value === "string" ? parseJson(value) : value;
  if (!data || typeof data !== "object") return null;
  const row = data as Record<string, unknown>;
  const confidence = text(row.confidence);
  if (!CONFIDENCES.has(confidence)) return null;
  return {
    confidence: confidence as EnvironmentConfidence,
    source: text(row.source),
    evidence: Array.isArray(row.evidence) ? row.evidence.map((item) => text(item)).filter(Boolean) : [],
    detectedAt: toIso(row.detectedAt) ?? new Date(0).toISOString(),
  };
}

function requirements(value: unknown): EnvironmentRequirement[] {
  const rows = Array.isArray(value) ? value : parseJson(value);
  if (!Array.isArray(rows)) return [];
  const out: EnvironmentRequirement[] = [];
  const seen = new Set<string>();
  for (const row of rows) {
    const key = optionalText(row?.key);
    const label = optionalText(row?.label);
    if (!key || !label || seen.has(key)) continue;
    seen.add(key);
    out.push({ key, label });
  }
  return out;
}

function checks(value: unknown): EnvironmentCheck[] {
  const rows = Array.isArray(value) ? value : parseJson(value);
  if (!Array.isArray(rows)) return [];
  return rows.flatMap((row) => {
    const key = optionalText(row?.key);
    const label = optionalText(row?.label);
    if (!key || !label) return [];
    return [
      {
        key,
        label,
        state: checkStateOf(row?.state),
        detail: optionalText(row?.detail),
      },
    ];
  });
}

function flags(value: unknown): EnvironmentFlag[] {
  const rows = Array.isArray(value) ? value : parseJson(value);
  if (!Array.isArray(rows)) return [];
  return rows.flatMap((row) => {
    const key = optionalText(row?.key);
    const label = optionalText(row?.label);
    if (!key || !label) return [];
    return [{ key, label, enabled: row?.enabled === true }];
  });
}

function record(row: Row): EnvironmentRecord {
  return {
    id: text(row.id),
    projectId: text(row.project_id),
    name: text(row.name),
    kind: kindOf(row.kind),
    url: optionalText(row.url),
    provider: text(row.provider, "none") || "none",
    protected: row.protected === true,
    derived: row.derived === true,
    repositoryId: optionalText(row.repository_id),
    repositoryName: optionalText(row.repository_name),
    releaseFlow: releaseFlowOf(row.release_flow),
    detection: detectionOf(row.detection),
    sortOrder: Number(row.sort_order ?? 0),
    requiredChecks: requirements(row.required_checks),
    requiredFlags: requirements(row.required_flags),
    createdAt: toIso(row.created_at) ?? new Date(0).toISOString(),
    updatedAt: toIso(row.updated_at) ?? new Date(0).toISOString(),
  };
}

function unknownState(detail: string | null = null): EnvironmentStateView {
  return {
    health: "unknown",
    version: null,
    commit: null,
    deployedAt: null,
    checkedAt: null,
    source: "unknown",
    stale: false,
    detail,
    checks: [],
    flags: [],
  };
}

/**
 * The environment ledger for one project.
 *
 * Reads are allowed to seed a derived inventory; writes only happen through
 * {@link declare} and {@link release}. Every blocker is recomputed from what
 * is actually stored, so a stale or unknown reading can never be presented as
 * a green light.
 */
export class EnvironmentService {
  private providers = new Map<string, EnvironmentProvider>();
  private executor: EnvironmentReleaseExecutor;
  private now: () => number;
  private repositories: RepositoryEnvironments | null;
  /** When each repository was last read for environments, so a tab refresh is not a forge read. */
  private detectedAt = new Map<string, number>();

  constructor(
    private db: Db,
    options: EnvironmentServiceOptions = {},
  ) {
    const providers = options.providers ?? [];
    const entries = Array.isArray(providers)
      ? providers.map((provider) => [provider.id, provider] as const)
      : Object.entries(providers);
    for (const [id, provider] of entries) this.providers.set(id, provider);
    this.executor = options.executor ?? unconfiguredEnvironmentExecutor;
    this.now = options.now ?? Date.now;
    this.repositories = options.repositories ?? null;
    if (this.repositories) this.providers.set(REPOSITORY_ENVIRONMENT_PROVIDER, this.repositories.provider());
  }

  /** Test hook: a project's provider can be attached after construction. */
  attachProvider(provider: EnvironmentProvider): void {
    this.providers.set(provider.id, provider);
  }

  attachExecutor(executor: EnvironmentReleaseExecutor): void {
    this.executor = executor;
  }

  executorId(): string {
    return this.executor.id;
  }

  /**
   * The environments a project is supposed to have.
   *
   * An existing project gets a derived production and preview inventory on
   * first read, so the tab is never empty and the rows are stable enough to
   * declare checks against. The insert is idempotent under a race thanks to
   * the (project_id, name) unique index.
   */
  async ensureInventory(projectId: string): Promise<EnvironmentRecord[]> {
    const project = await this.db.one<Row>(`select id from projects where id = $1`, [projectId]);
    if (!project) return [];
    const existing = await this.rows(projectId);
    if (existing.length > 0) return existing;

    const derived: Array<{
      name: string;
      kind: EnvironmentKind;
      protected: boolean;
      sortOrder: number;
    }> = [
      { name: "Production", kind: "production", protected: true, sortOrder: 0 },
      { name: "Preview", kind: "preview", protected: false, sortOrder: 1 },
    ];
    for (const item of derived) {
      await this.db.rows(
        `insert into project_environments
           (id, project_id, name, kind, provider, protected, derived, sort_order)
         values ($1, $2, $3, $4, 'none', $5, true, $6)
         on conflict (project_id, name) do nothing`,
        [newId("env"), projectId, item.name, item.kind, item.protected, item.sortOrder],
      );
    }
    return this.rows(projectId);
  }

  private async rows(projectId: string): Promise<EnvironmentRecord[]> {
    const rows = await this.db.rows<Row>(
      `select e.*, r.name as repository_name
         from project_environments e
         left join repos r on r.id = e.repository_id
        where e.project_id = $1
        order by e.sort_order asc, e.created_at asc, e.name asc`,
      [projectId],
    );
    return rows.map(record);
  }

  async ledger(projectId: string): Promise<EnvironmentLedger> {
    await this.ensureInventory(projectId);
    await this.detectInventory(projectId);
    const records = await this.rows(projectId);
    const states = new Map<string, EnvironmentStateView>();
    for (const record of records) states.set(record.id, await this.stateFor(record));
    const productionRecord = records.find((record) => record.kind === "production") ?? null;
    const candidate = await this.candidate(
      projectId,
      productionRecord,
      productionRecord ? states.get(productionRecord.id) ?? null : null,
    );
    const tasks =
      candidate.features.length > 0
        ? await listProjectTaskViews(this.db, [projectId])
        : [];
    const taskById = new Map(tasks.map((task) => [task.id, task]));
    const releases = await this.releases(projectId);
    const running = releases.find((release) => release.status === "running") ?? null;

    const environments: EnvironmentView[] = [];
    for (const record of records) {
      const state = states.get(record.id) ?? unknownState();
      const blockers =
        record === productionRecord
          ? this.blockersFor(record, state, candidate, taskById, running)
          : [];
      environments.push({
        id: record.id,
        projectId: record.projectId,
        name: record.name,
        kind: record.kind,
        url: record.url,
        provider: record.provider,
        protected: record.protected,
        derived: record.derived,
        repositoryId: record.repositoryId,
        repositoryName: record.repositoryName,
        releaseFlow: record.releaseFlow,
        detection: record.detection,
        sortOrder: record.sortOrder,
        requiredChecks: record.requiredChecks,
        requiredFlags: record.requiredFlags,
        state,
        blockers,
        createdAt: record.createdAt,
        updatedAt: record.updatedAt,
      });
    }
    const production = environments.find((env) => env.id === productionRecord?.id) ?? null;
    return { projectId, environments, production, candidate, releases };
  }

  /**
   * Look in each of the project's repositories for the environments and release
   * flow its CI and commits describe, and record what is found. A manually
   * declared environment is never overwritten, and a forge that cannot answer
   * leaves the inventory as it was. `force` skips the per-repository wait.
   */
  async detectInventory(
    projectId: string,
    options: { force?: boolean } = {},
  ): Promise<{ detected: number; errors: string[] }> {
    const errors: string[] = [];
    if (!this.repositories) return { detected: 0, errors };
    const repos = (await this.repositories.repositories(projectId)).filter((repo) => repo.remoteUrl);
    let detected = 0;
    for (const repo of repos) {
      const last = this.detectedAt.get(repo.id) ?? 0;
      if (!options.force && this.now() - last < DETECTION_INTERVAL_MS) continue;
      this.detectedAt.set(repo.id, this.now());
      let found: DetectedEnvironment[];
      try {
        found = await this.repositories.detect(repo);
      } catch (err) {
        // Retry on the next read rather than waiting out the interval.
        this.detectedAt.delete(repo.id);
        errors.push(`${repo.name}: ${err instanceof Error ? err.message : String(err)}`);
        continue;
      }
      for (const item of found) {
        if (await this.recordDetection(projectId, repo, repos.length > 1, item)) detected += 1;
      }
    }
    return { detected, errors };
  }

  private async recordDetection(
    projectId: string,
    repo: { id: string; name: string },
    several: boolean,
    item: DetectedEnvironment,
  ): Promise<boolean> {
    const detection = JSON.stringify({
      confidence: item.confidence,
      source: item.source,
      evidence: item.evidence,
      detectedAt: new Date(this.now()).toISOString(),
    });
    const flow = JSON.stringify(item.flow);
    const own = await this.db.one<Row>(
      `select * from project_environments where project_id = $1 and repository_id = $2 and kind = $3
        order by sort_order asc limit 1`,
      [projectId, repo.id, item.kind],
    );
    if (own) {
      // Declared by hand: the user's word stands.
      if (own.detection == null && own.derived !== true) return false;
      await this.db.rows(
        `update project_environments
            set release_flow = $1::jsonb, detection = $2::jsonb, provider = $3,
                url = coalesce(url, $4), derived = false, updated_at = now()
          where id = $5`,
        [flow, detection, REPOSITORY_ENVIRONMENT_PROVIDER, item.url, own.id],
      );
      return true;
    }
    // The placeholder inventory row for this kind belongs to the first repository that detects it.
    const placeholder = await this.db.one<Row>(
      `select * from project_environments
        where project_id = $1 and kind = $2 and repository_id is null and derived = true
          and provider = 'none' and detection is null
        order by sort_order asc limit 1`,
      [projectId, item.kind],
    );
    const name = several ? `${item.name} · ${repo.name}` : item.name;
    if (placeholder) {
      await this.db.rows(
        `update project_environments
            set repository_id = $1, release_flow = $2::jsonb, detection = $3::jsonb, provider = $4,
                url = coalesce(url, $5), derived = false, name = $6, updated_at = now()
          where id = $7`,
        [repo.id, flow, detection, REPOSITORY_ENVIRONMENT_PROVIDER, item.url, name, placeholder.id],
      );
      return true;
    }
    const order = await this.db.one<Row>(
      `select coalesce(max(sort_order), -1) + 1 as next from project_environments where project_id = $1`,
      [projectId],
    );
    await this.db.rows(
      `insert into project_environments
         (id, project_id, name, kind, url, provider, protected, derived, repository_id,
          release_flow, detection, sort_order)
       values ($1, $2, $3, $4, $5, $6, $7, false, $8, $9::jsonb, $10::jsonb, $11)
       on conflict (project_id, name) do nothing`,
      [
        newId("env"),
        projectId,
        name,
        item.kind,
        item.url,
        REPOSITORY_ENVIRONMENT_PROVIDER,
        item.kind === "production",
        repo.id,
        flow,
        detection,
        Number(order?.next ?? 0),
      ],
    );
    return true;
  }

  private async stateFor(record: EnvironmentRecord): Promise<EnvironmentStateView> {
    const provider = this.providers.get(record.provider);
    const last = await this.db.one<Row>(
      `select * from environment_observations
        where environment_id = $1
        order by checked_at desc, created_at desc
        limit 1`,
      [record.id],
    );

    if (provider) {
      try {
        const observed = await provider.observe(record);
        if (observed) {
          const normalized = this.normalizeObservation(observed);
          await this.storeObservation(record.id, normalized);
          return this.stateFrom(normalized, "provider");
        }
      } catch {
        // A provider that cannot answer is not a healthy environment. Keep the
        // last reading if there is one and say why it is the last one.
        return last
          ? this.stateFrom(this.normalizeObservation(last), "last-known", {
              detail:
                optionalText(last.detail) ??
                `The ${record.provider} provider could not be reached. Showing the last reading.`,
            })
          : unknownState(`The ${record.provider} provider could not be reached.`);
      }
    }

    if (last) {
      return this.stateFrom(this.normalizeObservation(last), "last-known");
    }
    return unknownState(
      provider
        ? `The ${record.provider} provider has not reported this environment yet.`
        : "No state provider is connected for this environment.",
    );
  }

  private normalizeObservation(value: EnvironmentObservation | Row): EnvironmentObservation {
    const data = value as Partial<EnvironmentObservation> & Row;
    return {
      health: healthOf(data.health),
      version: optionalText(data.version),
      commit: optionalText(data.commit ?? data.commit_sha),
      deployedAt: toIso(data.deployedAt ?? data.deployed_at),
      checkedAt: toIso(data.checkedAt ?? data.checked_at) ?? new Date(this.now()).toISOString(),
      detail: optionalText(data.detail),
      checks: checks(data.checks),
      flags: flags(data.flags),
    };
  }

  private stateFrom(
    observation: EnvironmentObservation,
    source: "provider" | "last-known",
    options: { detail?: string | null } = {},
  ): EnvironmentStateView {
    const checkedAt = observation.checkedAt ?? null;
    return {
      health: healthOf(observation.health),
      version: observation.version ?? null,
      commit: observation.commit ?? null,
      deployedAt: observation.deployedAt ?? null,
      checkedAt,
      source,
      stale: environmentIsStale(checkedAt, this.now(), ENVIRONMENT_STALE_AFTER_MS),
      detail: options.detail ?? observation.detail ?? null,
      checks: checks(observation.checks),
      flags: flags(observation.flags),
    };
  }

  private async storeObservation(
    environmentId: string,
    observation: EnvironmentObservation,
  ): Promise<void> {
    await this.db.rows(
      `insert into environment_observations
         (id, environment_id, health, version, commit_sha, deployed_at, checks, flags, detail, checked_at)
       values ($1, $2, $3, $4, $5, $6, $7::jsonb, $8::jsonb, $9, $10)`,
      [
        newId("obs"),
        environmentId,
        healthOf(observation.health),
        observation.version ?? null,
        observation.commit ?? null,
        observation.deployedAt ?? null,
        JSON.stringify(checks(observation.checks)),
        JSON.stringify(flags(observation.flags)),
        observation.detail ?? null,
        observation.checkedAt ?? new Date(this.now()).toISOString(),
      ],
    );
  }

  private blockersFor(
    record: EnvironmentRecord,
    state: EnvironmentStateView,
    candidate: ReleaseCandidateView,
    taskById: Map<string, ProjectTaskSummary>,
    running: ReleaseView | null,
  ): EnvironmentBlocker[] {
    const blockers: EnvironmentBlocker[] = [];

    if (state.source === "unknown") {
      blockers.push({
        kind: "state",
        key: "unknown",
        label: "Deployment state is unknown",
        detail:
          state.detail ??
          "No provider has reported this environment. Connect one before releasing.",
      });
    } else if (state.stale) {
      blockers.push({
        kind: "state",
        key: "stale",
        label: "Deployment state is stale",
        detail: `Last checked ${state.checkedAt ?? "at an unknown time"}; a release needs a current reading.`,
      });
    }

    for (const required of record.requiredChecks) {
      const check = state.checks.find((entry) => entry.key === required.key);
      if (check?.state === "passed") continue;
      blockers.push({
        kind: "check",
        key: required.key,
        label: `Check ${required.label} has not passed`,
        detail: check
          ? check.detail ?? `Reported as ${check.state}.`
          : "The provider has not reported this check.",
      });
    }

    for (const required of record.requiredFlags) {
      const flag = state.flags.find((entry) => entry.key === required.key);
      if (flag?.enabled) continue;
      blockers.push({
        kind: "flag",
        key: required.key,
        label: `Feature flag ${required.label} is off`,
        detail: flag
          ? "Turn the flag on in the provider before releasing."
          : "The provider has not reported this flag.",
      });
    }

    if (!candidate.version || !candidate.commit) {
      blockers.push({
        kind: "candidate",
        key: "candidate",
        label: "No merged change is ready to release",
        detail: "Merge a change first; the production candidate is the newest unreleased merge.",
      });
    } else {
      for (const feature of candidate.features) {
        const task = taskById.get(feature.id);
        if (task?.designBlock) {
          const block = task.designBlock;
          blockers.push({
            kind: "dependent_feature",
            key: feature.id,
            label: `${feature.title} still depends on ${block.designTaskTitle ?? "its design"}`,
            detail: block.stage
              ? `The design is at ${block.stage} and has not been approved.`
              : "The design has not been approved.",
          });
        } else if ((task?.status ?? feature.status) !== "done") {
          blockers.push({
            kind: "dependent_feature",
            key: feature.id,
            label: `${feature.title} is not done`,
            detail: `The planning ticket is still ${task?.status ?? feature.status}, so the feature cannot ship independently.`,
          });
        }
      }
    }

    if (running) {
      blockers.push({
        kind: "release",
        key: running.id,
        label: "A release is already running",
        detail: `Started by ${running.triggeredBy}; wait for it to finish before releasing again.`,
      });
    }

    return blockers;
  }

  /**
   * The next production candidate: the newest merged change the production
   * environment does not have yet. What is deployed comes from the
   * environment's own reading when it has one, and from the last successful
   * release otherwise; merges, not a local branch guess, are the source. With
   * several applications, only the production application's merges count.
   */
  private async candidate(
    projectId: string,
    production: EnvironmentRecord | null,
    state: EnvironmentStateView | null,
  ): Promise<ReleaseCandidateView> {
    const none: ReleaseCandidateView = {
      version: null,
      commit: null,
      source: "unknown",
      detectedAt: null,
      features: [],
    };
    const merged = await this.mergedChanges(projectId, production?.repositoryId ?? null);
    if (merged.length === 0) return none;
    const successful = await this.db.one<Row>(
      `select finished_at, created_at from environment_releases
        where project_id = $1 and status = 'succeeded'
        order by finished_at desc nulls last, created_at desc
        limit 1`,
      [projectId],
    );
    const released = toIso(successful?.finished_at) ?? toIso(successful?.created_at);
    const deployed = state && state.source !== "unknown" ? state : null;
    const deployedCommit = deployed?.commit?.toLowerCase() ?? null;
    // A deployed commit that is one of our merges anchors exactly what production has; one that
    // is not (a direct push, a rollback target) can only be placed by when it was deployed.
    const anchor = deployedCommit
      ? merged.find((row) => {
          const commit = String(row.merge_commit_sha).toLowerCase();
          return commit.startsWith(deployedCommit) || deployedCommit.startsWith(commit);
        })
      : null;
    const deployedAt = anchor ? toIso(anchor.updated_at) : (deployed?.deployedAt ?? null);
    // The later of the two marks what production already has.
    const coveredAt = [released, deployedAt].filter((at): at is string => Boolean(at)).sort().pop() ?? null;
    const pending = merged.filter((row) => (coveredAt ? (toIso(row.updated_at) ?? "") > coveredAt : true));
    // Everything merged is already deployed: the deployed commit is the newest merge, or nothing is newer.
    if (pending.length === 0) return none;

    const head = pending[0];
    const commit = optionalText(head.merge_commit_sha) ?? optionalText(head.commit);
    const version = shortCommit(commit);
    const taskIds = Array.from(
      new Set(
        pending
          .map((row) => optionalText(row.project_task_id))
          .filter((id): id is string => Boolean(id)),
      ),
    );
    const tasks =
      taskIds.length > 0 ? await listProjectTaskViews(this.db, [projectId]) : [];
    const byId = new Map(tasks.map((task) => [task.id, task]));
    const features: EnvironmentCandidateFeature[] = taskIds.map((id) => {
      const task = byId.get(id);
      return {
        id,
        title: task?.title ?? `Task ${id}`,
        status: task?.status ?? "unknown",
      };
    });
    return {
      version: version ?? null,
      commit: commit ?? null,
      source: "repository",
      detectedAt: toIso(head.updated_at),
      features,
    };
  }

  private async mergedChanges(projectId: string, repositoryId: string | null): Promise<Row[]> {
    const rows = await this.db.rows<Row>(
      `select id, project_task_id, title, pr_status, updated_at
         from workstreams
        where project_id = $1 and pr_status is not null
          and ($2::text is null or repo_id is null or repo_id = $2)
        order by updated_at desc, id desc`,
      [projectId, repositoryId],
    );
    return rows.flatMap((row) => {
      const change = parseJson(row.pr_status);
      if (change?.merged !== true) return [];
      const commit = optionalText(change.mergeCommitSha);
      if (!commit) return [];
      return [{ ...row, merge_commit_sha: commit }];
    });
  }

  private async releases(projectId: string): Promise<ReleaseView[]> {
    const rows = await this.db.rows<Row>(
      `select r.*, e.name as environment_name
         from environment_releases r
         join project_environments e on e.id = r.environment_id
        where r.project_id = $1
        order by r.created_at desc, r.id desc
        limit 20`,
      [projectId],
    );
    return sortReleases(rows.map(mapRelease));
  }

  async declare(input: DeclareEnvironmentInput): Promise<
    { ok: true; environment: EnvironmentView } | { ok: false; error: string }
  > {
    const project = await this.db.one<Row>(`select id from projects where id = $1`, [input.projectId]);
    if (!project) return { ok: false, error: "Unknown project." };
    await this.ensureInventory(input.projectId);

    const existing = input.environmentId
      ? await this.db.one<Row>(
          `select * from project_environments where id = $1 and project_id = $2`,
          [input.environmentId, input.projectId],
        )
      : null;
    if (input.environmentId && !existing) {
      return { ok: false, error: "Unknown environment for this project." };
    }

    const kind = kindOf(input.kind);
    const protectedValue =
      input.protected ?? (existing ? existing.protected === true : kind === "production");
    const url = optionalText(input.url);
    const requiredChecks = requirements(input.requiredChecks);
    const requiredFlags = requirements(input.requiredFlags);

    // Manual configuration: an application and a way to read the deployed
    // version. A flow without a state provider is read through the repository.
    const repositoryId =
      input.repositoryId === undefined ? optionalText(existing?.repository_id) : optionalText(input.repositoryId);
    if (repositoryId) {
      const repo = await this.db.one<Row>(`select id from repos where id = $1 and project_id = $2`, [
        repositoryId,
        input.projectId,
      ]);
      if (!repo) return { ok: false, error: "Unknown application for this project." };
    }
    const flow =
      input.releaseFlow === undefined ? releaseFlowOf(existing?.release_flow) : releaseFlowOf(input.releaseFlow);
    if (flow && !repositoryId) {
      return { ok: false, error: "Choose the application whose repository the release flow reads from." };
    }
    const flowIssue = flow ? releaseFlowIssue(flow) : null;
    if (flowIssue) return { ok: false, error: flowIssue };
    const configured = input.releaseFlow !== undefined || input.repositoryId !== undefined;
    const provider =
      flow && (!input.provider.trim() || input.provider.trim() === "none")
        ? REPOSITORY_ENVIRONMENT_PROVIDER
        : input.provider.trim() || "none";
    const flowJson = flow ? JSON.stringify(flow) : null;

    try {
      if (existing) {
        await this.db.rows(
          `update project_environments
              set name = $1, kind = $2, url = $3, provider = $4, protected = $5,
                  required_checks = $6::jsonb, required_flags = $7::jsonb,
                  repository_id = $8, release_flow = $9::jsonb,
                  detection = case when $10 then null else detection end,
                  derived = case when $10 then false else derived end,
                  updated_at = now()
            where id = $11 and project_id = $12`,
          [
            input.name.trim(),
            kind,
            url,
            provider,
            protectedValue,
            JSON.stringify(requiredChecks),
            JSON.stringify(requiredFlags),
            repositoryId,
            flowJson,
            configured,
            existing.id,
            input.projectId,
          ],
        );
      } else {
        const order = await this.db.one<Row>(
          `select coalesce(max(sort_order), -1) + 1 as next from project_environments where project_id = $1`,
          [input.projectId],
        );
        await this.db.rows(
          `insert into project_environments
             (id, project_id, name, kind, url, provider, protected, derived,
              repository_id, release_flow, required_checks, required_flags, sort_order)
           values ($1, $2, $3, $4, $5, $6, $7, false, $8, $9::jsonb, $10::jsonb, $11::jsonb, $12)`,
          [
            newId("env"),
            input.projectId,
            input.name.trim(),
            kind,
            url,
            provider,
            protectedValue,
            repositoryId,
            flowJson,
            JSON.stringify(requiredChecks),
            JSON.stringify(requiredFlags),
            Number(order?.next ?? 0),
          ],
        );
      }
    } catch (err) {
      if (/duplicate key|unique/i.test(err instanceof Error ? err.message : String(err))) {
        return { ok: false, error: "An environment with this name already exists on this project." };
      }
      throw err;
    }

    const ledger = await this.ledger(input.projectId);
    const environment = input.environmentId
      ? ledger.environments.find((env) => env.id === existing?.id)
      : ledger.environments.find((env) => env.name === input.name.trim());
    if (!environment) return { ok: false, error: "The environment could not be read back." };
    return { ok: true, environment };
  }

  /**
   * Guard, record and execute one production release.
   *
   * Blockers are computed before the record is written. A blocked attempt is
   * still recorded, with its blockers, and never touches the last observation;
   * a failed executor does the same. Only a success writes a new reading.
   */
  async release(input: ReleaseEnvironmentInput): Promise<ReleaseEnvironmentResult> {
    const environmentRow = await this.db.one<Row>(
      `select * from project_environments where id = $1 and project_id = $2`,
      [input.environmentId, input.projectId],
    );
    if (!environmentRow) return { ok: false, error: "Unknown environment for this project." };
    const environment = record(environmentRow);
    if (environment.kind !== "production") {
      return { ok: false, error: "Only a production environment can be released from this surface." };
    }

    const ledger = await this.ledger(input.projectId);
    const view = ledger.environments.find((env) => env.id === environment.id);
    if (!view) return { ok: false, error: "The environment could not be read back." };

    if (!ledger.candidate.version || !ledger.candidate.commit) {
      return {
        ok: false,
        error: "There is no merged production candidate to release yet.",
        blockers: view.blockers,
      };
    }
    if (ledger.candidate.version !== input.version) {
      return {
        ok: false,
        error: `The production candidate changed to ${ledger.candidate.version}; review it again before releasing.`,
        blockers: view.blockers,
      };
    }
    if (input.commit && ledger.candidate.commit !== input.commit) {
      return {
        ok: false,
        error: "The production candidate's commit changed; review it again before releasing.",
        blockers: view.blockers,
      };
    }

    const confirmation = releaseConfirmationIssue({
      environmentName: environment.name,
      version: ledger.candidate.version,
      confirmEnvironment: input.confirmEnvironment,
      confirmVersion: input.confirmVersion,
      confirmed: input.confirm,
    });
    if (confirmation) return { ok: false, error: confirmation };

    const confirmationText = `${input.confirmEnvironment} / ${input.confirmVersion}`;
    if (view.blockers.length > 0) {
      const message = `Release blocked: ${view.blockers.map((blocker) => blocker.label).join("; ")}.`;
      const release = await this.insertRelease({
        projectId: input.projectId,
        environmentId: environment.id,
        version: ledger.candidate.version,
        commit: ledger.candidate.commit,
        status: "blocked",
        triggeredBy: input.actorId,
        confirmation: confirmationText,
        message,
        blockers: view.blockers,
      });
      return { ok: false, error: message, release, blockers: view.blockers };
    }

    const running = await this.insertRelease({
      projectId: input.projectId,
      environmentId: environment.id,
      version: ledger.candidate.version,
      commit: ledger.candidate.commit,
      status: "running",
      triggeredBy: input.actorId,
      confirmation: confirmationText,
      message: "",
      blockers: [],
    });

    let outcome: EnvironmentReleaseOutcome;
    try {
      outcome = await this.executor.execute({
        projectId: input.projectId,
        environment,
        version: ledger.candidate.version,
        commit: ledger.candidate.commit,
        triggeredBy: input.actorId,
      });
    } catch (err) {
      outcome = {
        ok: false,
        message: err instanceof Error ? err.message : String(err),
      };
    }

    if (outcome.ok) {
      const message =
        optionalText(outcome.message) ??
        `Released ${ledger.candidate.version} to ${environment.name}.`;
      await this.finishRelease(running.id, "succeeded", message);
      await this.storeObservation(environment.id, {
        ...outcome.observation,
        health: outcome.observation?.health ?? "unknown",
        version: outcome.observation?.version ?? ledger.candidate.version,
        commit: outcome.observation?.commit ?? ledger.candidate.commit,
        deployedAt: outcome.observation?.deployedAt ?? new Date(this.now()).toISOString(),
        checkedAt: outcome.observation?.checkedAt ?? new Date(this.now()).toISOString(),
        detail:
          optionalText(outcome.observation?.detail) ??
          "The release succeeded; health has not been reported yet.",
      });
      const release = await this.releaseById(running.id);
      return release ? { ok: true, release } : { ok: false, error: message };
    }

    const failure = optionalText(outcome.message) ?? "The release provider refused the release.";
    await this.finishRelease(running.id, "failed", failure);
    const release = await this.releaseById(running.id);
    return {
      ok: false,
      error: failure,
      ...(release ? { release } : {}),
    };
  }

  private async insertRelease(input: {
    projectId: string;
    environmentId: string;
    version: string;
    commit: string | null;
    status: ReleaseStatus;
    triggeredBy: string;
    confirmation: string;
    message: string;
    blockers: EnvironmentBlocker[];
  }): Promise<ReleaseView> {
    const id = newId("rel");
    const now = new Date(this.now()).toISOString();
    await this.db.rows(
      `insert into environment_releases
         (id, project_id, environment_id, version, commit_sha, status, triggered_by,
          confirmation, message, blockers, created_at, started_at, finished_at)
       values ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10::jsonb, $11, $12, $13)`,
      [
        id,
        input.projectId,
        input.environmentId,
        input.version,
        input.commit,
        input.status,
        input.triggeredBy,
        input.confirmation,
        input.message,
        JSON.stringify(input.blockers),
        now,
        input.status === "running" || input.status === "succeeded" ? now : null,
        input.status === "blocked" ? now : null,
      ],
    );
    const release = await this.releaseById(id);
    if (!release) throw new Error("The release record could not be read back.");
    return release;
  }

  private async finishRelease(
    id: string,
    status: "succeeded" | "failed",
    message: string,
  ): Promise<void> {
    await this.db.rows(
      `update environment_releases
          set status = $1, message = $2, finished_at = $3
        where id = $4`,
      [status, message, new Date(this.now()).toISOString(), id],
    );
  }

  private async releaseById(id: string): Promise<ReleaseView | null> {
    const row = await this.db.one<Row>(
      `select r.*, e.name as environment_name
         from environment_releases r
         join project_environments e on e.id = r.environment_id
        where r.id = $1`,
      [id],
    );
    return row ? mapRelease(row) : null;
  }
}

function mapRelease(row: Row): ReleaseView {
  return {
    id: text(row.id),
    environmentId: text(row.environment_id),
    environmentName: text(row.environment_name),
    version: text(row.version),
    commit: optionalText(row.commit_sha),
    status: releaseStatusOf(row.status),
    triggeredBy: text(row.triggered_by),
    message: text(row.message),
    blockers: Array.isArray(parseJson(row.blockers)) ? (parseJson(row.blockers) as EnvironmentBlocker[]) : [],
    createdAt: toIso(row.created_at) ?? new Date(0).toISOString(),
    finishedAt: toIso(row.finished_at),
  };
}
