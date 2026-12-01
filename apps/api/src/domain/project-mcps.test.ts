import assert from "node:assert/strict";
import test from "node:test";
import { PGlite } from "@electric-sql/pglite";
import { SCHEMA, MIGRATIONS } from "../db/schema";
import type { Db } from "../db";
import { openSealedValue, projectMcpOAuthKey, sealedBoxPublicKey } from "@autopilot/contracts";
import { loadConfigurationValue } from "./configuration";
import {
  acceptedRedirect,
  bearerChallenge,
  callbackUrl,
  canonicalResource,
  finishMcpOAuth,
  mcpAccessToken,
  oauthRedirect,
  renewMcpOAuthTokens,
  startMcpOAuth,
  wellKnownUrls,
} from "./mcp-oauth";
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

// ── OAuth sign-in (mcp-oauth.ts) ────────────────────────────────────────────

/**
 * A stand-in MCP server with its own authorization server, as the MCP
 * authorization spec describes them: a 401 naming the protected-resource
 * metadata, authorization-server metadata, dynamic registration, and a token
 * endpoint that answers codes and refresh tokens.
 */
function fakeOAuthServer(options: { registration?: boolean } = {}) {
  const seen: { registrations: any[]; tokens: URLSearchParams[] } = { registrations: [], tokens: [] };
  const state = { refreshRefused: false, issued: 0, expiresIn: 3600 };
  const json = (body: unknown, status = 200) => new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
  const fetchImpl = async (url: string, init?: RequestInit): Promise<Response> => {
    const path = new URL(url).pathname;
    if (url === "https://mcp.example/mcp") {
      return new Response("unauthorized", {
        status: 401,
        headers: { "www-authenticate": 'Bearer resource_metadata="https://mcp.example/.well-known/oauth-protected-resource/mcp", scope="read write"' },
      });
    }
    if (url === "https://mcp.example/.well-known/oauth-protected-resource/mcp") {
      return json({ resource: "https://mcp.example/mcp", authorization_servers: ["https://auth.example"] });
    }
    if (url === "https://auth.example/.well-known/oauth-authorization-server") {
      return json({
        issuer: "https://auth.example",
        authorization_endpoint: "https://auth.example/authorize",
        token_endpoint: "https://auth.example/token",
        ...(options.registration === false ? {} : { registration_endpoint: "https://auth.example/register" }),
        code_challenge_methods_supported: ["S256"],
      });
    }
    if (path === "/register") {
      seen.registrations.push(JSON.parse(String(init?.body)));
      return json({ client_id: "client_dyn" }, 201);
    }
    if (path === "/token") {
      const form = new URLSearchParams(String(init?.body));
      seen.tokens.push(form);
      if (form.get("grant_type") === "refresh_token" && state.refreshRefused) return json({ error: "invalid_grant", error_description: "Refresh token revoked." }, 400);
      state.issued += 1;
      return json({ access_token: `at_${state.issued}`, refresh_token: `rt_${state.issued}`, expires_in: state.expiresIn, token_type: "Bearer" });
    }
    return new Response("not found", { status: 404 });
  };
  return { fetchImpl, seen, state };
}

const oauthServer = { name: "Tracker", description: "", transport: "http" as const, url: "https://mcp.example/mcp", auth: "oauth" as const, access: ["claude"] };

async function signIn(db: Db, mcpId: string, fake: ReturnType<typeof fakeOAuthServer>, redirectUri?: string, apiUrl = "http://127.0.0.1:3001") {
  const started = await startMcpOAuth(db, { projectId: "p1", mcpId, apiUrl, redirectUri }, fake.fetchImpl);
  assert.ok(started.ok, JSON.stringify(started));
  const url = new URL(started.authorizationUrl);
  const finished = await finishMcpOAuth(db, { state: url.searchParams.get("state")!, code: "code_1" }, fake.fetchImpl);
  assert.ok(finished.ok, JSON.stringify(finished));
  return url;
}

