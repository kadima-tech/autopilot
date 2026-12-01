/**
 * Holding the running API to its reference, the way smikkel's
 * `crates/api/tests/openapi.rs` does: start the real API, send it requests,
 * and fail when an answer is not documented exactly.
 *
 * "The real API" is what the control plane image runs: `autopilot-server`,
 * which answers the routes ported to Rust and starts the TypeScript API behind
 * it for the rest (docs/server.md). So a route that exists only in Rust is
 * checked here too, and a port is held to the same reference as the
 * TypeScript it replaced. `AUTOPILOT_SERVER_BIN` names a built binary;
 * without it the debug build is built (or found up to date) with cargo.
 *
 * - Every answer's status must be documented for that route, and its body
 *   must match the documented schema with no undocumented fields.
 * - A request the API accepted must fit the documented request body.
 * - When an area's test ends (`done()`), every response documented for that
 *   area must have been seen, unless it is marked `x-unverified: true`; and a
 *   response marked unverified that was seen must lose the mark. So the set
 *   of unverified responses only shrinks.
 *
 * The server runs in a process of its own over a fresh data directory, with a
 * throwaway git repository as its working directory so the updater can never
 * touch this checkout. The `401` every operator route documents is checked
 * for all of them at once by `auth.test.ts`.
 */
import { spawn, execFileSync, type ChildProcess } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { createServer } from "node:net";
import os from "node:os";
import path from "node:path";
import { bundleOpenApi, resolve, type Bundle, type OperationRef } from "../openapi";
import { specValidator, type SpecValidator } from "../openapi-validate";
import { abs } from "../repo";
import type { JsonSchema } from "../schema";

let cached: { bundle: Bundle; validator: SpecValidator } | null = null;

/** The reference as the area files say now (not the committed bundle), so a test sees an edit at once. */
export function reference(): { bundle: Bundle; validator: SpecValidator } {
  if (!cached) {
    const bundle = bundleOpenApi();
    cached = { bundle, validator: specValidator(bundle.spec) };
  }
  return cached;
}

function freePort(): Promise<number> {
  return new Promise((done, fail) => {
    const server = createServer();
    server.once("error", fail);
    server.listen(0, "127.0.0.1", () => {
      const port = (server.address() as { port: number }).port;
      server.close(() => done(port));
    });
  });
}

export interface RunningApi {
  base: string;
  dataDir: string;
  /** What the API printed, for a failure message. */
  output(): string;
  stop(): Promise<void>;
}

let serverBinary: string | null = null;

/** `autopilot-server`: `AUTOPILOT_SERVER_BIN`, or the debug build, brought up to date once per process. */
function server(): string {
  if (!serverBinary) {
    serverBinary = process.env.AUTOPILOT_SERVER_BIN?.trim() || null;
    if (!serverBinary) {
      execFileSync("cargo", ["build", "--quiet", "-p", "autopilot-server"], { cwd: abs("."), stdio: ["ignore", "inherit", "inherit"] });
      serverBinary = abs("target/debug/autopilot-server");
    }
  }
  return serverBinary;
}

/** Starts the control plane (the Rust server, the TypeScript API behind it) on a free port over a new data directory. */
export async function startApi(env: Record<string, string> = {}): Promise<RunningApi> {
  const binary = server();
  const port = await freePort();
  const home = mkdtempSync(path.join(os.tmpdir(), "autopilot-contract-"));
  const dataDir = path.join(home, "data");
  const cwd = path.join(home, "checkout");
  execFileSync("git", ["init", "--quiet", cwd]);
  let log = "";
  const child: ChildProcess = spawn(binary, [], {
    cwd,
    env: {
      PATH: process.env.PATH ?? "",
      // The checkout whose TypeScript API the server starts; the working
      // directory stays the throwaway one above.
      AUTOPILOT_REPO_ROOT: abs("."),
      AUTOPILOT_NODE: process.execPath,
      HOME: home,
      PORT: String(port),
      DATA_DIR: dataDir,
      AUTOPILOT_LINEAR_SYNC_MS: "0",
      GIT_AUTHOR_NAME: "Contract test",
      GIT_AUTHOR_EMAIL: "contract@localhost",
      GIT_COMMITTER_NAME: "Contract test",
      GIT_COMMITTER_EMAIL: "contract@localhost",
      ...env,
    },
    stdio: ["ignore", "pipe", "pipe"],
  });
  child.stdout!.on("data", (chunk) => (log += chunk));
  child.stderr!.on("data", (chunk) => (log += chunk));
  const base = `http://127.0.0.1:${port}`;
  // The server starts its database and then the TypeScript API before it listens.
  const deadline = Date.now() + 120_000;
  for (;;) {
    if (child.exitCode !== null) throw new Error(`The API exited while starting:\n${log}`);
    try {
      const health = await fetch(`${base}/api/health`);
      if (health.ok) break;
    } catch {
      /* not listening yet */
    }
    if (Date.now() > deadline) {
      child.kill("SIGKILL");
      throw new Error(`The API did not answer within two minutes:\n${log}`);
    }
    await new Promise((resolve) => setTimeout(resolve, 150));
  }
  return {
    base,
    dataDir,
    output: () => log,
    stop: async () => {
      if (child.exitCode === null) {
        const exited = new Promise((resolve) => child.once("exit", resolve));
        child.kill("SIGTERM");
        await Promise.race([exited, new Promise((resolve) => setTimeout(resolve, 5000))]);
        if (child.exitCode === null) child.kill("SIGKILL");
      }
      rmSync(home, { recursive: true, force: true });
    },
  };
}

