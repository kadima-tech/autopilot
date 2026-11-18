/*
 * Codex app-server bridge for subscription runs.
 *
 * `codex exec` refreshes ChatGPT auth itself, so it must never be pointed at
 * the broker. The app-server has a host-supplied-token mode
 * (`chatgptAuthTokens`) where the host owns the token lifecycle and answers
 * `account/chatgptAuthTokens/refresh`. This module is that host: it injects the
 * broker's short-lived token, answers the callback by minting again, and never
 * stores or logs a refresh token.
 *
 * The wire is newline-delimited JSON-RPC over stdio. The app-server may ask for
 * a refresh immediately after login (it also uses the token for workspace
 * routing), before any user turn, so the handler is installed first.
 */

import { sandboxConfig } from "./sandbox-config";
import { spawn, type ChildProcessWithoutNullStreams } from "node:child_process";
import type { BrokerMintedToken } from "@autopilot/contracts";
import { harnessLimits, harnessWatchdog, timeoutMessage, type HarnessLimits } from "../../workers/runtime-agent/src/harness-process";

export interface CodexAppServerEvent {
  type: "message" | "thinking" | "tool" | "progress" | "error";
  text?: string;
  tool?: CodexToolItem;
  /** The tool item was announced; its result follows under the same `callId`. */
  started?: boolean;
}

/** A tool item, in one shape for `codex exec --json` (snake case) and the app-server (camel case). */
export interface CodexToolItem {
  callId?: string;
  name: string;
  args: unknown;
  ok: boolean;
  output: string;
  exitCode?: number;
  durationMs?: number;
}

const CODEX_TOOL_ITEMS = /^(command_?execution|mcp_?tool_?call|web_?search)$/i;

export function codexToolItem(item: any): CodexToolItem | null {
  const type = String(item?.type ?? "");
  if (!CODEX_TOOL_ITEMS.test(type)) return null;
  const exitCode = item.exitCode ?? item.exit_code;
  const durationMs = item.durationMs ?? item.duration_ms;
  return {
    callId: typeof item.id === "string" && item.id ? item.id : undefined,
    name: /^command/i.test(type) ? "shell" : String(item.tool ?? item.server ?? type),
    args: item.arguments ?? { command: item.command ?? "" },
    ok: item.status !== "failed" && (typeof exitCode !== "number" || exitCode === 0),
    output: String(item.aggregatedOutput ?? item.aggregated_output ?? item.output ?? ""),
    ...(typeof exitCode === "number" ? { exitCode } : {}),
    ...(typeof durationMs === "number" ? { durationMs } : {}),
  };
}

export interface CodexAppServerOptions {
  binary: string;
  cwd: string;
  env: NodeJS.ProcessEnv;
  model: string | null;
  sandbox: string;
  /** Directories outside the worktree the sandboxed run may write to. */
  writableRoots?: readonly string[];
  prompt: string;
  images: string[];
  resumeSessionId: string | null;
  signal: AbortSignal;
  /**
   * Ask the broker for a token. `force` is true for the refresh callback: the
   * app-server just rejected the token it holds, so returning the cached one
   * would retry the same failure.
   */
  mint: (force: boolean) => Promise<{ ok: true; token: BrokerMintedToken } | { ok: false; error: string }>;
  onEvent: (event: CodexAppServerEvent) => void;
  log: (msg: string) => void;
  /** Overrides the configured limits (see `harnessLimits`). */
  limits?: Partial<HarnessLimits>;
}

export class CodexAppServerError extends Error {
  constructor(message: string) {
    super(message);
    this.name = "CodexAppServerError";
  }
}

interface Pending {
  resolve: (value: any) => void;
  reject: (err: Error) => void;
  timer: NodeJS.Timeout;
}

const REQUEST_TIMEOUT_MS = 30_000;

/** How the app-server is started: its sandbox configuration applies to every thread it runs. */
export function appServerArgs(sandbox: string, writableRoots: readonly string[] = []): string[] {
  return ["app-server", ...sandboxConfig(sandbox, writableRoots), "--listen", "stdio://"];
}

