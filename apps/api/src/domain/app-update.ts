import { execFile } from "node:child_process";
import { mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import type { Db } from "../db";
import { compareUpdates, parseCommitLog, updateError, type UpdateStatus } from "./update-compare";

const run = promisify(execFile);

const GIT_ENV = {
  ...process.env,
  GIT_TERMINAL_PROMPT: "0",
};

async function git(args: string[], cwd: string): Promise<string> {
  const { stdout } = await run("git", args, {
    cwd,
    maxBuffer: 64 * 1024 * 1024,
    env: GIT_ENV,
  });
  return stdout.trim();
}

function describeError(err: unknown): string {
  if (err && typeof err === "object" && "stderr" in err) {
    const stderr = String((err as { stderr?: unknown }).stderr ?? "").trim();
    if (stderr) return stderr.split("\n").slice(-3).join(" ");
  }
  return err instanceof Error ? err.message : String(err);
}

export interface AppVersion {
  sha: string;
  branch: string;
  startedAt: string;
}

export interface ApplyUpdateResult {
  ok: boolean;
  shaBefore: string;
  shaAfter: string;
  restarted: boolean;
  error?: string;
}

/**
 * Work an update must not happen underneath: chat turns that are queued,
 * leased, running or recovering. The stack updater and the app-bundle update
 * (the GitHub plugin's dev-build route) share this one count and refusal.
 */
export async function countActiveRuns(db: Db): Promise<number> {
  const row = await db.one<{ n: number }>(
    `select count(*)::int as n from chat_turns_all where status in ('queued','leased','running','recovering')`,
  );
  return Number(row?.n ?? 0);
}

/** Why an update is refused while `count` runs are active, or null when it may go ahead. */
export function activeRunRefusal(count: number): string | null {
  if (count <= 0) return null;
  return `A run is active (${count} queued, leased, or running). Wait for it to finish or cancel it before updating.`;
}

export async function resolveRepoRoot(cwd = process.cwd()): Promise<string> {
  try {
    return await git(["rev-parse", "--show-toplevel"], cwd);
  } catch {
    return cwd;
  }
}

/**
 * Reads the running commit once at startup and applies updates from the same
 * repository. The comparison itself is pure (update-compare.ts); everything
 * here is process and git plumbing.
 */
export class AppUpdater {
  private version: AppVersion;
  private applying: Promise<ApplyUpdateResult> | null = null;

  private constructor(
    private root: string,
    private dataDir: string,
    version: AppVersion,
  ) {
    this.version = version;
  }

  static async create(dataDir: string, cwd = process.cwd()): Promise<AppUpdater> {
    const root = await resolveRepoRoot(cwd);
    const startedAt = new Date().toISOString();
    const [sha, branch] = await Promise.all([
      git(["rev-parse", "HEAD"], root).catch(() => ""),
      git(["rev-parse", "--abbrev-ref", "HEAD"], root).catch(() => ""),
    ]);
    // Container images ship without .git; the build records the commit instead.
    const imageSha = process.env.AUTOPILOT_COMMIT?.trim();
    return new AppUpdater(root, path.resolve(dataDir), {
      sha: sha || (imageSha && imageSha !== "unknown" ? imageSha : ""),
      branch,
      startedAt,
    });
  }

  snapshot(): AppVersion {
    return { ...this.version };
  }

  async check(): Promise<UpdateStatus> {
    const currentSha = this.version.sha;
    try {
      await git(["fetch", "--quiet", "origin", "main"], this.root);
      // Normal clones update origin/main; checkouts without a remote-tracking
      // refspec only move FETCH_HEAD, so fall back to that exact fetch.
      const remoteSha = await git(["rev-parse", "--verify", "origin/main^{commit}"], this.root).catch(() =>
        git(["rev-parse", "--verify", "FETCH_HEAD^{commit}"], this.root),
      );
      if (!currentSha) throw new Error("The running commit is unknown");

      const log = await git(
        ["log", "--format=%H%x00%cI%x00%s", "--max-count=20", `${currentSha}..${remoteSha}`],
        this.root,
      );
      return compareUpdates(currentSha, remoteSha, parseCommitLog(log));
    } catch (err) {
      return updateError(currentSha, describeError(err));
    }
  }

  async apply(): Promise<ApplyUpdateResult> {
    // Two clients (or an automatic poll and a button press) can arrive at the
    // same moment. Sharing the in-flight attempt makes the restart request a
    // single write instead of a burst.
    if (this.applying) return this.applying;
    this.applying = this.applyOnce().finally(() => {
      this.applying = null;
    });
    return this.applying;
  }

  private async applyOnce(): Promise<ApplyUpdateResult> {
    const shaBefore = await git(["rev-parse", "HEAD"], this.root).catch(() => this.version.sha);

    try {
      await git(["pull", "--ff-only", "origin", "main"], this.root);
      const shaAfter = await git(["rev-parse", "HEAD"], this.root);

      if (await this.lockfileChanged(shaBefore, shaAfter)) {
        await run("pnpm", ["install", "--frozen-lockfile"], {
          cwd: this.root,
          maxBuffer: 64 * 1024 * 1024,
          env: process.env,
        });
      }

      await mkdir(this.dataDir, { recursive: true });
      await writeFile(
        path.join(this.dataDir, "restart.request"),
        JSON.stringify({ requestedAt: new Date().toISOString(), shaBefore, shaAfter }),
        "utf8",
      );

      this.version = { ...this.version, sha: shaAfter };
      return { ok: true, shaBefore, shaAfter, restarted: true };
    } catch (err) {
      const shaAfter = await git(["rev-parse", "HEAD"], this.root).catch(() => shaBefore);
      return { ok: false, shaBefore, shaAfter, restarted: false, error: describeError(err) };
    }
  }

  private async lockfileChanged(before: string, after: string): Promise<boolean> {
    if (before === after) return false;
    const changed = await git(
      ["diff", "--name-only", before, after, "--", "pnpm-lock.yaml"],
      this.root,
    ).catch(() => "");
    return changed.split("\n").some((line) => line.trim() === "pnpm-lock.yaml");
  }
}