export interface CallOptions {
  /** Values for the template's `{name}` segments. */
  params?: Record<string, string>;
  query?: Record<string, string | number | boolean>;
  /** A JSON body; a string is sent as it is. */
  body?: unknown;
  headers?: Record<string, string>;
  /** Sent as `Authorization: Bearer …`. */
  token?: string;
  /**
   * For a route that streams (server-sent events): read the first chunk, then
   * hang up. The body is that chunk's text; only the status and content type
   * are checked against the reference.
   */
  stream?: boolean;
}

export interface Answer {
  status: number;
  headers: Headers;
  /** The parsed JSON body, the text when it is not JSON, or null when empty. */
  body: any;
}

function operation(bundle: Bundle, method: string, template: string): OperationRef {
  const found = bundle.operations.find((ref) => ref.method === method.toLowerCase() && ref.path === template);
  if (!found) throw new Error(`${method.toUpperCase()} ${template} is not in the API reference (docs/api).`);
  return found;
}

export interface Contract {
  api: RunningApi;
  /** Sends a request to a documented route and checks the answer against the reference. */
  call(method: string, template: string, options?: CallOptions): Promise<Answer>;
  /** `POST /api/commands`; returns the parsed answer, checked like any call. */
  command(type: string, payload: unknown, options?: Omit<CallOptions, "body">): Promise<Answer>;
  /** Runs a command that must succeed, to set up state, and returns its `result`. */
  run(type: string, payload: unknown, options?: Omit<CallOptions, "body">): Promise<any>;
  /** A documented call that must succeed, to set up state; returns its body. */
  setup(method: string, template: string, options?: CallOptions): Promise<any>;
  /** Fails unless every response documented for `areas` was seen or is marked `x-unverified`. */
  done(): void;
}

/**
 * Starts the API for one area's test. `areas` are the area files whose
 * responses `done()` holds the test to.
 */