test("an OAuth server signs in through the browser with discovery, registration and PKCE, then is leased a sealed token", async () => {
  const db = await fixture();
  const fake = fakeOAuthServer();
  const saved = await saveProjectMcp(db, "p1", undefined, oauthServer);
  assert.ok(saved.ok, JSON.stringify(saved));
  assert.equal(saved.mcp.status, "needs_sign_in");
  assert.deepEqual(saved.mcp.oauth, { connected: false, expiresAt: null, error: null });
  assert.deepEqual((await leaseProjectMcp(db, "p1", "claude", "key", fake.fetchImpl))?.servers, [], "not leased before a sign-in");

  const url = await signIn(db, saved.mcp.id, fake);
  assert.equal(url.origin + url.pathname, "https://auth.example/authorize");
  assert.equal(url.searchParams.get("client_id"), "client_dyn");
  assert.equal(url.searchParams.get("redirect_uri"), "http://127.0.0.1:3001/api/mcp-oauth/callback");
  assert.equal(url.searchParams.get("code_challenge_method"), "S256");
  assert.equal(url.searchParams.get("resource"), "https://mcp.example/mcp");
  assert.equal(url.searchParams.get("scope"), "read write");
  assert.deepEqual(fake.seen.registrations[0].redirect_uris, ["http://127.0.0.1:3001/api/mcp-oauth/callback"]);
  const exchange = fake.seen.tokens[0]!;
  assert.equal(exchange.get("grant_type"), "authorization_code");
  assert.equal(exchange.get("resource"), "https://mcp.example/mcp");
  assert.ok(exchange.get("code_verifier"));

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

  // The state is single use: the same callback again finds nothing.
  const replay = await finishMcpOAuth(db, { state: url.searchParams.get("state")!, code: "code_1" }, fake.fetchImpl);
  assert.equal(replay.ok, false);
  await db.close();
});

test("a token close to expiry is renewed before a run gets it; a refused renewal asks for a new sign-in", async () => {
  const db = await fixture();
  const fake = fakeOAuthServer();
  fake.state.expiresIn = 60;
  const saved = await saveProjectMcp(db, "p1", undefined, oauthServer);
  assert.ok(saved.ok);
  await signIn(db, saved.mcp.id, fake);

  const renewed = await mcpAccessToken(db, "p1", saved.mcp.id, fake.fetchImpl);
  assert.deepEqual(renewed, { ok: true, token: "at_2" });
  assert.equal(fake.seen.tokens.at(-1)!.get("grant_type"), "refresh_token");
  assert.equal(fake.seen.tokens.at(-1)!.get("refresh_token"), "rt_1");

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
  const fake = fakeOAuthServer();
  const saved = await saveProjectMcp(db, "p1", undefined, oauthServer);
  assert.ok(saved.ok);
  await signIn(db, saved.mcp.id, fake);
  assert.ok(await loadConfigurationValue(db, "p1", projectMcpOAuthKey(saved.mcp.id)));
  const disconnected = await disconnectProjectMcpOAuth(db, "p1", saved.mcp.id);
  assert.ok(disconnected.ok);
  assert.equal(disconnected.mcp.status, "needs_sign_in");
  assert.equal(await loadConfigurationValue(db, "p1", projectMcpOAuthKey(saved.mcp.id)), null);

  await signIn(db, saved.mcp.id, fake);
  assert.ok((await removeProjectMcp(db, "p1", saved.mcp.id)).ok);
  assert.equal(await loadConfigurationValue(db, "p1", projectMcpOAuthKey(saved.mcp.id)), null);
  await db.close();
});

test("a server without dynamic registration needs a client id, and signs in with one", async () => {
  const db = await fixture();
  const fake = fakeOAuthServer({ registration: false });
  const saved = await saveProjectMcp(db, "p1", undefined, oauthServer);
  assert.ok(saved.ok);
  const refused = await startMcpOAuth(db, { projectId: "p1", mcpId: saved.mcp.id, apiUrl: "http://127.0.0.1:3001" }, fake.fetchImpl);
  assert.equal(refused.ok, false);
  assert.match((refused as { error: string }).error, /client id/);

  const withId = await saveProjectMcp(db, "p1", saved.mcp.id, { ...oauthServer, oauthClientId: "issued_client" });
  assert.ok(withId.ok);
  const url = await signIn(db, saved.mcp.id, fake);
  assert.equal(url.searchParams.get("client_id"), "issued_client");
  assert.equal((await listProjectMcps(db, "p1"))!.servers[0]!.status, "configured");
  await db.close();
});

test("OAuth is for HTTP servers that list no credentials", async () => {
  const db = await fixture();
  assert.equal((await saveProjectMcp(db, "p1", undefined, { ...github, auth: "oauth" })).ok, false);
  assert.equal((await saveProjectMcp(db, "p1", undefined, { ...oauthServer, credentials: [{ envVar: "T", label: "T" }] })).ok, false);
  await db.close();
});

