import { execFile } from "node:child_process";
import { randomUUID } from "node:crypto";
import { existsSync } from "node:fs";
import { mkdir, readdir, rename, rm } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import { forgeGitEnv } from "./providers";

/** Runs `fn` holding a lock other processes writing the same mirror also take. */
export type MirrorLock = <T>(mirrorPath: string, fn: () => Promise<T>) => Promise<T>;

export { forgeRefused } from "./git-errors";

const run = promisify(execFile);

/** Generous: the control plane may be a small machine cloning a large repository. */
export const GIT_NETWORK_TIMEOUT_MS = 30 * 60 * 1000;

/** A clone or fetch that was stopped at the network timeout. */
export class GitTimeoutError extends Error {}

/** `timeoutMs` bounds a network operation (clone, fetch); 0 means no limit. */
async function git(args: string[], cwd?: string, extraEnv: NodeJS.ProcessEnv = {}, timeoutMs = 0): Promise<string> {
  try {
    const { stdout } = await run("git", args, {
      cwd,
      maxBuffer: 64 * 1024 * 1024,
      timeout: timeoutMs,
      env: {
        ...process.env,
        ...extraEnv,
        GIT_TERMINAL_PROMPT: "0",
        GIT_AUTHOR_NAME: process.env.GIT_AUTHOR_NAME ?? "Autopilot",
        GIT_AUTHOR_EMAIL: process.env.GIT_AUTHOR_EMAIL ?? "agent@localhost",
        GIT_COMMITTER_NAME: process.env.GIT_COMMITTER_NAME ?? "Autopilot",
        GIT_COMMITTER_EMAIL: process.env.GIT_COMMITTER_EMAIL ?? "agent@localhost",
      },
    });
    return stdout.trim();
  } catch (err) {
    if (timeoutMs > 0 && (err as { killed?: boolean }).killed) {
      const operation = args.includes("clone") ? "clone" : "fetch";
      throw new GitTimeoutError(
        `git ${operation} did not finish within ${formatTimeout(timeoutMs)} and was stopped; the remote may be unreachable or too slow`,
      );
    }
    throw err;
  }
}

function formatTimeout(ms: number): string {
  return ms >= 60_000 ? `${Math.round(ms / 60_000)} minutes` : `${ms} ms`;
}

/**
 * Where a new workstream should start.
 *
 * With a remote, the answer is the *fetched* tracking ref, never the mirror's
 * local branch: the local branch is only as fresh as the last integration, so
 * starting from it would silently put new work on stale history.
 */
export function baseRefFor(remoteUrl: string | null | undefined, baseBranch: string): string {
  return remoteUrl?.trim() ? `refs/remotes/origin/${baseBranch}` : `refs/heads/${baseBranch}`;
}

export interface DiffStat {
  files: number;
  additions: number;
  deletions: number;
}

export interface DiffResult extends DiffStat {
  patch: string;
}

function parseShortstat(shortstat: string): DiffStat {
  return {
    files: Number(/(\d+) files? changed/.exec(shortstat)?.[1] ?? 0),
    additions: Number(/(\d+) insertions?/.exec(shortstat)?.[1] ?? 0),
    deletions: Number(/(\d+) deletions?/.exec(shortstat)?.[1] ?? 0),
  };
}

/**
 * Keeps git inside a 512 MB control plane: one pack thread, and caps on the
 * delta window, the delta caches and how much pack data is mapped at once.
 */
const MIRROR_MEMORY_LIMITS: ReadonlyArray<readonly [string, string]> = [
  ["pack.threads", "1"],
  ["pack.windowMemory", "64m"],
  ["pack.deltaCacheSize", "32m"],
  ["core.packedGitLimit", "128m"],
  ["core.packedGitWindowSize", "16m"],
  ["core.deltaBaseCacheLimit", "32m"],
];

/**
 * Where a finished workstream's last checked-out commit is kept once its
 * checkout is removed; the worker keeps the same ref in its own repository cache.
 */
export function releasedRef(workstreamId: string): string {
  return `refs/autopilot/released/${workstreamId}`;
}

