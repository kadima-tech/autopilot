import { spawn } from "node:child_process";
import { appendLineChunk, appendTail } from "./buffers";
import { APPROVAL_WAIT_MS } from "./tools";

/*
 * How long a harness may run, and the one place a harness process is spawned
 * and watched.
 *
 * A run used to be killed 20 minutes after it started, however busy it was, so
 * long jobs were cut off mid-work and reported as "timed out". What actually
 * signals a stuck harness is silence, not age: a harness that is working keeps
 * streaming events. So the run is stopped when it has produced no output for
 * `idleMs`, and only a generous `maxMs` backstop bounds its total length.
 */

/**
 * Silence that ends a run. A harness is quiet while a long tool call runs (a
 * build, a test suite) and while it waits on the user for an approval, which
 * can take `APPROVAL_WAIT_MS`; this leaves room for both.
 */
export const DEFAULT_HARNESS_IDLE_MS = APPROVAL_WAIT_MS + 5 * 60_000;
/** The backstop for a harness that keeps talking but never finishes. */
export const DEFAULT_HARNESS_MAX_MS = 8 * 60 * 60_000;
/** How long a stopped harness gets to exit after SIGTERM before it is SIGKILLed. */
export const HARNESS_KILL_GRACE_MS = 10_000;

export interface HarnessLimits {
  /** Stop the run after this long without any output. */
  idleMs: number;
  /** Stop the run after this long in total. */
  maxMs: number;
}

export type HarnessTimeout = "idle" | "max";

function positive(value: string | undefined): number | null {
  const parsed = Number(value);
  return value && Number.isFinite(parsed) && parsed > 0 ? parsed : null;
}

/**
 * The limits in effect: `AUTOPILOT_HARNESS_IDLE_TIMEOUT_MS` and
 * `AUTOPILOT_HARNESS_TIMEOUT_MS` (the total), overridden per call by `override`.
 */
export function harnessLimits(override: Partial<HarnessLimits> = {}, env: NodeJS.ProcessEnv = process.env): HarnessLimits {
  return {
    idleMs: override.idleMs ?? positive(env.AUTOPILOT_HARNESS_IDLE_TIMEOUT_MS) ?? DEFAULT_HARNESS_IDLE_MS,
    maxMs: override.maxMs ?? positive(env.AUTOPILOT_HARNESS_TIMEOUT_MS) ?? DEFAULT_HARNESS_MAX_MS,
  };
}

function duration(ms: number): string {
  const minutes = Math.round(ms / 60_000);
  if (minutes >= 120 && minutes % 60 === 0) return `${minutes / 60} hours`;
  if (minutes >= 1) return `${minutes} minute${minutes === 1 ? "" : "s"}`;
  return `${Math.max(1, Math.round(ms / 1000))}s`;
}

/** Why a harness was stopped, in words a user can act on. */
export function timeoutMessage(harness: string, timeout: HarnessTimeout, limits: HarnessLimits): string {
  return timeout === "idle"
    ? `${harness} stopped after ${duration(limits.idleMs)} without any output (AUTOPILOT_HARNESS_IDLE_TIMEOUT_MS)`
    : `${harness} stopped after running for ${duration(limits.maxMs)} (AUTOPILOT_HARNESS_TIMEOUT_MS)`;
}

export interface HarnessWatchdog {
  /** The harness did something; restart the silence clock. */
  touch(): void;
  stop(): void;
}

/** Calls `expire` once, when the harness has been silent or alive too long. */
export function harnessWatchdog(limits: HarnessLimits, expire: (timeout: HarnessTimeout) => void): HarnessWatchdog {
  let done = false;
  const fire = (timeout: HarnessTimeout) => {
    if (done) return;
    done = true;
    clearTimeout(idle);
    clearTimeout(total);
    expire(timeout);
  };
  let idle = setTimeout(() => fire("idle"), limits.idleMs);
  const total = setTimeout(() => fire("max"), limits.maxMs);
  return {
    touch() {
      if (done) return;
      clearTimeout(idle);
      idle = setTimeout(() => fire("idle"), limits.idleMs);
    },
    stop() {
      done = true;
      clearTimeout(idle);
      clearTimeout(total);
    },
  };
}

export interface StreamProcessOptions {
  cwd: string;
  env: NodeJS.ProcessEnv;
  signal: AbortSignal;
  limits: HarnessLimits;
  onLine?: (line: string) => void;
  onStderr?: (chunk: string) => void;
}

export interface StreamProcessResult {
  code: number;
  stderr: string;
  /** Set when the watchdog stopped the process. */
  timeout: HarnessTimeout | null;
  aborted: boolean;
}

/**
 * Spawn a process, stream its stdout line by line and keep a stderr tail.
 *
 * Any output counts as activity. A process stopped by the watchdog or the
 * abort signal gets SIGTERM, then SIGKILL if it has not exited after
 * `HARNESS_KILL_GRACE_MS`, so a harness that ignores SIGTERM cannot hang the run.
 */
export function streamProcess(binary: string, args: string[], options: StreamProcessOptions): Promise<StreamProcessResult> {
  if (options.signal.aborted) {
    return Promise.resolve({ code: 1, stderr: "cancelled by user", timeout: null, aborted: true });
  }
  return new Promise((resolve, reject) => {
    const child = spawn(binary, args, { cwd: options.cwd, env: options.env, stdio: ["ignore", "pipe", "pipe"] });
    let stderr = "";
    let buffer = "";
    let timeout: HarnessTimeout | null = null;
    let killer: NodeJS.Timeout | null = null;

    const stopChild = () => {
      child.kill("SIGTERM");
      killer ??= setTimeout(() => child.kill("SIGKILL"), HARNESS_KILL_GRACE_MS);
    };
    const watchdog = harnessWatchdog(options.limits, (reason) => {
      timeout = reason;
      stopChild();
    });

    child.stdout.on("data", (chunk: Buffer) => {
      watchdog.touch();
      buffer = appendLineChunk(buffer, chunk.toString("utf8"), (line) => options.onLine?.(line));
    });
    child.stderr.on("data", (chunk: Buffer) => {
      watchdog.touch();
      const text = chunk.toString("utf8");
      stderr = appendTail(stderr, text);
      options.onStderr?.(text);
    });

    options.signal.addEventListener("abort", stopChild, { once: true });
    const settle = () => {
      watchdog.stop();
      if (killer) clearTimeout(killer);
      options.signal.removeEventListener("abort", stopChild);
    };

    child.on("error", (err) => {
      settle();
      reject(err);
    });
    child.on("close", (code) => {
      settle();
      if (buffer.trim()) options.onLine?.(buffer);
      resolve({ code: code ?? 1, stderr, timeout, aborted: options.signal.aborted });
    });
  });
}
