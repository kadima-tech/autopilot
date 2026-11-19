import {
  CiError,
  ciFailureForStatus,
  rollupStatus,
  secondsBetween,
  type CiCheck,
  type CiCheckStatus,
  type CiScope,
  type CiSource,
} from "../../apps/api/src/domain/providers/ci";

const API = "https://api.github.com";
const OPEN_CHANGES = 10;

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

export function githubCheck(run: CheckRun, now = Date.now()): CiCheck {
  const status = githubCheckStatus(run.status, run.conclusion);
  const startedAt = run.started_at ?? null;
  const live = status === "running" && startedAt ? Math.max(0, Math.round((now - Date.parse(startedAt)) / 1000)) : null;
  return {
    name: String(run.name ?? "check"),
    status,
    startedAt,
    durationSeconds: live ?? secondsBetween(startedAt, run.completed_at),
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

  const scopeFor = async (target: string, sha: string, base: Omit<CiScope, "sha" | "status" | "checks">): Promise<CiScope> => {
    const body = await json<{ check_runs?: CheckRun[] }>(`/repos/${target}/commits/${sha}/check-runs?per_page=100`);
    const checks = (body.check_runs ?? []).map((run) => githubCheck(run));
    return { ...base, sha, status: rollupStatus(checks), checks };
  };

  return {
    defaultTarget: (slug) => slug,
    async snapshot(target, defaultBranch) {
      const scopes: CiScope[] = [];
      const denied: string[] = [];
      const head = await json<{ sha: string }>(`/repos/${target}/commits/${encodeURIComponent(defaultBranch)}`);
      scopes.push(await scopeFor(target, head.sha, { kind: "default", branch: defaultBranch }));
      const pulls = await json<Array<{ number: number; title: string; head: { sha: string; ref: string } }>>(
        `/repos/${target}/pulls?state=open&per_page=${OPEN_CHANGES}`,
      );
      for (const pull of pulls) {
        try {
          scopes.push(
            await scopeFor(target, pull.head.sha, { kind: "change", number: pull.number, reference: `PR #${pull.number}`, title: pull.title, branch: pull.head.ref }),
          );
        } catch (err) {
          if (!(err instanceof CiError) || err.failure !== "denied") throw err;
          denied.push(`PR #${pull.number}`);
        }
      }
      return { scopes, denied };
    },
    async logs(target, runId) {
      const res = await get(`/repos/${target}/actions/jobs/${encodeURIComponent(runId)}/logs`, "application/vnd.github+json");
      if (res.status === 403 || res.status === 404) {
        throw new CiError("logs_denied", "Run logs need additional permission or are no longer kept.");
      }
      if (!res.ok) throw new CiError(ciFailureForStatus(res.status), `GitHub answered HTTP ${res.status}.`);
      const run = await json<CheckRun>(`/repos/${target}/check-runs/${encodeURIComponent(runId)}`).catch(() => null);
      return { text: await res.text(), url: run?.html_url ?? null };
    },
  };
}