/**
 * C7 — worktree-centric workspace model.
 *
 * Every unit of parallel work gets its own git worktree, so agents never share
 * a working copy: no stashing, no checkout races, no dirty-tree contamination.
 * Commits are the integration currency, and branch topology is decided by the
 * platform rather than by whatever the harness happens to do internally.
 *
 * Layout:
 *   .data/repos/<repoId>.git                  bare mirror (single source of truth)
 *   .data/worktrees/<wsId>/home               the workstream's own branch
 *   .data/worktrees/<wsId>/<runId>            one branch per run attempt
 */
export class RepoManager {
  private locks = new Map<string, Promise<unknown>>();
  private dataDir: string;

  constructor(
    dataDir: string,
    private networkTimeoutMs = GIT_NETWORK_TIMEOUT_MS,
    private crossProcessLock: MirrorLock | null = null,
  ) {
    // Absolute paths matter: git resolves worktree paths relative to the
    // repository, which is not where the platform's data dir lives.
    this.dataDir = path.resolve(dataDir);
  }

  mirrorPath(repoId: string): string {
    return path.join(this.dataDir, "repos", `${repoId}.git`);
  }

  homePath(workstreamId: string): string {
    return path.join(this.dataDir, "worktrees", workstreamId, "home");
  }

  runPath(workstreamId: string, runId: string): string {
    return path.join(this.dataDir, "worktrees", workstreamId, "runs", runId);
  }

  /**
   * A repository's main-branch checkout, for the planning view's terminals.
   *
   * It lives beside, never inside, the workstream worktrees
   * (`.data/main/<repoId>`) and is a detached worktree of the mirror, so a
   * shell there cannot disturb a running workstream. It follows the default
   * branch's latest known commit while it is clean; local edits are kept.
   */
  mainPath(repoId: string): string {
    return path.join(this.dataDir, "main", repoId);
  }

  /**
   * The mirror to work from: the stored one when it is a repository, else the
   * platform's own path, cloned from the remote. A project whose mirror was
   * never made (or was lost) needs no setup from the user.
   */
  private async usableMirror(repoId: string, mirrorPath: string, remoteUrl: string | null): Promise<string> {
    if (await git(["-C", mirrorPath, "rev-parse", "--git-dir"]).then(() => true, () => false)) return mirrorPath;
    if (!remoteUrl?.trim()) {
      throw new Error("Autopilot has no copy of this repository yet and no remote to clone it from. Add the repository's remote URL in the project settings and try again.");
    }
    return this.ensureMirror(repoId, remoteUrl);
  }

  private async fetchRefspec(mirrorPath: string, remoteUrl: string, refspec: string): Promise<void> {
    const env = await forgeGitEnv(remoteUrl);
    await this.withLock(mirrorPath, () =>
      git(["-C", mirrorPath, "fetch", "--no-tags", remoteUrl, refspec], undefined, env, this.networkTimeoutMs),
    );
  }

  /**
   * A commit for the default branch that always exists once the mirror has any
   * history: the fetched tracking ref, then (after refreshing every branch)
   * the local branch, the mirror's HEAD, and finally any branch at all.
   */
  private async defaultBranchCommit(mirrorPath: string, remoteUrl: string | null, defaultBranch: string): Promise<string> {
    if (remoteUrl?.trim()) {
      const fetched = await this.fetchBase(mirrorPath, remoteUrl, defaultBranch).then(() => true, () => false);
      if (!fetched) {
        await this.fetchRefspec(mirrorPath, remoteUrl, "+refs/heads/*:refs/remotes/origin/*").catch(() => undefined);
      }
    }
    const candidates = [baseRefFor(remoteUrl, defaultBranch), `refs/heads/${defaultBranch}`, "refs/remotes/origin/HEAD", "HEAD"];
    const others = await git(["-C", mirrorPath, "for-each-ref", "--format=%(refname)", "refs/remotes/origin", "refs/heads"]).catch(() => "");
    candidates.push(...others.split("\n").map((line) => line.trim()).filter((line) => line && !line.endsWith("/HEAD")));
    for (const ref of candidates) {
      const commit = await git(["-C", mirrorPath, "rev-parse", "--verify", "--quiet", `${ref}^{commit}`]).catch(() => "");
      if (commit) return commit;
    }
    throw new Error(
      `Autopilot refreshed this repository's copy but the remote has no commits to open a terminal on (looked for ${defaultBranch}). Push a first commit to the repository, then try again.`,
    );
  }

