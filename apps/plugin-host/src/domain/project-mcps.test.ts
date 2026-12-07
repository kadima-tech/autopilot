import assert from "node:assert/strict";
import test from "node:test";
import { PGlite } from "@electric-sql/pglite";
import { SCHEMA, MIGRATIONS } from "@autopilot/contracts/database";
import type { Db } from "../db";
import { openSealedValue, projectMcpOAuthKey, sealedBoxPublicKey } from "@autopilot/contracts";
import { loadConfigurationValue, storeProjectValue } from "./configuration";
import { mcpAccessToken, renewMcpOAuthTokens } from "./mcp-oauth";
import {
  disconnectProjectMcpOAuth,
  leaseProjectMcp,
  listProjectMcps,
  recordProjectMcpReport,
  removeProjectMcp,
  saveProjectMcp,
} from "./project-mcps";

async function fixture() {
  const client = new PGlite();
  await client.waitReady;
  await client.exec(SCHEMA);
  for (const migration of MIGRATIONS) await client.exec(migration);
  const db: Db = {
    rows: async <T>(sql: string, params: unknown[] = []) => (await client.query<T>(sql, params as any[])).rows,
    one: async <T>(sql: string, params: unknown[] = []) => (await client.query<T>(sql, params as any[])).rows[0] ?? null,
    exec: async (sql) => { await client.exec(sql); },
    tx: async (fn) => {
      await client.exec("BEGIN");
      try { const value = await fn(db); await client.exec("COMMIT"); return value; }
      catch (error) { await client.exec("ROLLBACK"); throw error; }
    },
    close: () => client.close(),
  };
  await db.rows(`insert into projects(id,name,slug) values('p1','One','one'),('p2','Two','two')`);
  return db;
}

const github = { name: "GitHub", description: "", transport: "stdio" as const, command: "npx", args: ["-y", "gh"], credentials: [], access: ["claude", "pm"] };

test("a project that manages no MCP servers leaves the harness its own configuration", async () => {
  const db = await fixture();
  assert.equal(await leaseProjectMcp(db, "p1", "claude", null), undefined);
  await db.close();
});

test("a started agent is leased exactly the servers granted to it", async () => {
  const db = await fixture();
  const saved = await saveProjectMcp(db, "p1", undefined, github);
  assert.ok(saved.ok, JSON.stringify(saved));
  const names = async (agent: string) => (await leaseProjectMcp(db, "p1", agent, null))?.servers.map((s) => s.name);
  assert.deepEqual(await names("claude"), ["GitHub"]);
  assert.deepEqual(await names("pm"), ["GitHub"]);
  assert.deepEqual(await names("codex"), [], "an agent not granted it sees none, and the harness's own are not used");
  // A project manager run on a granted harness passes through without a separate `pm` grant.
  assert.ok((await saveProjectMcp(db, "p1", saved.mcp.id, { ...github, access: ["claude"] })).ok);
  assert.deepEqual((await leaseProjectMcp(db, "p1", ["pm", "claude"], null))?.servers.map((s) => s.name), ["GitHub"]);
  assert.ok((await saveProjectMcp(db, "p1", saved.mcp.id, github)).ok);
  // Changing the access changes what the next started agent sees.
  assert.ok((await saveProjectMcp(db, "p1", saved.mcp.id, { ...github, access: ["codex"] })).ok);
  assert.deepEqual(await names("claude"), []);
  assert.deepEqual(await names("codex"), ["GitHub"]);
  // Another project's agents never see it.
  assert.equal(await leaseProjectMcp(db, "p2", "codex", null), undefined);
  await db.close();
});

test("a server missing a credential is listed as such and never leased", async () => {
  const db = await fixture();
  const saved = await saveProjectMcp(db, "p1", undefined, { ...github, credentials: [{ envVar: "GITHUB_TOKEN", label: "Token" }] });
  assert.ok(saved.ok, JSON.stringify(saved));
  assert.equal(saved.mcp.status, "missing_credentials");
  assert.deepEqual(saved.mcp.credentials, [{ envVar: "GITHUB_TOKEN", label: "Token", stored: false }]);
  assert.deepEqual((await leaseProjectMcp(db, "p1", "claude", "key"))?.servers, []);
  await db.close();
});

