/*
 * Keeping a remote worker (`AUTOPILOT_REMOTE_WORKER=1 pnpm dev`) on the latest
 * main without anyone at the machine.
 *
 * Every few minutes the supervisor fetches main. When this checkout is a clean
 * main that main has moved past, it writes the update file the worker watches
 * (`AUTOPILOT_WORKER_UPDATE_FILE`). The worker exits with UPDATE_EXIT_CODE once
 * no run is in flight, and the supervisor fast-forwards, rebuilds and starts it
 * again. A checkout that cannot fast-forward is left alone, and the worker
 * reports why (`AUTOPILOT_WORKER_UPDATE_NOTE`).
 */

import { spawnSync } from "node:child_process";
import { existsSync, rmSync, writeFileSync } from "node:fs";

/** Mirrors `self_update::UPDATE_EXIT_CODE` in apps/worker. */
export const UPDATE_EXIT_CODE = 75;
export const CHECK_INTERVAL_MS = 10 * 60 * 1000;

function git(root, args) {
  const result = spawnSync("git", args, { cwd: root, encoding: "utf8" });
  return { ok: result.status === 0, out: (result.stdout ?? "").trim(), err: (result.stderr ?? "").trim() };
}

/** The commit this checkout is at. */
export function headCommit(root) {
  const head = git(root, ["rev-parse", "HEAD"]);
  return head.ok ? head.out : "";
}

/**
 * Whether main moved past this checkout and it can follow: `{ update: sha }`,
 * `{ note }` when it cannot, or `{}` when it is current.
 */
export function checkForUpdate(root) {
  const branch = git(root, ["rev-parse", "--abbrev-ref", "HEAD"]);
  if (!branch.ok) return { note: "The worker's checkout is not a git repository, so it cannot update itself." };
  if (branch.out !== "main") return { note: `The worker's checkout is on ${branch.out}, not main, so it does not update itself.` };
  const fetched = git(root, ["fetch", "--quiet", "origin", "main"]);
  if (!fetched.ok) return { note: `Could not fetch main: ${fetched.err.split("\n").pop()}` };
  const head = headCommit(root);
  const latest = git(root, ["rev-parse", "origin/main"]).out;
  if (!latest || latest === head) return {};
  if (!git(root, ["merge-base", "--is-ancestor", "HEAD", "origin/main"]).ok) {
    return { note: "The worker's checkout has commits that are not on main, so it does not update itself." };
  }
  if (git(root, ["status", "--porcelain", "--untracked-files=no"]).out) {
    return { note: "The worker's checkout has uncommitted changes, so it does not update itself." };
  }
  return { update: latest };
}

/** Fast-forward to main; a note when it did not. */
export function pullMain(root) {
  const pulled = git(root, ["merge", "--ff-only", "--quiet", "origin/main"]);
  return pulled.ok ? null : `Could not fast-forward to main: ${pulled.err.split("\n").pop()}`;
}

/** Go back to `commit` after a build of the new one failed. */
export function resetTo(root, commit) {
  git(root, ["reset", "--quiet", "--hard", commit]);
}

export function requestUpdate(file, commit) {
  writeFileSync(file, `${commit}\n`);
}

export function clearUpdate(file) {
  if (existsSync(file)) rmSync(file, { force: true });
}