  async ensureMainCheckout(
    repoId: string,
    mirrorPath: string,
    remoteUrl: string | null,
    defaultBranch: string,
  ): Promise<string> {
    const target = this.mainPath(repoId);
    const mirror = await this.usableMirror(repoId, mirrorPath, remoteUrl);
    const commit = await this.defaultBranchCommit(mirror, remoteUrl, defaultBranch);
    return this.withLock(mirror, async () => {
      if (existsSync(path.join(target, ".git"))) {
        const dirty = await git(["-C", target, "status", "--porcelain"]).catch(() => "dirty");
        if (!dirty) await git(["-C", target, "checkout", "--detach", "--quiet", commit]).catch(() => undefined);
        return target;
      }
      await mkdir(path.dirname(target), { recursive: true });
      await git(["-C", mirror, "worktree", "prune"]).catch(() => undefined);
      await git(["-C", mirror, "worktree", "add", "--detach", "--force", target, commit]);
      return target;
    });
  }

  /**
   * A workstream's `home` checkout on this machine, made when it is missing,
   * for a terminal on a workstream that ran elsewhere or was released.
   *
   * The branch is brought in from the remote when it is there; a local branch
   * is only ever fast-forwarded, never rewound, so unmerged commits survive. A
   * branch that exists nowhere starts from the default branch. An existing
   * checkout is returned untouched.
   */
  async ensureHomeCheckout(
    workstreamId: string,
    repoId: string,
    mirrorPath: string,
    remoteUrl: string | null,
    branch: string,
    baseBranch: string,
  ): Promise<string> {
    const home = this.homePath(workstreamId);
    if (existsSync(path.join(home, ".git"))) return home;
    const mirror = await this.usableMirror(repoId, mirrorPath, remoteUrl);
    const local = `refs/heads/${branch}`;
    const tracking = `refs/remotes/origin/${branch}`;
    if (remoteUrl?.trim()) {
      await this.fetchRefspec(mirror, remoteUrl, `+refs/heads/${branch}:${tracking}`).catch(() => undefined);
    }
    const remoteSha = await git(["-C", mirror, "rev-parse", "--verify", "--quiet", `${tracking}^{commit}`]).catch(() => "");
    if (!(await this.hasRef(mirror, local))) {
      const start = remoteSha || (await this.defaultBranchCommit(mirror, remoteUrl, baseBranch));
      await this.withLock(mirror, () => git(["-C", mirror, "update-ref", local, start]));
    } else if (remoteSha && (await this.isAncestor(mirror, local, remoteSha))) {
      await this.withLock(mirror, () => git(["-C", mirror, "update-ref", local, remoteSha]));
    }
    await this.resetTo(mirror, home, branch);
    return home;
  }

  /** The workstreams that have a checkout on disk. */
  async checkedOutWorkstreams(): Promise<string[]> {
    const entries = await readdir(path.join(this.dataDir, "worktrees"), { withFileTypes: true }).catch(() => []);
    return entries.filter((entry) => entry.isDirectory()).map((entry) => entry.name);
  }

  /**
   * Serialise mutations per mirror path; git's own lock files are not a scheduler.
   * The cross-process lock serialises them with the Rust server's writes too.
   */
  private withLock<T>(key: string, fn: () => Promise<T>): Promise<T> {
    const prev = this.locks.get(key) ?? Promise.resolve();
    const locked = () => (this.crossProcessLock ? this.crossProcessLock(key, fn) : fn());
    const next = prev.then(locked, locked);
    this.locks.set(
      key,
      next.then(
        () => undefined,
        () => undefined,
      ),
    );
    return next;
  }

  async ensureMirror(repoId: string, remoteUrl: string | null): Promise<string> {
    const target = this.mirrorPath(repoId);
    return this.withLock(target, async () => {
      let present = false;
      try {
        await git(["-C", target, "rev-parse", "--git-dir"]);
        present = true;
      } catch {
        /* not initialised yet */
      }
      if (!present) {
        if (!remoteUrl) throw new Error("No remote URL or local source path to clone from");
        await this.cloneMirror(remoteUrl, target);
      }
      await this.ensureMirrorConfig(target);
      return target;
    });
  }

