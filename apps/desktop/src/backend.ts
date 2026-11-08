import { spawn, spawnSync, type ChildProcess } from "node:child_process";
import { existsSync } from "node:fs";
import path from "node:path";

export interface BackendOptions {
  root: string;
  apiPort: number;
  webPort: number;
  dataDir?: string;
  env?: NodeJS.ProcessEnv;
  onLog?: (line: string) => void;
  onExit?: (code: number | null, signal: NodeJS.Signals | null) => void;
}

export interface BackendStatus {
  /** URL the workbench is served from. */
  url: string;
  /** False when the app attached to a stack someone else started. */
  owned: boolean;
}

function sleep(ms: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, ms));
}

/**
 * Finder launches a .app with a much smaller PATH than a terminal. Pick a real
 * Node binary rather than assuming the shell's `node` will be there; the dev
 * supervisor also prefers a normal Node because hardened app runtimes can
 * refuse to load some native addons.
 */
export function resolveNodeBinary(env: NodeJS.ProcessEnv = process.env): string {
  const candidates = [
    env.AUTOPILOT_NODE,
    env.npm_node_execpath,
    path.join(env.HOME ?? "", ".n/bin/node"),
    "/opt/homebrew/bin/node",
    "/usr/local/bin/node",
    "/usr/bin/node",
  ].filter((candidate): candidate is string => Boolean(candidate));

  for (const candidate of candidates) {
    if (candidate === "node") return candidate;
    if (existsSync(candidate)) return candidate;
  }
  return process.platform === "win32" ? "node.exe" : "node";
}

async function probe(url: string, timeoutMs = 1500): Promise<boolean> {
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const response = await fetch(url, { signal: controller.signal });
    return response.ok;
  } catch {
    return false;
  } finally {
    clearTimeout(timer);
  }
}

/**
 * Owns the local API + worker + Vite stack while the desktop window is open.
 *
 * It deliberately reuses `scripts/dev.mjs` instead of starting three processes
 * itself: that supervisor already knows how to restart on an in-app update,
 * pick a usable Node, and stop its children cleanly. If a complete stack is
 * already running, the app attaches to it rather than starting a second one.
 */
export class Backend {
  readonly apiUrl: string;
  readonly webUrl: string;
  private readonly options: BackendOptions;
  private child: ChildProcess | null = null;
  private stopping = false;
  private spawnError: Error | null = null;
  private buffered = "";
  private logLines: string[] = [];

  constructor(options: BackendOptions) {
    this.options = options;
    this.apiUrl = `http://127.0.0.1:${options.apiPort}`;
    this.webUrl = `http://127.0.0.1:${options.webPort}`;
  }

  get owned(): boolean {
    return this.child !== null;
  }

  logs(): string[] {
    return [...this.logLines];
  }

  private log(line: string) {
    if (!line.trim()) return;
    this.logLines.push(line);
    if (this.logLines.length > 300) this.logLines.splice(0, this.logLines.length - 300);
    this.options.onLog?.(line);
  }

  private pipe(stream: NodeJS.ReadableStream, isError: boolean) {
    stream.on("data", (chunk: Buffer | string) => {
      this.buffered += chunk.toString();
      const lines = this.buffered.split("\n");
      this.buffered = lines.pop() ?? "";
      for (const line of lines) {
        this.log(line);
        const out = isError ? process.stderr : process.stdout;
        out.write(`[desktop] ${line}\n`);
      }
    });
  }

  private startDevStack(): void {
    const devScript = path.join(this.options.root, "scripts/dev.mjs");
    if (!existsSync(devScript)) {
      throw new Error(
        `Cannot find ${devScript}. The desktop app expects an Autopilot checkout; set AUTOPILOT_ROOT to its path.`,
      );
    }

    const node = resolveNodeBinary();
    const dataDir = this.options.dataDir;
    const env: NodeJS.ProcessEnv = {
      ...process.env,
      ...this.options.env,
      PORT: String(this.options.apiPort),
      WEB_PORT: String(this.options.webPort),
      ...(dataDir
        ? { DATA_DIR: path.isAbsolute(dataDir) ? dataDir : path.resolve(this.options.root, dataDir) }
        : {}),
      PATH: `${path.dirname(node)}${path.delimiter}${process.env.PATH ?? ""}`,
    };
    // Let the child pick its own Node; this variable is for us, not it.
    delete env.AUTOPILOT_NODE;

    this.log(`starting ${node} ${devScript}`);
    const child = spawn(node, [devScript], {
      cwd: this.options.root,
      env,
      stdio: ["ignore", "pipe", "pipe"],
      detached: process.platform !== "win32",
    });
    this.child = child;
    this.stopping = false;
    this.spawnError = null;

    this.pipe(child.stdout!, false);
    this.pipe(child.stderr!, true);
    child.on("error", (error) => {
      this.spawnError = error;
      this.log(`failed to start: ${error.message}`);
    });
    child.on("exit", (code, signal) => {
      if (this.child === child) this.child = null;
      this.log(`backend exited (code ${code ?? "null"}, signal ${signal ?? "none"})`);
      if (!this.stopping) this.options.onExit?.(code, signal);
    });
  }

  async ensureRunning(timeoutMs = 60_000): Promise<BackendStatus> {
    const health = `${this.webUrl}/api/health`;
    if (await probe(health)) return { url: this.webUrl, owned: false };

    // A half-running stack cannot be safely completed by starting the full
    // supervisor: the API port is already taken. Explain it instead of failing
    // later on a strict-port Vite error.
    if (await probe(`${this.apiUrl}/api/health`)) {
      throw new Error(
        `The Autopilot API is already running on port ${this.options.apiPort}, but the workbench on port ${this.options.webPort} is not reachable. Start the full stack with "pnpm dev" or stop the stray API process.`,
      );
    }

    this.startDevStack();

    const deadline = Date.now() + timeoutMs;
    while (Date.now() < deadline) {
      if (this.spawnError) {
        throw new Error(`Could not start the backend: ${this.spawnError.message}`);
      }
      if (await probe(health, 1000)) return { url: this.webUrl, owned: true };
      if (!this.child) {
        const tail = this.logLines.slice(-12).join("\n");
        throw new Error(`The backend exited before it became ready.${tail ? `\n\n${tail}` : ""}`);
      }
      await sleep(400);
    }

    throw new Error(
      `The backend did not become ready within ${Math.round(timeoutMs / 1000)}s. Check the desktop log output.`,
    );
  }

  async stop(): Promise<void> {
    const child = this.child;
    if (!child) return;
    this.stopping = true;
    this.child = null;

    const pid = child.pid;
    const exited = new Promise<void>((resolve) => {
      if (child.exitCode !== null || child.signalCode !== null) return resolve();
      child.once("exit", () => resolve());
    });

    try {
      if (process.platform === "win32" && pid) {
        spawnSync("taskkill", ["/pid", String(pid), "/T", "/F"], { stdio: "ignore" });
      } else if (pid) {
        // detached=true above puts the supervisor and its API/worker/web
        // children in one process group, so one signal reaches all of them.
        process.kill(-pid, "SIGTERM");
      }
    } catch {
      try {
        child.kill("SIGTERM");
      } catch {
        /* already gone */
      }
    }

    await Promise.race([exited, sleep(5000)]);
    if (child.exitCode === null && child.signalCode === null) {
      try {
        if (pid) process.kill(-pid, "SIGKILL");
        else child.kill("SIGKILL");
      } catch {
        /* already gone */
      }
    }
  }
}
