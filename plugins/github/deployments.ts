import {
  DeploymentSourceError,
  HOSTING_CONFIG_FILES,
  type DeploymentRecord,
  type DeploymentRecordState,
  type DeploymentSignals,
  type DeploymentSource,
  type RepoRelease,
  type RepoTag,
  type RepoWorkflowFile,
} from "../../apps/plugin-host/src/domain/providers/deployments";
import { GITHUB_REST_API as API } from "./github-account";

/** Tags whose commit date is looked up; GitHub lists tags unordered by date. */
const TAGS_READ = 20;
const WORKFLOWS_READ = 12;
const DEPLOYMENTS_READ = 30;
const DEPLOYMENT_STATUS_READS = 6;

interface GhDeployment {
  id?: number;
  sha?: string;
  ref?: string;
  environment?: string;
  created_at?: string;
}

/** A deployment's state is the newest status it has; with none it is still pending. */
export function githubDeploymentState(status: string | undefined): DeploymentRecordState {
  switch (status) {
    case "success":
      return "success";
    case "failure":
    case "error":
      return "failure";
    case "inactive":
      return "inactive";
    default:
      return "pending";
  }
}

/** Deployments, releases, tags and workflows read from a token the provider already holds. */
export function githubDeployments(token: () => Promise<string | null>): DeploymentSource {
  const get = async (path: string, accept = "application/vnd.github+json"): Promise<Response> => {
    const credential = await token();
    if (!credential) throw new DeploymentSourceError("GitHub is not connected. Connect it in Provider connections.");
    return fetch(`${API}${path}`, {
      headers: { authorization: `Bearer ${credential}`, accept, "user-agent": "autopilot" },
    }).catch((err: unknown) => {
      throw new DeploymentSourceError(`GitHub could not be reached: ${err instanceof Error ? err.message : String(err)}`);
    });
  };
  /** A read that may legitimately answer "nothing here": a 404 is an empty answer. */
  const optional = async <T>(path: string, fallback: T, accept?: string): Promise<T> => {
    const res = await get(path, accept);
    if (res.status === 404 || res.status === 403) return fallback;
    if (res.status === 401) throw new DeploymentSourceError("GitHub rejected the connection. Reconnect it in Provider connections.");
    if (!res.ok) throw new DeploymentSourceError(`GitHub answered HTTP ${res.status}.`);
    return (await res.json()) as T;
  };

  const commitDate = async (target: string, sha: string): Promise<string | null> => {
    const body = await optional<{ commit?: { committer?: { date?: string }; author?: { date?: string } } } | null>(
      `/repos/${target}/commits/${encodeURIComponent(sha)}`,
      null,
    ).catch(() => null);
    return body?.commit?.committer?.date ?? body?.commit?.author?.date ?? null;
  };

  const deployments = async (target: string, environment: string | null): Promise<DeploymentRecord[]> => {
    const query = environment ? `&environment=${encodeURIComponent(environment)}` : "";
    const rows = await optional<GhDeployment[]>(`/repos/${target}/deployments?per_page=${DEPLOYMENTS_READ}${query}`, []);
    const records: DeploymentRecord[] = [];
    // A deployment's state lives on its statuses; reading them all would be a call each.
    // The newest few are enough to name the current state of every environment.
    for (const [ix, row] of rows.entries()) {
      if (!row.sha || !row.environment) continue;
      let state: DeploymentRecordState = "pending";
      let url: string | null = null;
      if (ix < DEPLOYMENT_STATUS_READS && row.id != null) {
        const statuses = await optional<Array<{ state?: string; environment_url?: string | null; target_url?: string | null }>>(
          `/repos/${target}/deployments/${row.id}/statuses?per_page=1`,
          [],
        ).catch(() => []);
        state = githubDeploymentState(statuses[0]?.state);
        url = statuses[0]?.environment_url ?? statuses[0]?.target_url ?? null;
      }
      records.push({
        environment: row.environment,
        sha: row.sha,
        ref: row.ref ?? "",
        state,
        createdAt: row.created_at ?? new Date(0).toISOString(),
        url,
      });
    }
    return records;
  };

  const tags = async (target: string): Promise<RepoTag[]> => {
    const rows = await optional<Array<{ name?: string; commit?: { sha?: string } }>>(
      `/repos/${target}/tags?per_page=${TAGS_READ}`,
      [],
    );
    const dated = await Promise.all(
      rows
        .filter((row) => row.name && row.commit?.sha)
        .map(async (row) => ({
          name: row.name as string,
          sha: row.commit?.sha as string,
          date: await commitDate(target, row.commit?.sha as string),
        })),
    );
    return dated.sort((a, b) => (b.date ?? "").localeCompare(a.date ?? ""));
  };

  const branchHead = async (target: string, branch: string) => {
    const body = await optional<{ sha?: string; commit?: { committer?: { date?: string } } } | null>(
      `/repos/${target}/commits/${encodeURIComponent(branch)}`,
      null,
    );
    return body?.sha ? { sha: body.sha, date: body.commit?.committer?.date ?? null } : null;
  };

  return {
    deployments,
    tags,
    branchHead,
    async signals(target, defaultBranch): Promise<DeploymentSignals> {
      const [branchRows, environmentRows, deploymentRecords, tagRows, releaseRows, workflowRows, rootRows] = await Promise.all([
        optional<Array<{ name?: string }>>(`/repos/${target}/branches?per_page=100`, []),
        optional<{ environments?: Array<{ name?: string }> }>(`/repos/${target}/environments`, {}),
        deployments(target, null),
        tags(target),
        optional<Array<{ tag_name?: string; published_at?: string | null; target_commitish?: string; draft?: boolean }>>(
          `/repos/${target}/releases?per_page=10`,
          [],
        ),
        optional<Array<{ name?: string; path?: string; type?: string; download_url?: string | null }>>(
          `/repos/${target}/contents/.github/workflows`,
          [],
        ),
        optional<Array<{ name?: string; type?: string }>>(`/repos/${target}/contents`, []),
      ]);

      const workflows: RepoWorkflowFile[] = (
        await Promise.all(
          (Array.isArray(workflowRows) ? workflowRows : [])
            .filter((row) => row.type === "file" && /\.ya?ml$/i.test(row.name ?? "") && row.path)
            .slice(0, WORKFLOWS_READ)
            .map(async (row) => {
              const res = await get(`/repos/${target}/contents/${row.path}`, "application/vnd.github.raw+json");
              return res.ok ? { path: row.path as string, content: await res.text() } : null;
            }),
        )
      ).filter((row): row is RepoWorkflowFile => row !== null);

      const releases: RepoRelease[] = (Array.isArray(releaseRows) ? releaseRows : [])
        .filter((row) => row.tag_name && !row.draft)
        .map((row) => ({
          tag: row.tag_name as string,
          sha: null,
          publishedAt: row.published_at ?? null,
        }));

      return {
        defaultBranch,
        branches: branchRows.map((row) => row.name ?? "").filter(Boolean),
        environments: (environmentRows.environments ?? []).map((row) => row.name ?? "").filter(Boolean),
        deployments: deploymentRecords,
        workflows,
        tags: tagRows,
        releases,
        configFiles: (Array.isArray(rootRows) ? rootRows : [])
          .map((row) => row.name ?? "")
          .filter((name) => name in HOSTING_CONFIG_FILES),
      };
    },
  };
}
