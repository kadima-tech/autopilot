/**
 * Repository providers.
 *
 * The platform's own git model is provider-agnostic: a bare mirror, worktrees,
 * and branches. Everything past that — where the mirror came from and where a
 * change goes for review — belongs to a provider. GitHub is the first
 * implementation, not the design.
 *
 * A provider is optional infrastructure. When none is configured the local
 * mirror still integrates changes by fast-forward, which is why `local` is a
 * provider rather than a special case.
 */
import type { ChangeRequestStatus, ProviderCapabilities, ProviderStatus } from "@autopilot/contracts";
import type { Db } from "../../db";
import type { CiSource } from "./ci";
import type { DeploymentSource } from "./deployments";

export type { ChangeRequestStatus, ProviderCapabilities, ProviderStatus };

export interface RepoRef {
  /** `owner/name` on the provider. */
  slug: string;
  remoteUrl: string | null;
}

export interface ChangeRequestInput {
  repo: RepoRef;
  head: string;
  base: string;
  title: string;
  body: string;
  draft?: boolean;
}

export interface ChangeRequest {
  number: number;
  url: string;
  state: string;
  provider: string;
}

export interface MergeChangeRequestInput {
  repo: RepoRef;
  number: number;
  /**
   * Head sha the merge was reviewed against. Providers reject a stale value,
   * which keeps a merge from landing on code the caller never inspected.
   */
  sha?: string | null;
}

export interface CloseChangeRequestInput {
  repo: RepoRef;
  number: number;
  /** Posted on the change request before it is closed, so the forge says why. */
  comment?: string;
}

export interface MergeChangeRequestResult {
  merged: boolean;
  /**
   * Merge commit sha when the provider reports one. It may be absent on a
   * provider whose merge response omits it; callers must still verify that the
   * target branch advanced before recording success.
   */
  sha: string | null;
  message: string;
}

export interface BranchComparisonFile {
  path: string;
  additions: number;
  deletions: number;
  /** added, removed, modified or renamed. */
  status: string;
}

/** `head` against its merge base with `base`, as the forge computes it. */
export interface BranchComparison {
  /** Commits on `head` that `base` lacks. */
  aheadBy: number;
  behindBy?: number;
  files: BranchComparisonFile[];
  /** Newest first, like `git log`. */
  commits: Array<{ sha: string; subject: string }>;
  /** Unified diff of the files the forge returned hunks for; empty when it returned none. */
  patch: string;
  /** The forge left out files or hunks, so `files` and `patch` are not the whole change. */
  truncated: boolean;
  /** The comparison on the forge's own site. */
  url: string;
}

/** One file of a forge's comparison: its paths and the hunks, without the file header. */
export interface ComparedFile {
  path: string;
  previousPath?: string | null;
  status: string;
  hunks: string;
}

/** A `git diff` style patch from per-file hunks, which is how forges return a comparison. */
export function unifiedPatch(files: ComparedFile[]): string {
  return files
    .filter((file) => file.hunks.trim())
    .map((file) => {
      const before = file.previousPath || file.path;
      return [
        `diff --git a/${before} b/${file.path}`,
        `--- ${file.status === "added" ? "/dev/null" : `a/${before}`}`,
        `+++ ${file.status === "removed" ? "/dev/null" : `b/${file.path}`}`,
        file.hunks.replace(/\n$/, ""),
      ].join("\n");
    })
    .join("\n");
}

/** A branch or sha as a URL path, keeping the slashes of `ws/name`. */
export function refPath(ref: string): string {
  return ref.split("/").map(encodeURIComponent).join("/");
}

/** A repository on a forge, as the connected account sees it. */
export interface RepositoryChoice {
  forge: string;
  fullName: string;
  owner: string;
  name: string;
  private: boolean;
  defaultBranch: string | null;
  description: string | null;
  remoteUrl: string;
}

/** Why a forge's repository catalog could not answer. */
export type RepositoryCatalogState = "no_connection" | "needs_reauthorization" | "refused";

/** The forge has no such branch (or repository) to compare: nothing was pushed there under that name. */
/** A ref the forge does not have; the name crosses to the server, which says the branch is not pushed yet. */
export class ForgeRefNotFoundError extends Error {
  override name = "ForgeRefNotFoundError";
}

export class RepositoryCatalogError extends Error {
  constructor(
    readonly state: RepositoryCatalogState,
    message: string,
  ) {
    super(message);
    this.name = "RepositoryCatalogError";
  }
}

/**
 * The repositories a forge's connected account can reach, and the one thing it
 * can add: a new repository. Both throw `RepositoryCatalogError` with the
 * forge's real reason.
 */
export interface RepositoryCatalog {
  list(projectId: string, query?: string): Promise<{ repositories: RepositoryChoice[]; truncated: boolean }>;
  /** The accounts and organisations a repository can be created under, the connected account first. */
  owners?(): Promise<string[]>;
  create(input: {
    owner?: string;
    name: string;
    visibility: "private" | "public";
    description?: string;
  }): Promise<RepositoryChoice>;
}