export async function contract(t: { after(fn: () => Promise<void> | void): void }, areas: string[], env: Record<string, string> = {}): Promise<Contract> {
  const { bundle, validator } = reference();
  for (const area of areas) {
    if (!bundle.operations.some((ref) => ref.area === area)) throw new Error(`No area "${area}" in docs/api.`);
  }
  const api = await startApi(env);
  t.after(() => api.stop());
  const seen = new Set<string>();

  const call = async (method: string, template: string, options: CallOptions = {}): Promise<Answer> => {
    const ref = operation(bundle, method, template);
    let url = template.replace(/\{([^}]+)\}/g, (_all, name: string) => {
      const value = options.params?.[name];
      if (value === undefined) throw new Error(`${method} ${template}: no value for {${name}}`);
      return encodeURIComponent(value).replace(/%2F/g, "/");
    });
    if (options.query) url += `?${new URLSearchParams(Object.entries(options.query).map(([k, v]): [string, string] => [k, String(v)]))}`;
    const headers: Record<string, string> = { ...options.headers };
    if (options.token) headers.authorization = `Bearer ${options.token}`;
    let body: string | undefined;
    if (options.body !== undefined) {
      body = typeof options.body === "string" ? options.body : JSON.stringify(options.body);
      headers["content-type"] ??= "application/json";
    }
    const aborter = new AbortController();
    const response = await fetch(`${api.base}${url}`, { method: method.toUpperCase(), headers, body, signal: aborter.signal });
    if (options.stream) {
      const reader = response.body!.getReader();
      const first = await reader.read();
      aborter.abort();
      const chunk = first.value ? new TextDecoder().decode(first.value) : "";
      check(ref, response.status, response.headers, chunk === "" ? null : chunk, options.body, true);
      return { status: response.status, headers: response.headers, body: chunk };
    }
    const text = await response.text();
    let parsed: unknown = text === "" ? null : text;
    if (text && (response.headers.get("content-type") ?? "").includes("json")) parsed = JSON.parse(text);
    check(ref, response.status, response.headers, parsed, options.body);
    return { status: response.status, headers: response.headers, body: parsed };
  };

  const check = (ref: OperationRef, status: number, headers: Headers, body: unknown, sent: unknown, streamed = false) => {
    const label = `${ref.method.toUpperCase()} ${ref.path}`;
    const documented = (ref.operation.responses ?? {}) as Record<string, JsonSchema>;
    const raw = documented[String(status)];
    if (!raw) {
      throw new Error(`${label} answered ${status}, which ${ref.file} does not document:\n${JSON.stringify(body, null, 2)?.slice(0, 2000)}`);
    }
    const response = resolve(bundle.spec, raw);
    const type = (headers.get("content-type") ?? "").split(";")[0]!.trim();
    const content = (response.content ?? {}) as Record<string, JsonSchema>;
    if (body !== null && Object.keys(content).length === 0) {
      throw new Error(`${label} → ${status} sent a body, but ${ref.file} documents none:\n${String(JSON.stringify(body)).slice(0, 500)}`);
    }
    const media = content[type];
    if (body !== null && !media) {
      throw new Error(`${label} → ${status} sent ${type || "no content type"}, but ${ref.file} documents ${Object.keys(content).join(", ")}.`);
    }
    if (media?.schema && type.includes("json") && !streamed) {
      const errors = validator.check(media.schema, body);
      if (errors.length) {
        throw new Error(`${label} → ${status} does not match ${ref.file}:\n  ${errors.join("\n  ")}\nbody: ${JSON.stringify(body, null, 2).slice(0, 3000)}`);
      }
    }
    if (status < 300 && sent !== undefined && typeof sent !== "string") {
      const requestSchema = resolve(bundle.spec, ref.operation.requestBody)?.content?.["application/json"]?.schema;
      if (!requestSchema) throw new Error(`${label} accepted a JSON body that ${ref.file} does not document.`);
      const errors = validator.check(requestSchema, sent);
      if (errors.length) throw new Error(`${label} accepted a request ${ref.file} would reject:\n  ${errors.join("\n  ")}\nrequest: ${JSON.stringify(sent)}`);
    }
    seen.add(`${ref.method} ${ref.path} ${status}`);
  };

  return {
    api,
    call,
    command: (type, payload, options = {}) => call("post", "/api/commands", { ...options, body: { type, payload } }),
    async setup(method, template, options = {}) {
      const answer = await call(method, template, options);
      if (answer.status >= 300) throw new Error(`${method.toUpperCase()} ${template} answered ${answer.status}: ${JSON.stringify(answer.body)}`);
      return answer.body;
    },
    async run(type, payload, options = {}) {
      const answer = await call("post", "/api/commands", { ...options, body: { type, payload } });
      if (answer.status !== 200 || answer.body?.ok !== true) throw new Error(`${type} was refused: ${JSON.stringify(answer.body)}`);
      return answer.body.result;
    },
    done() {
      const missing: string[] = [];
      const stale: string[] = [];
      for (const ref of bundle.operations.filter((candidate) => areas.includes(candidate.area))) {
        for (const [status, raw] of Object.entries((ref.operation.responses ?? {}) as Record<string, JsonSchema>)) {
          if ((raw as JsonSchema)["x-from-code"]) continue;
          const key = `${ref.method} ${ref.path} ${status}`;
          const unverified = Boolean(resolve(bundle.spec, raw)?.["x-unverified"] ?? (raw as JsonSchema)["x-unverified"]);
          const label = `${ref.method.toUpperCase()} ${ref.path} ${status} (${ref.file})`;
          if (seen.has(key) && unverified) stale.push(label);
          if (!seen.has(key) && !unverified) missing.push(label);
        }
      }
      const problems = [
        ...missing.map((label) => `documented but never seen: ${label}. Exercise it, or mark the response \`x-unverified: true\`.`),
        ...stale.map((label) => `marked x-unverified but seen: ${label}. Remove the mark.`),
      ];
      if (problems.length) throw new Error(problems.join("\n"));
    },
  };
}