test("a run's report makes a server unavailable until a later run clears it; removing deletes it", async () => {
  const db = await fixture();
  const saved = await saveProjectMcp(db, "p1", undefined, github);
  assert.ok(saved.ok, JSON.stringify(saved));
  await recordProjectMcpReport(db, "p1", [{ id: saved.mcp.id, error: "connection refused" }]);
  assert.equal((await listProjectMcps(db, "p1"))?.servers[0]?.status, "unavailable");
  await recordProjectMcpReport(db, "p1", [{ id: saved.mcp.id, error: null }]);
  assert.equal((await listProjectMcps(db, "p1"))?.servers[0]?.status, "configured");
  assert.ok((await removeProjectMcp(db, "p1", saved.mcp.id)).ok);
  assert.deepEqual((await listProjectMcps(db, "p1"))?.servers, []);
  await db.close();
});

test("access can only name agents the project can grant", async () => {
  const db = await fixture();
  const refused = await saveProjectMcp(db, "p1", undefined, { ...github, access: ["nonsense"] });
  assert.equal(refused.ok, false);
  await db.close();
});

// ── OAuth tokens (mcp-oauth.ts) ─────────────────────────────────────────────
// The browser sign-in is the Rust server's (apps/server/src/domain/mcp_oauth.rs,
// tests/parity_integrations.rs); renewing and leasing the tokens it stores stays here.

/** A token endpoint that answers refresh tokens, or refuses them. */
function fakeTokenEndpoint() {
  const seen: { tokens: URLSearchParams[] } = { tokens: [] };
  const state = { refreshRefused: false, issued: 1, expiresIn: 3600 };
  const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
  const fetchImpl = async (url: string, init?: RequestInit): Promise<Response> => {
    if (url !== "https://auth.example/token") return new Response("not found", { status: 404 });
    const form = new URLSearchParams(String(init?.body));
    seen.tokens.push(form);
    if (state.refreshRefused) return json({ error: "invalid_grant", error_description: "Refresh token revoked." }, 400);
    state.issued += 1;
    return json({ access_token: `at_${state.issued}`, refresh_token: `rt_${state.issued}`, expires_in: state.expiresIn, token_type: "Bearer" });
  };
  return { fetchImpl, seen, state };
}

const oauthServer = { name: "Tracker", description: "", transport: "http" as const, url: "https://mcp.example/mcp", auth: "oauth" as const, access: ["claude"] };

/** What a completed sign-in leaves, as the Rust callback stores it. */
async function signedIn(db: Db, mcpId: string, expiresInMs = 3_600_000) {
  const expiresAt = Date.now() + expiresInMs;
  const record = {
    client: {
      issuer: "https://auth.example",
      authorizationEndpoint: "https://auth.example/authorize",
      tokenEndpoint: "https://auth.example/token",
      redirectUri: "http://127.0.0.1:3001/api/mcp-oauth/callback",
      resource: "https://mcp.example/mcp",
      clientId: "client_dyn",
      authMethod: "none",
      registered: true,
    },
    accessToken: "at_1",
    refreshToken: "rt_1",
    expiresAt,
  };
  await storeProjectValue(db, "p1", projectMcpOAuthKey(mcpId), JSON.stringify(record), "oauth");
  await db.rows(`update project_mcp_servers set oauth_connected = true, oauth_error = null, oauth_expires_at = $2 where id = $1`, [
    mcpId,
    new Date(expiresAt).toISOString(),
  ]);
}