  /**
   * Clone into a sibling directory and rename it into place, so a clone that
   * is killed half-way never leaves a `target` that blocks the next attempt.
   * The caller has established that `target` is not a repository: whatever is
   * there, and any partial an earlier attempt left, is removed first.
   */
  private async cloneMirror(remoteUrl: string, target: string): Promise<void> {
    const reposDir = path.join(this.dataDir, "repos");
    const name = path.basename(target);
    if (path.dirname(target) !== reposDir) throw new Error(`Refusing to clone outside ${reposDir}: ${target}`);
    await mkdir(reposDir, { recursive: true });
    for (const entry of await readdir(reposDir)) {
      if (entry === name || entry.startsWith(`${name}.partial-`)) await rm(path.join(reposDir, entry), { recursive: true, force: true });
    }
    const partial = `${target}.partial-${randomUUID()}`;
    try {
      await git(["clone", "--bare", remoteUrl, partial], undefined, await forgeGitEnv(remoteUrl), this.networkTimeoutMs);
      await rename(partial, target);
    } catch (err) {
      await rm(partial, { recursive: true, force: true });
      throw err;
    }
  }

  /**
   * The mirror, seeded from a local checkout when there is one (fast, no
   * network) with `origin` still pointing at the real remote.
   */
  async prepareMirror(repoId: string, sourcePath: string | null, remoteUrl: string | null): Promise<string> {
    const repoPath = await this.ensureMirror(repoId, sourcePath ?? remoteUrl);
    if (sourcePath && remoteUrl) await this.setRemote(repoPath, remoteUrl);
    return repoPath;
  }

  /**
   * Give the bare mirror the same fetch mapping a normal clone gets.
   *
   * `git clone --bare` writes no `remote.origin.fetch`, so `git fetch origin
   * main` updates only FETCH_HEAD and leaves `origin/main` stale. An agent that
   * follows the conflict instructions (`fetch`, then merge `origin/main`) would
   * merge old base code. With the refspec, the tracking ref is current.
   */
  private async ensureMirrorConfig(repoPath: string): Promise<void> {
    await git([
      "-C",
      repoPath,
      "config",
      "--replace-all",
      "remote.origin.fetch",
      "+refs/heads/*:refs/remotes/origin/*",
    ]);
    // Conflict-fix runs may write objects/refs/reflogs through their sandbox,
    // but not the mirror root. Auto-gc would want to write packed-refs and
    // gc.log there, so the platform keeps maintenance for itself.
    await git(["-C", repoPath, "config", "gc.auto", "0"]);
    await git(["-C", repoPath, "config", "maintenance.auto", "false"]);
    for (const [key, value] of MIRROR_MEMORY_LIMITS) await git(["-C", repoPath, "config", key, value]);
  }

  async hasRef(repoPath: string, ref: string): Promise<boolean> {
    try {
      await git(["-C", repoPath, "rev-parse", "--verify", `${ref}^{commit}`]);
      return true;
    } catch {
      return false;
    }
  }

  /**
   * Keep the mirror's `origin` pointing at the real remote: pushes and
   * base-branch fetches must target it even when the mirror was seeded from a
   * local checkout. The call is idempotent.
   */
  async setRemote(repoPath: string, remoteUrl: string): Promise<void> {
    await this.withLock(repoPath, async () => {
      await git(["-C", repoPath, "remote", "set-url", "origin", remoteUrl]);
      await this.ensureMirrorConfig(repoPath);
    });
  }

  async deleteRef(repoPath: string, ref: string): Promise<void> {
    await git(["-C", repoPath, "update-ref", "-d", ref]).catch(() => undefined);
  }

  async revParse(repoPath: string, ref: string): Promise<string> {
    return git(["-C", repoPath, "rev-parse", `${ref}^{commit}`]);
  }

