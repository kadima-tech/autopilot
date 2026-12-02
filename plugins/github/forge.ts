import {
  execTool,
  ForgeRefNotFoundError,
  parseRepoSlug,
  refPath,
  unifiedPatch,
  type BranchComparison,
  type ChangeRequest,
  type ChangeRequestInput,
  type ChangeRequestStatus,
  type CloseChangeRequestInput,
  type MergeChangeRequestInput,
  type MergeChangeRequestResult,
  type ProviderStatus,
  type RepoProvider,
  type RepoRef,
  type RepositoryCatalog,
} from "../../apps/api/src/domain/providers/types";
import type { Db } from "../../apps/api/src/db";
import { parseJson } from "../../apps/api/src/domain/project-integrations";
import { githubCi } from "./ci";
import { githubDeployments } from "./deployments";
import { githubGitEnv, isGithubRemote } from "./forge-git-auth";
import { markGithubNeedsReauthorization, redactGithubSecrets } from "./github";

const API = "https://api.github.com";

type Row = Record<string, any>;

export type GithubMergeMethod = "merge" | "squash" | "rebase";

/** The merge settings `GET /repos/{slug}` returns; absent when the token may not read them. */
export interface RepositoryMergeSettings {
  allow_merge_commit?: boolean;
  allow_squash_merge?: boolean;
  allow_rebase_merge?: boolean;
}

/**
 * The merge methods to try, in order: the ones the repository allows first
 * (a merge commit, then squash, then rebase), then the ones whose setting is
 * unknown. Methods the repository explicitly disallows are never tried.
 */
export function mergeMethodsFor(settings: RepositoryMergeSettings): GithubMergeMethod[] {
  const allowed: Array<[GithubMergeMethod, boolean | undefined]> = [
    ["merge", settings.allow_merge_commit],
    ["squash", settings.allow_squash_merge],
    ["rebase", settings.allow_rebase_merge],
  ];
  const methods = [
    ...allowed.filter(([, allow]) => allow === true),
    ...allowed.filter(([, allow]) => allow === undefined),
  ].map(([method]) => method);
  return methods.length ? methods : ["merge"];
}

/** GitHub refused the merge method itself (not the pull request), so another method may succeed. */
export function refusesMergeMethod(status: number, message: string): boolean {
  if (status !== 405 && status !== 422) return false;
  return /\b(merge commits|squash merges|rebase merges)\b.*\bnot allowed\b|linear history|must not contain merge commits/i.test(
    message,
  );
}

interface GitHubIdentity {
  token: string;
  login: string;
}

/** Resolves the GitHub connection made in the app; refreshes it when it is about to expire. */
export type GithubAccountTokenSource = () => Promise<string | null>;

/**
 * GitHub.
 *
 * Credentials, first usable wins:
 *   1. a token in the environment (GITHUB_TOKEN / GH_TOKEN), an explicit override;
 *   2. the GitHub connection made in the app (Settings / project integrations),
 *      which is what an always-on install without a developer login relies on;
 *   3. the `gh` CLI, which already owns the credentials on a developer machine.
 * The same token authenticates REST and git transport (`gitEnv`), so a pull
 * request is never opened for a branch that could not be pushed.
 */
class GitHubProvider implements RepoProvider {
  id = "github";
  label = "GitHub";
  changeNoun = "pull request";
  mergedState = "closed" as const;
  ciLabel = "GitHub Actions";
  ci = githubCi(() => this.token());
  deployments = githubDeployments(() => this.token());

  matchesRemote(host: string): boolean {
    return host === "github.com" || host.endsWith(".github.com") || host.includes("github");
  }

  /** Set by the plugin: it owns the account credential and the project connections. */
  repositories?: RepositoryCatalog;

  private cached: GitHubIdentity | null = null;
  private probedAt = 0;
  private accountSource: GithubAccountTokenSource | null = null;

  /** Use the app's GitHub connection when the environment has no token. */
  useAccountCredential(source: GithubAccountTokenSource | null): void {
    this.accountSource = source;
    this.cached = null;
    this.probedAt = 0;
  }

  private async loginFor(token: string): Promise<string | null> {
    const res = await fetch(`${API}/user`, {
      headers: { authorization: `Bearer ${token}`, accept: "application/vnd.github+json", "user-agent": "autopilot" },
    }).catch(() => null);
    if (!res?.ok) return null;
    return ((await res.json()) as { login?: string }).login ?? "unknown";
  }

