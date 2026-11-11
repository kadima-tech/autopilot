import {
  execTool,
  parseRepoSlug,
  type ChangeRequest,
  type ChangeRequestInput,
  type ChangeRequestStatus,
  type MergeChangeRequestInput,
  type MergeChangeRequestResult,
  type ProviderStatus,
  type RepoProvider,
} from "./types";

const API = "https://api.github.com";

interface GitHubIdentity {
  token: string;
  login: string;
}

/**
 * GitHub.
 *
 * Two credential paths, because both are common on a developer machine:
 *   1. a token (GITHUB_TOKEN / GH_TOKEN), used directly over REST;
 *   2. the `gh` CLI, which already owns the credentials.
 * Anything that can push over git is reused for pushing — the platform does not
 * reimplement transport auth, it just makes failures legible.
 */
class GitHubProvider implements RepoProvider {
  id = "github";
  label = "GitHub";

  private cached: GitHubIdentity | null = null;
  private probedAt = 0;

  private async identity(): Promise<GitHubIdentity | null> {
    if (this.cached && Date.now() - this.probedAt < 30_000) return this.cached;

    const envToken = process.env.GITHUB_TOKEN || process.env.GH_TOKEN;
    let token = envToken ?? null;
    let login: string | null = null;

    if (token) {
      const res = await fetch(`${API}/user`, {
        headers: { authorization: `Bearer ${token}`, accept: "application/vnd.github+json", "user-agent": "autopilot" },
      }).catch(() => null);
      if (res?.ok) login = ((await res.json()) as { login?: string }).login ?? null;
      else token = null;
    }

    if (!token) {
      // `gh auth token` is the supported way to read the CLI's stored token.
      const cli = await execTool("gh", ["auth", "token"], { timeoutMs: 5000 });
      const candidate = cli.ok ? cli.stdout.trim() : "";
      if (candidate) {
        const res = await fetch(`${API}/user`, {
          headers: { authorization: `Bearer ${candidate}`, accept: "application/vnd.github+json", "user-agent": "autopilot" },
        }).catch(() => null);
        if (res?.ok) {
          token = candidate;
          login = ((await res.json()) as { login?: string }).login ?? null;
        }
      }
    }

    this.probedAt = Date.now();
    this.cached = token ? { token, login: login ?? "unknown" } : null;
    return this.cached;
  }

  /** The install's own GitHub credential (GITHUB_TOKEN, GH_TOKEN or `gh auth token`). */
  async token(): Promise<string | null> {
    const identity = await this.identity().catch(() => null);
    return identity?.token ?? null;
  }

  async detect(): Promise<ProviderStatus> {
    const identity = await this.identity().catch(() => null);
    const base = {
      id: this.id,
      label: this.label,
      host: "github.com",
      capabilities: { push: true, changeRequests: true },
    };
    if (!identity) {
      return {
        ...base,
        available: false,
        account: null,
        detail: "no credentials — set GITHUB_TOKEN or run `gh auth login`",
      };
    }
    return { ...base, available: true, account: identity.login, detail: `authenticated as ${identity.login}` };
  }

  async push(repoPath: string, branch: string, remoteUrl: string, targetBranch = branch): Promise<void> {
    const result = await execTool("git", ["-C", repoPath, "push", remoteUrl, `${branch}:${targetBranch}`], {
      timeoutMs: 120_000,
    });
    if (!result.ok) {
      throw new Error(`git push failed: ${(result.stderr || result.stdout).split("\n").filter(Boolean).slice(-3).join(" ")}`);
    }
  }

  async createChangeRequest(input: ChangeRequestInput): Promise<ChangeRequest> {
    const slug = parseRepoSlug(input.repo.remoteUrl) ?? input.repo.slug;
    const identity = await this.identity();
    if (!identity) throw new Error("GitHub is not authenticated");

    const res = await fetch(`${API}/repos/${slug}/pulls`, {
      method: "POST",
      headers: {
        authorization: `Bearer ${identity.token}`,
        accept: "application/vnd.github+json",
        "content-type": "application/json",
        "user-agent": "autopilot",
      },
      body: JSON.stringify({
        title: input.title,
        body: input.body,
        head: input.head,
        base: input.base,
        draft: input.draft ?? false,
      }),
    });

    const payload = (await res.json().catch(() => ({}))) as {
      number?: number;
      html_url?: string;
      state?: string;
      message?: string;
      errors?: Array<{ message?: string }>;
    };

    if (!res.ok) {
      const detail = payload.message ?? payload.errors?.[0]?.message ?? `HTTP ${res.status}`;
      throw new Error(`GitHub refused the pull request: ${detail}`);
    }

    return {
      number: Number(payload.number ?? 0),
      url: String(payload.html_url ?? ""),
      state: String(payload.state ?? "open"),
      provider: this.id,
    };
  }

