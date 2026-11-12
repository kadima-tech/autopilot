import { createHmac, timingSafeEqual } from "node:crypto";
import { readFileSync } from "node:fs";
import type { FastifyInstance, FastifyReply, FastifyRequest } from "fastify";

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
 * planning tool, MCP and git (lease token) endpoints carry their own scoped bearer tokens, and
 * everything outside /api is the static workbench bundle, which holds no data.
 */
export function isPublicRoute(method: string, url: string): boolean {
  const pathname = url.split("?")[0] ?? "";
  if (!pathname.startsWith("/api/") && pathname !== "/api") return true;
  if (pathname === "/api/health") return true;
  if (pathname.startsWith("/api/auth/")) return true;
  if (pathname === "/api/agent/tools" || pathname.startsWith("/api/agent/tools/")) return true;
  if (pathname === "/api/planning/tools" && method === "POST") return true;
  if (pathname === "/api/mcp") return true;
  if (pathname.startsWith("/api/git/")) return true;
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
  app.addHook("onRequest", async (req, reply) => {
    const decision = authorize(req, config);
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

  app.get("/api/auth/session", async (req) => ({
    required: config.apiToken !== null,
    authenticated: authorize({ method: "GET", url: "/api/snapshot", headers: req.headers }, config) !== "denied",
  }));

  app.get("/login", async (_req, reply) => reply.type("text/html; charset=utf-8").header("cache-control", "no-store").send(LOGIN_PAGE));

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

const LOGIN_PAGE = `<!doctype html>
<html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
<title>Sign in · Autopilot</title><link rel="icon" type="image/webp" href="/logo.webp">
<style>
:root{--bg:#0c0d0f;--panel:#121316;--panel-2:#17191d;--line:#262930;--text:#e9eaed;--dim:#9aa0a9;--accent:#6b96f5;--accent-dim:#2a3a5e;--red:#f2604a;--radius:6px}
*{box-sizing:border-box}html,body{height:100%;margin:0}
body{background:var(--bg);color:var(--text);font:13px -apple-system,BlinkMacSystemFont,"Inter","Segoe UI",system-ui,sans-serif;-webkit-font-smoothing:antialiased;display:grid;place-items:center;padding:16px}
form{width:100%;max-width:360px;background:var(--panel);border:1px solid var(--line);border-radius:var(--radius);padding:20px}
h1{font-size:15px;font-weight:600;margin:0 0 6px}p{color:var(--dim);line-height:1.5;margin:0 0 14px}
input{width:100%;font:inherit;color:var(--text);background:var(--panel-2);border:1px solid var(--line);border-radius:var(--radius);padding:7px 9px;outline:none}
input:focus{border-color:var(--accent-dim)}
button{margin-top:12px;width:100%;font:inherit;font-size:12px;font-weight:600;color:#080a0e;background:var(--accent);border:1px solid var(--accent);border-radius:var(--radius);padding:5px 10px;cursor:pointer}
button:hover{filter:brightness(1.08)}button:disabled{opacity:.45;cursor:default;filter:none}.error{color:var(--red);margin:10px 0 0;min-height:1em}
</style></head><body>
<form id="f"><h1>Autopilot</h1><p>This control plane requires its access token.</p>
<input id="t" type="password" autocomplete="current-password" placeholder="Access token" autofocus required>
<button id="b" type="submit">Sign in</button><p class="error" id="e" role="alert"></p></form>
<script>
const f=document.getElementById("f"),t=document.getElementById("t"),b=document.getElementById("b"),e=document.getElementById("e");
f.addEventListener("submit",async(ev)=>{ev.preventDefault();b.disabled=true;e.textContent="";
try{const r=await fetch("/api/auth/login",{method:"POST",headers:{"content-type":"application/json"},body:JSON.stringify({token:t.value})});
if(r.ok){const next=new URLSearchParams(location.search).get("next")||"/";location.replace(next.startsWith("/")&&!next.startsWith("//")?next:"/");return}
e.textContent="That token was not accepted."}catch{e.textContent="Could not reach the control plane."}b.disabled=false});
</script></body></html>`;