class JsonRpcConnection {
  private child: ChildProcessWithoutNullStreams;
  private nextId = 1;
  private pending = new Map<number, Pending>();
  private buffer = "";
  private stderr = "";
  private closed = false;
  private onNotification: (method: string, params: any) => void = () => {};
  private onRequest: (method: string, params: any, id: number) => void = () => {};
  /** Called on any output from the app-server: it is still working. */
  onActivity: () => void = () => {};

  constructor(binary: string, options: { cwd: string; env: NodeJS.ProcessEnv; signal: AbortSignal; sandbox: string; writableRoots?: readonly string[] }) {
    this.child = spawn(binary, appServerArgs(options.sandbox, options.writableRoots), {
      cwd: options.cwd,
      env: options.env,
      stdio: ["pipe", "pipe", "pipe"],
    });
    this.child.stdout.on("data", (chunk: Buffer) => {
      this.onActivity();
      this.buffer += chunk.toString("utf8");
      let index = this.buffer.indexOf("\n");
      while (index >= 0) {
        const line = this.buffer.slice(0, index).trim();
        this.buffer = this.buffer.slice(index + 1);
        if (line) this.handleLine(line);
        index = this.buffer.indexOf("\n");
      }
    });
    this.child.stderr.on("data", (chunk: Buffer) => {
      this.onActivity();
      this.stderr = `${this.stderr}${chunk.toString("utf8")}`.slice(-8000);
    });
    this.child.on("error", (err) => this.failAll(err));
    this.child.on("close", (code) => {
      if (this.closed) return;
      this.failAll(new CodexAppServerError(`codex app-server exited with ${code}: ${this.tail()}`));
    });
    options.signal.addEventListener(
      "abort",
      () => {
        this.close();
      },
      { once: true },
    );
  }

  private tail(): string {
    return this.stderr
      .split("\n")
      .map((line) => line.trim())
      .filter(Boolean)
      .slice(-4)
      .join("\n");
  }

  private failAll(err: Error): void {
    for (const [id, pending] of this.pending) {
      clearTimeout(pending.timer);
      pending.reject(err);
      this.pending.delete(id);
    }
  }

  private handleLine(line: string): void {
    let message: any;
    try {
      message = JSON.parse(line);
    } catch {
      return;
    }
    if (!message || typeof message !== "object") return;
    if (typeof message.method === "string" && message.id !== undefined) {
      this.onRequest(message.method, message.params ?? {}, Number(message.id));
      return;
    }
    if (typeof message.method === "string") {
      this.onNotification(message.method, message.params ?? {});
      return;
    }
    if (message.id === undefined) return;
    const pending = this.pending.get(Number(message.id));
    if (!pending) return;
    clearTimeout(pending.timer);
    this.pending.delete(Number(message.id));
    if (message.error) {
      pending.reject(new CodexAppServerError(String(message.error.message ?? message.error.code ?? "app-server error")));
    } else {
      pending.resolve(message.result ?? {});
    }
  }

  onNotificationHandler(fn: (method: string, params: any) => void): void {
    this.onNotification = fn;
  }

  onRequestHandler(fn: (method: string, params: any, id: number) => void): void {
    this.onRequest = fn;
  }

  notify(method: string, params: Record<string, unknown>): void {
    this.write({ method, params });
  }

  respond(id: number, result: unknown): void {
    this.write({ id, result });
  }

  respondError(id: number, message: string): void {
    this.write({ id, error: { code: -32603, message } });
  }

  request(method: string, params: Record<string, unknown>, timeoutMs = REQUEST_TIMEOUT_MS): Promise<any> {
    const id = this.nextId++;
    const promise = new Promise<any>((resolve, reject) => {
      const timer = setTimeout(() => {
        this.pending.delete(id);
        reject(new CodexAppServerError(`codex app-server did not answer ${method} within ${timeoutMs}ms`));
      }, timeoutMs);
      this.pending.set(id, { resolve, reject, timer });
    });
    this.write({ id, method, params });
    return promise;
  }

  private write(message: unknown): void {
    if (this.closed) return;
    try {
      this.child.stdin.write(`${JSON.stringify(message)}\n`);
    } catch {
      /* the close handler reports the real failure */
    }
  }

