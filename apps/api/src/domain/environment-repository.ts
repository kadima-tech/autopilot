import type { EnvironmentReleaseFlow } from "@autopilot/contracts";
import type { Db } from "../db";
import type { CiRun } from "./providers/ci";
import { providerForRemote, parseRepoSlug } from "./providers";
import type { DeploymentRecord, DeploymentSource } from "./providers/deployments";
import { detectEnvironments, tagMatches, type DetectedEnvironment } from "./environment-detection";
import type { EnvironmentObservation, EnvironmentProvider, EnvironmentRecord } from "./environments";

type Row = Record<string, any>;

/** The repository an environment is read from. */
export interface EnvironmentRepository {
  id: string;
  name: string;
  remoteUrl: string | null;
  defaultBranch: string;
  provider: string | null;
}

/** The id the repository-backed state provider registers under. */
export const REPOSITORY_ENVIRONMENT_PROVIDER = "repository";

/** A reading is reused this long, so opening the tab twice does not read the forge twice. */
const READ_TTL_MS = 60_000;
/** A forge that does not answer in this long leaves the last reading in place. */
const READ_TIMEOUT_MS = 12_000;

export function withTimeout<T>(work: Promise<T>, ms = READ_TIMEOUT_MS): Promise<T> {
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("The forge did not answer in time.")), ms);
    work.then(
      (value) => {
        clearTimeout(timer);
        resolve(value);
      },
      (err) => {
        clearTimeout(timer);
        reject(err);
      },
    );
  });
}

function repository(row: Row): EnvironmentRepository {
  return {
    id: String(row.id),
    name: String(row.name),
    remoteUrl: row.remote_url ? String(row.remote_url) : null,
    defaultBranch: String(row.default_branch ?? "main") || "main",
    provider: row.provider ? String(row.provider) : null,
  };
}

/** The tag a deployment's ref names, when it names one rather than a branch or a sha. */
function versionOf(ref: string): string | null {
  return /^v?\d+\.\d+/.test(ref) ? ref : null;
}

/**
 * Reads environments and their deployed state from a project's repositories,
 * through whatever forge hosts them. A repository whose forge records no
 * deployments simply detects nothing.
 */
export class RepositoryEnvironments {
  private readings = new Map<string, { at: number; value: EnvironmentObservation | null }>();

  constructor(
    private db: Db,
    private now: () => number = Date.now,
  ) {}

  async repositories(projectId: string): Promise<EnvironmentRepository[]> {
    const rows = await this.db.rows<Row>(
      `select * from repos where project_id = $1 order by sort_order asc, created_at asc`,
      [projectId],
    );
    return rows.map(repository);
  }

  private async source(repo: EnvironmentRepository) {
    if (!repo.remoteUrl) return null;
    const slug = parseRepoSlug(repo.remoteUrl);
    if (!slug) return null;
    const forge = await providerForRemote(repo.remoteUrl, repo.provider);
    return forge.deployments ? { forge, source: forge.deployments, slug } : null;
  }

  /** What detection finds for one repository; empty when its forge cannot say. Throws when the forge fails. */
  async detect(repo: EnvironmentRepository): Promise<DetectedEnvironment[]> {
    const found = await this.source(repo);
    if (!found) return [];
    const signals = await withTimeout(found.source.signals(found.slug, repo.defaultBranch));
    return detectEnvironments(signals);
  }

  /** The state provider the environment service reads configured and detected environments through. */
  provider(): EnvironmentProvider {
    return {
      id: REPOSITORY_ENVIRONMENT_PROVIDER,
      observe: (record) => this.observe(record),
    };
  }