  /**
   * Read-only views of one commit, used to inventory the current product for a
   * design pass. Both are pure reads: no checkout, no index, no branch move.
   */
  async listTree(repoPath: string, ref: string): Promise<string[]> {
    const out = await git(["-C", repoPath, "ls-tree", "-r", "--name-only", ref]);
    return out.split("\n").map((line) => line.trim()).filter(Boolean);
  }

  async readFileAt(repoPath: string, ref: string, filePath: string): Promise<string> {
    return git(["-C", repoPath, "show", `${ref}:${filePath}`]);
  }

  /**
   * Fetch one base branch into an explicit tracking ref.
   *
   * `git clone --bare` does not create `refs/remotes/origin/*`, so a plain
   * `git fetch origin main` is not enough to compare a bare mirror with its
   * remote. The refspec makes the fetched sha addressable without relying on
   * FETCH_HEAD, which another concurrent fetch could overwrite.
   */
  async fetchBase(repoPath: string, remoteUrl: string, baseBranch: string): Promise<{ sha: string; ref: string }> {
    const ref = `refs/remotes/origin/${baseBranch}`;
    return this.withLock(repoPath, async () => {
      await git(["-C", repoPath, "fetch", "--no-tags", remoteUrl, `+refs/heads/${baseBranch}:${ref}`], undefined, await forgeGitEnv(remoteUrl), this.networkTimeoutMs);
      return { sha: await git(["-C", repoPath, "rev-parse", `${ref}^{commit}`]), ref };
    });
  }

  /**
   * Copy one branch from a local checkout (or a remote) into the mirror.
   *
   * An imported Conductor workstream may have been created after the mirror was
   * seeded. Fetching the branch is what makes its diff readable before the
   * first Autopilot run has done any work.
   */
  async fetchBranch(repoPath: string, from: string, branch: string): Promise<void> {
    await this.withLock(repoPath, async () => {
      await git([
        "-C",
        repoPath,
        "fetch",
        "--no-tags",
        from,
        `+refs/heads/${branch}:refs/heads/${branch}`,
      ], undefined, await forgeGitEnv(from), this.networkTimeoutMs);
    });
  }

  async isAncestor(repoPath: string, ancestor: string, descendant: string): Promise<boolean> {
    return git(["-C", repoPath, "merge-base", "--is-ancestor", ancestor, descendant])
      .then(() => true)
      .catch(() => false);
  }

  /**
   * The best common ancestor of two commits, or null when they share none.
   *
   * A branch's work is what it added since this point; diffing from the base
   * tip instead would also show the base's later commits, in reverse.
   */
  async mergeBase(repoPath: string, left: string, right: string): Promise<string | null> {
    return git(["-C", repoPath, "merge-base", left, right])
      .then((out) => out.split("\n")[0]?.trim() || null)
      .catch(() => null);
  }

  /**
   * Point `branch` at `baseRef` without a checkout; an existing branch is kept.
   * The worktree is added when a run is leased (`resetTo`).
   */
  async createBranch(repoPath: string, branch: string, baseRef: string): Promise<void> {
    await this.withLock(repoPath, async () => {
      if (await this.hasRef(repoPath, `refs/heads/${branch}`)) return;
      await git(["-C", repoPath, "update-ref", `refs/heads/${branch}`, await this.revParse(repoPath, baseRef)]);
    });
  }

  async removeWorktree(repoPath: string, worktreePath: string): Promise<void> {
    await this.withLock(repoPath, async () => {
      try {
        await git(["-C", repoPath, "worktree", "remove", "--force", worktreePath]);
      } catch {
        /* already gone */
      }
      try {
        await git(["-C", repoPath, "worktree", "prune"]);
      } catch {
        /* ignore */
      }
    });
  }

