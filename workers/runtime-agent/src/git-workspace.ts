import { existsSync } from "node:fs";
import { appendFile, chmod, mkdir, readFile, realpath, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import type {
  AgentToolAccess,
  DesignHandoffFile,
  DesignHandoffReference,
  ForgeGitAccess,
  LeaseChat,
  LeaseGit,
  LeaseGitForgeWorkspace,
  LeaseGitMirror,
  WorkspaceDiffStat,
} from "@autopilot/contracts";
import { MAX_REPORTED_CHANGED_PATHS, forgeGitAccessEnv } from "@autopilot/contracts";
import { commitWorktreeChanges, git, gitStreaming, gitWithEnv } from "./adapters/shared";
import { gitProgressReporter, remoteLabel } from "./git-progress";
import { withKeyedLock } from "./keyed-lock";

/**
 * Leases run with the `git` workspace transport: the worker does not share the
 * control plane's disk, so it keeps its own clones and scratch directories.
 * The repository comes straight from its forge (`lease.git.forge`). Where the
 * workstream's own commits go depends on `lease.git.mode`: to the forge as
 * well (`forge`), or over the control plane's smart-HTTP endpoint (`mirror`).
 *
 * Layout under the worker's data directory:
 *   repos/<repoId>.git                 bare cache, one per repository; one run at a time fetches into it
 *                                      or changes its worktrees (`withRepoCache`)
 *   worktrees/<workstreamId>/home      the workstream's worktree (a stable path keeps harness sessions resumable),
 *                                      removed when the workstream is archived (`releaseGitWorktrees`)
 *   scratch/<surface>/<chatId>/<turnId>  planning, breakout and design turns
 */
export interface GitTransportConfig {
  dataDir: string;
  /** The control plane's HTTP base (`http(s)://host[:port][/prefix]`), derived from CONTROL_URL. */
  controlBase: string;
}

/** `ws://host:3001/api/worker` → `http://host:3001`. */
export function controlBaseFromUrl(controlUrl: string): string {
  const url = new URL(controlUrl);
  url.protocol = url.protocol === "wss:" ? "https:" : url.protocol === "ws:" ? "http:" : url.protocol;
  url.pathname = url.pathname.replace(/\/api\/worker\/?$/, "");
  url.search = "";
  url.hash = "";
  return url.toString().replace(/\/$/, "");
}

/** A path from the control plane (`/api/...`) resolved against the URL this worker reaches it on; absolute URLs pass through. */
export function controlUrl(base: string, value: string): string {
  return value.startsWith("/") ? `${base}${value}` : value;
}

/**
 * Point a control-plane URL at the address this worker uses.
 *
 * Tool URLs are built from the control plane's AUTOPILOT_API_URL, which is
 * usually loopback and so unreachable from another machine. The path is what
 * identifies the endpoint; the origin is whatever this worker connected to.
 */
export function rebaseControlUrl(base: string, value: string | null | undefined): string | null | undefined {
  if (!value) return value;
  try {
    const url = new URL(value);
    if (!url.pathname.startsWith("/api/")) return value;
    return `${base}${url.pathname}${url.search}`;
  } catch {
    return value;
  }
}

export function rebaseTools(base: string, tools: AgentToolAccess | null | undefined): AgentToolAccess | null | undefined {
  if (!tools) return tools;
  return {
    ...tools,
    openChangeUrl: rebaseControlUrl(base, tools.openChangeUrl) ?? null,
    imageUrl: rebaseControlUrl(base, tools.imageUrl) ?? "",
    ...(tools.planningUrl ? { planningUrl: rebaseControlUrl(base, tools.planningUrl) ?? undefined } : {}),
    ...(tools.memoryUrl ? { memoryUrl: rebaseControlUrl(base, tools.memoryUrl) ?? undefined } : {}),
    ...(tools.approvalUrl ? { approvalUrl: rebaseControlUrl(base, tools.approvalUrl) ?? undefined } : {}),
  };
}

export function rebaseToolGrants(base: string, grants: LeaseChat["toolGrants"]): LeaseChat["toolGrants"] {
  return grants.map((grant) => ({ ...grant, url: rebaseControlUrl(base, grant.url) ?? grant.url }));
}

function segment(value: string): string {
  return value.replace(/[^A-Za-z0-9_.-]/g, "-").replace(/^\.+/, "_").slice(0, 120) || "_";
}

export function scratchPath(config: GitTransportConfig, surface: string, chatId: string, turnId: string): string {
  return path.join(config.dataDir, "scratch", segment(surface), segment(chatId), segment(turnId));
}

function authHeader(token: string): string {
  return `Authorization: Bearer ${token}`;
}

async function isRepository(dir: string): Promise<boolean> {
  return git(dir, "rev-parse", "--git-dir").then(
    () => true,
    () => false,
  );
}

function repoCachePath(config: GitTransportConfig, repoId: string): string {
  return path.join(config.dataDir, "repos", `${segment(repoId)}.git`);
}

function workstreamPath(config: GitTransportConfig, workstreamId: string): string {
  return path.join(config.dataDir, "worktrees", segment(workstreamId));
}

/**
 * Run `task` alone on one repository's cache. Runs of the same repository that
 * start together would otherwise each download the same base into it; the one
 * that waits finds it fetched. The key resolves symlinks in the parent because
 * git reports a worktree's common directory by its real path.
 */
async function withRepoCache<T>(repoDir: string, task: () => Promise<T>, onWait?: () => void): Promise<T> {
  const parent = path.dirname(repoDir);
  await mkdir(parent, { recursive: true });
  return withKeyedLock(path.join(await realpath(parent), path.basename(repoDir)), task, onWait);
}

/** Where this runtime keeps a workstream's checkout. */
export function workstreamHome(config: GitTransportConfig, workstreamId: string): string {
  return path.join(workstreamPath(config, workstreamId), "home");
}

/** Environment for a fetch from the forge: its credential, and never an interactive prompt. */
function forgeFetchEnv(access: ForgeGitAccess | null | undefined): Record<string, string> {
  return {
    GIT_TERMINAL_PROMPT: "0",
    ...(process.env.GIT_SSH_COMMAND ? {} : { GIT_SSH_COMMAND: "ssh -o BatchMode=yes" }),
    ...(access ? forgeGitAccessEnv(access, process.env) : {}),
  };
}

export interface PrepareGitOptions {
  /** The opened forge credential (`lease.forge.access`); null for a public repository. */
  forgeAccess?: ForgeGitAccess | null;
  /** Mirror lease: told why the forge could not be used, before falling back to the control plane. */
  onForgeFallback?: (reason: string) => void;
  /** Told, in words for the person watching, how the fetch is going and when it waits for another run's. */
  onProgress?: (message: string) => void;
}

/** A workstream checked out for a lease. */
export interface PreparedGitWorktree {
  path: string;
  /** The repository cache the worktree belongs to. */
  repoDir: string;
  /** Forge lease: the branch's head on the forge when it was fetched, which the push must still find there; null when the forge had no such branch. */
  forgeHead: string | null;
}

function short(sha: string): string {
  return sha.slice(0, 12);
}

/** The last lines git wrote before failing; its first lines are progress. */
function gitFailure(err: unknown): string {
  const detail = err instanceof Error ? (err as { stderr?: string }).stderr || err.message : String(err);
  return detail.trim().split(/[\r\n]/).filter(Boolean).slice(-2).join(" ");
}

/** A fetch that can take minutes; `what` names the download in the progress it reports. */
function fetchWithProgress(
  repoDir: string,
  env: Record<string, string>,
  what: string,
  options: PrepareGitOptions,
  ...args: string[]
): Promise<string> {
  return gitStreaming(repoDir, env, gitProgressReporter(what, (message) => options.onProgress?.(message)), ...args);
}

async function ensureRepoCache(repoDir: string, originUrl: string, originRefspec: string): Promise<void> {
  if (!(await isRepository(repoDir))) {
    await rm(repoDir, { recursive: true, force: true });
    await mkdir(repoDir, { recursive: true });
    await git(repoDir, "init", "--quiet", "--bare");
  }
  await git(repoDir, "config", "--replace-all", "remote.origin.url", originUrl);
  await git(repoDir, "config", "--replace-all", "remote.origin.fetch", originRefspec);
  // Harness sandboxes may write objects and refs but not the repository root,
  // where auto-gc would write; the same reason the control plane's mirror sets it.
  await git(repoDir, "config", "gc.auto", "0");
  await git(repoDir, "config", "core.repositoryformatversion", "1");
  await git(repoDir, "config", "extensions.worktreeConfig", "true");
  // With per-worktree config, a `core.bare` in the shared config applies to
  // every linked worktree too; git requires it to live in config.worktree.
  await git(repoDir, "config", "--file", path.join(repoDir, "config.worktree"), "core.bare", "true");
  await git(repoDir, "config", "--file", path.join(repoDir, "config"), "--unset-all", "core.bare").catch(() => undefined);
  const exclude = path.join(repoDir, "info", "exclude");
  const excluded = await readFile(exclude, "utf8").catch(() => "");
  if (!excluded.split("\n").includes(".autopilot/")) {
    await mkdir(path.dirname(exclude), { recursive: true });
    await appendFile(exclude, `${excluded && !excluded.endsWith("\n") ? "\n" : ""}.autopilot/\n`);
  }
}

/**
 * Fetch a mirror lease and return the commit its worktree starts at.
 *
 * The repository itself comes from the forge (`lease.forge`): the base
 * branch, and with it nearly every object, is fetched from there, so the
 * control plane only serves the workstream's own commits (git negotiates and
 * sends just what the cache lacks). When the forge cannot be reached, the base
 * comes from the control plane's mirror as before.
 *
 * The base is fetched as `refs/remotes/origin/<base>` and the remote's
 * refspec maps only `refs/remotes/origin/*`, so an agent's own
 * `git fetch origin <base>` (the conflict-fix exception) cannot overwrite
 * that fresh base with the mirror's possibly older `refs/heads/<base>`.
 */
async function fetchFromControlPlane(
  repoDir: string,
  lease: LeaseGitMirror,
  baseBranch: string,
  options: PrepareGitOptions,
): Promise<string> {
  const wantsBase = Boolean(baseBranch && baseBranch !== lease.branch);
  let baseFromForge = false;
  if (lease.forge && wantsBase) {
    try {
      await fetchWithProgress(
        repoDir,
        forgeFetchEnv(options.forgeAccess),
        remoteLabel(lease.forge.url),
        options,
        "fetch",
        "--progress",
        "--no-tags",
        lease.forge.url,
        `+refs/heads/${baseBranch}:refs/remotes/origin/${baseBranch}`,
      );
      baseFromForge = true;
    } catch (err) {
      options.onForgeFallback?.(gitFailure(err));
    }
  }

  const refspecs = [`+refs/heads/${lease.branch}:refs/remotes/origin/${lease.branch}`];
  if (!baseFromForge && lease.baseRef && wantsBase) {
    refspecs.push(`+${lease.baseRef}:refs/remotes/origin/${baseBranch}`);
  }
  await fetchWithProgress(
    repoDir,
    {},
    "the workstream from the control plane",
    options,
    "-c",
    `http.extraHeader=${authHeader(lease.token)}`,
    "fetch",
    "--progress",
    "--no-tags",
    "origin",
    ...refspecs,
  );
  await git(repoDir, "cat-file", "-e", `${lease.headSha}^{commit}`);
  return lease.headSha;
}

/**
 * Fetch a forge lease's base and branch from the forge, and return where the
 * worktree starts and what the forge's branch is at.
 *
 * A branch the forge does not have starts from the base. One it has must be
 * the commit the control plane expects or a descendant of it (someone pushed
 * on top, or an earlier run's completion never arrived): anything else was
 * rewritten elsewhere, and building on it would silently drop the workstream's
 * own history, so the run fails instead. Nothing falls back to the control
 * plane, which has no copy of the repository.
 */
async function fetchFromForge(
  repoDir: string,
  lease: LeaseGitForgeWorkspace,
  options: PrepareGitOptions,
): Promise<{ start: string; forgeHead: string | null }> {
  const { url } = lease.forge;
  const env = forgeFetchEnv(options.forgeAccess);
  const forge = async (what: string, run: () => Promise<string>) => {
    try {
      return await run();
    } catch (err) {
      throw new Error(`Could not ${what} ${url}: ${gitFailure(err)}`);
    }
  };
  const fetch = (ref: string, into: string) =>
    forge(`fetch ${ref} from`, () =>
      fetchWithProgress(repoDir, env, remoteLabel(url), options, "fetch", "--progress", "--no-tags", url, `+refs/heads/${ref}:${into}`),
    );
  const base = `refs/remotes/origin/${lease.baseBranch}`;
  const branch = `refs/remotes/origin/${lease.branch}`;
  await fetch(lease.baseBranch, base);

  const listed = await forge(`look up ${lease.branch} on`, () =>
    gitWithEnv(repoDir, env, "ls-remote", "--heads", url, `refs/heads/${lease.branch}`),
  );
  if (!listed) {
    if (lease.expectedHead) {
      throw new Error(
        `${url} has no branch ${lease.branch}, but this workstream's last run left it at ${short(lease.expectedHead)}. ` +
          "It was deleted on the forge: restore it, or start the ticket again as a new workstream.",
      );
    }
    await git(repoDir, "update-ref", "-d", branch).catch(() => undefined);
    return { start: await git(repoDir, "rev-parse", `${base}^{commit}`), forgeHead: null };
  }

  await fetch(lease.branch, branch);
  const forgeHead = await git(repoDir, "rev-parse", `${branch}^{commit}`);
  if (lease.expectedHead && forgeHead !== lease.expectedHead) {
    const builds = await git(repoDir, "merge-base", "--is-ancestor", lease.expectedHead, forgeHead).then(
      () => true,
      () => false,
    );
    if (!builds) {
      throw new Error(
        `${lease.branch} on ${url} is at ${short(forgeHead)}, which does not contain ${short(lease.expectedHead)}, the commit this workstream's last run left there. ` +
          "The branch was rewritten outside Autopilot, so this run will not build on it: restore it, or start the ticket again as a new workstream.",
      );
    }
  }
  return { start: forgeHead, forgeHead };
}

/**
 * Fetch the workstream and put its worktree on the branch, at the commit the
 * lease starts from, clean.
 */
export async function prepareGitWorktree(
  config: GitTransportConfig,
  workstreamId: string,
  lease: LeaseGit,
  baseBranch: string,
  options: PrepareGitOptions = {},
): Promise<PreparedGitWorktree> {
  const repoDir = repoCachePath(config, lease.repoId);
  const worktree = path.join(workstreamPath(config, workstreamId), "home");
  const { start, forgeHead } = await withRepoCache(
    repoDir,
    async () => {
      let start: string;
      let forgeHead: string | null = null;
      if (lease.mode === "forge") {
        // Mapped as a normal clone maps it, so an agent's own `git fetch origin <base>` reads the forge.
        await ensureRepoCache(repoDir, lease.forge.url, "+refs/heads/*:refs/remotes/origin/*");
        ({ start, forgeHead } = await fetchFromForge(repoDir, lease, options));
      } else {
        await ensureRepoCache(repoDir, controlUrl(config.controlBase, lease.url), "+refs/remotes/origin/*:refs/remotes/origin/*");
        start = await fetchFromControlPlane(repoDir, lease, baseBranch, options);
      }

      if (!(await isRepository(worktree))) {
        await rm(worktree, { recursive: true, force: true });
        await git(repoDir, "worktree", "prune");
        await mkdir(path.dirname(worktree), { recursive: true });
        await git(repoDir, "worktree", "add", "--quiet", "--force", "-B", lease.branch, worktree, start);
      } else {
        if (lease.keep) start = (await keptHead(worktree, lease.branch, start, lease.keep)) ?? start;
        await git(worktree, "checkout", "--quiet", "--force", "-B", lease.branch, start);
      }
      return { start, forgeHead };
    },
    () =>
      options.onProgress?.(
        `Waiting for another run's download of ${lease.forge ? remoteLabel(lease.forge.url) : "the same repository"} to finish`,
      ),
  );
  await git(worktree, "reset", "--quiet", "--hard", start);
  // Ignored paths (the .autopilot scratch area) survive, as on the control plane.
  await git(worktree, "clean", "-fd", "--quiet");
  if (lease.mode === "forge") {
    // A lease token left by an earlier mirror lease must not be sent to the forge.
    await git(worktree, "config", "--worktree", "--unset-all", "http.extraHeader").catch(() => undefined);
  } else {
    // Per worktree, so concurrent workstreams of one repository each push with
    // their own lease token, and so an agent's `git fetch origin` is authorised.
    await git(worktree, "config", "--worktree", "--replace-all", "http.extraHeader", authHeader(lease.token));
  }
  return { path: worktree, repoDir, forgeHead };
}

/**
 * Remove the worktrees this worker keeps for archived workstreams.
 *
 * Only the workstream's own directory goes. The bare repository cache is left
 * as it is (refs and objects included); pruning it is a separate concern, not
 * done yet. Workstreams in
 * `busy` (a lease still running there) are skipped, and an id this worker
 * never checked out is a no-op. Returns the workstreams actually removed.
 */
export async function releaseGitWorktrees(
  config: GitTransportConfig,
  workstreamIds: string[],
  busy: ReadonlySet<string> = new Set(),
): Promise<string[]> {
  const released: string[] = [];
  for (const workstreamId of workstreamIds) {
    if (busy.has(workstreamId)) continue;
    const root = workstreamPath(config, workstreamId);
    if (!existsSync(root)) continue;
    const home = path.join(root, "home");
    let repoDir: string | null = null;
    if (await isRepository(home)) {
      const common = await git(home, "rev-parse", "--git-common-dir").catch(() => "");
      repoDir = common ? path.resolve(home, common) : null;
    }
    const cache = repoDir;
    if (cache) {
      await withRepoCache(cache, async () => {
        // `worktree remove` and `prune` drop only this worktree's registration.
        await git(cache, "worktree", "remove", "--force", home).catch(() => undefined);
        await rm(root, { recursive: true, force: true });
        await git(cache, "worktree", "prune").catch(() => undefined);
      });
    } else {
      await rm(root, { recursive: true, force: true });
    }
    released.push(workstreamId);
  }
  return released;
}

/**
 * Where a retry starts when the previous attempt was interrupted: the
 * worktree's own HEAD, after committing its leftovers under `keep`, as long as
 * that builds on `start` on the lease's branch. The completion push then
 * carries the kept work. Null (start from `start`) when the worktree moved
 * elsewhere or holds a merge in progress.
 */
async function keptHead(worktree: string, branch: string, start: string, keep: string): Promise<string | null> {
  try {
    if ((await git(worktree, "rev-parse", "--abbrev-ref", "HEAD")) !== branch) return null;
    const head = await git(worktree, "rev-parse", "HEAD");
    if (!(await isAncestor(worktree, start, head))) return null;
    if (await git(worktree, "rev-parse", "-q", "--verify", "MERGE_HEAD").catch(() => "")) return null;
    if (await git(worktree, "ls-files", "--unmerged")) return null;
    await commitWorktreeChanges(worktree, keep);
    return await git(worktree, "rev-parse", "HEAD");
  } catch {
    return null;
  }
}

function isAncestor(cwd: string, ancestor: string, descendant: string): Promise<boolean> {
  return git(cwd, "merge-base", "--is-ancestor", ancestor, descendant).then(
    () => true,
    () => false,
  );
}

/** What a completion push left on the branch; the `complete` message carries it. */
export interface GitPushReport {
  /** The pushed commit. For a forge lease, the branch's head on the forge; absent when the branch is not there. */
  headSha?: string;
  diffStat?: WorkspaceDiffStat;
  changedPaths?: string[];
  mergesCleanly?: boolean | null;
}

export interface PushGitOptions {
  /** Commit uncommitted work under this subject first: an interrupted turn keeps its work. */
  keepPartial?: string;
  /** Forge lease: the opened forge credential. */
  forgeAccess?: ForgeGitAccess | null;
  /** Forge lease: the run was to make the branch mergeable, so it is pushed only when it is. */
  conflictFix?: boolean;
}

/**
 * Push the worktree's HEAD to where the lease's commits go and report it: a
 * mirror lease's own ref on the control plane, or the branch on the forge.
 */
export async function pushGitWorktree(
  prepared: PreparedGitWorktree,
  lease: LeaseGit,
  options: PushGitOptions = {},
): Promise<GitPushReport> {
  const worktree = prepared.path;
  if (options.keepPartial) {
    await commitWorktreeChanges(worktree, options.keepPartial.slice(0, 120)).catch(() => null);
  }
  const head = await git(worktree, "rev-parse", "HEAD");
  if (lease.mode === "forge") return pushToForge(prepared, lease, head, options);
  if (head !== lease.headSha) await git(worktree, "push", "--quiet", "--force", "origin", `HEAD:${lease.pushRef}`);
  return { headSha: head };
}

/**
 * Push HEAD to the forge's branch and measure it against the base.
 *
 * The push is leased on the head fetched at the start, so a branch that moved
 * on the forge meanwhile is refused rather than overwritten. A branch with
 * nothing on it is not created, and a conflict fix that still conflicts is
 * not pushed: the control plane fails that run on `mergesCleanly`.
 */
async function pushToForge(
  prepared: PreparedGitWorktree,
  lease: LeaseGitForgeWorkspace,
  head: string,
  options: PushGitOptions,
): Promise<GitPushReport> {
  const worktree = prepared.path;
  const { url } = lease.forge;
  const env = forgeFetchEnv(options.forgeAccess);
  const base = `refs/remotes/origin/${lease.baseBranch}`;

  let mergesCleanly: boolean | null | undefined;
  if (options.conflictFix) {
    // The base may have moved while the agent worked; judge against where it is now.
    await withRepoCache(prepared.repoDir, () =>
      gitWithEnv(worktree, env, "fetch", "--quiet", "--no-tags", url, `+refs/heads/${lease.baseBranch}:${base}`).catch(() => undefined),
    );
    mergesCleanly = await mergesInto(worktree, base, head);
  }

  let forgeHead = prepared.forgeHead;
  const nothingNew = forgeHead === null && (await git(worktree, "rev-list", "--count", `${base}..${head}`)) === "0";
  if (head !== forgeHead && !nothingNew && mergesCleanly !== false && mergesCleanly !== null) {
    try {
      await gitWithEnv(
        worktree,
        env,
        "push",
        "--quiet",
        `--force-with-lease=refs/heads/${lease.branch}:${forgeHead ?? ""}`,
        url,
        `HEAD:refs/heads/${lease.branch}`,
      );
    } catch (err) {
      const detail = gitFailure(err);
      const moved = /stale info/.test(detail) ? " The branch moved on the forge while this run worked, so its commits were not pushed over it." : "";
      throw new Error(`Could not push ${lease.branch} to ${url}: ${detail}.${moved} The forge credential needs push rights to the repository.`);
    }
    forgeHead = head;
  }

  const changes = (await git(worktree, "diff", "--numstat", "--no-renames", `${base}...${head}`))
    .split("\n")
    .filter(Boolean)
    .map((line) => line.split("\t"));
  const total = (column: number) => changes.reduce((sum, change) => sum + (Number(change[column]) || 0), 0);
  return {
    ...(forgeHead ? { headSha: forgeHead } : {}),
    diffStat: { files: changes.length, additions: total(0), deletions: total(1) },
    changedPaths: changes.map((change) => change[2] ?? "").slice(0, MAX_REPORTED_CHANGED_PATHS),
    ...(mergesCleanly === undefined ? {} : { mergesCleanly }),
  };
}

/** Whether `base` merges into `head` without a conflict; null when git could not tell (old git, missing ref). */
async function mergesInto(worktree: string, base: string, head: string): Promise<boolean | null> {
  if (await isAncestor(worktree, base, head)) return true;
  try {
    await git(worktree, "merge-tree", "--write-tree", "--quiet", base, head);
    return true;
  } catch (err) {
    return (err as { code?: unknown }).code === 1 ? false : null;
  }
}

/** Write a pinned design the control plane sent inline, and point the reference at the copy. */
export async function materialiseDesign(
  worktree: string,
  design: DesignHandoffReference | undefined,
): Promise<DesignHandoffReference | undefined> {
  if (!design) return design;
  const { mock, ...spec } = design;
  const written = await materialiseDesignFile(worktree, spec);
  return mock ? { ...written, mock: await materialiseDesignFile(worktree, mock) } : written;
}

async function materialiseDesignFile<T extends DesignHandoffFile>(worktree: string, sent: T): Promise<T> {
  if (!sent.body || !sent.relativePath) return sent;
  const file = path.resolve(worktree, sent.relativePath);
  if (!file.startsWith(path.resolve(worktree) + path.sep)) throw new Error("the pinned design's path leaves the worktree");
  await mkdir(path.dirname(file), { recursive: true });
  if (existsSync(file)) await rm(file, { force: true });
  await writeFile(file, sent.body, { encoding: "utf8", mode: 0o444 });
  await chmod(file, 0o444).catch(() => undefined);
  const { body: _body, ...reference } = sent;
  return { ...reference, path: file } as T;
}
