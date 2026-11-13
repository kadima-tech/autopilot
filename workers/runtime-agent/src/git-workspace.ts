import { existsSync } from "node:fs";
import { appendFile, chmod, mkdir, readFile, rm, writeFile } from "node:fs/promises";
import path from "node:path";
import type { AgentToolAccess, DesignHandoffReference, LeaseChat, LeaseGit } from "@autopilot/contracts";
import { commitWorktreeChanges, git } from "./adapters/shared";

/**
 * Leases run with the `git` workspace transport: the worker does not share the
 * control plane's disk, so it keeps its own clones and scratch directories and
 * moves commits over the control plane's smart-HTTP endpoint.
 *
 * Layout under the worker's data directory:
 *   repos/<repoId>.git                 bare cache, one per repository
 *   worktrees/<workstreamId>/home      the workstream's worktree (a stable path keeps harness sessions resumable)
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

/**
 * Fetch the workstream from the control plane and put its worktree on the
 * branch, at the lease's head, clean.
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
): Promise<string> {
  const repoDir = path.join(config.dataDir, "repos", `${segment(lease.repoId)}.git`);
  const worktree = path.join(config.dataDir, "worktrees", segment(workstreamId), "home");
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

  const refspecs = [`+refs/heads/${lease.branch}:refs/remotes/origin/${lease.branch}`];
  if (lease.baseRef && baseBranch && baseBranch !== lease.branch) {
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
  if (!design?.body || !design.relativePath) return design;
  const file = path.resolve(worktree, design.relativePath);
  if (!file.startsWith(path.resolve(worktree) + path.sep)) throw new Error("the pinned design's path leaves the worktree");
  await mkdir(path.dirname(file), { recursive: true });
  if (existsSync(file)) await rm(file, { force: true });
  await writeFile(file, design.body, { encoding: "utf8", mode: 0o444 });
  await chmod(file, 0o444).catch(() => undefined);
  const { body: _body, ...reference } = design;
  return { ...reference, path: file };
}