export interface RepoProvider {
  /** Live CI state for a repository, when this provider runs or reports CI. */
  ci?: CiSource;
  /** Deployments, releases and tags, when this forge records them: what environment detection reads. */
  deployments?: DeploymentSource;
  /** What its CI is called ("GitHub Actions", "GitLab CI"); `label` when absent. */
  ciLabel?: string;
  /** Repository discovery and creation on this forge, when it offers them. */
  repositories?: RepositoryCatalog;
  /**
   * A remote whose host (lowercased) contains one of these is this forge's;
   * the first registered forge that matches owns it. Data rather than a
   * function, so the Rust server resolves remotes the same way.
   */
  remoteHostsContaining?: readonly string[];
  /** What a change request is called there: "pull request", "merge request". */
  changeNoun?: string;
  /** The state a merged change request is recorded with ("merged" where the forge has that state, else "closed"). */
  mergedState?: "merged" | "closed";
  /** Environment that lets git reach `remoteUrl` with this forge's credential; empty when it has none. */
  gitEnv?(remoteUrl: string | null): Promise<NodeJS.ProcessEnv>;
  /**
   * A run's git command was refused. Persist the same reconnect state the
   * forge's REST path uses and return the message naming the account and scope
   * to fix, or null when this provider cannot name it.
   */
  gitAuthFailure?(input: {
    db: Db;
    projectId: string;
    remoteUrl: string;
    error: string;
  }): Promise<string | null>;
  /** A token for this forge's API, when one is available. */
  token?(): Promise<string | null>;
  id: string;
  label: string;
  /** Probe credentials/config. Must never throw: absence is a normal answer. */
  detect(): Promise<ProviderStatus>;
  /** Push `branch` to the provider's remote. Throws with an actionable message. */
  push(repoPath: string, branch: string, remoteUrl: string, targetBranch?: string): Promise<void>;
  createChangeRequest(input: ChangeRequestInput): Promise<ChangeRequest>;
  /** Read live mergeability. A stale local mirror is not evidence of anything. */
  getChangeRequest(repo: RepoRef, number: number): Promise<ChangeRequestStatus>;
  /**
   * Take a draft out of draft state so it can be reviewed and merged. Providers
   * that do not support drafts still implement this as an idempotent read.
   */
  markChangeRequestReady(input: { repo: RepoRef; number: number }): Promise<ChangeRequestStatus>;
  /** Merge through the provider. A local fast-forward is not a merge. */
  mergeChangeRequest(input: MergeChangeRequestInput): Promise<MergeChangeRequestResult>;
  /**
   * Post feedback on a change request and leave it open. Optional: a provider
   * without it cannot carry a review comment, and the caller fails closed.
   */
  commentOnChangeRequest?(input: { repo: RepoRef; number: number; body: string }): Promise<void>;
  /**
   * Close a change request without merging it, for work that was abandoned or
   * superseded. Returns the forge's reading after the close. Optional: a
   * provider without change requests has nothing to close.
   */
  closeChangeRequest?(input: CloseChangeRequestInput): Promise<ChangeRequestStatus>;
  /** What `head` adds to `base`, read from the forge so no clone is needed. Throws when either ref is missing there. */
  compare(remoteUrl: string, base: string, head: string): Promise<BranchComparison>;
  /**
   * What a change request changed, read from the forge by its number.
   *
   * A branch comparison cannot answer this after merge: the base already
   * contains the head, and the forge may have deleted the branch. This is the
   * change request's own diff, so the Changes panel still shows the work.
   * Optional: a provider without it reports the comparison's failure instead.
   */
  changeRequestDiff?(remoteUrl: string, number: number): Promise<BranchComparison>;
}

/** `git@github.com:owner/name.git` and `https://host/owner/name` → `owner/name`. */
export function parseRepoSlug(remoteUrl: string | null): string | null {
  if (!remoteUrl) return null;
  const trimmed = remoteUrl.trim().replace(/\/+$/, "").replace(/\.git$/, "");
  const ssh = /^[^@]+@[^:]+:(.+)$/.exec(trimmed);
  if (ssh?.[1]) return ssh[1];
  try {
    const url = new URL(trimmed);
    const path = url.pathname.replace(/^\/+/, "");
    return path || null;
  } catch {
    return null;
  }
}

export function remoteHost(remoteUrl: string | null): string | null {
  if (!remoteUrl) return null;
  const ssh = /^[^@]+@([^:]+):/.exec(remoteUrl);
  if (ssh?.[1]) return ssh[1];
  try {
    return new URL(remoteUrl).host || null;
  } catch {
    return null;
  }
}

/** Runs a CLI command without a shell; resolves with output and exit code. */
export async function execTool(
  command: string,
  args: string[],
  opts: { cwd?: string; timeoutMs?: number; env?: NodeJS.ProcessEnv } = {},
): Promise<{ ok: boolean; stdout: string; stderr: string }> {
  const { execFile } = await import("node:child_process");
  return new Promise((resolve) => {
    execFile(
      command,
      args,
      {
        cwd: opts.cwd,
        timeout: opts.timeoutMs ?? 30_000,
        maxBuffer: 16 * 1024 * 1024,
        env: { ...process.env, ...opts.env, GIT_TERMINAL_PROMPT: "0" },
      },
      (err, stdout, stderr) => {
        const failed = Boolean(err);
        resolve({
          ok: !failed,
          stdout: String(stdout ?? ""),
          stderr: String(stderr ?? "") || (failed ? String((err as Error).message ?? "") : ""),
        });
      },
    );
  });
}