  close(): void {
    if (this.closed) return;
    this.closed = true;
    this.failAll(new CodexAppServerError("codex app-server was closed"));
    try {
      this.child.kill("SIGTERM");
    } catch {
      /* already gone */
    }
  }
}

function threadIdFrom(result: any): string {
  return String(result?.thread?.id ?? result?.threadId ?? result?.id ?? "");
}

/** Extract human-readable text from the item shapes both Codex surfaces use. */
export function codexItemText(item: any): string {
  const value = item?.text ?? item?.content ?? item?.message;
  if (typeof value === "string") return value;
  if (Array.isArray(value)) {
    return value
      .map((part) => (typeof part === "string" ? part : typeof part?.text === "string" ? part.text : ""))
      .filter(Boolean)
      .join("\n");
  }
  return "";
}

function emitItem(item: any, eventType: string, onEvent: (event: CodexAppServerEvent) => void): string {
  if (!item || typeof item !== "object") return "";
  const type = String(item.type ?? "");
  const completed = eventType.endsWith("/completed");
  if (type === "agentMessage" || type === "agent_message") {
    const text = codexItemText(item);
    if (completed && text.trim()) onEvent({ type: "message", text });
    return text;
  }
  if (type === "reasoning") {
    const text = codexItemText(item) || (Array.isArray(item.summary) ? item.summary.join("\n") : "");
    if (text.trim()) onEvent({ type: "thinking", text });
    return "";
  }
  const tool = codexToolItem(item);
  if (tool && (completed || eventType.endsWith("/started"))) onEvent({ type: "tool", tool, started: !completed });
  if (completed && (type === "fileChange" || type === "file_change")) {
    for (const change of item.changes ?? []) {
      onEvent({ type: "progress", text: `${change.kind ?? "edit"} ${change.path ?? ""}` });
    }
  }
  if (completed && (type === "error" || item.status === "failed")) {
    onEvent({ type: "error", text: String(item.message ?? item.text ?? "app-server item failed") });
  }
  return "";
}

/**
 * Run one subscription turn through `codex app-server`.
 *
 * Throws a `CodexAppServerError` on login, refresh or turn failure. The caller
 * still owns commit/finalize; this function only drives the conversation.
 */
