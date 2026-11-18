import { execFile, spawn } from "node:child_process";
import { mkdir, readFile } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import { appendTail } from "../buffers";
import { harnessLimits, streamProcess, timeoutMessage, type HarnessLimits, type StreamProcessResult } from "../harness-process";
import { openshellEnabled, runHarnessInOpenShell } from "../openshell";
import { reportedUsageFromEvent } from "../usage-events";
import type { AdapterContext, AdapterResult } from "./types";

const run = promisify(execFile);

export const GIT_ENV = {
  ...process.env,
  GIT_AUTHOR_NAME: "Autopilot",
  GIT_AUTHOR_EMAIL: "agent@localhost",
  GIT_COMMITTER_NAME: "Autopilot",
  GIT_COMMITTER_EMAIL: "agent@localhost",
};

export async function git(cwd: string, ...args: string[]): Promise<string> {
  return gitWithEnv(cwd, {}, ...args);
}

/** `git` with extra environment for this one command (a forge credential, say). */
export async function gitWithEnv(cwd: string, env: Record<string, string>, ...args: string[]): Promise<string> {
  const { stdout } = await run("git", args, { cwd, env: { ...GIT_ENV, ...env }, maxBuffer: 32 * 1024 * 1024 });
  return stdout.trim();
}

/**
 * `gitWithEnv` for a command that can run for minutes: stderr (git's progress)
 * goes to `onStderr` as it arrives, and a failure carries its tail as `stderr`.
 */
export function gitStreaming(
  cwd: string,
  env: Record<string, string>,
  onStderr: (chunk: string) => void,
  ...args: string[]
): Promise<string> {
  return new Promise((resolve, reject) => {
    const child = spawn("git", args, { cwd, env: { ...GIT_ENV, ...env }, stdio: ["ignore", "pipe", "pipe"] });
    let stdout = "";
    let stderr = "";
    child.stdout.on("data", (chunk: Buffer) => {
      stdout = appendTail(stdout, chunk.toString("utf8"));
    });
    child.stderr.on("data", (chunk: Buffer) => {
      const text = chunk.toString("utf8");
      stderr = appendTail(stderr, text);
      onStderr(text);
    });
    child.on("error", reject);
    child.on("close", (code) => {
      if (code === 0) resolve(stdout.trim());
      // The arguments may carry a lease token, so the error names none of them.
      else reject(Object.assign(new Error(`git exited with code ${code}`), { code, stderr }));
    });
  });
}

/**
 * A harness home that survives across the runs of one workstream.
 *
 * Harness sessions live in their own state directories, so a per-run home means
 * the conversation is unrecoverable by the next turn — the harness reports an id
 * that no longer exists and resumption fails. Anchor on the *common* git dir so
 * every run worktree of the workstream resolves to the same place.
 */
export async function sessionHome(ctx: AdapterContext, name: string): Promise<string> {
  if (ctx.workspaceKind === "scratch") {
    const dir = path.join(ctx.worktree, ".autopilot", name);
    await mkdir(dir, { recursive: true });
    return dir;
  }
  const raw = await git(ctx.worktree, "rev-parse", "--git-common-dir");
  const commonDir = path.isAbsolute(raw) ? raw : path.resolve(ctx.worktree, raw);
  const scope = String(ctx.workstreamId ?? ctx.runId).replace(/[^A-Za-z0-9_-]/g, "");
  const dir = path.join(commonDir, "autopilot", "workstreams", scope, name);
  await mkdir(dir, { recursive: true });
  return dir;
}

/**
 * Stage every change in the worktree except the `.autopilot/` scratch area.
 *
 * Git treats an exclude pathspec that names an already-ignored path as an
 * explicit request to add it — "The following paths are ignored by one of your
 * .gitignore files" — and exits non-zero. Once attachments put `.autopilot/` in
 * `.git/info/exclude`, `:(exclude).autopilot` therefore made every run fail at
 * commit time, surfacing as "Command failed: git add -A -- . :(exclude).autopilot".
 *
 * Stage everything, then unstage the scratch directory: a no-op when it was
 * ignored, and still correct when it was not.
 */