  async getChangeRequest(repo: { slug: string; remoteUrl: string | null }, number: number): Promise<ChangeRequestStatus> {
    const slug = parseRepoSlug(repo.remoteUrl) ?? repo.slug;
    const identity = await this.identity();
    if (!identity) throw new Error("GitHub is not authenticated");

    const res = await fetch(`${API}/repos/${slug}/pulls/${number}`, {
      headers: {
        authorization: `Bearer ${identity.token}`,
        accept: "application/vnd.github+json",
        "user-agent": "autopilot",
      },
    });
    const payload = (await res.json().catch(() => ({}))) as GitHubPull;
    if (!res.ok) {
      throw new Error(`GitHub could not read pull request #${number}: ${payload.message ?? `HTTP ${res.status}`}`);
    }

    const merged = Boolean(payload.merged) || payload.state === "merged";
    return {
      provider: this.id,
      number: Number(payload.number ?? number),
      url: String(payload.html_url ?? ""),
      state: String(payload.state ?? "unknown"),
      merged,
      draft: Boolean(payload.draft),
      mergeable: typeof payload.mergeable === "boolean" ? payload.mergeable : null,
      mergeableState: githubMergeableState(payload, merged),
      headBranch: payload.head?.ref ?? null,
      headSha: payload.head?.sha ?? null,
      baseSha: payload.base?.sha ?? null,
      mergeCommitSha: payload.merge_commit_sha ?? null,
    };
  }

  /**
   * GitHub keeps draft state outside the REST pull-request payload and only
   * exposes the transition through GraphQL. The REST update endpoint ignores a
   * `draft` field, so a PATCH here would look successful while leaving the PR
   * in draft — read the node id and use the explicit mutation instead.
   */
  async markChangeRequestReady(input: { repo: { slug: string; remoteUrl: string | null }; number: number }): Promise<ChangeRequestStatus> {
    const slug = parseRepoSlug(input.repo.remoteUrl) ?? input.repo.slug;
    const [owner, name] = slug.split("/");
    if (!owner || !name) throw new Error(`Cannot parse the GitHub repository from "${slug}"`);
    const identity = await this.identity();
    if (!identity) throw new Error("GitHub is not authenticated");

    const headers = {
      authorization: `Bearer ${identity.token}`,
      accept: "application/vnd.github+json",
      "content-type": "application/json",
      "user-agent": "autopilot",
    };
    const graph = async (query: string, variables: Record<string, unknown>) => {
      const res = await fetch(`${API}/graphql`, {
        method: "POST",
        headers,
        body: JSON.stringify({ query, variables }),
      });
      const payload = (await res.json().catch(() => ({}))) as {
        data?: { repository?: { pullRequest?: { id?: string; isDraft?: boolean } | null } | null };
        errors?: Array<{ message?: string }>;
      };
      if (!res.ok || payload.errors?.length) {
        const detail = payload.errors?.[0]?.message ?? `HTTP ${res.status}`;
        throw new Error(`GitHub refused to update pull request #${input.number}: ${detail}`);
      }
      return payload.data?.repository?.pullRequest ?? null;
    };

    const pull = await graph(
      `query($owner: String!, $name: String!, $number: Int!) {
        repository(owner: $owner, name: $name) {
          pullRequest(number: $number) { id isDraft }
        }
      }`,
      { owner, name, number: input.number },
    );
    if (!pull?.id) throw new Error(`GitHub could not find pull request #${input.number} in ${slug}`);
    if (pull.isDraft !== true) return this.getChangeRequest(input.repo, input.number);

    await graph(
      `mutation($id: ID!) {
        markPullRequestReadyForReview(input: { pullRequestId: $id }) {
          pullRequest { id isDraft }
        }
      }`,
      { id: pull.id },
    );
    return this.getChangeRequest(input.repo, input.number);
  }

  async mergeChangeRequest(input: MergeChangeRequestInput): Promise<MergeChangeRequestResult> {
    const slug = parseRepoSlug(input.repo.remoteUrl) ?? input.repo.slug;
    const identity = await this.identity();
    if (!identity) throw new Error("GitHub is not authenticated");

    const res = await fetch(`${API}/repos/${slug}/pulls/${input.number}/merge`, {
      method: "PUT",
      headers: {
        authorization: `Bearer ${identity.token}`,
        accept: "application/vnd.github+json",
        "content-type": "application/json",
        "user-agent": "autopilot",
      },
      body: JSON.stringify({
        merge_method: "merge",
        ...(input.sha ? { sha: input.sha } : {}),
      }),
    });

    const payload = (await res.json().catch(() => ({}))) as {
      merged?: boolean;
      sha?: string;
      message?: string;
      documentation_url?: string;
    };
    if (!res.ok || payload.merged === false) {
      throw new Error(
        `GitHub refused to merge pull request #${input.number}: ${payload.message ?? `HTTP ${res.status}`}`,
      );
    }

    return {
      merged: true,
      sha: payload.sha ?? null,
      message: String(payload.message ?? "merged"),
    };
  }
}

interface GitHubPull {
  number?: number;
  html_url?: string;
  state?: string;
  merged?: boolean;
  draft?: boolean;
  mergeable?: boolean | null;
  mergeable_state?: string | null;
  merge_commit_sha?: string | null;
  head?: { ref?: string; sha?: string };
  base?: { sha?: string };
  message?: string;
}

function githubMergeableState(pull: GitHubPull, merged: boolean): string {
  if (merged) return "merged";
  if (pull.draft) return "draft";
  const raw = (pull.mergeable_state ?? "").toLowerCase();
  if (raw === "dirty" || raw === "conflicting") return "conflicting";
  if (pull.mergeable === false) return raw || "not_mergeable";
  if (pull.mergeable === null || pull.mergeable === undefined) return "unknown";
  return raw || "mergeable";
}

export const github = new GitHubProvider();
