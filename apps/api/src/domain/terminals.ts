import { spawn, type ChildProcess } from "node:child_process";
import { randomUUID } from "node:crypto";
import { existsSync } from "node:fs";
import { stat } from "node:fs/promises";
import { StringDecoder } from "node:string_decoder";
import type { Writable } from "node:stream";
import type { TerminalView } from "@autopilot/contracts";
import type { RepoManager } from "./repo-manager";

/**
 * Terminals attached to a workstream checkout.
 *
 * A terminal is a real shell process whose cwd is the workstream's `home`
 * worktree, so the commands a user types operate on exactly the branch they are
 * reviewing. There is no persistence layer: the process is the session. A page
 * reload or a tab switch reattaches to the same process and replays the recent
 * scrollback; an API restart ends the shell, which is what the `exited` status
 * reports.
 *
 * Output is delivered as Server-Sent Events and input is POSTed, matching the
 * event stream the workbench already uses. A WebSocket would be marginally
 * lower-latency, but it would need a second upgrade route on the same server;
 * the worker hub's upgrade handler aborts requests that are not its own.
 *
 * `node-pty` is deliberately not a dependency. On macOS and Linux a small
 * `python3` helper (`PTY_HELPER`) owns the pseudo-terminal: it forwards input
 * and output and applies resizes sent on a control pipe, which `script(1)`
 * cannot do. Without python3 we fall back to `script(1)` (no live resize), and
 * Windows to pipes: commands work, but TTY-only prompts may refuse.
 *
 * A terminal belongs either to a workstream (cwd: its `home` worktree) or to a
 * repository's main-branch checkout (`repositoryId`, used by the planning
 * view), which is a separate directory that no workstream's worktree shares.
 */

/** Recent output kept for reconnects. */
const MAX_BUFFER_CHARS = 200_000;
const DEFAULT_COLS = 100;
const DEFAULT_ROWS = 30;

export type TerminalMessage =
  | { type: "output"; data: string }
  | { type: "exit"; code: number | null };

type TerminalListener = (message: TerminalMessage) => void;

export interface CreateTerminalOptions {
  name?: string;
  cols?: number;
  rows?: number;
  shell?: string;
}

interface LiveTerminal {
  id: string;
  order: number;
  /** The workstream the shell works in; empty for a repository's main checkout. */
  workstreamId: string;
  /** The repository whose main-branch checkout the shell works in, if any. */
  repositoryId: string | null;
  name: string;
  cwd: string;
  shell: string;
  cols: number;
  rows: number;
  child: ChildProcess | null;
  status: "running" | "exited";
  exitCode: number | null;
  buffer: string;
  listeners: Set<TerminalListener>;
  createdAt: string;
  updatedAt: string;
}

