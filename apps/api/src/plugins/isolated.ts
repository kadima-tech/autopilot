import { fork, type ChildProcess } from "node:child_process";
import { realpathSync } from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import type { PluginStorage, PluginTool } from "@autopilot/plugin-api";

const PROCESS_ENTRY = fileURLToPath(new URL("./plugin-process.mjs", import.meta.url));
const SETUP_TIMEOUT_MS = 15_000;
const CALL_TIMEOUT_MS = 60_000;

/** A plugin's tool as the control plane knows it: everything but the handler, which stays in the plugin's process. */
export type ToolDescriptor = Omit<PluginTool, "handler">;

export interface TrackerDescriptor {
  id: string;
  label: string;
}

export interface IsolatedSetup {
  tools: ToolDescriptor[];
  trackers: TrackerDescriptor[];
  /** Harness definitions as the plugin gave them; the runtime checks them. */
  harnesses: unknown[];
  /** Agent extensions as the plugin gave them; the runtime checks them. */
  agents: unknown[];
  /** Workflow event handlers as the plugin gave them, without their functions. */
  workflow: Array<{ agent: string; capability: string; event: string }>;
  turns: Array<{ agent: string }>;
}

interface Waiting {
  resolve(value: unknown): void;
  reject(error: Error): void;
  timer: NodeJS.Timeout;
}

/**
 * The flag that turns Node's permission model on. It is `--permission` from
 * Node 23.5 and `--experimental-permission` before that; a Node with neither
 * cannot isolate a plugin, so nothing is started on it.
 */
export function permissionFlag(): string | null {
  const flags = process.allowedNodeEnvironmentFlags;
  if (flags.has("--permission")) return "--permission";
  if (flags.has("--experimental-permission")) return "--experimental-permission";
  return null;
}

/**
 * What the control plane asks an installed plugin: the same messages whichever
 * process answers, its own (`IsolatedPlugin`) or the Rust server's
 * (`HostedPlugin`, with `AUTOPILOT_PLUGIN_HOST=rust`).
 */
export abstract class InstalledPluginCalls {
  protected abstract call(method: string, params: unknown): Promise<unknown>;

  /** The tickets of one project connection, from the plugin's tracker. */
  listTickets(id: string, projectId: string, config: Record<string, unknown>): Promise<unknown> {
    return this.call("tracker.list", { id, projectId, config });
  }

  deliverWorkflowEvent(
    agent: string,
    event: string,
    projectId: string,
    payload: Record<string, unknown>,
    delivery?: { to: { id: string } },
  ): Promise<unknown> {
    return this.call("workflow.event", { agent, event, projectId, payload, delivery });
  }

  deliverTurnResult(agent: string, result: unknown): Promise<unknown> {
    return this.call("turns.result", { agent, result });
  }

  callTool(id: string, input: unknown, context: { projectId: string; role: string; workstreamId: string | null; conversationId?: string | null }): Promise<unknown> {
    return this.call("tool", { id, input, context });
  }
}

/**
 * An installed plugin, running in its own process.
 *
 * What the process can reach: this build's process entry file and the
 * plugin's own folder (read only), and the messages below. What it cannot:
 * any other file, any environment variable (it is started with none, so no
 * operator or worker token), child processes, worker threads, native
 * add-ons. Node cannot restrict a process's network access, so a plugin can
 * still make outbound requests; it has nothing of ours to send.
 */
export class IsolatedPlugin extends InstalledPluginCalls {
  private child: ChildProcess | null = null;
  private nextId = 1;
  private waiting = new Map<number, Waiting>();

  constructor(
    private readonly options: {
      id: string;
      version: string;
      /** The plugin's folder; nothing outside it is readable. */
      dir: string;
      /** The entry module, relative to `dir`. */
      entry: string;
      storage: PluginStorage;
      log(message: string): void;
      enqueueTurn(input: Record<string, unknown>): Promise<{ id: string }>;
    },
  ) {
    super();
  }

  get running(): boolean {
    return this.child !== null;
  }

  /** Whether this instance still describes the plugin as installed. */
  matches(version: string, dir: string, entry: string): boolean {
    return this.options.version === version && this.options.dir === dir && this.options.entry === entry;
  }

  /** The start in progress, shared: a second caller must not stop the process the first just started. */
  private starting: Promise<IsolatedSetup> | null = null;

  setup(): Promise<IsolatedSetup> {
    this.starting ??= this.start().finally(() => {
      this.starting = null;
    });
    return this.starting;
  }