  /**
   * Remove a workstream's checkout (`worktrees/<wsId>`, its home and any run
   * worktrees) once the workstream is finished: merged or archived. The branch
   * stays in the mirror, so a later run checks it out again.
   *
   * Only the home's commit is kept, under `releasedRef`, so the checkout can be
   * restored even if the branch moves on. Uncommitted files are not kept: the
   * platform commits every run's work, so they are recoverable from it.
   * Returns the kept commit, if there was a checkout.
   */
  async releaseWorkstream(repoPath: string, workstreamId: string): Promise<string | null> {
    const home = this.homePath(workstreamId);
    const kept = await this.withLock(repoPath, async () => {
      const head = await git(["-C", home, "rev-parse", "--verify", "HEAD^{commit}"]).catch(() => "");
      if (!head) return null;
      await git(["-C", repoPath, "update-ref", releasedRef(workstreamId), head]).catch(() => "");
      return head;
    });
    const root = path.dirname(home);
    for (const worktree of await this.worktreeList(repoPath).catch(() => [])) {
      if (worktree.path === root || worktree.path.startsWith(root + path.sep)) await this.removeWorktree(repoPath, worktree.path);
    }
    await rm(root, { recursive: true, force: true });
    await this.withLock(repoPath, () => git(["-C", repoPath, "worktree", "prune"]).catch(() => ""));
    return kept;
  }

  /**
   * Put a workstream's worktree on its branch, at the branch tip, clean.
   *
   * Every turn of a workstream runs in the same worktree — harness sessions are
   * keyed by working directory, and a stable path is what makes continuation
   * possible. This also guarantees a turn starts from committed state rather
   * than whatever a failed attempt left behind.
   *
   * With `keep`, uncommitted work an interrupted attempt left on the branch is
   * committed under that subject first, so the retry continues from it instead
   * of the reset discarding it. Returns the kept commit, if any.
   */
  async resetTo(repoPath: string, worktreePath: string, branch: string, keep?: string): Promise<string | null> {
    return this.withLock(repoPath, async () => {
      await mkdir(path.dirname(worktreePath), { recursive: true });

      let present = false;
      try {
        await git(["-C", worktreePath, "rev-parse", "--git-dir"]);
        present = true;
      } catch {
        present = false;
      }

      let kept: string | null = null;
      if (present && keep) kept = await this.keepLeftovers(worktreePath, branch, keep);

      if (!present) {
        const exists = await this.hasRef(repoPath, `refs/heads/${branch}`);
        if (exists) {
          await git(["-C", repoPath, "worktree", "add", "--force", worktreePath, branch]);
        } else {
          await git(["-C", repoPath, "worktree", "add", "-b", branch, worktreePath, "HEAD"]);
        }
      }

      await git(["-C", worktreePath, "checkout", "--force", branch]);
      await git(["-C", worktreePath, "reset", "--hard", "HEAD"]);
      // Untracked leftovers from a failed attempt belong to that attempt. Ignored
      // paths (the .autopilot scratch area) are deliberately left alone.
      await git(["-C", worktreePath, "clean", "-fd", "--quiet"]);
      return kept;
    });
  }

  /**
   * Commit what an interrupted attempt left uncommitted, when that is safe: the
   * worktree is on the workstream branch and holds no merge in progress (a
   * half-resolved conflict must never be committed; the reset discards it).
   * Best-effort: a failure leaves the reset to proceed as before.
   */
  private async keepLeftovers(worktreePath: string, branch: string, subject: string): Promise<string | null> {
    try {
      if ((await this.currentBranch(worktreePath)) !== branch) return null;
      const merging = await git(["-C", worktreePath, "rev-parse", "-q", "--verify", "MERGE_HEAD"]).catch(() => "");
      if (merging || (await git(["-C", worktreePath, "ls-files", "--unmerged"]))) return null;
      return (await this.commitAll(worktreePath, subject))?.sha ?? null;
    } catch {
      return null;
    }
  }

  async currentSha(worktreePath: string): Promise<string> {
    return git(["-C", worktreePath, "rev-parse", "HEAD"]);
  }

  async currentBranch(worktreePath: string): Promise<string> {
    return git(["-C", worktreePath, "rev-parse", "--abbrev-ref", "HEAD"]);
  }

  async commitAll(
    worktreePath: string,
    message: string,
  ): Promise<{ sha: string; subject: string; files: string[] } | null> {
    await git(["-C", worktreePath, "add", "-A"]);
    const status = await git(["-C", worktreePath, "status", "--porcelain"]);
    if (!status) return null;
    await git(["-C", worktreePath, "commit", "-m", message]);
    const sha = await git(["-C", worktreePath, "rev-parse", "HEAD"]);
    const subject = await git(["-C", worktreePath, "log", "-1", "--format=%s"]);
    const files = (await git(["-C", worktreePath, "diff-tree", "--no-commit-id", "--name-only", "-r", "HEAD", "HEAD~1"]))
      .split("\n")
      .filter(Boolean);
    return { sha, subject, files };
  }

