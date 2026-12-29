import { spawn, execFileSync, type ChildProcess } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { createServer } from "node:net";
import os from "node:os";
import path from "node:path";
import { bundleOpenApi, resolve, type Bundle, type OperationRef } from "../openapi";
import { specValidator, type SpecValidator } from "../openapi-validate";
import { abs } from "../repo";
import type { JsonSchema } from "../schema";
import { watchOver } from "./watchdog";

let cached: { bundle: Bundle; validator: SpecValidator } | null = null;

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
  output(): string;
  stop(): Promise<void>;
}

let serverBinary: string | null = null;

export function builtServer(): string {
  if (!serverBinary) {
    serverBinary = process.env.AUTOPILOT_SERVER_BIN?.trim() || null;
    if (!serverBinary) {
      execFileSync("cargo", ["build", "--quiet", "-p", "autopilot-server"], { cwd: abs("."), stdio: ["ignore", "inherit", "inherit"] });
      serverBinary = path.join(path.resolve(abs("."), process.env.CARGO_TARGET_DIR || "target"), "debug/autopilot-server");
    }
  }
  return serverBinary;
}

export async function startApi(env: Record<string, string> = {}): Promise<RunningApi> {
  const binary = builtServer();
  for (let attempt = 0; attempt < 5; attempt += 1) {
    const api = await startOn(binary, await freePort(), env);
    if (api) return api;
  }
  throw new Error("Another program took the API's port, five times.");
}

async function startOn(binary: string, port: number, env: Record<string, string>): Promise<RunningApi | null> {
  const home = mkdtempSync(path.join(os.tmpdir(), "autopilot-contract-"));
  const dataDir = path.join(home, "data");
  const cwd = path.join(home, "checkout");
  execFileSync("git", ["init", "--quiet", cwd]);
  let log = "";
  const watchdog = watchOver(home);
  const child: ChildProcess = spawn(binary, [], {
    cwd,
    env: {
      PATH: process.env.PATH ?? "",
      AUTOPILOT_REPO_ROOT: abs("."),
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
  if (child.pid) watchdog.server(child.pid);
  child.stdout!.on("data", (chunk) => (log += chunk));
  child.stderr!.on("data", (chunk) => (log += chunk));
  const base = `http://127.0.0.1:${port}`;
  const deadline = Date.now() + 120_000;
  for (;;) {
    if (child.exitCode !== null) {
      watchdog.cleanUp();
      if (!/address (already )?in use/i.test(log)) throw new Error(`The API exited while starting:\n${log}`);
      return null;
    }
    if (log.includes(`listening on ${base}`)) {
      try {
        const health = await fetch(`${base}/api/health`);
        if (health.ok) break;
      } catch {
      }
    }
    if (Date.now() > deadline) {
      watchdog.cleanUp();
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
      }
      if (child.exitCode === null) return watchdog.cleanUp();
      watchdog.dismiss();
      rmSync(home, { recursive: true, force: true });
    },
  };
}

export interface CallOptions {
  params?: Record<string, string>;
  query?: Record<string, string | number | boolean>;
  body?: unknown;
  headers?: Record<string, string>;
  token?: string;
  stream?: boolean;
}

export interface Answer {
  status: number;
  headers: Headers;
  body: any;
}

function operation(bundle: Bundle, method: string, template: string): OperationRef {
  const found = bundle.operations.find((ref) => ref.method === method.toLowerCase() && ref.path === template);
  if (!found) throw new Error(`${method.toUpperCase()} ${template} is not in the API reference (docs/api).`);
  return found;
}

export interface Contract {
  api: RunningApi;
  call(method: string, template: string, options?: CallOptions): Promise<Answer>;
  command(type: string, payload: unknown, options?: Omit<CallOptions, "body">): Promise<Answer>;
  run(type: string, payload: unknown, options?: Omit<CallOptions, "body">): Promise<any>;
  setup(method: string, template: string, options?: CallOptions): Promise<any>;
  done(): void;
}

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
