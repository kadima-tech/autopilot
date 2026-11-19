import { splitCommandLine } from "@autopilot/contracts";
import type { ProjectPlaybook } from "./project-playbook";

/**
 * The run, build and test steps a finished task offers, from the project's
 * playbook, each with what the worker itself established: a step the worker
 * never ran is `unverified`, never reported as working.
 */
export type StepGroup = "Run" | "Build" | "Test";

export type StepEvidence =
  | { state: "unverified"; detail: string }
  | { state: "passed" | "failed"; detail: string; exitCode: number | null };

export interface VerifyStep {
  id: "run" | "fake" | "real" | "build" | "test";
  name: string;
  group: StepGroup;
  command: string;
  /** Relative to the checkout. */
  directory: string;
  /** Where the step's command comes from. */
  source: string;
  /** Keeps running until stopped (a service). */
  service: boolean;
  /** What the confirmation says before a long-running or destructive step starts; null when it needs none. */
  confirm: string | null;
  evidence: StepEvidence;
}

/** A tool call the worker made, as the run's events recorded it. */
export interface WorkerCommand {
  command: string;
  ok: boolean;
  exitCode: number | null;
}

const DEFINITIONS: Array<{ id: VerifyStep["id"]; field: keyof ProjectPlaybook; name: string; group: StepGroup; service?: boolean }> = [
  { id: "run", field: "run", name: "Start app", group: "Run", service: true },
  { id: "fake", field: "runFake", name: "Start app (fake data)", group: "Run", service: true },
  { id: "real", field: "runReal", name: "Start app (real data)", group: "Run", service: true },
  { id: "build", field: "build", name: "Build", group: "Build" },
  { id: "test", field: "test", name: "Test", group: "Test" },
];

const DESTRUCTIVE = /(^|[\s:/_-])(clean|rm|reset|drop|purge|wipe|prune)([\s:/_-]|$)/i;

const squash = (text: string) => text.trim().replace(/\s+/g, " ");

/** What the worker established for a command: the latest call of it, or nothing. */
export function stepEvidence(command: string, worker: WorkerCommand[]): StepEvidence {
  const wanted = squash(command);
  const ran = [...worker].reverse().find((call) => squash(call.command).includes(wanted));
  if (!ran) return { state: "unverified", detail: "Unverified · the worker did not run this" };
  const code = ran.exitCode;
  if (ran.ok && (code === null || code === 0)) {
    return { state: "passed", detail: `Worker passed · exit ${code ?? 0}`, exitCode: code ?? 0 };
  }
  return { state: "failed", detail: `Worker failed${code === null ? "" : ` · exit ${code}`}`, exitCode: code };
}

export function verifySteps(playbook: ProjectPlaybook, worker: WorkerCommand[]): VerifyStep[] {
  const steps: VerifyStep[] = [];
  for (const def of DEFINITIONS) {
    const command = playbook[def.field];
    if (!command) continue;
    const confirm = def.service
      ? `${def.name} keeps running until you stop it.`
      : DESTRUCTIVE.test(command)
        ? "This command may delete files in this checkout."
        : def.group === "Build"
          ? "A build can take several minutes."
          : null;
    steps.push({
      id: def.id,
      name: def.name,
      group: def.group,
      command,
      directory: ".",
      source: "Launch configuration",
      service: Boolean(def.service),
      confirm,
      evidence: stepEvidence(command, worker),
    });
  }
  return steps;
}

/** The commands a run's `tool.call` events show finishing. */
export function workerCommands(rows: Array<{ payload: unknown }>): WorkerCommand[] {
  const calls: WorkerCommand[] = [];
  for (const row of rows) {
    const payload = (typeof row.payload === "string" ? safeParse(row.payload) : row.payload) as Record<string, any> | null;
    if (!payload || payload.phase === "started") continue;
    const command = payload.args?.command ?? payload.args?.cmd;
    if (typeof command !== "string" || !command.trim()) continue;
    calls.push({
      command,
      ok: payload.ok !== false,
      exitCode: typeof payload.exitCode === "number" ? payload.exitCode : null,
    });
  }
  return calls;
}

function safeParse(text: string): unknown {
  try {
    return JSON.parse(text);
  } catch {
    return null;
  }
}

/** A step's command as the argv a process runs, without a shell. */
export function stepArgv(step: Pick<VerifyStep, "command">): string[] {
  return splitCommandLine(step.command);
}
