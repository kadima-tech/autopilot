import {
  execTool,
  parseRepoSlug,
  remoteHost,
  type ChangeRequest,
  type ChangeRequestInput,
  type ChangeRequestStatus,
  type MergeChangeRequestInput,
  type MergeChangeRequestResult,
  type ProviderStatus,
  type RepoProvider,
} from "../../apps/api/src/domain/providers/types";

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
