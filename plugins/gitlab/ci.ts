import {
  CiError,
  ciFailureForStatus,
  rollupStatus,
  type CiCheck,
  type CiCheckStatus,
  type CiScope,
  type CiSource,
} from "../../apps/api/src/domain/providers/ci";

const OPEN_CHANGES = 10;

interface Job {
  id?: number;
  name?: string;
  stage?: string;
  status?: string;
  started_at?: string | null;
  duration?: number | null;
  web_url?: string | null;
}

/** A GitLab job or pipeline status as a check status. */
export function gitlabCheckStatus(status: string | undefined): CiCheckStatus {
  switch (status) {
    case "success":
      return "passed";
    case "running":
      return "running";
    case "failed":
      return "failed";
    case "canceled":
    case "canceling":
      return "cancelled";
    case "skipped":
    case "manual":
      return "skipped";
    default:
      return "pending";
  }
}

export function gitlabCheck(job: Job, now = Date.now()): CiCheck {
  const status = gitlabCheckStatus(job.status);
  const startedAt = job.started_at ?? null;
  const live = status === "running" && startedAt ? Math.max(0, Math.round((now - Date.parse(startedAt)) / 1000)) : null;
  return {
    name: job.stage && job.name ? `${job.stage} / ${job.name}` : String(job.name ?? "job"),
    status,
    startedAt,
    durationSeconds: live ?? (job.duration == null ? null : Math.round(job.duration)),
    runId: job.id ? String(job.id) : null,
    url: job.web_url ?? null,
  };
}

/** GitLab CI pipelines, read with the token the provider already holds. */
export function gitlabCi(baseUrl: () => string, token: () => Promise<string | null>): CiSource {
  const get = async (path: string): Promise<Response> => {
    const credential = await token();
    if (!credential) throw new CiError("no_connection", "GitLab is not connected. Connect it in Provider connections.");
    return fetch(`${baseUrl()}/api/v4${path}`, { headers: { "private-token": credential } }).catch((err: unknown) => {
      throw new CiError("refused", `GitLab could not be reached: ${err instanceof Error ? err.message : String(err)}`);
    });
  };
  const json = async <T>(path: string): Promise<T> => {
    const res = await get(path);
    if (!res.ok) {
      const failure = ciFailureForStatus(res.status);
      throw new CiError(
        failure,
        failure === "no_connection"
          ? "GitLab rejected the connection. Reconnect it in Provider connections."
          : failure === "denied"
            ? "GitLab did not allow reading pipelines for this project."
            : `GitLab answered HTTP ${res.status}.`,
      );
    }
    return (await res.json()) as T;
  };

  const scopeFor = async (project: string, pipeline: { id: number; sha: string } | undefined, base: Omit<CiScope, "sha" | "status" | "checks">, sha: string): Promise<CiScope> => {
    if (!pipeline) return { ...base, sha, status: "skipped", checks: [] };
    const jobs = await json<Job[]>(`/projects/${project}/pipelines/${pipeline.id}/jobs?per_page=100`);
    const checks = jobs.map((job) => gitlabCheck(job));
    return { ...base, sha: pipeline.sha || sha, status: rollupStatus(checks), checks };
  };

  return {
    defaultTarget: (slug) => slug,
    async snapshot(target, defaultBranch) {
      const project = encodeURIComponent(target);
      const scopes: CiScope[] = [];
      const denied: string[] = [];
      const latest = await json<Array<{ id: number; sha: string }>>(
        `/projects/${project}/pipelines?ref=${encodeURIComponent(defaultBranch)}&per_page=1`,
      );
      scopes.push(await scopeFor(project, latest[0], { kind: "default", branch: defaultBranch }, latest[0]?.sha ?? ""));
      const requests = await json<Array<{ iid: number; title: string; sha: string; source_branch: string }>>(
        `/projects/${project}/merge_requests?state=opened&per_page=${OPEN_CHANGES}`,
      );
      for (const request of requests) {
        try {
          const pipelines = await json<Array<{ id: number; sha: string }>>(
            `/projects/${project}/merge_requests/${request.iid}/pipelines?per_page=1`,
          );
          scopes.push(
            await scopeFor(project, pipelines[0], { kind: "change", number: request.iid, reference: `MR !${request.iid}`, title: request.title, branch: request.source_branch }, request.sha),
          );
        } catch (err) {
          if (!(err instanceof CiError) || err.failure !== "denied") throw err;
          denied.push(`MR !${request.iid}`);
        }
      }
      return { scopes, denied };
    },
    async logs(target, runId) {
      const project = encodeURIComponent(target);
      const job = encodeURIComponent(runId);
      const res = await get(`/projects/${project}/jobs/${job}/trace`);
      if (res.status === 403 || res.status === 404) {
        throw new CiError("logs_denied", "Run logs need additional permission or are no longer kept.");
      }
      if (!res.ok) throw new CiError(ciFailureForStatus(res.status), `GitLab answered HTTP ${res.status}.`);
      const meta = await json<Job>(`/projects/${project}/jobs/${job}`).catch(() => null);
      return { text: await res.text(), url: meta?.web_url ?? null };
    },
  };
}
