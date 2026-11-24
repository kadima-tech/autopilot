import {
  execTool,
  ForgeRefNotFoundError,
  parseRepoSlug,
  refPath,
  remoteHost,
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
} from "../../apps/api/src/domain/providers/types";
import { gitlabCi } from "./ci";

/**
 * GitLab.
 *
 * Same shape as GitHub on purpose: the control plane talks to a provider
 * interface, so adding the next agent-first forge (or a self-hosted one) means
 * implementing this file, not touching the command pipeline.
 */
class GitLabProvider implements RepoProvider {
  id = "gitlab";
  label = "GitLab";
  changeNoun = "merge request";
  mergedState = "merged" as const;
  ciLabel = "GitLab CI";
  ci = gitlabCi(
    () => this.baseUrl,
    () => this.token(),
  );

  matchesRemote(host: string): boolean {
    return host.includes("gitlab");
  }

  private get baseUrl(): string {
    const host = process.env.GITLAB_HOST ?? "gitlab.com";
    return host.startsWith("http") ? host.replace(/\/+$/, "") : `https://${host}`;
  }

  async token(): Promise<string | null> {
    const env = process.env.GITLAB_TOKEN || process.env.GL_TOKEN;
    if (env) return env;
    const cli = await execTool("glab", ["auth", "status", "--show-token"], { timeoutMs: 5000 }).catch(() => null);
    const match = cli?.stdout.match(/Token:\s*(\S+)/i) ?? cli?.stderr.match(/Token:\s*(\S+)/i);
    return match?.[1] ?? null;
  }

  async detect(): Promise<ProviderStatus> {
    const base = {
      id: this.id,
      label: this.label,
      host: remoteHost(this.baseUrl) ?? this.baseUrl,
      capabilities: { push: true, changeRequests: true },
    };
    const token = await this.token().catch(() => null);
    if (!token) {
      return { ...base, available: false, account: null, detail: "no credentials — set GITLAB_TOKEN or run `glab auth login`" };
    }
    const res = await fetch(`${this.baseUrl}/api/v4/user`, { headers: { "private-token": token } }).catch(() => null);
    if (!res?.ok) {
      return { ...base, available: false, account: null, detail: `credentials rejected by ${base.host}` };
    }
    const user = (await res.json()) as { username?: string };
    return { ...base, available: true, account: user.username ?? "unknown", detail: `authenticated as ${user.username ?? "unknown"}` };
  }

  async push(repoPath: string, branch: string, remoteUrl: string, targetBranch = branch): Promise<void> {
    const result = await execTool("git", ["-C", repoPath, "push", remoteUrl, `${branch}:${targetBranch}`], { timeoutMs: 120_000 });
    if (!result.ok) {
      throw new Error(`git push failed: ${(result.stderr || result.stdout).split("\n").filter(Boolean).slice(-3).join(" ")}`);
    }
  }

  async createChangeRequest(input: ChangeRequestInput): Promise<ChangeRequest> {
    const slug = parseRepoSlug(input.repo.remoteUrl) ?? input.repo.slug;
    const token = await this.token();
    if (!token) throw new Error("GitLab is not authenticated");

    const projectPath = encodeURIComponent(slug);
    const res = await fetch(`${this.baseUrl}/api/v4/projects/${projectPath}/merge_requests`, {
      method: "POST",
      headers: { "private-token": token, "content-type": "application/json" },
      body: JSON.stringify({
        source_branch: input.head,
        target_branch: input.base,
        // GitLab has no draft boolean on create; the title prefix is the API.
        title: input.draft ? `Draft: ${input.title}` : input.title,
        description: input.body,
        remove_source_branch: false,
      }),
    });

    const payload = (await res.json().catch(() => ({}))) as {
      iid?: number;
      web_url?: string;
      state?: string;
      message?: string;
      error?: string;
    };

    if (!res.ok) {
      throw new Error(`GitLab refused the merge request: ${payload.message ?? payload.error ?? `HTTP ${res.status}`}`);
    }

    return {
      number: Number(payload.iid ?? 0),
      url: String(payload.web_url ?? ""),
      state: String(payload.state ?? "opened"),
      provider: this.id,
    };
  }

