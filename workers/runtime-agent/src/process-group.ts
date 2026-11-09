import { spawn, spawnSync, type ChildProcess, type SpawnOptions } from "node:child_process";

/**
 * Process isolation for a harness.
 *
 * The harness is a CLI that runs the agent, and the agent can start anything —
 * a dev server, a test watcher, a subagent. Those descendants used to share the
 * worker's process group. Killing the harness (cancel, timeout, or simply the
 * harness finishing while `pnpm dev &` is still up) left them running, holding
 * the ports and files of a run that had already ended. The next run then hit
 * `EADDRINUSE` through no fault of its own.
 *
 * Put every harness in its own process group and signal the *group*, so the
 * worker can clean up exactly the tree it started and never the app that
 * launched it.
 */

const activeGroups = new Set<ChildProcess>();

/** Spawn a harness as the leader of its own process group. */
export function spawnGrouped(command: string, args: readonly string[], options: SpawnOptions): ChildProcess {
  const child = spawn(command, args, {
    ...options,
    // POSIX: a new session also means a new process group. Windows has no
    // equivalent; `taskkill /T` walks the tree there instead.
    detached: process.platform !== "win32",
  });
  if (child.pid && process.platform !== "win32") activeGroups.add(child);
  child.once("close", () => activeGroups.delete(child));
  return child;
}

/**
 * Signal every process in the harness's group.
 *
 * Safe to call after the leader has exited: `kill(-pid)` addresses the group,
 * not the (now gone) leader. It is also the only call used for cleanup, so a
 * normal harness exit can still reap background children.
 */
export function signalProcessGroup(child: ChildProcess, signal: NodeJS.Signals = "SIGTERM"): void {
  const pid = child.pid;
  if (!pid) return;

  if (process.platform === "win32") {
    const args = ["/pid", String(pid), "/T"];
    if (signal === "SIGKILL") args.push("/F");
    try {
      spawnSync("taskkill", args, { stdio: "ignore", windowsHide: true });
    } catch {
      try {
        child.kill(signal);
      } catch {
        /* already gone */
      }
    }
    return;
  }

  try {
    process.kill(-pid, signal);
  } catch {
    // The group may already be empty, or `detached` may not have taken effect.
    try {
      child.kill(signal);
    } catch {
      /* already gone */
    }
  }
}

/**
 * Ask the group to stop, then force it after a grace period.
 *
 * The timer is unref'd so an otherwise idle worker is not kept alive just to
 * deliver the follow-up signal; the worker normally has a socket open anyway.
 */
export function terminateProcessGroup(child: ChildProcess, graceMs = 2_000): void {
  if (!child.pid) return;
  signalProcessGroup(child, "SIGTERM");
  const timer = setTimeout(() => signalProcessGroup(child, "SIGKILL"), Math.max(0, graceMs));
  timer.unref?.();
}

/**
 * The worker's own SIGINT handler exits without waiting for async cleanup. A
 * synchronous final sweep keeps a cancelled run from leaving its dev server
 * behind for the next one.
 */
process.once("exit", () => {
  if (process.platform === "win32") return;
  for (const child of activeGroups) {
    const pid = child.pid;
    if (!pid) continue;
    try {
      process.kill(-pid, "SIGKILL");
    } catch {
      /* already gone */
    }
  }
});