  async diff(repoPath: string, base: string, head: string): Promise<DiffResult> {
    const patch = await git(["-C", repoPath, "diff", "--no-color", `${base}..${head}`]);
    return { patch, ...(await this.diffStat(repoPath, base, head).catch(() => parseShortstat(""))) };
  }

  /** The counts of `diff` without building the patch, which for a large change is most of its memory. */
  async diffStat(repoPath: string, base: string, head: string): Promise<DiffStat> {
    return parseShortstat(await git(["-C", repoPath, "diff", "--shortstat", `${base}..${head}`]));
  }

  /**
   * What a branch changed since it left its base, however far the base moved
   * on and whether or not it was merged back in. The fetched base is
   * preferred: the mirror's own copy can be older than what the branch merged.
   */
  async branchDiffStat(repoPath: string, baseBranch: string, head: string): Promise<DiffStat> {
    const fetched = `refs/remotes/origin/${baseBranch}`;
    const base = (await this.hasRef(repoPath, fetched)) ? fetched : baseBranch;
    return parseShortstat(await git(["-C", repoPath, "diff", "--shortstat", `${base}...${head}`]));
  }

  /**
   * Diff a live checkout against a base ref.
   *
   * Unlike `diff(base, head)` this includes the working tree, which is where an
   * imported Conductor workspace keeps work that was never committed.
   */
  async diffWorktree(worktreePath: string, base: string): Promise<DiffResult> {
    const patch = await git(["-C", worktreePath, "diff", "--no-color", base]);
    const shortstat = await git(["-C", worktreePath, "diff", "--shortstat", base]).catch(() => "");
    return { patch, ...parseShortstat(shortstat) };
  }

  async diffNumstatWorktree(
    worktreePath: string,
    base: string,
  ): Promise<Array<{ path: string; additions: number; deletions: number }>> {
    const out = await git(["-C", worktreePath, "diff", "--numstat", base]);
    return out
      .split("\n")
      .filter(Boolean)
      .map((line) => {
        const [add, del, file] = line.split("\t");
        return { path: file ?? "", additions: Number(add) || 0, deletions: Number(del) || 0 };
      });
  }

  async diffNames(repoPath: string, base: string, head: string): Promise<string[]> {
    const out = await git(["-C", repoPath, "diff", "--name-only", `${base}..${head}`]);
    return out.split("\n").filter(Boolean);
  }

  async diffNumstat(repoPath: string, base: string, head: string): Promise<Array<{ path: string; additions: number; deletions: number }>> {
    const out = await git(["-C", repoPath, "diff", "--numstat", `${base}..${head}`]);
    return out
      .split("\n")
      .filter(Boolean)
      .map((line) => {
        const [add, del, file] = line.split("\t");
        return { path: file ?? "", additions: Number(add) || 0, deletions: Number(del) || 0 };
      });
  }

  async logRange(repoPath: string, range: string): Promise<Array<{ sha: string; subject: string }>> {
    const out = await git(["-C", repoPath, "log", "--format=%H%x00%s", range]);
    return out
      .split("\n")
      .filter(Boolean)
      .map((line) => {
        const [sha, subject] = line.split("\u0000");
        return { sha: sha ?? "", subject: subject ?? "" };
      });
  }

  /**
   * Read-only conflict check between a branch and the base it will merge into.
   *
   * `merge-tree --write-tree` (git 2.38+) computes the merge without touching a
   * worktree. Exit 1 is a real conflict; anything else means the check could not
   * run (old git, missing ref), which is reported as unknown rather than used to
   * block a legitimate change request.
   */
  /** Commits on `headRef` that `baseRef` lacks; null when either ref cannot be read. */
  async commitsAhead(repoPath: string, baseRef: string, headRef: string): Promise<number | null> {
    try {
      const count = Number(await git(["-C", repoPath, "rev-list", "--count", `${baseRef}..${headRef}`]));
      return Number.isFinite(count) ? count : null;
    } catch {
      return null;
    }
  }