  private async fetchMergeRequest(slug: string, number: number, token: string): Promise<GitLabMergeRequest> {
    const projectPath = encodeURIComponent(slug);
    const res = await fetch(`${this.baseUrl}/api/v4/projects/${projectPath}/merge_requests/${number}`, {
      headers: { "private-token": token },
    });
    const payload = (await res.json().catch(() => ({}))) as GitLabMergeRequest;
    if (!res.ok) {
      throw new Error(`GitLab could not read merge request !${number}: ${payload.message ?? payload.error ?? `HTTP ${res.status}`}`);
    }
    return payload;
  }

  async getChangeRequest(repo: { slug: string; remoteUrl: string | null }, number: number): Promise<ChangeRequestStatus> {
    const slug = parseRepoSlug(repo.remoteUrl) ?? repo.slug;
    const token = await this.token();
    if (!token) throw new Error("GitLab is not authenticated");

    const payload = await this.fetchMergeRequest(slug, number, token);
    const merged = payload.state === "merged";
    return {
      provider: this.id,
      number: Number(payload.iid ?? number),
      url: String(payload.web_url ?? ""),
      state: String(payload.state ?? "unknown"),
      merged,
      draft: gitlabDraft(payload),
      mergeable: merged ? true : payload.merge_status === "can_be_merged" ? true : payload.merge_status === "cannot_be_merged" ? false : null,
      mergeableState: gitlabMergeableState(payload, merged),
      headBranch: payload.source_branch ?? null,
      headSha: payload.sha ?? null,
      baseSha: payload.diff_refs?.base_sha ?? null,
      mergeCommitSha: payload.merge_commit_sha ?? null,
    };
  }

  /**
   * GitLab represents drafts in the title rather than a boolean REST field, so
   * marking one ready is a title update with the `Draft:`/`WIP:` prefix removed.
   */
  async markChangeRequestReady(input: { repo: { slug: string; remoteUrl: string | null }; number: number }): Promise<ChangeRequestStatus> {
    const slug = parseRepoSlug(input.repo.remoteUrl) ?? input.repo.slug;
    const token = await this.token();
    if (!token) throw new Error("GitLab is not authenticated");

    const current = await this.fetchMergeRequest(slug, input.number, token);
    if (!gitlabDraft(current)) return this.getChangeRequest(input.repo, input.number);

    const title = stripGitLabDraftPrefix(current.title ?? "");
    if (!title) throw new Error(`GitLab merge request !${input.number} has a draft title but no title to restore`);

    const projectPath = encodeURIComponent(slug);
    const res = await fetch(`${this.baseUrl}/api/v4/projects/${projectPath}/merge_requests/${input.number}`, {
      method: "PUT",
      headers: { "private-token": token, "content-type": "application/json" },
      body: JSON.stringify({ title }),
    });
    const payload = (await res.json().catch(() => ({}))) as GitLabMergeRequest;
    if (!res.ok) {
      throw new Error(
        `GitLab refused to mark merge request !${input.number} ready: ${payload.message ?? payload.error ?? `HTTP ${res.status}`}`,
      );
    }
    return this.getChangeRequest(input.repo, input.number);
  }

  async commentOnChangeRequest(input: { repo: { remoteUrl: string | null; slug: string }; number: number; body: string }): Promise<void> {
    const slug = parseRepoSlug(input.repo.remoteUrl) ?? input.repo.slug;
    const token = await this.token();
    if (!token) throw new Error("GitLab is not authenticated");
    const res = await fetch(
      `${this.baseUrl}/api/v4/projects/${encodeURIComponent(slug)}/merge_requests/${input.number}/notes`,
      {
        method: "POST",
        headers: { "private-token": token, "content-type": "application/json" },
        body: JSON.stringify({ body: input.body }),
      },
    );
    if (!res.ok) {
      const payload = (await res.json().catch(() => ({}))) as { message?: string; error?: string };
      throw new Error(
        `GitLab refused to comment on merge request !${input.number}: ${payload.message ?? payload.error ?? `HTTP ${res.status}`}`,
      );
    }
  }

  async mergeChangeRequest(input: MergeChangeRequestInput): Promise<MergeChangeRequestResult> {
    const slug = parseRepoSlug(input.repo.remoteUrl) ?? input.repo.slug;
    const token = await this.token();
    if (!token) throw new Error("GitLab is not authenticated");

    const projectPath = encodeURIComponent(slug);
    const res = await fetch(`${this.baseUrl}/api/v4/projects/${projectPath}/merge_requests/${input.number}/merge`, {
      method: "PUT",
      headers: { "private-token": token, "content-type": "application/json" },
      body: JSON.stringify({
        should_remove_source_branch: false,
        ...(input.sha ? { sha: input.sha } : {}),
      }),
    });

    const payload = (await res.json().catch(() => ({}))) as GitLabMergeRequest & { message?: string; error?: string };
    if (!res.ok || (payload.state && payload.state !== "merged" && payload.state !== "locked")) {
      throw new Error(
        `GitLab refused to merge merge request !${input.number}: ${payload.message ?? payload.error ?? `HTTP ${res.status}`}`,
      );
    }

    return {
      merged: true,
      sha: payload.merge_commit_sha ?? payload.sha ?? null,
      message: payload.state === "merged" ? "merged" : "merge accepted",
    };
  }

