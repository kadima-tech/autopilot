import { execFile } from "node:child_process";
import { promisify } from "node:util";
import type { Db } from "../db";

/*
 * The update poll, `app.update` and `/api/version` are the Rust server's
 * (apps/server/src/domain/app_update.rs). What stays here: the commit this
 * process started from, for design grounding, and the active-run count and
 * refusal the app-bundle update route shares.
 */

const run = promisify(execFile);

async function git(args: string[], cwd: string): Promise<string> {
  const { stdout } = await run("git", args, { cwd, env: { ...process.env, GIT_TERMINAL_PROMPT: "0" } });
  return stdout.trim();
}

export interface AppVersion {
  sha: string;
  branch: string;
  startedAt: string;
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

/** The commit this process started from, read once at startup. */
export class AppUpdater {
  private constructor(private version: AppVersion) {}

  static async create(cwd = process.cwd()): Promise<AppUpdater> {
    const root = await git(["rev-parse", "--show-toplevel"], cwd).catch(() => cwd);
    const startedAt = new Date().toISOString();
    const [sha, branch] = await Promise.all([
      git(["rev-parse", "HEAD"], root).catch(() => ""),
      git(["rev-parse", "--abbrev-ref", "HEAD"], root).catch(() => ""),
    ]);
    // Container images ship without .git; the build records the commit instead.
    const imageSha = process.env.AUTOPILOT_COMMIT?.trim();
    return new AppUpdater({ sha: sha || (imageSha && imageSha !== "unknown" ? imageSha : ""), branch, startedAt });
  }

  snapshot(): AppVersion {
    return { ...this.version };
  }
}