export async function stageWorktree(worktree: string): Promise<void> {
  await git(worktree, "add", "-A", "--", ".");
  await git(worktree, "rm", "-r", "-f", "--cached", "--ignore-unmatch", "--quiet", "--", ".autopilot");
  // `reset`, not `rm --cached`: a repository that deliberately tracks one of
  // these keeps it; only the run's additions and edits there are dropped.
  await git(worktree, "reset", "-q", "--", ...DEPENDENCY_CACHE_PATHSPECS);
}

/**
 * Package-manager caches an agent can create inside the worktree (for example
 * by pointing `CARGO_HOME` at it when the real one is not writable). They are
 * never part of the change, at any depth, and one of them is tens of
 * thousands of files.
 */
const DEPENDENCY_CACHE_PATHSPECS = [
  ":(glob)**/.cargo/registry/**",
  ":(glob)**/.cargo/git/**",
  ":(glob)**/node_modules/**",
  ":(glob)**/.pnpm-store/**",
  ":(glob)**/.npm/_cacache/**",
];

/** Files one ordinary run may commit; `AUTOPILOT_MAX_COMMIT_FILES` overrides it. */
export function maxCommitFiles(env: NodeJS.ProcessEnv = process.env): number {
  const configured = Math.floor(Number(env.AUTOPILOT_MAX_COMMIT_FILES));
  return configured > 0 ? configured : 1000;
}

/**
 * Refuse a staged change larger than one run should ever commit.
 *
 * The platform commits with `git add -A`, so a cache, data directory or build
 * output the agent left in the worktree would otherwise land on the branch.
 * One such commit (45,000 files) also made the control plane re-project the
 * workstream once per file and stop answering. The index is reset so the
 * worktree is left as the agent wrote it, for inspection.
 */
export async function assertCommitSize(worktree: string, limit = maxCommitFiles()): Promise<void> {
  const staged = (await git(worktree, "diff", "--cached", "--name-only", "--no-renames")).split("\n").filter(Boolean);
  if (staged.length <= limit) return;
  const byDir = new Map<string, number>();
  for (const file of staged) {
    const parts = file.split("/");
    const dir = parts.length > 2 ? `${parts[0]}/${parts[1]}/` : parts.length === 2 ? `${parts[0]}/` : "(root)";
    byDir.set(dir, (byDir.get(dir) ?? 0) + 1);
  }
  const largest = [...byDir]
    .sort((a, b) => b[1] - a[1])
    .slice(0, 5)
    .map(([dir, count]) => `${dir} (${count})`)
    .join(", ");
  await git(worktree, "reset", "-q").catch(() => undefined);
  throw new Error(
    `Not committed: this run changed ${staged.length} files, more than the ${limit} one run may commit. ` +
      `Largest directories: ${largest}. Remove generated, cache or data directories from the worktree ` +
      `or add them to .gitignore, then retry; raise AUTOPILOT_MAX_COMMIT_FILES on the runtime for a genuinely large change.`,
  );
}

/**
 * The Git directories a harness must be able to write for ordinary git work.
 *
 * A linked worktree's `.git` is a file pointing at the per-worktree admin dir
 * under the common object store; fetch and merge write to both. Harnesses that
 * sandbox with the worktree as their only writable root therefore fail exactly
 * when a run needs to merge the base. These are the only extra roots granted:
 * the worktree itself, its own admin dir, and the shared object/ref/reflog
 * stores — never the common root with its hooks/config, the primary checkout,
 * or another workstream's worktree.
 */