  /** The reason is a note on the merge request; the close is a `state_event`. */
  async closeChangeRequest(input: CloseChangeRequestInput): Promise<ChangeRequestStatus> {
    const slug = parseRepoSlug(input.repo.remoteUrl) ?? input.repo.slug;
    const token = await this.token();
    if (!token) throw new Error("GitLab is not authenticated");
    const base = `${this.baseUrl}/api/v4/projects/${encodeURIComponent(slug)}/merge_requests/${input.number}`;
    const headers = { "private-token": token, "content-type": "application/json" };
    const refused = async (res: Response) => {
      const payload = (await res.json().catch(() => ({}))) as { message?: string; error?: string };
      return new Error(`GitLab refused to close merge request !${input.number}: ${payload.message ?? payload.error ?? `HTTP ${res.status}`}`);
    };

    if (input.comment) {
      const res = await fetch(`${base}/notes`, { method: "POST", headers, body: JSON.stringify({ body: input.comment }) });
      if (!res.ok) throw await refused(res);
    }
    const res = await fetch(base, { method: "PUT", headers, body: JSON.stringify({ state_event: "close" }) });
    if (!res.ok) throw await refused(res);
    return this.getChangeRequest(input.repo, input.number);
  }

  async compare(remoteUrl: string, base: string, head: string): Promise<BranchComparison> {
    const slug = parseRepoSlug(remoteUrl);
    if (!slug) throw new Error(`Cannot parse the GitLab project from "${remoteUrl}"`);
    const token = await this.token();
    if (!token) throw new Error("GitLab is not authenticated");

    const query = new URLSearchParams({ from: base, to: head });
    const res = await fetch(`${this.baseUrl}/api/v4/projects/${encodeURIComponent(slug)}/repository/compare?${query}`, {
      headers: { "private-token": token },
    });
    const payload = (await res.json().catch(() => ({}))) as GitLabComparison;
    if (!res.ok) {
      const message = `GitLab could not compare ${base} with ${head}: ${payload.message ?? payload.error ?? `HTTP ${res.status}`}`;
      throw res.status === 404 ? new ForgeRefNotFoundError(message) : new Error(message);
    }

    const diffs = payload.diffs ?? [];
    const commits = payload.commits ?? [];
    return comparisonFromDiffs(diffs, {
      aheadBy: commits.length,
      commits: commits.map((commit) => ({ sha: String(commit.id ?? ""), subject: String(commit.title ?? "") })).reverse(),
      truncated: Boolean(payload.compare_timeout) || diffs.some((diff) => diff.too_large || diff.collapsed),
      url: String(payload.web_url ?? `${this.baseUrl}/${slug}/-/compare/${refPath(base)}...${refPath(head)}`),
    });
  }

  /**
   * A merge request's own diff.
   *
   * GitLab's comparison is empty once the target contains the source, and it
   * refuses a source branch the merge deleted; the merge request keeps its
   * changes. Paged to the same 300-file cap as a comparison.
   */
  async changeRequestDiff(remoteUrl: string, number: number): Promise<BranchComparison> {
    const slug = parseRepoSlug(remoteUrl);
    if (!slug) throw new Error(`Cannot parse the GitLab project from "${remoteUrl}"`);
    const token = await this.token();
    if (!token) throw new Error("GitLab is not authenticated");

    const diffs: GitLabDiff[] = [];
    for (let page = 1; diffs.length < COMPARE_FILE_LIMIT; page += 1) {
      const res = await fetch(
        `${this.baseUrl}/api/v4/projects/${encodeURIComponent(slug)}/merge_requests/${number}/diffs?per_page=100&page=${page}`,
        { headers: { "private-token": token } },
      );
      const payload = (await res.json().catch(() => ({}))) as GitLabDiff[] | { message?: string; error?: string };
      if (!res.ok) {
        const message = Array.isArray(payload) ? `HTTP ${res.status}` : payload.message ?? payload.error ?? `HTTP ${res.status}`;
        throw new Error(`GitLab could not read merge request !${number}: ${message}`);
      }
      const batch = Array.isArray(payload) ? payload : [];
      diffs.push(...batch);
      if (batch.length < 100) break;
    }
    return comparisonFromDiffs(diffs, {
      aheadBy: 0,
      commits: [],
      truncated: diffs.length >= COMPARE_FILE_LIMIT || diffs.some((diff) => diff.too_large || diff.collapsed),
      url: `${this.baseUrl}/${slug}/-/merge_requests/${number}`,
    });
  }
}