  private pending: Promise<GitHubIdentity | null> | null = null;

  private async identity(): Promise<GitHubIdentity | null> {
    if (this.cached && Date.now() - this.probedAt < 30_000) return this.cached;
    // One lookup at a time: refresh tokens rotate on use, so two concurrent
    // renewals of the app's connection would invalidate each other.
    this.pending ??= this.probe().finally(() => {
      this.pending = null;
    });
    return this.pending;
  }

  private async probe(): Promise<GitHubIdentity | null> {

    const candidates: Array<() => Promise<string | null>> = [
      async () => process.env.GITHUB_TOKEN || process.env.GH_TOKEN || null,
      // A connection that needs reauthorization throws; fall through to the CLI.
      async () => (this.accountSource ? await this.accountSource().catch(() => null) : null),
      // `gh auth token` is the supported way to read the CLI's stored token.
      async () => {
        const cli = await execTool("gh", ["auth", "token"], { timeoutMs: 5000 });
        return cli.ok ? cli.stdout.trim() || null : null;
      },
    ];

    let found: GitHubIdentity | null = null;
    for (const candidate of candidates) {
      const token = await candidate();
      if (!token) continue;
      const login = await this.loginFor(token);
      if (login) {
        found = { token, login };
        break;
      }
    }

    this.probedAt = Date.now();
    this.cached = found;
    return found;
  }