test("the bearer challenge and well-known locations follow the MCP authorization spec", () => {
  assert.deepEqual(bearerChallenge('Bearer error="invalid_token", resource_metadata="https://x/.well-known/oauth-protected-resource", scope="a b"'), {
    resourceMetadata: "https://x/.well-known/oauth-protected-resource",
    scope: "a b",
  });
  assert.deepEqual(bearerChallenge("Basic realm=x"), {});
  assert.deepEqual(wellKnownUrls("https://h.example/tenant/mcp", "oauth-protected-resource"), [
    "https://h.example/.well-known/oauth-protected-resource/tenant/mcp",
    "https://h.example/.well-known/oauth-protected-resource",
  ]);
  assert.equal(canonicalResource("https://h.example/"), "https://h.example");
  assert.equal(canonicalResource("https://h.example/mcp#x"), "https://h.example/mcp");
  assert.equal(callbackUrl("http://127.0.0.1:3001/"), "http://127.0.0.1:3001/api/mcp-oauth/callback");
  assert.equal(callbackUrl("ftp://x"), null);
});

test("an API reached on the LAN signs in through the app's loopback, never its own http callback", async () => {
  const db = await fixture();
  const fake = fakeOAuthServer();
  const saved = await saveProjectMcp(db, "p1", undefined, oauthServer);
  assert.ok(saved.ok);

  // Without the app's listener the only address is http on a LAN name, which providers refuse:
  // refused before anything is registered or a browser opens, and the drawer says what to change.
  const refused = await startMcpOAuth(db, { projectId: "p1", mcpId: saved.mcp.id, apiUrl: "http://studio.local:3001" }, fake.fetchImpl);
  assert.equal(refused.ok, false);
  assert.match((refused as { error: string }).error, /https address or to localhost.*http:\/\/studio\.local:3001.*serve the API over https/);
  assert.equal(fake.seen.registrations.length, 0, "nothing registered with an address the provider would refuse");
  assert.match((await listProjectMcps(db, "p1"))!.servers[0]!.oauth!.error!, /http:\/\/studio\.local:3001/);

  const loopback = "http://localhost:47311/mcp-oauth/callback";
  const url = await signIn(db, saved.mcp.id, fake, loopback, "http://studio.local:3001");
  assert.equal(url.searchParams.get("redirect_uri"), loopback);
  assert.deepEqual(fake.seen.registrations.at(-1).redirect_uris, [loopback]);
  assert.equal(fake.seen.tokens[0]!.get("redirect_uri"), loopback, "the code is exchanged for the address it was returned to");
  const server = (await listProjectMcps(db, "p1"))!.servers[0]!;
  assert.equal(server.status, "configured");
  assert.equal(server.oauth!.error, null);
  await db.close();
});

test("a redirect is one providers accept: https, or http on localhost", () => {
  for (const ok of ["https://autopilot.example.com/api/mcp-oauth/callback", "http://localhost:47311/cb", "http://app.localhost/cb", "http://127.0.0.1:3001/cb", "http://[::1]:3001/cb"]) {
    assert.equal(acceptedRedirect(ok), true, ok);
  }
  for (const bad of ["http://studio.local:3001/cb", "http://192.168.1.20:3001/cb", "http://autopilot.example.com/cb", "https://u:p@x.example/cb", "https://x.example/cb#f", "ftp://x"]) {
    assert.equal(acceptedRedirect(bad), false, bad);
  }
  // The three ways Autopilot is reached, without the app's listener.
  assert.deepEqual(oauthRedirect({ apiUrl: "http://localhost:3001" }), { ok: true, redirectUri: "http://localhost:3001/api/mcp-oauth/callback" });
  assert.deepEqual(oauthRedirect({ apiUrl: "https://autopilot.example.com" }), { ok: true, redirectUri: "https://autopilot.example.com/api/mcp-oauth/callback" });
  assert.equal(oauthRedirect({ apiUrl: "http://studio.local:3001" }).ok, false);
  // With it, whichever way.
  assert.deepEqual(oauthRedirect({ apiUrl: "http://studio.local:3001", redirectUri: "http://localhost:47311/cb" }), { ok: true, redirectUri: "http://localhost:47311/cb" });
  assert.equal(oauthRedirect({ apiUrl: "http://localhost:3001", redirectUri: "http://evil.example/cb" }).ok, false);
});