  private async start(): Promise<IsolatedSetup> {
    this.stop();
    const flag = permissionFlag();
    if (!flag) throw new Error("This Node version cannot isolate plugins (it has no permission model)");
    const dir = realpathSync(this.options.dir);
    const entry = path.resolve(dir, this.options.entry);
    if (entry !== dir && !entry.startsWith(dir + path.sep)) {
      throw new Error("The plugin's entry module is outside its folder");
    }
    const child = fork(PROCESS_ENTRY, [], {
      execArgv: [flag, `--allow-fs-read=${PROCESS_ENTRY}`, `--allow-fs-read=${dir}${path.sep}*`],
      cwd: dir,
      env: {},
      stdio: ["ignore", "ignore", "pipe", "ipc"],
    });
    this.child = child;
    child.stderr?.on("data", (chunk: Buffer) => this.options.log(chunk.toString().trimEnd().slice(0, 2000)));
    child.on("message", (message) => void this.onMessage(message as Record<string, unknown>));
    // Only the current process's end fails the calls in flight: one replaced by a restart ends later.
    child.on("exit", (code, signal) => {
      if (this.child !== child) return;
      this.child = null;
      this.failAll(`The plugin's process stopped (${signal ? `signal ${signal}` : `exit code ${code}`})`);
    });
    child.on("error", (error) => {
      if (this.child !== child) return;
      this.child = null;
      this.failAll(error.message);
    });
    const setup = (await this.request(
      "setup",
      { entry, plugin: { id: this.options.id, version: this.options.version } },
      SETUP_TIMEOUT_MS,
    )) as Partial<IsolatedSetup>;
    return {
      tools: setup.tools ?? [],
      trackers: setup.trackers ?? [],
      harnesses: setup.harnesses ?? [],
      agents: setup.agents ?? [],
      workflow: setup.workflow ?? [],
      turns: setup.turns ?? [],
    };
  }

  protected call(method: string, params: unknown): Promise<unknown> {
    return this.request(method, params, CALL_TIMEOUT_MS);
  }

  stop(): void {
    const child = this.child;
    this.child = null;
    if (child) child.kill("SIGKILL");
    this.failAll("The plugin was stopped");
  }

  private request(method: string, params: unknown, timeoutMs: number): Promise<unknown> {
    const child = this.child;
    if (!child || !child.connected) return Promise.reject(new Error("The plugin is not running"));
    const id = this.nextId++;
    return new Promise((resolve, reject) => {
      // A plugin that does not answer is stopped rather than left holding the call.
      const timer = setTimeout(() => {
        this.waiting.delete(id);
        reject(new Error(`The plugin did not answer within ${Math.round(timeoutMs / 1000)}s and was stopped`));
        this.stop();
      }, timeoutMs);
      this.waiting.set(id, { resolve, reject, timer });
      child.send({ kind: "request", id, method, params });
    });
  }

  private failAll(reason: string): void {
    for (const [id, entry] of this.waiting) {
      clearTimeout(entry.timer);
      entry.reject(new Error(reason));
      this.waiting.delete(id);
    }
  }

  private async onMessage(message: Record<string, unknown>): Promise<void> {
    if (message.kind === "log") {
      this.options.log(String(message.message ?? ""));
      return;
    }
    if (message.kind === "response") {
      const entry = this.waiting.get(Number(message.id));
      if (!entry) return;
      this.waiting.delete(Number(message.id));
      clearTimeout(entry.timer);
      if (message.error) entry.reject(new Error(String(message.error)));
      else entry.resolve(message.result);
      return;
    }
    if (message.kind === "request") {
      const reply = (body: Record<string, unknown>) => this.child?.send({ kind: "response", id: message.id, ...body });
      try {
        reply({ result: await this.serve(String(message.method), (message.params ?? {}) as Record<string, unknown>) });
      } catch (error) {
        reply({ error: error instanceof Error ? error.message : String(error) });
      }
    }
  }

  /** What the plugin may ask of the control plane. Anything not listed is refused. */
  private async serve(method: string, params: Record<string, unknown>): Promise<unknown> {
    const { storage } = this.options;
    const text = (name: string) => String(params[name] ?? "");
    switch (method) {
      case "storage.get":
        return storage.get(text("collection"), text("key"));
      case "storage.put":
        await storage.put(text("collection"), text("key"), params.value);
        return null;
      case "storage.delete":
        await storage.delete(text("collection"), text("key"));
        return null;
      case "storage.list":
        return storage.list(text("collection"));
      case "turns.enqueue":
        if (!this.options.enqueueTurn) throw new Error("This host cannot queue a node turn.");
        return this.options.enqueueTurn(params);
      default:
        throw new Error(`Plugins cannot call "${method}"`);
    }
  }
}
