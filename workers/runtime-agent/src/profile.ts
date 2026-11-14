import { execFile } from "node:child_process";
import { mkdir, writeFile } from "node:fs/promises";
import path from "node:path";
import { promisify } from "node:util";
import {
  REFRESH_TOKEN_REFUSAL,
  looksLikeRefreshTokenLogin,
  refreshTokenLoginFile,
} from "@autopilot/contracts";

const run = promisify(execFile);

export interface RunProfile {
  configDirEnv: string | null;
  subdir: string | null;
  files: Record<string, string>;
}

/**
 * Materialise an imported harness profile for one run.
 *
 * The control plane ships the snapshot with the lease; the worker decides where
 * it lives on disk. Same reasoning as harness state: inside the run's git dir,
 * so it is writable, never committed, and reclaimed with the worktree — and two
 * concurrent runs can use different configs without touching each other.
 */
export async function applyProfile(worktree: string, profile: RunProfile, workspaceKind: "git-worktree" | "scratch" = "git-worktree"): Promise<Record<string, string>> {
  const dirPath = workspaceKind === "scratch"
    ? path.join(worktree, ".autopilot")
    : (await run("git", ["rev-parse", "--absolute-git-dir"], { cwd: worktree })).stdout.trim();
  const root = path.join(dirPath, "autopilot", "harness-config");
  const dir = profile.subdir ? path.join(root, profile.subdir) : root;

  // Create the directory even when the profile carries no files: a
  // settings-only profile still points the harness at it.
  await mkdir(dir, { recursive: true });

  for (const [rel, content] of Object.entries(profile.files)) {
    // The import boundary drops credential files, but a profile snapshot is
    // data from the control plane: refuse it again here rather than writing a
    // refresh-token login into a run.
    if (refreshTokenLoginFile(rel) || looksLikeRefreshTokenLogin(content)) {
      throw new Error(`${REFRESH_TOKEN_REFUSAL} (refused ${rel})`);
    }
    // Paths come from the control plane, but never trust them: keep writes
    // inside the config dir even if a relative path tries to climb out.
    const target = path.resolve(dir, rel);
    if (!target.startsWith(path.resolve(dir) + path.sep) && target !== path.resolve(dir)) continue;
    await mkdir(path.dirname(target), { recursive: true });
    await writeFile(target, content, "utf8");
  }

  if (!profile.configDirEnv) return {};
  // A nested layout (XDG_CONFIG_HOME/opencode) is pointed at the parent; a flat
  // one (CLAUDE_CONFIG_DIR) is pointed at the directory itself.
  return { [profile.configDirEnv]: profile.subdir ? root : dir };
}