  async hasMergeConflict(repoPath: string, baseRef: string, headRef: string): Promise<boolean | null> {
    return (await this.checkMerge(repoPath, baseRef, headRef)).conflict;
  }

  /**
   * Whether `headRef` merges cleanly into `baseRef`, with git's own words when
   * that could not be decided.
   *
   * A head that already contains the base tip (what a conflict fix produces:
   * a merge commit with the base as a parent) is mergeable by definition, so
   * it is answered without a trial merge. Otherwise the trial merge runs, once
   * more if git failed for a reason other than a conflict (exit 1).
   */
  async checkMerge(
    repoPath: string,
    baseRef: string,
    headRef: string,
  ): Promise<{ conflict: boolean | null; detail?: string }> {
    // git exits 1 for an unreadable ref as it does for a conflict; tell them apart.
    for (const ref of [baseRef, headRef]) {
      if (!(await this.revParse(repoPath, ref).catch(() => null))) {
        return { conflict: null, detail: `${ref} does not exist in the mirror` };
      }
    }
    if (await this.isAncestor(repoPath, baseRef, headRef)) return { conflict: false };
    let detail = "";
    for (let attempt = 0; attempt < 2; attempt++) {
      try {
        await git(["-C", repoPath, "merge-tree", "--write-tree", "--quiet", baseRef, headRef]);
        return { conflict: false };
      } catch (err) {
        const failure = err as { code?: number | string; stderr?: string; message?: string };
        if (failure.code === 1) return { conflict: true };
        detail = (failure.stderr || failure.message || String(err)).trim().slice(0, 400);
      }
    }
    return { conflict: null, detail };
  }

  /**
   * Fast-forward `targetBranch` to `sourceRef` using a compare-and-swap ref
   * update. If the target moved underneath us, git refuses and we report a
   * conflict instead of silently rewriting history.
   */
  async fastForward(repoPath: string, sourceRef: string, targetBranch: string): Promise<{ sha: string }> {
    return this.withLock(repoPath, async () => {
      const sha = await this.revParse(repoPath, sourceRef);
      let old: string | null = null;
      try {
        old = await this.revParse(repoPath, `refs/heads/${targetBranch}`);
      } catch {
        old = null;
      }
      if (old === sha) return { sha };
      if (old === null) {
        await git(["-C", repoPath, "update-ref", `refs/heads/${targetBranch}`, sha]);
        return { sha };
      }
      const canFf = await git(["-C", repoPath, "merge-base", "--is-ancestor", old, sha])
        .then(() => true)
        .catch(() => false);
      if (!canFf) throw new Error(`${targetBranch} has diverged; manual merge required`);
      await git(["-C", repoPath, "update-ref", `refs/heads/${targetBranch}`, sha, old]);
      return { sha };
    });
  }

  /** Fast-forward inside a live worktree so its index and HEAD stay coherent. */
  async mergeFastForward(worktreePath: string, sourceRef: string): Promise<{ sha: string }> {
    await git(["-C", worktreePath, "merge", "--ff-only", sourceRef]);
    return { sha: await git(["-C", worktreePath, "rev-parse", "HEAD"]) };
  }

  async worktreeList(repoPath: string): Promise<Array<{ path: string; branch: string; head: string }>> {
    const out = await git(["-C", repoPath, "worktree", "list", "--porcelain"]);
    const result: Array<{ path: string; branch: string; head: string }> = [];
    let current: { path?: string; branch?: string; head?: string } = {};
    for (const line of out.split("\n")) {
      if (line.startsWith("worktree ")) {
        if (current.path) result.push({ path: current.path, branch: current.branch ?? "", head: current.head ?? "" });
        current = { path: line.slice(9) };
      } else if (line.startsWith("HEAD ")) current.head = line.slice(5);
      else if (line.startsWith("branch ")) current.branch = line.slice(7);
    }
    if (current.path) result.push({ path: current.path, branch: current.branch ?? "", head: current.head ?? "" });
    return result;
  }
}
