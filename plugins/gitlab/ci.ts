import {
  BRANCH_RUNS,
  CiError,
  ciFailureForStatus,
  COMMIT_RUNS_PAGE,
  logStateForStatus,
  mergeRuns,
  readAllPages,
  rollupStatus,
  RUN_LOG_JOBS,
  runSeconds,
  type CiCheck,
  type CiCheckStatus,
  type CiJob,
  type CiRun,
  type CiSource,
} from "../../apps/plugin-host/src/domain/providers/ci";

interface Job {
  id?: number;
  name?: string;
  stage?: string;
  status?: string;
  started_at?: string | null;
  duration?: number | null;
  web_url?: string | null;
  finished_at?: string | null;
  erased_at?: string | null;
}

interface Pipeline {
  id?: number;
  iid?: number | null;
  name?: string | null;
  sha?: string;
  status?: string;
  source?: string;
  created_at?: string | null;
  started_at?: string | null;
  updated_at?: string | null;
  finished_at?: string | null;
  duration?: number | null;
  web_url?: string | null;
}

function jobName(job: Job): string {
  return job.stage && job.name ? `${job.stage} / ${job.name}` : String(job.name ?? "job");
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

/** A conclusion worth naming beside the status; GitLab's statuses are already the words it shows. */
function conclusionWord(status: string | undefined): string | null {
  return status && ["failed", "canceled", "skipped", "manual"].includes(status) ? status : null;
}

export function gitlabRun(pipeline: Pipeline, now = Date.now()): CiRun {
  const status = gitlabCheckStatus(pipeline.status);
  const startedAt = pipeline.started_at ?? pipeline.created_at ?? null;
  const took = pipeline.duration == null ? null : Math.round(pipeline.duration);
  return {
    id: String(pipeline.id ?? ""),
    name: pipeline.name || "Pipeline",
    number: pipeline.iid ?? pipeline.id ?? null,
    sha: String(pipeline.sha ?? ""),
    status,
    conclusion: conclusionWord(pipeline.status),
    startedAt,
    durationSeconds: status === "running" ? runSeconds(status, startedAt, null, now) : (took ?? runSeconds(status, startedAt, pipeline.finished_at ?? pipeline.updated_at, now)),
    url: pipeline.web_url ?? null,
    trigger: pipeline.source === "merge_request_event" ? "change" : "branch",
  };
}

export function gitlabCheck(job: Job, now = Date.now()): CiCheck {
  const status = gitlabCheckStatus(job.status);
  const startedAt = job.started_at ?? null;
  return {
    name: jobName(job),
    status,
    startedAt,
    durationSeconds: status === "running" ? runSeconds(status, startedAt, null, now) : job.duration == null ? null : Math.round(job.duration),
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

  /** A job's trace; one that cannot be read says why instead of failing the run. */
  const jobLog = async (project: string, job: Job): Promise<Pick<CiJob, "log" | "logState">> => {
    if (job.erased_at) return { log: null, logState: "expired" };
    const res = await get(`/projects/${project}/jobs/${encodeURIComponent(String(job.id))}/trace`);
    if (!res.ok) return { log: null, logState: logStateForStatus(res.status) };
    return { log: await res.text(), logState: "ok" };
  };

  return {
    defaultTarget: (slug) => slug,
    async head(target, defaultBranch) {
      const project = encodeURIComponent(target);
      const latest = await json<Pipeline[]>(`/projects/${project}/pipelines?ref=${encodeURIComponent(defaultBranch)}&per_page=1`);
      const pipeline = latest[0];
      if (!pipeline?.id) return { branch: defaultBranch, sha: "", status: "skipped", checks: [] };
      const jobs = await json<Job[]>(`/projects/${project}/pipelines/${pipeline.id}/jobs?per_page=100`);
      const checks = jobs.map((job) => gitlabCheck(job));
      return { branch: defaultBranch, sha: String(pipeline.sha ?? ""), status: rollupStatus(checks), checks };
    },
    // A merge request's own pipelines run on its merge ref, not the branch, so they are read beside the branch's.
    async runs(target, branch, change) {
      const project = encodeURIComponent(target);
      const reads = [json<Pipeline[]>(`/projects/${project}/pipelines?ref=${encodeURIComponent(branch)}&per_page=${BRANCH_RUNS}`)];
      if (change != null) reads.push(json<Pipeline[]>(`/projects/${project}/merge_requests/${change}/pipelines?per_page=${BRANCH_RUNS}`));
      return mergeRuns(
        (await Promise.all(reads)).map((pipelines) => pipelines.map((pipeline) => gitlabRun(pipeline))),
        BRANCH_RUNS,
      );
    },
    // Filtered by commit, not ref: a pipeline is found whichever branch or merge request ran it.
    async commitRuns(target, sha) {
      const project = encodeURIComponent(target);
      const pipelines = await readAllPages(async (page) => ({
        items: await json<Pipeline[]>(`/projects/${project}/pipelines?sha=${encodeURIComponent(sha)}&per_page=${COMMIT_RUNS_PAGE}&page=${page}`),
        total: null,
      }));
      return pipelines.map((pipeline) => gitlabRun(pipeline));
    },
    async run(target, runId) {
      const project = encodeURIComponent(target);
      const id = encodeURIComponent(runId);
      const run = gitlabRun(await json<Pipeline>(`/projects/${project}/pipelines/${id}`));
      const list = await json<Job[]>(`/projects/${project}/pipelines/${id}/jobs?per_page=100`);
      const jobs = await Promise.all(
        list.map(async (job, ix): Promise<CiJob> => {
          const log = ix < RUN_LOG_JOBS ? await jobLog(project, job) : { log: null, logState: "missing" as const };
          return {
            id: String(job.id ?? ix),
            name: jobName(job),
            status: gitlabCheckStatus(job.status),
            conclusion: conclusionWord(job.status),
            startedAt: job.started_at ?? null,
            completedAt: job.finished_at ?? null,
            url: job.web_url ?? null,
            // GitLab has no steps inside a job: the job is the step.
            steps: [],
            ...log,
          };
        }),
      );
      return { run, jobs };
    },
  };
}