export async function writableGitDirs(worktree: string): Promise<string[]> {
  try {
    const [rawGitDir, rawCommonDir] = await Promise.all([
      git(worktree, "rev-parse", "--absolute-git-dir"),
      git(worktree, "rev-parse", "--git-common-dir"),
    ]);
    const gitDir = path.resolve(worktree, rawGitDir);
    const commonDir = path.resolve(worktree, rawCommonDir);
    // Do not grant the common root: it holds `config`, `hooks` and every other
    // worktree's admin dir. Fetch/merge only write objects, refs and reflogs,
    // so grant those three stores explicitly.
    await mkdir(path.join(commonDir, "logs"), { recursive: true }).catch(() => undefined);
    return [...new Set([gitDir, path.join(commonDir, "objects"), path.join(commonDir, "refs"), path.join(commonDir, "logs")])];
  } catch {
    // Planning worktrees are plain scratch dirs, not repositories.
    return [];
  }
}

export interface UnmergedPath {
  path: string;
  base?: string;
  ours?: string;
  theirs?: string;
}

/** Parse `git ls-files -u` into one entry per conflicted path. */
export async function unmergedPaths(worktree: string): Promise<UnmergedPath[]> {
  const out = await git(worktree, "ls-files", "-u", "-z").catch(() => "");
  if (!out) return [];
  const byPath = new Map<string, UnmergedPath>();
  for (const record of out.split("\0")) {
    if (!record) continue;
    const tab = record.indexOf("\t");
    if (tab < 0) continue;
    const [, sha, stage] = record.slice(0, tab).split(" ");
    const file = record.slice(tab + 1);
    const entry = byPath.get(file) ?? { path: file };
    if (stage === "1") entry.base = sha;
    else if (stage === "2") entry.ours = sha;
    else if (stage === "3") entry.theirs = sha;
    byPath.set(file, entry);
  }
  return [...byPath.values()].sort((left, right) => left.path.localeCompare(right.path));
}

/**
 * A real unresolved conflict has an opening and a closing marker line. A lone
 * `=======` (a Markdown heading underline, say) is ordinary content, and
 * treating it as a conflict made a correctly resolved file abort the merge.
 */
export function hasConflictMarkers(text: string): boolean {
  return /^<{7}(?: .*)?$/m.test(text) && /^>{7}(?: .*)?$/m.test(text);
}

async function conflictDiagnosis(worktree: string, conflicts: UnmergedPath[]): Promise<string> {
  const [head, mergeHead, headSubject, mergeSubject] = await Promise.all([
    git(worktree, "rev-parse", "--short", "HEAD").catch(() => "unknown"),
    git(worktree, "rev-parse", "--short", "MERGE_HEAD").catch(() => "unknown"),
    git(worktree, "log", "-1", "--format=%s", "HEAD").catch(() => ""),
    git(worktree, "log", "-1", "--format=%s", "MERGE_HEAD").catch(() => ""),
  ]);
  const files = conflicts
    .map((entry) => `  ${entry.path} (ours ${entry.ours ?? "missing"}, theirs ${entry.theirs ?? "missing"})`)
    .join("\n");
  return [
    `Unresolved merge conflicts in ${conflicts.length} file${conflicts.length === 1 ? "" : "s"}:`,
    files,
    `ours: ${head} ${headSubject}`.trim(),
    `theirs: ${mergeHead} ${mergeSubject}`.trim(),
  ].join("\n");
}

export interface CommittedWorktreeChange {
  sha: string;
  subject: string;
  files: string[];
  parents: string[];
}

/**
 * Commit the worktree, preserving merge state when a merge is in progress.
 *
 * A plain `git commit` while `MERGE_HEAD` exists is a merge commit, so the
 * branch gets both parents even when the agent only resolved file contents and
 * left staging to the platform. A genuinely unresolved conflict is never
 * committed: the merge is aborted first, leaving branch and tree unchanged, and
 * the error names every path plus the two sides.
 */
