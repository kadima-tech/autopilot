import { appendFile, mkdir, readFile } from "node:fs/promises";
import { execFile } from "node:child_process";
import path from "node:path";
import { promisify } from "node:util";

const run = promisify(execFile);

/** Platform scratch input that must never be treated as the worker's change. */
export const SCRATCH_PATTERN = ".autopilot/";

/**
 * Keep platform-materialised input out of the platform-owned commit.
 *
 * `.autopilot/` carries read-only inputs (design snapshots, repository maps).
 * The finalizer strips it from the index too, but a local exclude keeps it out
 * of a harness that commits on its own and keeps a no-op run from looking dirty.
 */
export async function excludeScratchDir(worktree: string): Promise<void> {
  try {
    const { stdout } = await run("git", ["rev-parse", "--git-common-dir"], { cwd: worktree });
    const common = stdout.trim();
    if (!common) return;
    const commonDir = path.isAbsolute(common) ? common : path.resolve(worktree, common);
    const excludePath = path.join(commonDir, "info", "exclude");
    let existing = "";
    try {
      existing = await readFile(excludePath, "utf8");
    } catch {
      /* created below */
    }
    if (existing.split(/\r?\n/).some((line) => line.trim() === SCRATCH_PATTERN)) return;
    await mkdir(path.dirname(excludePath), { recursive: true });
    await appendFile(
      excludePath,
      `${existing && !existing.endsWith("\n") ? "\n" : ""}${SCRATCH_PATTERN}\n`,
      "utf8",
    );
  } catch {
    /* Non-git worktrees are fine, and the finalizer excludes the path anyway. */
  }
}
