import { existsSync } from "node:fs";
import { appendFile, chmod, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import type { AgentToolAccess, DesignHandoffFile, DesignHandoffReference, ForgeGitAccess, LeaseChat, LeaseGit } from "@autopilot/contracts";
import { forgeGitAccessEnv } from "@autopilot/contracts";
import { commitWorktreeChanges, git, gitWithEnv } from "./adapters/shared";

/**
 * Leases run with the `git` workspace transport: the worker does not share the
 * control plane's disk, so it keeps its own clones and scratch directories.
 * The repository comes straight from its forge (`lease.git.forge`); only the
 * workstream's own commits move over the control plane's smart-HTTP endpoint.
 *
 * Layout under the worker's data directory:
 *   repos/<repoId>.git                 bare cache, one per repository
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
  /** Told why the forge could not be used, before falling back to the control plane. */
  onForgeFallback?: (reason: string) => void;
}

/**
 * Fetch the workstream and put its worktree on the branch, at the lease's
 * head, clean.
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
export async function prepareGitWorktree(
  config: GitTransportConfig,
  workstreamId: string,
  lease: LeaseGit,
  baseBranch: string,
  options: PrepareGitOptions = {},
): Promise<string> {
  const repoDir = repoCachePath(config, lease.repoId);
  const worktree = path.join(workstreamPath(config, workstreamId), "home");
  const url = controlUrl(config.controlBase, lease.url);

  if (!(await isRepository(repoDir))) {
    await rm(repoDir, { recursive: true, force: true });
    await mkdir(repoDir, { recursive: true });
    await git(repoDir, "init", "--quiet", "--bare");
  }
  await git(repoDir, "config", "--replace-all", "remote.origin.url", url);
  await git(repoDir, "config", "--replace-all", "remote.origin.fetch", "+refs/remotes/origin/*:refs/remotes/origin/*");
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

  const wantsBase = Boolean(baseBranch && baseBranch !== lease.branch);
  let baseFromForge = false;
  if (lease.forge && wantsBase) {
    try {
      await gitWithEnv(
        repoDir,
        forgeFetchEnv(options.forgeAccess),
        "fetch",
        "--quiet",
        "--no-tags",
        lease.forge.url,
        `+refs/heads/${baseBranch}:refs/remotes/origin/${baseBranch}`,
      );
      baseFromForge = true;
    } catch (err) {
      const detail = err instanceof Error ? ((err as { stderr?: string }).stderr || err.message) : String(err);
      options.onForgeFallback?.(detail.trim().split("\n").filter(Boolean).slice(-2).join(" "));
    }
  }

  const refspecs = [`+refs/heads/${lease.branch}:refs/remotes/origin/${lease.branch}`];
  if (!baseFromForge && lease.baseRef && wantsBase) {
    refspecs.push(`+${lease.baseRef}:refs/remotes/origin/${baseBranch}`);
  }
  await git(repoDir, "-c", `http.extraHeader=${authHeader(lease.token)}`, "fetch", "--quiet", "--no-tags", "origin", ...refspecs);
  await git(repoDir, "cat-file", "-e", `${lease.headSha}^{commit}`);

  let start = lease.headSha;
  if (!(await isRepository(worktree))) {
    await rm(worktree, { recursive: true, force: true });
    await git(repoDir, "worktree", "prune");
    await mkdir(path.dirname(worktree), { recursive: true });
    await git(repoDir, "worktree", "add", "--quiet", "--force", "-B", lease.branch, worktree, lease.headSha);
  } else {
    if (lease.keep) start = (await keptHead(worktree, lease)) ?? start;
    await git(worktree, "checkout", "--quiet", "--force", "-B", lease.branch, start);
  }
  await git(worktree, "reset", "--quiet", "--hard", start);
  // Ignored paths (the .autopilot scratch area) survive, as on the control plane.
  await git(worktree, "clean", "-fd", "--quiet");
  // Per worktree, so concurrent workstreams of one repository each push with
  // their own lease token, and so an agent's `git fetch origin` is authorised.
  await git(worktree, "config", "--worktree", "--replace-all", "http.extraHeader", authHeader(lease.token));
  return worktree;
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
    // `worktree remove` and `prune` drop only this worktree's registration.
    if (repoDir) await git(repoDir, "worktree", "remove", "--force", home).catch(() => undefined);
    await rm(root, { recursive: true, force: true });
    if (repoDir) await git(repoDir, "worktree", "prune").catch(() => undefined);
    released.push(workstreamId);
  }
  return released;
}

/**
 * Where a retry starts when the previous attempt was interrupted: the
 * worktree's own HEAD, after committing its leftovers, as long as that builds
 * on the lease's head on the lease's branch. The completion push then carries
 * the kept work to the control plane. Null (start from the lease's head) when
 * the worktree moved elsewhere or holds a merge in progress.
 */
async function keptHead(worktree: string, lease: LeaseGit): Promise<string | null> {
  try {
    if ((await git(worktree, "rev-parse", "--abbrev-ref", "HEAD")) !== lease.branch) return null;
    const head = await git(worktree, "rev-parse", "HEAD");
    const builds = await git(worktree, "merge-base", "--is-ancestor", lease.headSha, head).then(
      () => true,
      () => false,
    );
    if (!builds) return null;
    if (await git(worktree, "rev-parse", "-q", "--verify", "MERGE_HEAD").catch(() => "")) return null;
    if (await git(worktree, "ls-files", "--unmerged")) return null;
    await commitWorktreeChanges(worktree, lease.keep!);
    return await git(worktree, "rev-parse", "HEAD");
  } catch {
    return null;
  }
}

/**
 * Push the worktree's HEAD to the lease's push ref and return it.
 *
 * Returns the lease's head unchanged when nothing was committed. With
 * `keepPartial`, uncommitted work is committed first (an interrupted turn
 * keeps its work, as the control plane does for a shared worktree).
 */
export async function pushGitWorktree(
  worktree: string,
  lease: LeaseGit,
  options: { keepPartial?: string } = {},
): Promise<string> {
  if (options.keepPartial) {
    await commitWorktreeChanges(worktree, options.keepPartial.slice(0, 120)).catch(() => null);
  }
  const head = await git(worktree, "rev-parse", "HEAD");
  if (head === lease.headSha) return head;
  await git(worktree, "push", "--quiet", "--force", "origin", `HEAD:${lease.pushRef}`);
  return head;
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