/** Quote a value for a POSIX shell, leaving ordinary words untouched. */
export function shellQuote(value: string): string {
  if (/^[A-Za-z0-9_@%+=:,./-]+$/.test(value)) return value;
  return `'${value.replace(/'/g, `'\\''`)}'`;
}

/**
 * The command the pty helper runs.
 *
 * `stty` first so the child reads the viewport size the browser measured;
 * without it the pty starts at 80×24 and full-screen prompts wrap badly.
 */
export function terminalCommand(shell: string, cols: number, rows: number): string {
  return `stty cols ${cols} rows ${rows} 2>/dev/null; exec ${shellQuote(shell)} -l`;
}

/**
 * The pty owner. Arguments: shell, cols, rows. Input arrives on stdin, output
 * leaves on stdout, and fd 3 carries `R <cols> <rows>\n` resize requests. The
 * shell runs in its own session; SIGTERM hangs it up, so closing a terminal
 * leaves no orphan.
 */
export const PTY_HELPER = `
import os, pty, sys, select, signal, fcntl, termios, struct
shell, cols, rows = sys.argv[1], int(sys.argv[2]), int(sys.argv[3])
def size(fd, c, r):
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", r, c, 0, 0))
pid, master = pty.fork()
if pid == 0:
    size(0, cols, rows)
    os.execvp(shell, [shell, "-l"])
def hangup(*_):
    try: os.killpg(pid, signal.SIGHUP)
    except OSError: pass
    try: os.kill(pid, signal.SIGKILL)
    except OSError: pass
    os._exit(0)
signal.signal(signal.SIGTERM, hangup)
signal.signal(signal.SIGHUP, hangup)
size(master, cols, rows)
pending = b""
inputs = [0, 3, master]
while True:
    try: ready, _, _ = select.select(inputs, [], [])
    except InterruptedError: continue
    if master in ready:
        try: data = os.read(master, 65536)
        except OSError: data = b""
        if not data: break
        os.write(1, data)
    if 0 in ready:
        data = os.read(0, 65536)
        if not data: hangup()
        os.write(master, data)
    if 3 in ready:
        data = os.read(3, 4096)
        if not data: inputs.remove(3)
        pending += data
        while b"\\n" in pending:
            line, pending = pending.split(b"\\n", 1)
            parts = line.split()
            if len(parts) == 3 and parts[0] == b"R":
                try: size(master, int(parts[1]), int(parts[2]))
                except (ValueError, OSError): pass
try: _, status = os.waitpid(pid, 0)
except OSError: status = 0
sys.exit(os.waitstatus_to_exitcode(status))
`;

function findExecutable(candidates: string[]): string | null {
  return candidates.find((candidate) => existsSync(candidate)) ?? null;
}

export interface SpawnPlan {
  command: string;
  args: string[];
}

/**
 * The process that gives the shell a pseudo-terminal.
 *
 * Linux's `script` happily reads from a pipe, but the BSD/macOS version asks
 * the kernel for its own stdin's termios before it allocates the pty. Node
 * creates socketpairs for piped stdio on macOS, and `tcgetattr(2)` on a socket
 * fails with ENOTSUP, so `script` exits before the shell starts:
 * `script: tcgetattr/ioctl: Operation not supported on socket`.
 *
 * On macOS we therefore hand `script` a real pipe. `/bin/bash`'s process
 * substitution creates one and `/bin/cat` copies the browser's input into it;
 * the shell then replaces the wrapper via `$0`.
 */
export function ptySpawnPlan(
  shell: string,
  cols: number,
  rows: number,
  platform: NodeJS.Platform,
  scriptPath: string,
): SpawnPlan {
  const command = terminalCommand(shell, cols, rows);
  if (platform === "darwin") {
    return {
      command: "/bin/bash",
      args: ["-c", 'exec "$0" -q /dev/null /bin/sh -c "$1" < <(/bin/cat)', scriptPath, command],
    };
  }
  if (platform === "linux") {
    return {
      command: scriptPath,
      args: ["-q", "-e", "-c", command, "/dev/null"],
    };
  }
  return {
    command: scriptPath,
    args: ["-q", "/dev/null", "/bin/sh", "-c", command],
  };
}

function defaultShell(): string {
  const configured = process.env.SHELL?.trim();
  if (configured) return configured;
  if (process.platform === "win32") return "powershell.exe";
  return process.platform === "darwin" ? "/bin/zsh" : "/bin/bash";
}

function dimension(value: unknown, fallback: number, min: number, max: number): number {
  const parsed = typeof value === "number" ? value : Number(value);
  if (!Number.isFinite(parsed)) return fallback;
  return Math.min(max, Math.max(min, Math.trunc(parsed)));
}

function view(terminal: LiveTerminal): TerminalView {
  return {
    id: terminal.id,
    workstreamId: terminal.workstreamId,
    repositoryId: terminal.repositoryId,
    name: terminal.name,
    cwd: terminal.cwd,
    shell: terminal.shell,
    status: terminal.status,
    exitCode: terminal.exitCode,
    cols: terminal.cols,
    rows: terminal.rows,
    createdAt: terminal.createdAt,
    updatedAt: terminal.updatedAt,
  };
}

export class TerminalManager {
  private terminals = new Map<string, LiveTerminal>();
  private sequence = 0;

  constructor(private repos: RepoManager) {}

  list(workstreamId: string): TerminalView[] {
    return [...this.terminals.values()]
      .filter((terminal) => terminal.workstreamId === workstreamId)
      .sort((left, right) => left.order - right.order)
      .map(view);
  }

  async create(workstreamId: string, options: CreateTerminalOptions = {}): Promise<TerminalView> {
    return this.open({ workstreamId, repositoryId: null, cwd: this.repos.homePath(workstreamId) }, options);
  }

  /**
   * A shell in a repository's main-branch checkout, for the planning view. The
   * checkout is the caller's to prepare (`RepoManager.ensureMainCheckout`); it
   * is never a workstream's worktree.
   */
  async createForRepository(
    repositoryId: string,
    cwd: string,
    options: CreateTerminalOptions = {},
  ): Promise<TerminalView> {
    return this.open({ workstreamId: "", repositoryId, cwd }, options);
  }

  listForRepository(repositoryId: string): TerminalView[] {
    return [...this.terminals.values()]
      .filter((terminal) => terminal.repositoryId === repositoryId)
      .sort((left, right) => left.order - right.order)
      .map(view);
  }

  private async open(
    scope: { workstreamId: string; repositoryId: string | null; cwd: string },
    options: CreateTerminalOptions,
  ): Promise<TerminalView> {
    const { workstreamId, repositoryId, cwd } = scope;
    const info = await stat(cwd).catch(() => null);
    if (!info?.isDirectory()) {
      throw new Error(
        repositoryId
          ? "This repository has no main-branch checkout on this machine."
          : "This workstream has no checkout on this machine yet, so a terminal has nowhere to open. Start a run or create a task first.",
      );
    }

    const cols = dimension(options.cols, DEFAULT_COLS, 20, 400);
    const rows = dimension(options.rows, DEFAULT_ROWS, 6, 200);
    const shell = options.shell?.trim() || defaultShell();
    const siblings = repositoryId ? this.listForRepository(repositoryId) : this.list(workstreamId);
    const used = new Set(siblings.map((terminal) => terminal.name));
    let index = used.size + 1;
    while (used.has(`Terminal ${index}`)) index += 1;
    const name = (options.name?.trim() || `Terminal ${index}`).slice(0, 80);
    const now = new Date().toISOString();
    const terminal: LiveTerminal = {
      id: `term_${randomUUID().replace(/-/g, "").slice(0, 16)}`,
      order: (this.sequence += 1),
      workstreamId,
      repositoryId,
      name,
      cwd,
      shell,
      cols,
      rows,
      child: null,
      status: "running",
      exitCode: null,
      buffer: "",
      listeners: new Set<TerminalListener>(),
      createdAt: now,
      updatedAt: now,
    };

    const child = spawnShell(terminal);
    terminal.child = child;

    // A pty chunk can split a multibyte character; decode across chunks so the
    // client never sees a replacement character in the middle of UTF-8.
    const stdout = new StringDecoder("utf8");
    const stderr = new StringDecoder("utf8");
    child.stdout?.on("data", (chunk: Buffer) => this.receive(terminal, stdout.write(chunk)));
    child.stderr?.on("data", (chunk: Buffer) => this.receive(terminal, stderr.write(chunk)));
    // The shell can close its end of stdin before the process exits; an
    // unhandled EPIPE here would take down the control plane.
    child.stdin?.on("error", () => undefined);
    (child.stdio[3] as { on?: (event: string, fn: () => void) => void } | null | undefined)?.on?.(
      "error",
      () => undefined,
    );
    child.on("error", (error) => {
      this.receive(terminal, `\r\n[terminal error: ${error.message}]\r\n`);
      this.finish(terminal, null);
    });
    child.on("close", (code) => {
      this.receive(terminal, stdout.end() + stderr.end());
      this.finish(terminal, code);
    });

    this.terminals.set(terminal.id, terminal);
    return view(terminal);
  }

  /** Tell a running shell its viewport changed. False: gone, exited or not resizable. */
  resize(id: string, cols: unknown, rows: unknown): boolean {
    const terminal = this.terminals.get(id);
    if (!terminal || terminal.status !== "running") return false;
    terminal.cols = dimension(cols, terminal.cols, 20, 400);
    terminal.rows = dimension(rows, terminal.rows, 6, 200);
    const control = terminal.child?.stdio[3] as Writable | null | undefined;
    if (!control || !control.writable || control.destroyed) return false;
    control.write(`R ${terminal.cols} ${terminal.rows}\n`);
    return true;
  }

  /** Write input to a running shell. False means the terminal is gone or exited. */
  write(id: string, data: string): boolean {
    const terminal = this.terminals.get(id);
    if (!terminal || terminal.status !== "running") return false;
    const stdin = terminal.child?.stdin;
    if (!stdin || !stdin.writable || stdin.destroyed) return false;
    stdin.write(data);
    return true;
  }

  /**
   * Subscribe to output and return the replay buffer in the same step.
   *
   * The listener is installed before the caller writes the snapshot, so an
   * output chunk cannot fall into the gap between replay and live streaming.
   * The snapshot is written synchronously in the same tick, before any I/O
   * callback can run, so it is not duplicated either.
   */
  subscribe(
    id: string,
    listener: TerminalListener,
  ): { terminal: TerminalView; data: string; unsubscribe: () => void } | null {
    const terminal = this.terminals.get(id);
    if (!terminal) return null;
    terminal.listeners.add(listener);
    return {
      terminal: view(terminal),
      data: terminal.buffer,
      unsubscribe: () => {
        terminal.listeners.delete(listener);
      },
    };
  }

  /** Close the shell and disconnect every listening stream. */
  close(id: string): boolean {
    const terminal = this.terminals.get(id);
    if (!terminal) return false;
    this.terminals.delete(id);

    const child = terminal.child;
    if (child && terminal.status === "running") {
      child.kill("SIGTERM");
      const timer = setTimeout(() => {
        if (child.exitCode === null) child.kill("SIGKILL");
      }, 1_500);
      timer.unref();
    }

    terminal.status = "exited";
    terminal.updatedAt = new Date().toISOString();
    this.emit(terminal, { type: "exit", code: null });
    terminal.listeners.clear();
    return true;
  }

  closeAll(): void {
    for (const id of [...this.terminals.keys()]) this.close(id);
  }

  private receive(terminal: LiveTerminal, data: string): void {
    if (!data) return;
    terminal.buffer = (terminal.buffer + data).slice(-MAX_BUFFER_CHARS);
    terminal.updatedAt = new Date().toISOString();
    this.emit(terminal, { type: "output", data });
  }

  private finish(terminal: LiveTerminal, code: number | null): void {
    if (terminal.status === "exited" && terminal.exitCode === code) return;
    terminal.status = "exited";
    terminal.exitCode = code;
    terminal.updatedAt = new Date().toISOString();
    this.emit(terminal, { type: "exit", code });
  }

  private emit(terminal: LiveTerminal, message: TerminalMessage): void {
    for (const listener of terminal.listeners) {
      try {
        listener(message);
      } catch {
        /* a disconnected stream must not break the other clients */
      }
    }
  }
}

/**
 * Spawn the shell behind a pty: the python helper when there is one (it can
 * resize), else `script(1)`, else plain pipes.
 */
export function spawnShell(terminal: Pick<LiveTerminal, "shell" | "cwd" | "cols" | "rows">): ChildProcess {
  const env = {
    ...process.env,
    TERM: process.env.TERM && process.env.TERM !== "dumb" ? process.env.TERM : "xterm-256color",
    COLORTERM: "truecolor",
    LANG: process.env.LANG ?? "en_US.UTF-8",
    COLUMNS: String(terminal.cols),
    LINES: String(terminal.rows),
  };

  if (process.platform === "win32") {
    return spawn(terminal.shell, [], { cwd: terminal.cwd, env, windowsHide: true });
  }

  const python = findExecutable(["/usr/bin/python3", "/usr/local/bin/python3", "/opt/homebrew/bin/python3"]);
  if (python) {
    return spawn(python, ["-I", "-c", PTY_HELPER, terminal.shell, String(terminal.cols), String(terminal.rows)], {
      cwd: terminal.cwd,
      env,
      stdio: ["pipe", "pipe", "pipe", "pipe"],
    });
  }

  const script = findExecutable(["/usr/bin/script", "/bin/script"]);
  if (!script) {
    // Keep the pane usable on a minimal image; a TTY-only program will report
    // that itself instead of the platform inventing a PTY.
    return spawn("/bin/sh", ["-c", `exec ${shellQuote(terminal.shell)} -l`], { cwd: terminal.cwd, env });
  }

  const plan = ptySpawnPlan(terminal.shell, terminal.cols, terminal.rows, process.platform, script);
  return spawn(plan.command, plan.args, { cwd: terminal.cwd, env });
}
