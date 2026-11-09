import { createHash } from "node:crypto";
import { execFile } from "node:child_process";
import { mkdir } from "node:fs/promises";
import { createServer } from "node:net";
import path from "node:path";
import { promisify } from "node:util";
import type { AdapterContext } from "./adapters/types";

const run = promisify(execFile);

/**
 * The environment an agent's shell inherits for one run.
 *
 * A run already owns its worktree, branch and harness state. It did not own the
 * machine's *runtime* resources: a command that started the app fell back to the
 * checked-in defaults (`PORT=3001`, `WEB_PORT=5180`) and collided with the
 * Autopilot instance that launched the agent, or with another run. The result was
 * an `EADDRINUSE` the agent could not fix without touching someone else's
 * process — exactly the kind of cross-run coupling the worktree boundary is
 * meant to prevent.
 *
 * So every run gets a port pair, a data directory and a temp directory of its
 * own, and the repo's scripts already read the standard variables (`PORT`,
 * `WEB_PORT`, `DATA_DIR`, `API_TARGET`). The `AUTOPILOT_*` aliases cover the
 * desktop shell and make the scope visible to the agent.
 *
 * Ports are reserved only at the process level, not bound for the life of the
 * run: the agent has to be able to bind them itself. The allocator still checks
 * that they are free and serialises allocations inside this worker, so two
 * concurrent runs cannot be handed the same pair.
 */

const PORT_RANGE_START = 20_000;
const PORT_RANGE_END = 29_990;
const PORT_STRIDE = 10;
const PORT_SLOTS = Math.floor((PORT_RANGE_END - PORT_RANGE_START) / PORT_STRIDE) + 1;

export interface RunPorts {
  api: number;
  web: number;
}

interface RunEnvironmentRecord {
  env: Record<string, string>;
  ports: RunPorts;
}

const reserved = new Set<number>();
const reservations = new Map<string, RunPorts>();
const released = new Set<string>();
const environments = new Map<string, Promise<RunEnvironmentRecord>>();
let allocationQueue: Promise<unknown> = Promise.resolve();

function listenable(port: number): Promise<boolean> {
  return new Promise((resolve) => {
    const server = createServer();
    // An unref'd probe must not keep the worker alive if the process is asked
    // to exit while an allocation is in flight.
    server.unref();
    server.once("error", () => resolve(false));
    server.listen({ port, host: "127.0.0.1", exclusive: true }, () => {
      server.close(() => resolve(true));
    });
  });
}

/**
 * Serialise allocations: two runs dispatched in the same tick must not both see
 * the same free pair before either records it as reserved.
 */
function allocate<T>(fn: () => Promise<T>): Promise<T> {
  const result = allocationQueue.then(fn, fn);
  allocationQueue = result.then(
    () => undefined,
    () => undefined,
  );
  return result;
}

async function allocatePorts(seed: string): Promise<RunPorts> {
  return allocate(async () => {
    const digest = createHash("sha256").update(seed).digest();
    const start = digest.readUInt32BE(0) % PORT_SLOTS;

    for (let attempt = 0; attempt < PORT_SLOTS; attempt += 1) {
      const api = PORT_RANGE_START + ((start + attempt) % PORT_SLOTS) * PORT_STRIDE;
      const web = api + 1;
      if (reserved.has(api) || reserved.has(web)) continue;
      if (!(await listenable(api))) continue;
      if (!(await listenable(web))) continue;

      reserved.add(api);
      reserved.add(web);
      return { api, web };
    }

    throw new Error(
      `No free loopback port pair remained in ${PORT_RANGE_START}-${PORT_RANGE_END} for this run.`,
    );
  });
}

async function gitDir(worktree: string): Promise<string> {
  try {
    const { stdout } = await run("git", ["rev-parse", "--absolute-git-dir"], { cwd: worktree });
    return stdout.trim();
  } catch {
    // A run without a repository is still a run; keep its state in the same
    // scratch directory the platform already excludes from the commit.
    return path.join(worktree, ".autopilot");
  }
}

async function build(ctx: AdapterContext): Promise<RunEnvironmentRecord> {
  const root = path.join(await gitDir(ctx.worktree), "autopilot", "agent");
  const dataDir = path.join(root, "data");
  const tmpDir = path.join(root, "tmp");
  await Promise.all([mkdir(dataDir, { recursive: true }), mkdir(tmpDir, { recursive: true })]);

  const ports = await allocatePorts(ctx.runId);
  if (released.delete(ctx.runId)) {
    // The harness finished while the ports were being allocated. Do not leave
    // a reservation behind for a run that is already over.
    reserved.delete(ports.api);
    reserved.delete(ports.web);
  } else {
    reservations.set(ctx.runId, ports);
  }
  const apiTarget = `http://127.0.0.1:${ports.api}`;

  return {
    ports,
    env: {
      // Standard names the repo's scripts already read.
      PORT: String(ports.api),
      WEB_PORT: String(ports.web),
      API_TARGET: apiTarget,
      DATA_DIR: dataDir,
      TMPDIR: tmpDir,
      // The desktop shell reads these, and they make the scope inspectable from
      // inside the agent's shell.
      AUTOPILOT_API_PORT: String(ports.api),
      AUTOPILOT_WEB_PORT: String(ports.web),
      AUTOPILOT_DATA_DIR: dataDir,
      AUTOPILOT_TMPDIR: tmpDir,
      AUTOPILOT_ISOLATED_RUN: "1",
      AUTOPILOT_RUN_ID: ctx.runId,
      ...(ctx.workstreamId ? { AUTOPILOT_WORKSTREAM_ID: ctx.workstreamId } : {}),
    },
  };
}

/**
 * The run's environment, allocated once per run id and cached for the lifetime
 * of the harness. Every command the harness starts inherits the same values;
 * `runHarness` releases the reservation when that harness exits.
 */
export async function runEnvironment(ctx: AdapterContext): Promise<Record<string, string>> {
  let pending = environments.get(ctx.runId);
  if (!pending) {
    pending = build(ctx);
    environments.set(ctx.runId, pending);
    // A failed build must not poison the run id forever.
    pending.catch(() => environments.delete(ctx.runId));
  }
  return (await pending).env;
}

/** Release the reserved ports when the run's harness has finished. */
export function releaseRunEnvironment(runId: string): void {
  const pending = environments.get(runId);
  environments.delete(runId);
  const ports = reservations.get(runId);
  if (ports) {
    reservations.delete(runId);
    reserved.delete(ports.api);
    reserved.delete(ports.web);
    return;
  }
  // The ports are still being allocated. Remember the release so build() can
  // drop the reservation as soon as it has one.
  if (pending) released.add(runId);
}

/** Test-only view of the allocator's reservations. */
export function reservedRunPorts(): number[] {
  return [...reserved].sort((a, b) => a - b);
}
