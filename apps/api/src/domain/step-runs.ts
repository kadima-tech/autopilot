import { spawn, type ChildProcess } from "node:child_process";
import { randomUUID } from "node:crypto";
import { StringDecoder } from "node:string_decoder";

/**
 * Run a playbook step on this machine, in a workstream's checkout, and keep
 * what it prints so a client can follow it. The command is the playbook's, run
 * without a shell; nothing a client sends is ever executed.
 */
export type StepRunStatus = "running" | "stopping" | "passed" | "failed" | "stopped" | "error";

export interface StepRunView {
  id: string;
  workstreamId: string;
  stepId: string;
  command: string;
  directory: string;
  status: StepRunStatus;
  exitCode: number | null;
  startedAt: string;
}

const MAX_BUFFER_CHARS = 200_000;
const MAX_FINISHED = 40;
const KILL_AFTER_MS = 2_000;

interface LiveRun extends StepRunView {
  child: ChildProcess | null;
  buffer: string;
  /** Characters dropped from the front of `buffer`, so offsets stay absolute. */
  dropped: number;
}

const view = ({ child: _child, buffer: _buffer, dropped: _dropped, ...rest }: LiveRun): StepRunView => rest;

export class StepRunManager {
  private runs = new Map<string, LiveRun>();

  start(input: { workstreamId: string; stepId: string; argv: string[]; command: string; cwd: string }): StepRunView {
    const run: LiveRun = {
      id: `step_${randomUUID().replace(/-/g, "").slice(0, 16)}`,
      workstreamId: input.workstreamId,
      stepId: input.stepId,
      command: input.command,
      directory: input.cwd,
      status: "running",
      exitCode: null,
      startedAt: new Date().toISOString(),
      child: null,
      buffer: "",
      dropped: 0,
    };
    this.runs.set(run.id, run);
    this.receive(run, `$ ${input.command}\n`);
    const [program, ...args] = input.argv;
    if (!program) {
      this.receive(run, "This step has no command to run.\n");
      run.status = "error";
      return view(run);
    }
    // A group of its own, so stopping a step also stops what the command started.
    const child = spawn(program, args, {
      cwd: input.cwd,
      stdio: ["ignore", "pipe", "pipe"],
      detached: process.platform !== "win32",
      env: { ...process.env, FORCE_COLOR: "0", NO_COLOR: "1" },
    });
    run.child = child;
    const out = new StringDecoder("utf8");
    const err = new StringDecoder("utf8");
    child.stdout?.on("data", (chunk: Buffer) => this.receive(run, out.write(chunk)));
    child.stderr?.on("data", (chunk: Buffer) => this.receive(run, err.write(chunk)));
    child.on("error", (error) => {
      this.receive(run, `Could not start: ${error.message}\n`);
      run.status = "error";
      run.child = null;
    });
    child.on("close", (code, signalName) => {
      this.receive(run, out.end() + err.end());
      run.child = null;
      if (run.status === "error") return;
      run.exitCode = code;
      if (run.status === "stopping") {
        run.status = "stopped";
        this.receive(run, `Stopped by you${signalName ? ` · ${signalName}` : ""}\n`);
      } else {
        run.status = code === 0 ? "passed" : "failed";
      }
      this.forget();
    });
    return view(run);
  }

  get(id: string): StepRunView | null {
    const run = this.runs.get(id);
    return run ? view(run) : null;
  }

  /** The output from absolute offset `after`, and the offset to ask for next. */
  read(id: string, after: number): { run: StepRunView; output: string; next: number } | null {
    const run = this.runs.get(id);
    if (!run) return null;
    const start = Math.max(0, after - run.dropped);
    return { run: view(run), output: run.buffer.slice(start), next: run.dropped + run.buffer.length };
  }

  /** Ask a running step to stop; a step that ignores it is killed. */
  stop(id: string): StepRunView | null {
    const run = this.runs.get(id);
    if (!run) return null;
    const child = run.child;
    if (child && run.status === "running") {
      run.status = "stopping";
      signal(child, "SIGTERM");
      setTimeout(() => {
        if (run.child === child) signal(child, "SIGKILL");
      }, KILL_AFTER_MS).unref();
    }
    return view(run);
  }

  closeAll(): void {
    for (const id of [...this.runs.keys()]) this.stop(id);
  }

  private receive(run: LiveRun, data: string): void {
    if (!data) return;
    run.buffer += data;
    if (run.buffer.length > MAX_BUFFER_CHARS) {
      const cut = run.buffer.length - MAX_BUFFER_CHARS;
      run.buffer = run.buffer.slice(cut);
      run.dropped += cut;
    }
  }

  private forget(): void {
    const finished = [...this.runs.values()].filter((run) => run.child === null);
    for (const run of finished.slice(0, Math.max(0, finished.length - MAX_FINISHED))) this.runs.delete(run.id);
  }
}

function signal(child: ChildProcess, name: NodeJS.Signals): void {
  try {
    if (process.platform !== "win32" && child.pid) process.kill(-child.pid, name);
    else child.kill(name);
  } catch {
    /* already gone */
  }
}
