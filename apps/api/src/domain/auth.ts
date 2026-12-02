import { createHmac, timingSafeEqual } from "node:crypto";
import { readFileSync } from "node:fs";
import type { FastifyInstance, FastifyReply, FastifyRequest } from "fastify";
import { DEFAULT_PROFILE_ID } from "@autopilot/contracts";

export interface AuthConfig {
  /** Operator token for the workbench, the desktop shell and API clients. Null disables auth. */
  apiToken: string | null;
  /** Shared enrollment secret a runtime presents in its hello. Defaults to the API token. */
  workerToken: string | null;
}

export const SESSION_COOKIE = "autopilot_session";
const SESSION_MAX_AGE_S = 30 * 24 * 60 * 60;
export const AUTH_REQUIRED_HEADER = "x-autopilot-auth";

function secret(env: NodeJS.ProcessEnv, name: string): string | null {
  const file = env[`${name}_FILE`]?.trim();
  if (file) {
    const value = readFileSync(file, "utf8").trim();
    if (!value) throw new Error(`${name}_FILE (${file}) is empty`);
    return value;
  }
  const value = env[name]?.trim();
  return value ? value : null;
}

export function loadAuthConfig(env: NodeJS.ProcessEnv = process.env): AuthConfig {
  const apiToken = secret(env, "AUTOPILOT_API_TOKEN");
  const workerToken = secret(env, "AUTOPILOT_WORKER_TOKEN") ?? apiToken;
  for (const [name, value] of [["AUTOPILOT_API_TOKEN", apiToken], ["AUTOPILOT_WORKER_TOKEN", workerToken]] as const) {
    if (value !== null && value.length < 24) throw new Error(`${name} must be at least 24 characters`);
  }
  return { apiToken, workerToken };
}

export function isLoopbackHost(host: string): boolean {
  const h = host.trim().toLowerCase().replace(/^\[|\]$/g, "");
  return h === "localhost" || h === "::1" || /^127(\.\d{1,3}){3}$/.test(h);
}

/** Fail closed: a control plane reachable from the network must have a token. */
export function assertSafeBind(host: string, config: AuthConfig): void {
  if (isLoopbackHost(host)) return;
  if (!config.apiToken) {
    throw new Error(
      `Refusing to listen on ${host} without authentication. Set AUTOPILOT_API_TOKEN (or AUTOPILOT_API_TOKEN_FILE), or bind to 127.0.0.1.`,
    );
  }
}

export function safeEqual(a: string, b: string): boolean {
  const left = Buffer.from(a);
  const right = Buffer.from(b);
  return left.length === right.length && timingSafeEqual(left, right);
}

/** Rotating the API token invalidates every session derived from it. */
export function sessionValue(apiToken: string): string {
  return createHmac("sha256", apiToken).update("autopilot-session-v1").digest("base64url");
}

export function readCookie(header: string | undefined, name: string): string | null {
  if (!header) return null;
  for (const part of header.split(";")) {
    const eq = part.indexOf("=");
    if (eq < 0) continue;
    if (part.slice(0, eq).trim() === name) return decodeURIComponent(part.slice(eq + 1).trim());
  }
  return null;
}

function bearer(header: unknown): string | null {
  const value = typeof header === "string" ? header : "";
  return value.startsWith("Bearer ") ? value.slice("Bearer ".length).trim() : null;
}

/**
 * Routes that stay reachable without the operator token. The agent tool,
 * planning tool, voice tool, MCP and git (lease token) endpoints carry their own scoped bearer tokens, and
 * everything outside /api is the static workbench bundle, which holds no data.
 */
export function isPublicRoute(method: string, url: string): boolean {
  const pathname = url.split("?")[0] ?? "";
  if (!pathname.startsWith("/api/") && pathname !== "/api") return true;
  if (pathname === "/api/health") return true;
  if (pathname.startsWith("/api/auth/")) return true;
  if (pathname === "/api/agent/tools" || pathname.startsWith("/api/agent/tools/")) return true;
  if (pathname === "/api/planning/tools" && method === "POST") return true;
  if (pathname.startsWith("/api/voice/tools/") && method === "POST") return true;
  // The broker mint carries its own lease-bound capability; a harness child
  // (the Grok auth-provider helper, the Codex app-server bridge) has no
  // operator session. The capability is checked on every call.
  if (pathname === "/api/broker/mint" && method === "POST") return true;
  if (pathname === "/api/mcp") return true;
  // The browser returning from an MCP server's OAuth sign-in carries no
  // operator token; its single-use state is checked by the handler.
  if (pathname === "/api/mcp-oauth/callback" && method === "GET") return true;
  if (pathname.startsWith("/api/git/")) return true;
  // Forge CI hooks sign the body (CI_RESPONDER_WEBHOOK_SECRET). They do not carry the operator token.
  if (pathname === "/api/hooks/ci" && method === "POST") return true;
  return false;
}