export async function commitWorktreeChanges(
  worktree: string,
  subject: string,
): Promise<CommittedWorktreeChange | null> {
  const mergeHead = await git(worktree, "rev-parse", "-q", "--verify", "MERGE_HEAD").catch(() => "");
  const conflicts = await unmergedPaths(worktree);
  if (conflicts.length) {
    const unresolved: UnmergedPath[] = [];
    for (const entry of conflicts) {
      const contents = await readFile(path.join(worktree, entry.path), "utf8").catch(() => "");
      if (hasConflictMarkers(contents)) unresolved.push(entry);
    }
    // An agent may resolve file contents without staging them. Stage only when
    // no marker remains; otherwise abort rather than committing conflict markers.
    if (unresolved.length === 0) {
      await git(worktree, "add", "-A", "--", ...conflicts.map((entry) => entry.path));
    }
    const remaining = await unmergedPaths(worktree);
    if (remaining.length) {
      const details = await conflictDiagnosis(worktree, remaining);
      const aborted = await git(worktree, "merge", "--abort")
        .then(() => true)
        .catch(() => false);
      throw new Error(
        `${details}\n${
          aborted
            ? "The merge was aborted and the branch was left unchanged."
            : "The merge could not be aborted; the worktree was left unchanged for inspection."
        }`,
      );
    }
  }

  await stageWorktree(worktree);
  // A merge legitimately brings in everything the base gained; only the
  // agent's own commit is bounded.
  if (!mergeHead) await assertCommitSize(worktree);
  // What is staged, not `status`: an unstaged cache directory is still untracked.
  const status = await git(worktree, "diff", "--cached", "--name-only");
  if (!status && !mergeHead) return null;

  // The platform's commit must not depend on the repository's own tooling: a
  // pre-commit or commit-msg hook, or a signing key the runtime lacks, would
  // otherwise fail a conflict fix that is already resolved.
  await git(worktree, "-c", "commit.gpgsign=false", "commit", "--no-verify", "-m", subject);
  const sha = await git(worktree, "rev-parse", "HEAD");
  const parents = (await git(worktree, "show", "-s", "--format=%P", "HEAD")).split(" ").filter(Boolean);
  const committedSubject = await git(worktree, "log", "-1", "--format=%s");
  const files = (await git(worktree, "diff-tree", "--no-commit-id", "--name-only", "-r", "HEAD", "HEAD~1"))
    .split("\n")
    .filter(Boolean);
  return { sha, subject: committedSubject, files, parents };
}

/**
 * A writable home inside the run's git dir.
 *
 * Every harness wants somewhere to keep state, and none of them should get the
 * user's home: concurrent runs would share one database, and a read-only home
 * (sandbox, container, managed machine) makes them die on startup. Git dirs are
 * always writable when the worktree is, are never committed, and are reclaimed
 * with the worktree.
 */
export async function stateHome(worktree: string, name: string): Promise<string> {
  const gitDir = await git(worktree, "rev-parse", "--absolute-git-dir");
  const home = path.join(gitDir, "autopilot", name);
  await mkdir(home, { recursive: true });
  return home;
}

/**
 * A per-run home for a harness, with credential files linked back to the user's
 * real home.
 *
 * Isolating state is right (concurrent runs, no cross-talk, works when the real
 * home is read-only). Losing the login is not. So auth/config files are
 * symlinked from the ambient directory: the harness sees its own state and the
 * user's credentials, and a token refresh still writes through to the original.
 */
export async function isolatedHome(
  ctx: AdapterContext,
  name: string,
  links: Array<{ from: string; as?: string }>,
): Promise<{ home: string; linked: string[] }> {
  const home = await sessionHome(ctx, name);
  const linked = await linkInto(home, links);
  return { home, linked };
}

/**
 * Link credential files into a harness home.
 *
 * Used for the isolated home *and* for a profile-supplied config directory: a
 * settings-only profile would otherwise point the harness at an empty directory
 * and lose the user's login.
 */