test("a signed-in OAuth server is leased a sealed token", async () => {
  const db = await fixture();
  const fake = fakeTokenEndpoint();
  const saved = await saveProjectMcp(db, "p1", undefined, oauthServer);
  assert.ok(saved.ok, JSON.stringify(saved));
  assert.equal(saved.mcp.status, "needs_sign_in");
  assert.deepEqual(saved.mcp.oauth, { connected: false, expiresAt: null, error: null });
  assert.deepEqual((await leaseProjectMcp(db, "p1", "claude", "key", fake.fetchImpl))?.servers, [], "not leased before a sign-in");

  await signedIn(db, saved.mcp.id);
  const view = await listProjectMcps(db, "p1");
  const server = view!.servers[0]!;
  assert.equal(server.status, "configured");
  assert.equal(server.oauth?.connected, true);
  assert.ok(!JSON.stringify(view).includes("at_1"), "the view never carries a token");

  const secret = new Uint8Array(32).fill(9);
  const lease = await leaseProjectMcp(db, "p1", "claude", await sealedBoxPublicKey(secret), fake.fetchImpl);
  assert.equal(lease?.servers.length, 1);
  assert.deepEqual(lease!.servers[0]!.env, [{ name: "AUTOPILOT_MCP_1_OAUTH_TOKEN", secret: "AUTOPILOT_MCP_1_OAUTH_TOKEN" }]);
  assert.ok(!JSON.stringify(lease!.servers).includes("at_1"));
  const opened = JSON.parse(new TextDecoder().decode(await openSealedValue(lease!.secrets!, secret)));
  assert.deepEqual(opened, { AUTOPILOT_MCP_1_OAUTH_TOKEN: "at_1" });
  assert.equal(fake.seen.tokens.length, 0, "a token valid for a while yet is not renewed");
  await db.close();
});

test("a token close to expiry is renewed before a run gets it; a refused renewal asks for a new sign-in", async () => {
  const db = await fixture();
  const fake = fakeTokenEndpoint();
  const saved = await saveProjectMcp(db, "p1", undefined, oauthServer);
  assert.ok(saved.ok);
  await signedIn(db, saved.mcp.id, 60_000);

  const renewed = await mcpAccessToken(db, "p1", saved.mcp.id, fake.fetchImpl);
  assert.deepEqual(renewed, { ok: true, token: "at_2" });
  assert.equal(fake.seen.tokens.at(-1)!.get("grant_type"), "refresh_token");
  assert.equal(fake.seen.tokens.at(-1)!.get("refresh_token"), "rt_1");
  assert.equal(fake.seen.tokens.at(-1)!.get("resource"), "https://mcp.example/mcp");

  await signedIn(db, saved.mcp.id, 60_000);
  fake.state.refreshRefused = true;
  assert.equal(await renewMcpOAuthTokens(db, fake.fetchImpl), true);
  const server = (await listProjectMcps(db, "p1"))!.servers[0]!;
  assert.equal(server.status, "needs_sign_in");
  assert.match(server.oauth!.error!, /Refresh token revoked/);
  assert.equal(await loadConfigurationValue(db, "p1", projectMcpOAuthKey(saved.mcp.id)), null, "the refused tokens are gone");
  assert.deepEqual((await leaseProjectMcp(db, "p1", "claude", "key", fake.fetchImpl))?.servers, []);
  await db.close();
});

test("disconnecting or removing an OAuth server removes its stored tokens", async () => {
  const db = await fixture();
  const saved = await saveProjectMcp(db, "p1", undefined, oauthServer);
  assert.ok(saved.ok);
  await signedIn(db, saved.mcp.id);
  assert.ok(await loadConfigurationValue(db, "p1", projectMcpOAuthKey(saved.mcp.id)));
  const disconnected = await disconnectProjectMcpOAuth(db, "p1", saved.mcp.id);
  assert.ok(disconnected.ok);
  assert.equal(disconnected.mcp.status, "needs_sign_in");
  assert.equal(await loadConfigurationValue(db, "p1", projectMcpOAuthKey(saved.mcp.id)), null);

  await signedIn(db, saved.mcp.id);
  assert.ok((await removeProjectMcp(db, "p1", saved.mcp.id)).ok);
  assert.equal(await loadConfigurationValue(db, "p1", projectMcpOAuthKey(saved.mcp.id)), null);
  await db.close();
});

test("OAuth is for HTTP servers that list no credentials", async () => {
  const db = await fixture();
  assert.equal((await saveProjectMcp(db, "p1", undefined, { ...github, auth: "oauth" })).ok, false);
  assert.equal((await saveProjectMcp(db, "p1", undefined, { ...oauthServer, credentials: [{ envVar: "T", label: "T" }] })).ok, false);
  await db.close();
});