type RequestLike = {
  method: string;
  url: string;
  headers: Record<string, string | string[] | undefined>;
};

function header(req: RequestLike, name: string): string | undefined {
  const value = req.headers[name];
  return Array.isArray(value) ? value[0] : value;
}

/** Cookie-authenticated writes must come from this origin, since cookies ride along cross-site. */
function sameOrigin(req: RequestLike): boolean {
  const origin = header(req, "origin");
  if (!origin) return true;
  const host = header(req, "x-forwarded-host") ?? header(req, "host");
  try {
    return new URL(origin).host === host;
  } catch {
    return false;
  }
}

export type AuthDecision = "public" | "bearer" | "session" | "denied" | "forbidden";

export function authorize(req: RequestLike, config: AuthConfig): AuthDecision {
  if (!config.apiToken) return "public";
  if (isPublicRoute(req.method, req.url)) return "public";
  const token = bearer(header(req, "authorization"));
  if (token !== null) return safeEqual(token, config.apiToken) ? "bearer" : "denied";
  const cookie = readCookie(header(req, "cookie"), SESSION_COOKIE);
  if (cookie && safeEqual(cookie, sessionValue(config.apiToken))) {
    const safeMethod = req.method === "GET" || req.method === "HEAD" || req.method === "OPTIONS";
    return safeMethod || sameOrigin(req) ? "session" : "forbidden";
  }
  return "denied";
}

/**
 * The profile a request acts as (`packages/contracts/src/profiles.ts`), or
 * null when it is not let through. The operator token and its session are the
 * default profile's; a route with its own scoped token (an agent tool, MCP,
 * git) acts as the default profile too until its token names one.
 */
export function actingProfile(decision: AuthDecision): string | null {
  return decision === "denied" || decision === "forbidden" ? null : DEFAULT_PROFILE_ID;
}

declare module "fastify" {
  interface FastifyRequest {
    /** The profile this request acts as (`actingProfile`), set before any handler runs. */
    profileId: string | null;
  }
}

/** A worker hello is accepted against the enrollment secret when auth is on, the stored runtime token otherwise. */
export function workerAuthorized(config: AuthConfig, presented: string, storedToken: string | null): boolean {
  if (config.apiToken) return config.workerToken !== null && safeEqual(presented, config.workerToken);
  return storedToken !== null && safeEqual(presented, storedToken);
}

function isHttps(req: FastifyRequest): boolean {
  const forwarded = req.headers["x-forwarded-proto"];
  const proto = (Array.isArray(forwarded) ? forwarded[0] : forwarded)?.split(",")[0]?.trim();
  return proto === "https" || req.protocol === "https";
}

function sessionCookie(req: FastifyRequest, value: string, maxAge: number): string {
  return [
    `${SESSION_COOKIE}=${encodeURIComponent(value)}`,
    "Path=/",
    "HttpOnly",
    "SameSite=Lax",
    `Max-Age=${maxAge}`,
    ...(isHttps(req) ? ["Secure"] : []),
  ].join("; ");
}

export function registerAuth(app: FastifyInstance, config: AuthConfig): void {
  app.decorateRequest("profileId", null);
  app.addHook("onRequest", async (req, reply) => {
    const decision = authorize(req, config);
    req.profileId = actingProfile(decision);
    if (decision === "denied") {
      return reply
        .code(401)
        .header(AUTH_REQUIRED_HEADER, "required")
        .header("cache-control", "no-store")
        .send({ ok: false, error: "authentication required" });
    }
    if (decision === "forbidden") {
      return reply.code(403).send({ ok: false, error: "cross-origin request refused" });
    }
  });

  app.get("/api/auth/session", async (req) => {
    const decision = authorize({ method: "GET", url: "/api/snapshot", headers: req.headers }, config);
    return { required: config.apiToken !== null, authenticated: decision !== "denied", profileId: actingProfile(decision) };
  });

  app.post("/api/auth/login", async (req: FastifyRequest<{ Body: unknown }>, reply: FastifyReply) => {
    if (!config.apiToken) return { ok: true, required: false };
    const body = (req.body ?? {}) as Record<string, unknown>;
    const token = typeof body.token === "string" ? body.token.trim() : "";
    if (!sameOrigin(req) || !token || !safeEqual(token, config.apiToken)) {
      await new Promise((resolve) => setTimeout(resolve, 400));
      return reply.code(401).send({ ok: false, error: "invalid token" });
    }
    reply.header("set-cookie", sessionCookie(req, sessionValue(config.apiToken), SESSION_MAX_AGE_S));
    return { ok: true };
  });

  app.post("/api/auth/logout", async (req, reply) => {
    reply.header("set-cookie", sessionCookie(req, "", 0));
    return { ok: true };
  });
}

