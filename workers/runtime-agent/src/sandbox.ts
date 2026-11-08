import { execFile } from "node:child_process";

/**
 * Can this host start a sandbox backend at all?
 *
 * Several harnesses (DSH, Codex) run their own sandbox for tool calls. On macOS
 * that is `sandbox-exec`, which fails when the worker itself is already inside a
 * sandbox — a managed laptop, a container, or an editor that launched the app
 * with a profile. When that happens the harness refuses to run commands rather
 * than run them unconfined, and every shell call in the run fails:
 *
 *   sandbox mode "workspace-write" is requested but no sandbox backend is
 *   usable on this host; refusing to run the command unconfined
 *
 * That leaves an agent unable to run `git status`, `pnpm test` or anything else —
 * it cannot resolve a merge conflict, which is exactly when you need it to work.
 *
 * So probe once, cache the answer, and let the adapters choose a mode the host
 * can actually honour. The worktree remains the boundary either way; the point
 * is to know which boundary is enforceable here.
 */

export interface SandboxBackend {
  usable: boolean;
  /** Which backend, or why there is none. */
  detail: string;
  checkedAt: number;
}

const CACHE_TTL_MS = 60_000;
let cache: SandboxBackend | null = null;

function run(command: string, args: string[], timeoutMs = 4000): Promise<{ ok: boolean; stderr: string }> {
  return new Promise((resolve) => {
    execFile(command, args, { timeout: timeoutMs, killSignal: "SIGKILL" }, (err, _stdout, stderr) => {
      resolve({ ok: !err, stderr: String(stderr ?? "") || (err ? String(err.message ?? err) : "") });
    });
  });
}

/**
 * Whether the adapters may fall back to an unconfined mode.
 *
 * `AUTOPILOT_SANDBOX_FALLBACK=never` keeps the strict behaviour: a host without
 * a usable sandbox fails the run instead of running the harness unconfined.
 */
export function sandboxFallbackAllowed(): boolean {
  return (process.env.AUTOPILOT_SANDBOX_FALLBACK ?? "auto").toLowerCase() !== "never";
}

export async function probeSandboxBackend(force = false): Promise<SandboxBackend> {
  if (!force && cache && Date.now() - cache.checkedAt < CACHE_TTL_MS) return cache;

  if (process.platform !== "darwin") {
    // Linux hosts use namespaces/bubblewrap, which this probe cannot cover; treat
    // as usable rather than forcing every run into an unconfined mode.
    cache = { usable: true, detail: `no probe for ${process.platform}; assuming available`, checkedAt: Date.now() };
    return cache;
  }

  // The most permissive profile possible: if even this cannot be applied, no
  // stricter one can be.
  const probe = await run("/usr/bin/sandbox-exec", ["-p", "(version 1)(allow default)", "/usr/bin/true"]);
  cache = probe.ok
    ? { usable: true, detail: "sandbox-exec available", checkedAt: Date.now() }
    : {
        usable: false,
        detail: `sandbox-exec cannot start here: ${probe.stderr.split("\n").filter(Boolean).slice(-1)[0] ?? "unknown error"}`,
        checkedAt: Date.now(),
      };
  return cache;
}

/** Reset the cache — used by tests and by the runtime's periodic rescan. */
export function resetSandboxProbe(): void {
  cache = null;
}