  /** The install's GitHub credential: the environment, the app's connection, or `gh auth token`. */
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
        detail: "no credentials — connect GitHub in Settings, set GITHUB_TOKEN, or run `gh auth login`",
      };
    }
    return { ...base, available: true, account: identity.login, detail: `authenticated as ${identity.login}` };
  }

  /**
   * Extra environment for a git command that talks to `remoteUrl`: the same
   * token REST uses, and SSH remotes rewritten to HTTPS. Empty for other hosts
   * or when no credential is available (git then uses its own setup).
   */
  async gitEnv(remoteUrl: string | null | undefined): Promise<NodeJS.ProcessEnv> {
    if (!isGithubRemote(remoteUrl)) return {};
    const token = await this.token();
    return token ? githubGitEnv(token) : {};
  }

  /**
   * A run's own git command was refused. Keep the same per-project reconnect
   * marker the Issues sync uses, and name the account and the scope that can
   * restore git access. The run itself still fails; this is the fix, not a
   * retry.
   */
  async gitAuthFailure(input: {
    db: Db;
    projectId: string;
    remoteUrl: string;
    error: string;
  }): Promise<string | null> {
    const rows = await input.db.rows<Row>(
      `select id, config from project_integrations where project_id = $1 and provider = 'github'`,
      [input.projectId],
    );
    const configs = rows.map((row) => parseJson(row.config) as Record<string, unknown>);
    const login = configs
      .map((config) => (typeof config.oauthLogin === "string" ? config.oauthLogin.trim() : ""))
      .find(Boolean);
    const scopes = configs.flatMap((config) =>
      Array.isArray(config.oauthScopes)
        ? config.oauthScopes.filter((scope): scope is string => typeof scope === "string")
        : [],
    );
    const account = login ? `GitHub account ${login}` : "the connected GitHub account";
    const scope = scopes.includes("repo") ? "a valid repo-scoped credential" : 'the "repo" and "workflow" scopes';
    const remote = (() => {
      try {
        const url = new URL(input.remoteUrl);
        url.username = "";
        url.password = "";
        return url.toString();
      } catch {
        return input.remoteUrl;
      }
    })();
    const message = redactGithubSecrets(
      `GitHub refused the git credential for ${remote} as ${account}. Reconnect GitHub and grant ${scope} so runs can fetch and push this repository.`,
    ).slice(0, 400);
    for (const row of rows) await markGithubNeedsReauthorization(input.db, String(row.id), message);
    return message;
  }

  async push(repoPath: string, branch: string, remoteUrl: string, targetBranch = branch): Promise<void> {
    const result = await execTool("git", ["-C", repoPath, "push", remoteUrl, `${branch}:${targetBranch}`], {
      timeoutMs: 120_000,
      env: await this.gitEnv(remoteUrl),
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

  async commentOnChangeRequest(input: { repo: RepoRef; number: number; body: string }): Promise<void> {
    const slug = parseRepoSlug(input.repo.remoteUrl) ?? input.repo.slug;
    const identity = await this.identity();
    if (!identity) throw new Error("GitHub is not authenticated");
    const res = await fetch(`${API}/repos/${slug}/issues/${input.number}/comments`, {
      method: "POST",
      headers: {
        authorization: `Bearer ${identity.token}`,
        accept: "application/vnd.github+json",
        "content-type": "application/json",
        "user-agent": "autopilot",
      },
      body: JSON.stringify({ body: input.body }),
    });
    if (!res.ok) {
      const payload = (await res.json().catch(() => ({}))) as { message?: string };
      throw new Error(`GitHub refused to comment on pull request #${input.number}: ${payload.message ?? `HTTP ${res.status}`}`);
    }
  }

  async mergeChangeRequest(input: MergeChangeRequestInput): Promise<MergeChangeRequestResult> {
    const slug = parseRepoSlug(input.repo.remoteUrl) ?? input.repo.slug;
    const identity = await this.identity();
    if (!identity) throw new Error("GitHub is not authenticated");

    const headers = {
      authorization: `Bearer ${identity.token}`,
      accept: "application/vnd.github+json",
      "content-type": "application/json",
      "user-agent": "autopilot",
    };

    // Each repository decides which merge methods it allows; use the first it
    // allows, and when GitHub still refuses a method (a ruleset requiring
    // linear history, or settings the token cannot read) try the next one.
    const settings = await fetch(`${API}/repos/${slug}`, { headers })
      .then((res) => (res.ok ? (res.json() as Promise<RepositoryMergeSettings>) : {}))
      .catch(() => ({}));
    const methods = mergeMethodsFor(settings);

    let refusal = "";
    for (const method of methods) {
      const res = await fetch(`${API}/repos/${slug}/pulls/${input.number}/merge`, {
        method: "PUT",
        headers,
        body: JSON.stringify({
          merge_method: method,
          ...(input.sha ? { sha: input.sha } : {}),
        }),
      });

      const payload = (await res.json().catch(() => ({}))) as {
        merged?: boolean;
        sha?: string;
        message?: string;
        documentation_url?: string;
      };
      if (res.ok && payload.merged !== false) {
        return {
          merged: true,
          sha: payload.sha ?? null,
          message: String(payload.message ?? "merged"),
        };
      }
      refusal = payload.message ?? `HTTP ${res.status}`;
      if (!refusesMergeMethod(res.status, refusal)) break;
    }

    throw new Error(`GitHub refused to merge pull request #${input.number}: ${refusal}`);
  }

  /** A pull request is an issue to GitHub, so the reason is an issue comment; the close is a state update. */
  async closeChangeRequest(input: CloseChangeRequestInput): Promise<ChangeRequestStatus> {
    const slug = parseRepoSlug(input.repo.remoteUrl) ?? input.repo.slug;
    const identity = await this.identity();
    if (!identity) throw new Error("GitHub is not authenticated");
    const headers = {
      authorization: `Bearer ${identity.token}`,
      accept: "application/vnd.github+json",
      "content-type": "application/json",
      "user-agent": "autopilot",
    };
    const refused = async (res: Response) => {
      const payload = (await res.json().catch(() => ({}))) as { message?: string };
      return new Error(`GitHub refused to close pull request #${input.number}: ${payload.message ?? `HTTP ${res.status}`}`);
    };

    if (input.comment) {
      const res = await fetch(`${API}/repos/${slug}/issues/${input.number}/comments`, {
        method: "POST",
        headers,
        body: JSON.stringify({ body: input.comment }),
      });
      if (!res.ok) throw await refused(res);
    }
    const res = await fetch(`${API}/repos/${slug}/pulls/${input.number}`, {
      method: "PATCH",
      headers,
      body: JSON.stringify({ state: "closed" }),
    });
    if (!res.ok) throw await refused(res);
    return this.getChangeRequest(input.repo, input.number);
  }

  async compare(remoteUrl: string, base: string, head: string): Promise<BranchComparison> {
    const slug = parseRepoSlug(remoteUrl);
    if (!slug) throw new Error(`Cannot parse the GitHub repository from "${remoteUrl}"`);
    const identity = await this.identity();
    if (!identity) throw new Error("GitHub is not authenticated");

    const res = await fetch(`${API}/repos/${slug}/compare/${refPath(base)}...${refPath(head)}?per_page=100`, {
      headers: {
        authorization: `Bearer ${identity.token}`,
        accept: "application/vnd.github+json",
        "user-agent": "autopilot",
      },
    });
    const payload = (await res.json().catch(() => ({}))) as GitHubComparison;
    if (!res.ok) {
      const message = `GitHub could not compare ${base} with ${head}: ${payload.message ?? `HTTP ${res.status}`}`;
      throw res.status === 404 ? new ForgeRefNotFoundError(message) : new Error(message);
    }

    const files = payload.files ?? [];
    const commits = payload.commits ?? [];
    const aheadBy = Number(payload.ahead_by ?? commits.length);
    return comparisonFromFiles(files, {
      aheadBy,
      behindBy: Number(payload.behind_by ?? 0),
      commits: commits
        .map((commit) => ({ sha: String(commit.sha ?? ""), subject: String(commit.commit?.message ?? "").split("\n")[0] ?? "" }))
        .reverse(),
      // A text change without a patch means GitHub judged the diff too large to send.
      truncated: files.length >= COMPARE_FILE_LIMIT || files.some((file) => Number(file.changes ?? 0) > 0 && !file.patch),
      url: String(payload.html_url ?? `https://github.com/${slug}/compare/${refPath(base)}...${refPath(head)}`),
    });
  }

  /**
   * A pull request's own files.
   *
   * GitHub's branch comparison is empty once the base contains the head, so a
   * merged pull request needs this endpoint to keep showing its changes. It is
   * paged to the same 300-file cap as a comparison.
   */
  async changeRequestDiff(remoteUrl: string, number: number): Promise<BranchComparison> {
    const slug = parseRepoSlug(remoteUrl);
    if (!slug) throw new Error(`Cannot parse the GitHub repository from "${remoteUrl}"`);
    const identity = await this.identity();
    if (!identity) throw new Error("GitHub is not authenticated");

    const headers = {
      authorization: `Bearer ${identity.token}`,
      accept: "application/vnd.github+json",
      "user-agent": "autopilot",
    };
    const files: GitHubFile[] = [];
    for (let page = 1; files.length < COMPARE_FILE_LIMIT; page += 1) {
      const res = await fetch(`${API}/repos/${slug}/pulls/${number}/files?per_page=100&page=${page}`, { headers });
      const payload = (await res.json().catch(() => ({}))) as GitHubFile[] | { message?: string };
      if (!res.ok) {
        const message = Array.isArray(payload) ? `HTTP ${res.status}` : payload.message ?? `HTTP ${res.status}`;
        throw new Error(`GitHub could not read pull request #${number}: ${message}`);
      }
      const batch = Array.isArray(payload) ? payload : [];
      files.push(...batch);
      if (batch.length < 100) break;
    }
    return comparisonFromFiles(files, {
      aheadBy: 0,
      commits: [],
      truncated: files.length >= COMPARE_FILE_LIMIT || files.some((file) => Number(file.changes ?? 0) > 0 && !file.patch),
      url: `https://github.com/${slug}/pull/${number}`,
    });
  }
}

/** The change a comparison's files describe, in the shape every diff route answers with. */
function comparisonFromFiles(
  files: GitHubFile[],
  fields: { aheadBy: number; behindBy?: number; commits: BranchComparison["commits"]; truncated: boolean; url: string },
): BranchComparison {
  return {
    ...fields,
    files: files.map((file) => ({
      path: String(file.filename ?? ""),
      additions: Number(file.additions ?? 0),
      deletions: Number(file.deletions ?? 0),
      status: String(file.status ?? "modified"),
    })),
    patch: unifiedPatch(
      files.map((file) => ({
        path: String(file.filename ?? ""),
        previousPath: file.previous_filename ?? null,
        status: String(file.status ?? "modified"),
        hunks: file.patch ?? "",
      })),
    ),
  };
}

/** GitHub returns at most this many files for a comparison, and no way to page them. */
const COMPARE_FILE_LIMIT = 300;

interface GitHubFile {
  filename?: string;
  previous_filename?: string;
  status?: string;
  additions?: number;
  deletions?: number;
  changes?: number;
  patch?: string;
}

interface GitHubComparison {
  ahead_by?: number;
  behind_by?: number;
  html_url?: string;
  commits?: Array<{ sha?: string; commit?: { message?: string } }>;
  files?: GitHubFile[];
  message?: string;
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