  async observe(record: EnvironmentRecord): Promise<EnvironmentObservation | null> {
    const flow = record.releaseFlow;
    if (!flow || !record.repositoryId) return null;
    const key = `${record.id}:${JSON.stringify(flow)}`;
    const cached = this.readings.get(key);
    if (cached && this.now() - cached.at < READ_TTL_MS) return cached.value;
    const row = await this.db.one<Row>(`select * from repos where id = $1`, [record.repositoryId]);
    if (!row) return null;
    const repo = repository(row);
    const found = await this.source(repo);
    if (!found) return null;
    const value = await withTimeout(this.read(found.forge.ci, found.source, found.slug, repo, flow));
    this.readings.set(key, { at: this.now(), value });
    return value;
  }

  private async read(
    ci: { runs(target: string, branch: string, change: number | null): Promise<CiRun[]> } | undefined,
    source: DeploymentSource,
    slug: string,
    repo: EnvironmentRepository,
    flow: EnvironmentReleaseFlow,
  ): Promise<EnvironmentObservation | null> {
    const checkedAt = new Date(this.now()).toISOString();
    switch (flow.readFrom) {
      case "deployment": {
        const records = await source.deployments(slug, flow.deployment);
        return fromDeployments(records, checkedAt);
      }
      case "workflow": {
        if (!ci || !flow.workflow) return null;
        const wanted = flow.workflow.toLowerCase();
        const runs = (await ci.runs(slug, flow.branch ?? repo.defaultBranch, null)).filter(
          (run) => run.name.toLowerCase() === wanted || run.name.toLowerCase().replace(/\.ya?ml$/, "") === wanted.replace(/\.ya?ml$/, ""),
        );
        return fromRuns(runs, checkedAt);
      }
      case "tag": {
        const tags = (await source.tags(slug)).filter((tag) => tagMatches(flow.tag, tag.name));
        const latest = tags[0];
        if (!latest) return null;
        return {
          health: "unknown",
          version: latest.name,
          commit: latest.sha,
          deployedAt: latest.date,
          checkedAt,
          detail: `Read from the newest release tag ${latest.name}. A tag does not say whether the deploy it triggered succeeded.`,
        };
      }
      case "branch": {
        const branch = flow.branch ?? repo.defaultBranch;
        const head = await source.branchHead(slug, branch);
        if (!head) return null;
        return {
          health: "unknown",
          version: null,
          commit: head.sha,
          deployedAt: head.date,
          checkedAt,
          detail: `Read from the head of ${branch}. A branch head does not say whether it was deployed.`,
        };
      }
    }
  }
}

/** The deployed identity and health from deployment records, newest first. */
export function fromDeployments(records: DeploymentRecord[], checkedAt: string): EnvironmentObservation | null {
  const live = records.find((record) => record.state === "success");
  const newest = records[0];
  if (!live) {
    return newest
      ? {
          health: newest.state === "failure" ? "down" : "unknown",
          checkedAt,
          detail:
            newest.state === "failure"
              ? "The only recorded deployment failed, so nothing is known to be live."
              : "A deployment is recorded but has not succeeded yet.",
        }
      : null;
  }
  const failed = newest?.state === "failure";
  return {
    health: failed ? "degraded" : "healthy",
    version: versionOf(live.ref),
    commit: live.sha,
    deployedAt: live.createdAt,
    checkedAt,
    detail: failed
      ? "The newest deployment failed; the previous successful one is still live."
      : newest?.state === "pending"
        ? "A newer deployment is in progress."
        : null,
  };
}

/** The deployed identity and health from workflow runs, newest first. */
export function fromRuns(runs: CiRun[], checkedAt: string): EnvironmentObservation | null {
  const finished = runs.filter((run) => run.status === "passed" || run.status === "failed");
  const live = finished.find((run) => run.status === "passed");
  const newest = finished[0];
  if (!live) {
    return newest
      ? { health: "down", checkedAt, detail: "The deploy workflow's runs have all failed, so nothing is known to be live." }
      : null;
  }
  const failed = newest?.status === "failed";
  return {
    health: failed ? "degraded" : "healthy",
    version: null,
    commit: live.sha,
    deployedAt: live.startedAt,
    checkedAt,
    detail: failed ? "The newest deploy run failed; the previous successful one is still live." : null,
  };
}