export async function runCodexAppServer(options: CodexAppServerOptions): Promise<{
  lastText: string;
  toolCalls: number;
  sessionId: string | null;
}> {
  const connection = new JsonRpcConnection(options.binary, {
    cwd: options.cwd,
    env: options.env,
    signal: options.signal,
    sandbox: options.sandbox,
    writableRoots: options.writableRoots,
  });
  let lastText = "";
  let toolCalls = 0;
  let refreshFailure: string | null = null;
  let loginComplete: ((error: string | null) => void) | null = null;
  let turnComplete: ((error: string | null) => void) | null = null;
  let sessionId: string | null = null;

  const emit = (event: CodexAppServerEvent) => {
    if (event.type === "message" && event.text) lastText = event.text;
    if (event.type === "tool" && !event.started) toolCalls += 1;
    options.onEvent(event);
  };

  connection.onNotificationHandler((method, params) => {
    if (method === "account/login/completed") {
      loginComplete?.(params.success === false ? String(params.error ?? "login failed") : null);
      loginComplete = null;
      return;
    }
    if (method === "account/updated") {
      options.log(`codex app-server auth mode: ${params.authMode ?? "unknown"}`);
      return;
    }
    if (method === "error") {
      emit({ type: "error", text: String(params.message ?? params.error ?? "app-server error") });
      return;
    }
    if (method === "turn/completed") {
      const status = String(params.turn?.status ?? params.status ?? "completed");
      const error =
        status === "failed"
          ? String(params.turn?.error?.message ?? params.turn?.error ?? params.error ?? "the turn failed")
          : null;
      turnComplete?.(error);
      turnComplete = null;
      return;
    }
    if (method === "thread/started") {
      const id = String(params.thread?.id ?? params.threadId ?? "");
      if (id && id !== sessionId) {
        sessionId = id;
        options.log(`codex app-server thread ${id.slice(0, 8)}`);
      }
      return;
    }
    if (method.startsWith("item/")) {
      const item = params.item ?? params;
      emitItem(item, method, emit);
    }
  });

  connection.onRequestHandler((method, params, id) => {
    if (method !== "account/chatgptAuthTokens/refresh") {
      connection.respondError(id, `unsupported app-server request ${method}`);
      return;
    }
    // The callback is not optional and may arrive before the turn. Answer
    // inside Codex's budget, and fail the turn clearly if the broker cannot
    // mint: there is no local refresh fallback.
    void options
      .mint(true)
      .then((minted) => {
        if (!minted.ok) {
          refreshFailure = minted.error;
          connection.respondError(id, minted.error);
          return;
        }
        connection.respond(id, {
          accessToken: minted.token.accessToken,
          chatgptAccountId: minted.token.accountId || String(params.previousAccountId ?? ""),
          ...(minted.token.planType ? { chatgptPlanType: minted.token.planType } : {}),
        });
      })
      .catch((err) => {
        refreshFailure = err instanceof Error ? err.message : "the broker mint failed";
        connection.respondError(id, refreshFailure);
      });
  });

  try {
    await connection.request("initialize", {
      clientInfo: { name: "autopilot", title: "Autopilot", version: "0.1.0" },
      capabilities: { experimentalApi: true },
    });
    connection.notify("initialized", {});

    const initial = await options.mint(false);
    if (!initial.ok) throw new CodexAppServerError(initial.error);

      const login = new Promise<string | null>((resolve) => {
      loginComplete = resolve;
    });
    await connection.request("account/login/start", {
      type: "chatgptAuthTokens",
      accessToken: initial.token.accessToken,
      chatgptAccountId: initial.token.accountId,
      ...(initial.token.planType ? { chatgptPlanType: initial.token.planType } : {}),
    });
    // The refresh request can race the login result; the handler above is
    // already installed. Wait for completion, but let a broker refusal win.
    const loginError = await Promise.race([
      login,
      new Promise<string | null>((resolve) => {
        const timer = setTimeout(() => resolve(refreshFailure), 15_000);
        timer.unref();
      }),
    ]);
    if (loginError || refreshFailure) {
      throw new CodexAppServerError(refreshFailure ?? loginError ?? "codex app-server login failed");
    }

    let threadId: string | null = null;
    if (options.resumeSessionId) {
      try {
        const resumed = await connection.request("thread/resume", { threadId: options.resumeSessionId });
        threadId = threadIdFrom(resumed) || options.resumeSessionId;
      } catch {
        // A thread from another machine or an older app-server cannot be
        // resumed; starting a fresh thread is safe, unlike guessing its state.
      }
    }
    if (!threadId) {
      const started = await connection.request("thread/start", {
        model: options.model ?? null,
        cwd: options.cwd,
        approvalPolicy: "never",
        sandbox: options.sandbox,
      });
      threadId = threadIdFrom(started);
    }
    if (!threadId) throw new CodexAppServerError("codex app-server returned no thread id");
    if (sessionId !== threadId) sessionId = threadId;

    const completed = new Promise<string | null>((resolve) => {
      turnComplete = resolve;
    });
    const input: Array<Record<string, unknown>> = [{ type: "text", text: options.prompt }];
    for (const image of options.images) input.push({ type: "localImage", path: image });
    await connection.request("turn/start", { threadId, input });

    // The turn may run for hours; it is stopped only when the app-server falls
    // silent or exceeds the total, like every other harness.
    const limits = harnessLimits(options.limits);
    let expired: (error: string) => void = () => {};
    const timedOut = new Promise<string>((resolve) => (expired = resolve));
    const watchdog = harnessWatchdog(limits, (timeout) => expired(timeoutMessage("codex app-server", timeout, limits)));
    connection.onActivity = () => watchdog.touch();
    const turnError = await Promise.race([completed, timedOut]).finally(() => watchdog.stop());
    if (turnError) throw new CodexAppServerError(turnError);
    if (refreshFailure) throw new CodexAppServerError(refreshFailure);
    return { lastText, toolCalls, sessionId };
  } finally {
    connection.close();
  }
}