export async function linkInto(
  dir: string,
  links: Array<{ from: string; as?: string }>,
): Promise<string[]> {
  const { symlink, rm, mkdir } = await import("node:fs/promises");
  const { existsSync } = await import("node:fs");
  const home = dir;
  await mkdir(home, { recursive: true });
  const linked: string[] = [];

  for (const link of links) {
    if (!link.from || !existsSync(link.from)) continue;
    const target = path.join(home, link.as ?? path.basename(link.from));
    await rm(target, { force: true, recursive: true }).catch(() => undefined);
    await symlink(link.from, target).catch(() => undefined);
    linked.push(path.basename(target));
  }
  return linked;
}

export interface HarnessRunOptions {
  binary: string;
  args: string[];
  cwd: string;
  env: NodeJS.ProcessEnv;
  signal: AbortSignal;
  /** Overrides the configured limits (see `harnessLimits`). */
  limits?: Partial<HarnessLimits>;
  onLine?: (line: string) => void;
  onStderr?: (chunk: string) => void;
  /**
   * When present, the adapter opts into the OpenShell backend for profiles that
   * enable it. The run contract (line output, exit status) is identical.
   */
  ctx?: AdapterContext;
}

export interface HarnessRunResult extends StreamProcessResult {
  /** The limits the run was held to, so a timeout can say which one it hit. */
  limits: HarnessLimits;
}

/**
 * Spawn a harness and stream its stdout line by line.
 *
 * All harnesses here emit newline-delimited output (JSON or text). Keeping the
 * reading in one place (`streamProcess`) means the timeout/abort/error
 * semantics are identical whichever CLI is being driven.
 */
export function runHarness(base: HarnessRunOptions): Promise<HarnessRunResult> {
  // Every harness reports consumption inside the same stream the adapter is
  // already reading. Sniff it here, before the adapter's parser sees the line,
  // so reporting usage is independent of any one adapter's event vocabulary.
  const options: HarnessRunOptions = base.ctx?.reportUsage
    ? {
        ...base,
        onLine: (line) => {
          base.onLine?.(line);
          const usage = reportedUsageFromEvent(parseJsonLine(line));
          if (usage) base.ctx!.reportUsage!(usage);
        },
      }
    : base;
  const limits = harnessLimits(options.limits);
  if (options.ctx && openshellEnabled(options.ctx)) {
    return runHarnessInOpenShell(options.ctx, options, limits).then((result) => ({ ...result, limits }));
  }
  return streamProcess(options.binary, options.args, { ...options, limits }).then((result) => ({ ...result, limits }));
}

function parseJsonLine(line: string): unknown {
  const trimmed = line.trim();
  if (!trimmed.startsWith("{")) return null;
  try {
    return JSON.parse(trimmed);
  } catch {
    return null;
  }
}

export function failMessage(result: HarnessRunResult, harness: string, lastError: string): string {
  if (result.aborted) return "cancelled by user";
  if (result.timeout) return timeoutMessage(harness, result.timeout, result.limits);
  // Harness errors are often Rust/Node dumps where the first lines carry the
  // reason and the tail carries the payload, so keep both ends.
  const lines = result.stderr.split("\n").filter(Boolean);
  const head = lines.slice(0, 4);
  const tail = lines.length > 8 ? lines.slice(-4) : [];
  const detail =
    lastError || (lines.length ? [...head, ...(tail.length ? ["…", ...tail] : [])].join("\n") : "no output");
  return `${harness} exited with ${result.code}: ${detail}`;
}

/**
 * Commit whatever the harness produced, and report it as events.
 *
 * The platform owns the commit in every adapter — that is what keeps a PR a
 * single clean branch regardless of whether the harness also manages worktrees.
 */
