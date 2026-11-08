import { execTool, parseRepoSlug, type ChangeRequest, type ChangeRequestInput, type ProviderStatus, type RepoProvider } from "./types";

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

  async push(repoPath: string, branch: string, remoteUrl: string): Promise<void> {
    const result = await execTool("git", ["-C", repoPath, "push", remoteUrl, `${branch}:${branch}`], {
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
}

export const github = new GitHubProvider();
