import {
  BRANCH_RUNS,
  CiError,
  ciFailureForStatus,
  logStateForStatus,
  rollupStatus,
  RUN_LOG_JOBS,
  runSeconds,
  type CiCheck,
  type CiCheckStatus,
  type CiJob,
  type CiRun,
  type CiSource,
} from "../../apps/api/src/domain/providers/ci";

const API = "https://api.github.com";
/** Events whose runs belong to the branch's pull request rather than a push to it. */
const CHANGE_EVENTS = new Set(["pull_request", "pull_request_target", "pull_request_review"]);

interface CheckRun {
  id?: number;
  name?: string;
  status?: string;
  conclusion?: string | null;
  started_at?: string | null;
  completed_at?: string | null;
  html_url?: string | null;
}

/** A check run's state: GitHub splits it into a status and, once complete, a conclusion. */
export function githubCheckStatus(status: string | undefined, conclusion: string | null | undefined): CiCheckStatus {
  if (status === "in_progress") return "running";
  if (status && status !== "completed") return "pending";
  switch (conclusion) {
    case "success":
      return "passed";
    case "neutral":
    case "skipped":
      return "skipped";
    case "cancelled":
      return "cancelled";
    case "stale":
      return "pending";
    default:
      return "failed";
  }
}

interface WorkflowRun {
  id?: number;
  name?: string | null;
  display_title?: string | null;
  run_number?: number | null;
  head_sha?: string;
  status?: string;
  conclusion?: string | null;
  event?: string;
  run_started_at?: string | null;
  created_at?: string | null;
  updated_at?: string | null;
  html_url?: string | null;
}

interface WorkflowStep {
  name?: string;
  status?: string;
  conclusion?: string | null;
  started_at?: string | null;
  completed_at?: string | null;
}

interface PullRequest {
  head?: { ref?: string | null; sha?: string | null } | null;
}

interface WorkflowJob extends CheckRun {
  steps?: WorkflowStep[];
}

/** A conclusion worth naming beside the status: anything but plain success while the run is done. */
function conclusionWord(status: string | undefined, conclusion: string | null | undefined): string | null {
  return status === "completed" && conclusion && conclusion !== "success" ? conclusion : null;
}

export function githubRun(run: WorkflowRun, now = Date.now()): CiRun {
  const status = githubCheckStatus(run.status, run.conclusion);
  const startedAt = run.run_started_at ?? run.created_at ?? null;
  return {
    id: String(run.id ?? ""),
    name: String(run.name || run.display_title || "Workflow"),
    number: run.run_number ?? null,
    sha: String(run.head_sha ?? ""),
    status,
    conclusion: conclusionWord(run.status, run.conclusion),
    startedAt,
    durationSeconds: runSeconds(status, startedAt, run.updated_at, now),
    url: run.html_url ?? null,
    trigger: CHANGE_EVENTS.has(String(run.event ?? "")) ? "change" : "branch",
  };
}

export function githubCheck(run: CheckRun, now = Date.now()): CiCheck {
  const status = githubCheckStatus(run.status, run.conclusion);
  const startedAt = run.started_at ?? null;
  return {
    name: String(run.name ?? "check"),
    status,
    startedAt,
    durationSeconds: runSeconds(status, startedAt, run.completed_at, now),
    runId: run.id ? String(run.id) : null,
    url: run.html_url ?? null,
  };
}