export async function finalizeRun(
  ctx: AdapterContext,
  options: { lastText: string; toolCalls: number; fallbackSummary: string },
): Promise<AdapterResult> {
  if (ctx.workspaceKind === "scratch") return { summary: options.lastText || options.fallbackSummary, reply: options.lastText };
  ctx.emit("run.progress", { message: "Committing harness changes", step: 2, total: 3 });

  // A merge in progress is committed as a merge, not as the agent's next
  // single-parent commit. This is what makes the resolved branch carry both its
  // own head and the latest base as parents.
  const mergeHead = await git(ctx.worktree, "rev-parse", "-q", "--verify", "MERGE_HEAD").catch(() => "");
  const subject = mergeHead
    ? `Merge ${ctx.baseBranch ?? "the base branch"} into ${ctx.branch}`.slice(0, 72)
    : ctx.task.title.slice(0, 72);

  const committed = await commitWorktreeChanges(ctx.worktree, subject);
  if (!committed) {
    return { summary: options.lastText.slice(0, 400) || options.fallbackSummary };
  }

  const numstat = await git(ctx.worktree, "show", "--numstat", "--format=", "HEAD");
  for (const line of numstat.split("\n").filter(Boolean)) {
    const [add, del, file] = line.split("\t");
    ctx.emit("file.changed", { path: file ?? "", additions: Number(add) || 0, deletions: Number(del) || 0 });
  }
  ctx.emit("git.commit", { sha: committed.sha, subject: committed.subject, branch: ctx.branch, parents: committed.parents });
  ctx.emit("run.progress", { message: "Committed", step: 3, total: 3 });

  return {
    summary: `${options.lastText.slice(0, 240) || "Completed"} (commit ${committed.sha.slice(0, 7)}, ${options.toolCalls} tool calls)`,
  };
}

/**
 * The harness child's credential environment.
 *
 * One entry, named by the contract's credential spec. It is merged only into
 * the env object passed to the harness process, never into `process.env`, so
 * the worker's own probes and other children do not inherit it.
 */
export function credentialEnv(ctx: AdapterContext): NodeJS.ProcessEnv {
  return ctx.credential ? { [ctx.credential.envVar]: ctx.credential.value } : {};
}

/** Whether this run's account comes from the vault rather than the machine. */
export function vaultCredential(ctx: AdapterContext): boolean {
  return Boolean(ctx.credential);
}

/** Settings come from the profile; adapters read them with sane fallbacks. */
export function setting(ctx: AdapterContext, key: string): string | undefined {
  const value = ctx.profile?.settings?.[key];
  if (value === undefined || value === null || value === "") return undefined;
  return String(value);
}

/** Split a comma-separated settings value into a list. */
export function listSetting(ctx: AdapterContext, key: string): string[] {
  const value = setting(ctx, key);
  return value ? value.split(",").map((part) => part.trim()).filter(Boolean) : [];
}

/**
 * The model a harness should run with.
 *
 * A profile's explicit setting wins. Otherwise the run/model chosen by routing
 * (including the one inherited from an imported Conductor session) is used;
 * the adapter prefix is only an Autopilot convention, so it is stripped before
 * it reaches the harness. A bare `adapter/default` means "no override".
 */
export function harnessModel(ctx: AdapterContext, adapter: string): string | undefined {
  const configured = setting(ctx, "model");
  // The labelled "harness default" choice is stored as a sentinel so it is
  // distinguishable from an unset field. It means "do not pass --model", not a
  // literal model named default.
  if (configured === "default" || configured === `${adapter}/default`) return undefined;
  if (configured) return configured;
  const model = ctx.model?.trim();
  if (!model) return undefined;
  if (model === "default" || model === `${adapter}/default`) return undefined;
  return model.startsWith(`${adapter}/`) ? model.slice(adapter.length + 1) : model;
}

export function extraArgs(ctx: AdapterContext): string[] {
  const value = setting(ctx, "extraArgs");
  if (!value) return [];
  // Deliberately simple: split on whitespace. Anyone needing embedded spaces can
  // use the harness's own config file instead.
  return value.split(/\s+/).filter(Boolean);
}

/** Re-exported so adapters import everything from one place. */
export { harnessBinary } from "../harnesses";
