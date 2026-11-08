import { execTool, parseRepoSlug, remoteHost, type ChangeRequest, type ChangeRequestInput, type ProviderStatus, type RepoProvider } from "./types";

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

  private get baseUrl(): string {
    const host = process.env.GITLAB_HOST ?? "gitlab.com";
    return host.startsWith("http") ? host.replace(/\/+$/, "") : `https://${host}`;
  }

  private async token(): Promise<string | null> {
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

  async push(repoPath: string, branch: string, remoteUrl: string): Promise<void> {
    const result = await execTool("git", ["-C", repoPath, "push", remoteUrl, `${branch}:${branch}`], { timeoutMs: 120_000 });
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
        title: input.title,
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
}

export const gitlab = new GitLabProvider();