/** GitHub Actions and other check suites, read from a token the provider already holds. */
export function githubCi(token: () => Promise<string | null>): CiSource {
  const get = async (path: string, accept = "application/vnd.github+json"): Promise<Response> => {
    const credential = await token();
    if (!credential) throw new CiError("no_connection", "GitHub is not connected. Connect it in Provider connections.");
    const res = await fetch(`${API}${path}`, {
      headers: { authorization: `Bearer ${credential}`, accept, "user-agent": "autopilot" },
    }).catch((err: unknown) => {
      throw new CiError("refused", `GitHub could not be reached: ${err instanceof Error ? err.message : String(err)}`);
    });
    return res;
  };
  const json = async <T>(path: string): Promise<T> => {
    const res = await get(path);
    if (!res.ok) {
      const failure = ciFailureForStatus(res.status);
      throw new CiError(
        failure,
        failure === "no_connection"
          ? "GitHub rejected the connection. Reconnect it in Provider connections."
          : failure === "denied"
            ? "GitHub did not allow reading checks for this repository."
            : `GitHub answered HTTP ${res.status}.`,
      );
    }
    return (await res.json()) as T;
  };

  /** A job's log; one that cannot be read says why instead of failing the run. */
  const jobLog = async (target: string, job: WorkflowJob): Promise<Pick<CiJob, "log" | "logState">> => {
    const res = await get(`/repos/${target}/actions/jobs/${encodeURIComponent(String(job.id))}/logs`);
    if (!res.ok) return { log: null, logState: logStateForStatus(res.status) };
    return { log: await res.text(), logState: "ok" };
  };

  return {
    defaultTarget: (slug) => slug,
    async head(target, defaultBranch) {
      const head = await json<{ sha: string }>(`/repos/${target}/commits/${encodeURIComponent(defaultBranch)}`);
      const body = await json<{ check_runs?: CheckRun[] }>(`/repos/${target}/commits/${head.sha}/check-runs?per_page=100`);
      const checks = (body.check_runs ?? []).map((run) => githubCheck(run));
      return { branch: defaultBranch, sha: head.sha, status: rollupStatus(checks), checks };
    },
    // A pull request's runs normally appear under its head branch, so the
    // branch read usually covers them. When it does not (GitHub's branch index
    // can lag a new run, or the change request is opened from another head
    // branch), read the change request's own head by branch and by commit, and
    // merge the answers.
    async runs(target, branch, change) {
      const list = async (query: string): Promise<CiRun[]> => {
        const body = await json<{ workflow_runs?: WorkflowRun[] }>(
          `/repos/${target}/actions/runs?${query}&per_page=${BRANCH_RUNS}`,
        );
        return (body.workflow_runs ?? []).map((run) => githubRun(run));
      };
      const seen = new Map<string, CiRun>();
      const add = (runs: CiRun[]) => {
        for (const run of runs) if (!seen.has(run.id)) seen.set(run.id, run);
      };
      const branchRuns = await list(`branch=${encodeURIComponent(branch)}`);
      add(branchRuns);
      const newest = branchRuns[0]?.sha;
      const covered = branchRuns.some((run) => run.trigger === "change" && run.sha === newest);
      if (change != null && !covered) {
        try {
          const head = (await json<PullRequest>(`/repos/${target}/pulls/${change}`)).head ?? null;
          if (head?.ref && head.ref !== branch) add(await list(`branch=${encodeURIComponent(head.ref)}`));
          if (head?.sha) add(await list(`head_sha=${encodeURIComponent(head.sha)}`));
        } catch {
          // The branch's own runs are still worth showing when the change
          // request cannot be read (rate limit, deleted PR, narrower token).
        }
      }
      return [...seen.values()]
        .sort(
          (a, b) =>
            Date.parse(b.startedAt ?? "") - Date.parse(a.startedAt ?? "") || Number(b.id) - Number(a.id),
        )
        .slice(0, BRANCH_RUNS);
    },
    async run(target, runId) {
      const id = encodeURIComponent(runId);
      const run = githubRun(await json<WorkflowRun>(`/repos/${target}/actions/runs/${id}`));
      const body = await json<{ jobs?: WorkflowJob[] }>(`/repos/${target}/actions/runs/${id}/jobs?per_page=100`);
      const jobs = await Promise.all(
        (body.jobs ?? []).map(async (job, ix): Promise<CiJob> => {
          const status = githubCheckStatus(job.status, job.conclusion);
          const log = ix < RUN_LOG_JOBS ? await jobLog(target, job) : { log: null, logState: "missing" as const };
          return {
            id: String(job.id ?? ix),
            name: String(job.name ?? "job"),
            status,
            conclusion: conclusionWord(job.status, job.conclusion),
            startedAt: job.started_at ?? null,
            completedAt: job.completed_at ?? null,
            url: job.html_url ?? null,
            steps: (job.steps ?? []).map((step) => ({
              name: String(step.name ?? "step"),
              status: githubCheckStatus(step.status, step.conclusion),
              conclusion: conclusionWord(step.status, step.conclusion),
              startedAt: step.started_at ?? null,
              completedAt: step.completed_at ?? null,
            })),
            ...log,
          };
        }),
      );
      return { run, jobs };
    },
  };
}