/** GitLab returns at most this many files for a comparison and pages the rest. */
const COMPARE_FILE_LIMIT = 300;

/** A GitLab diff's change, in the shape every diff route answers with. */
function comparisonFromDiffs(
  diffs: GitLabDiff[],
  fields: { aheadBy: number; commits: BranchComparison["commits"]; truncated: boolean; url: string },
): BranchComparison {
  return {
    ...fields,
    files: diffs.map((diff) => ({
      path: String(diff.new_path ?? diff.old_path ?? ""),
      ...changedLines(diff.diff ?? ""),
      status: gitlabDiffStatus(diff),
    })),
    patch: unifiedPatch(
      diffs.map((diff) => ({
        path: String(diff.new_path ?? diff.old_path ?? ""),
        previousPath: diff.old_path ?? null,
        status: gitlabDiffStatus(diff),
        hunks: diff.diff ?? "",
      })),
    ),
  };
}

function gitlabDiffStatus(diff: GitLabDiff): string {
  return diff.new_file ? "added" : diff.deleted_file ? "removed" : diff.renamed_file ? "renamed" : "modified";
}

interface GitLabDiff {
  old_path?: string;
  new_path?: string;
  diff?: string;
  new_file?: boolean;
  renamed_file?: boolean;
  deleted_file?: boolean;
  too_large?: boolean;
  collapsed?: boolean;
}

interface GitLabComparison {
  commits?: Array<{ id?: string; title?: string }>;
  diffs?: GitLabDiff[];
  compare_timeout?: boolean;
  web_url?: string;
  message?: string;
  error?: string;
}

/** GitLab sends hunks without counts; added and removed lines are the ones a hunk marks. */
function changedLines(hunks: string): { additions: number; deletions: number } {
  let additions = 0;
  let deletions = 0;
  for (const line of hunks.split("\n")) {
    if (line.startsWith("+") && !line.startsWith("+++")) additions += 1;
    else if (line.startsWith("-") && !line.startsWith("---")) deletions += 1;
  }
  return { additions, deletions };
}

interface GitLabMergeRequest {
  iid?: number;
  web_url?: string;
  state?: string;
  title?: string;
  draft?: boolean;
  work_in_progress?: boolean;
  merge_status?: string | null;
  detailed_merge_status?: string | null;
  has_conflicts?: boolean;
  source_branch?: string;
  sha?: string | null;
  merge_commit_sha?: string | null;
  diff_refs?: { base_sha?: string | null };
  message?: string;
  error?: string;
}

const GITLAB_DRAFT_PREFIX = /^\s*(?:(?:draft|wip)\s*:|\[(?:draft|wip)\]|\((?:draft|wip)\))\s*/i;

export function gitlabDraft(mr: GitLabMergeRequest): boolean {
  if (mr.draft === true || mr.work_in_progress === true) return true;
  return GITLAB_DRAFT_PREFIX.test(mr.title ?? "");
}

export function stripGitLabDraftPrefix(title: string): string {
  let next = title.trim();
  while (GITLAB_DRAFT_PREFIX.test(next)) next = next.replace(GITLAB_DRAFT_PREFIX, "").trim();
  return next;
}

function gitlabMergeableState(mr: GitLabMergeRequest, merged: boolean): string {
  if (merged) return "merged";
  if (gitlabDraft(mr)) return "draft";
  const detailed = (mr.detailed_merge_status ?? "").toLowerCase();
  const raw = (mr.merge_status ?? "").toLowerCase();
  if (mr.has_conflicts || detailed === "conflict" || raw === "cannot_be_merged") return "conflicting";
  if (detailed === "mergeable" || raw === "can_be_merged") return "mergeable";
  if (raw === "unchecked" || raw === "checking" || raw === "cannot_be_merged_recheck") return "unknown";
  return detailed || raw || "unknown";
}

export const gitlab = new GitLabProvider();
