import { spawn, type ChildProcess } from "node:child_process";

/**
 * Keeps the machine awake while the worker has runs in flight, so a laptop that
 * goes to sleep does not stall work. The inhibitor is held only while the
 * count is above zero and released as soon as the last run finishes.
 *
 * macOS: `caffeinate -i -w <pid>` (idle-sleep assertion; it also exits by
 * itself if this process dies). Linux: `systemd-inhibit` holding `sleep 2^31`.
 * Elsewhere, or when the tool is missing, this is a no-op.
 */
export type Spawner = (command: string, args: string[]) => ChildProcess;

export function inhibitorCommand(platform: NodeJS.Platform, pid: number): { command: string; args: string[] } | null {
  if (platform === "darwin") return { command: "caffeinate", args: ["-i", "-w", String(pid)] };
  if (platform === "linux") {
    return {
      command: "systemd-inhibit",
      args: ["--what=idle:sleep", "--who=Autopilot", "--why=Runs in progress", "sleep", "2147483647"],
    };
  }
  return null;
}

export function createSleepGuard(
  options: { platform?: NodeJS.Platform; pid?: number; spawner?: Spawner } = {},
) {
  const platform = options.platform ?? process.platform;
  const pid = options.pid ?? process.pid;
  const spawner: Spawner = options.spawner ?? ((c, a) => spawn(c, a, { stdio: "ignore" }));
  let child: ChildProcess | null = null;

  function stop() {
    child?.kill();
    child = null;
  }

  return {
    /** Hold the inhibitor while `activeRuns > 0`; release it at zero. */
    update(activeRuns: number): void {
      if (activeRuns <= 0) return stop();
      if (child) return;
      const cmd = inhibitorCommand(platform, pid);
      if (!cmd) return;
      try {
        const spawned = spawner(cmd.command, cmd.args);
        spawned.on("error", () => {
          if (child === spawned) child = null;
        });
        spawned.on("exit", () => {
          if (child === spawned) child = null;
        });
        child = spawned;
      } catch {
        child = null;
      }
    },
    stop,
    get held(): boolean {
      return child !== null;
    },
  };
}
