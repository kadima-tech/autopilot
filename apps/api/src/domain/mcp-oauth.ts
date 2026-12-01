/*
 * Signing in to a project's MCP server with OAuth: standard MCP
 * authorization, for any server that offers it, never for one provider.
 *
 * 1. Discovery. The server is asked to initialize without a token; its 401
 *    names its protected-resource metadata (RFC 9728) in `WWW-Authenticate`,
 *    or the metadata is at the well-known path. That names the authorization
 *    server, whose metadata (RFC 8414, or OpenID discovery) gives the
 *    endpoints. A server from before protected-resource metadata is its own
 *    authorization server, with the spec's default endpoints if it publishes
 *    no metadata.
 * 2. Registration. Dynamic client registration (RFC 7591) where the server
 *    offers it, as a public client; otherwise the client id the user gave.
 * 3. Sign-in. Authorization code with PKCE (S256) and the server as the
 *    `resource` (RFC 8707). Providers return the browser only to https or to
 *    localhost, so the app listens on its own loopback
 *    (`http://localhost:<port>`, RFC 8252) and relays the return to this
 *    API's callback, which exchanges the code; that works however the API is
 *    reached. Without the app's listener the browser returns to the callback
 *    directly, which is refused unless the API is on https or localhost.
 * 4. Renewal. A run is leased a token that is valid for a while yet: one
 *    close to expiry is refreshed first. A refusal of the refresh token means
 *    the user must sign in again, and the server says so.
 *
 * Tokens and the client registration are one value in the project credential
 * store (`projectMcpOAuthKey`). They never appear in a view, an event or an
 * error; a run gets the access token sealed to its runtime.
 */

import { createHash, randomBytes } from "node:crypto";
import { projectMcpOAuthKey } from "@autopilot/contracts";
import type { Db } from "../db";
import { deleteProjectValue, loadConfigurationValue, storeProjectValue } from "./configuration";

type Row = Record<string, any>;
type Json = Record<string, unknown>;

/** `fetch`, injectable so tests can stand in for a server. */
export type OAuthFetch = (url: string, init?: RequestInit) => Promise<Response>;

/** The callback the browser returns to, under the API's own address. */
export const MCP_OAUTH_CALLBACK_PATH = "/api/mcp-oauth/callback";

/** How long a started sign-in waits for the browser. */
const FLOW_TTL_MS = 10 * 60 * 1000;
/** A token this close to expiry is renewed before a run is given it. */
const RENEW_MARGIN_MS = 5 * 60 * 1000;
const REQUEST_TIMEOUT_MS = 15_000;
const CLIENT_NAME = "Autopilot";
/** The longest error kept for the tab. */
const ERROR_MAX = 300;
/** Token-endpoint errors that mean the grant is gone and only a new sign-in helps. */
const REAUTHORIZE_ERRORS = new Set(["invalid_grant", "invalid_client", "unauthorized_client", "invalid_scope"]);

/** The client an authorization server knows Autopilot as, and where to ask it for tokens. */
export interface OAuthClient {
  issuer: string;
  authorizationEndpoint: string;
  tokenEndpoint: string;
  clientId: string;
  clientSecret?: string;
  /** `none`, `client_secret_basic` or `client_secret_post`. */
  authMethod: string;
  redirectUri: string;
  /** The MCP server the tokens are for (RFC 8707). */
  resource: string;
  scope?: string;
  /** Whether this client was registered dynamically, so it may be registered again. */
  registered: boolean;
}

/** What the credential store holds for one server. */
export interface OAuthRecord {
  client: OAuthClient;
  accessToken: string;
  refreshToken?: string;
  /** Epoch milliseconds; absent when the server gave no lifetime. */
  expiresAt?: number;
}

export type OAuthResult<T> = ({ ok: true } & T) | { ok: false; error: string };

function clip(text: string): string {
  return text.length > ERROR_MAX ? `${text.slice(0, ERROR_MAX - 1)}…` : text;
}

function base64url(bytes: Buffer): string {
  return bytes.toString("base64url");
}

/** A PKCE verifier and its S256 challenge. */
export function pkcePair(): { verifier: string; challenge: string } {
  const verifier = base64url(randomBytes(32));
  return { verifier, challenge: base64url(createHash("sha256").update(verifier).digest()) };
}

/** The `resource_metadata` and `scope` a 401's `WWW-Authenticate: Bearer …` names. */
export function bearerChallenge(header: string | null): { resourceMetadata?: string; scope?: string } {
  if (!header || !/^\s*bearer\b/i.test(header)) return {};
  const params: Record<string, string> = {};
  for (const match of header.matchAll(/([a-z_]+)\s*=\s*(?:"((?:[^"\\]|\\.)*)"|([^\s,]+))/gi)) {
    params[match[1]!.toLowerCase()] = (match[2] ?? match[3] ?? "").replace(/\\(.)/g, "$1");
  }
  return {
    ...(params.resource_metadata ? { resourceMetadata: params.resource_metadata } : {}),
    ...(params.scope ? { scope: params.scope } : {}),
  };
}

/** The well-known URLs to try for `suffix` at `url`, path-aware first (RFC 8414 §3, RFC 9728 §3). */
export function wellKnownUrls(url: string, suffix: string): string[] {
  const parsed = new URL(url);
  const path = parsed.pathname.replace(/\/+$/, "");
  const urls = path ? [`${parsed.origin}/.well-known/${suffix}${path}`] : [];
  urls.push(`${parsed.origin}/.well-known/${suffix}`);
  return urls;
}

/** The server's canonical URL as a `resource`: no fragment, and no lone trailing slash. */
export function canonicalResource(url: string): string {
  const parsed = new URL(url);
  parsed.hash = "";
  const text = parsed.toString();
  return parsed.pathname === "/" && !parsed.search ? text.replace(/\/$/, "") : text;
}

async function request(fetchImpl: OAuthFetch, url: string, init: RequestInit = {}): Promise<Response> {
  return fetchImpl(url, { ...init, redirect: "follow", signal: AbortSignal.timeout(REQUEST_TIMEOUT_MS) });
}

async function readJson(response: Response): Promise<Json | null> {
  try {
    const body = await response.json();
    return body && typeof body === "object" && !Array.isArray(body) ? (body as Json) : null;
  } catch {
    return null;
  }
}

/** The first of `urls` that answers 200 with a JSON object. */
async function firstJson(fetchImpl: OAuthFetch, urls: string[]): Promise<Json | null> {
  for (const url of urls) {
    try {
      const response = await request(fetchImpl, url, { headers: { accept: "application/json" } });
      if (response.ok) {
        const body = await readJson(response);
        if (body) return body;
      }
    } catch {
      // The next location may answer.
    }
  }
  return null;
}

function text(value: unknown): string | undefined {
  return typeof value === "string" && value.trim() ? value.trim() : undefined;
}

function strings(value: unknown): string[] {
  return Array.isArray(value) ? value.filter((item): item is string => typeof item === "string") : [];
}

/** What discovery found: the authorization server's endpoints and what to ask it for. */
export interface OAuthDiscovery {
  issuer: string;
  authorizationEndpoint: string;
  tokenEndpoint: string;
  registrationEndpoint?: string;
  authMethods: string[];
  resource: string;
  scope?: string;
}

/**
 * Find how `serverUrl` is authorized. Refuses an authorization server that
 * says it does not do PKCE with S256.
 */
export async function discoverOAuth(serverUrl: string, fetchImpl: OAuthFetch = fetch): Promise<OAuthResult<{ discovery: OAuthDiscovery }>> {
  let challenge: ReturnType<typeof bearerChallenge> = {};
  try {
    const probe = await request(fetchImpl, serverUrl, {
      method: "POST",
      headers: { "content-type": "application/json", accept: "application/json, text/event-stream" },
      body: JSON.stringify({
        jsonrpc: "2.0",
        id: 1,
        method: "initialize",
        params: { protocolVersion: "2025-06-18", capabilities: {}, clientInfo: { name: CLIENT_NAME, version: "1" } },
      }),
    });
    challenge = bearerChallenge(probe.headers.get("www-authenticate"));
    await probe.body?.cancel().catch(() => undefined);
  } catch {
    return { ok: false, error: "The MCP server did not answer. Check its URL and that it is running." };
  }

  const resourceMetadata = await firstJson(fetchImpl, [
    ...(challenge.resourceMetadata ? [new URL(challenge.resourceMetadata, serverUrl).toString()] : []),
    ...wellKnownUrls(serverUrl, "oauth-protected-resource"),
  ]);
  const issuer = text(strings(resourceMetadata?.authorization_servers)[0]) ?? new URL(serverUrl).origin;
  const issuerUrl = new URL(issuer);
  const issuerPath = issuerUrl.pathname.replace(/\/+$/, "");
  const metadata = await firstJson(fetchImpl, [
    ...wellKnownUrls(issuer, "oauth-authorization-server"),
    ...wellKnownUrls(issuer, "openid-configuration"),
    ...(issuerPath ? [`${issuerUrl.origin}${issuerPath}/.well-known/openid-configuration`] : []),
  ]);
  // Without metadata the authorization server is the spec's default layout at its origin.
  const endpoint = (key: string, fallback: string) => text(metadata?.[key]) ?? (metadata ? undefined : `${issuerUrl.origin}${fallback}`);
  const authorizationEndpoint = endpoint("authorization_endpoint", "/authorize");
  const tokenEndpoint = endpoint("token_endpoint", "/token");
  if (!authorizationEndpoint || !tokenEndpoint) {
    return { ok: false, error: "The server's authorization server does not publish where to sign in." };
  }
  const methods = strings(metadata?.code_challenge_methods_supported);
  if (methods.length > 0 && !methods.includes("S256")) {
    return { ok: false, error: "The server's authorization server does not support PKCE (S256), which MCP sign-in requires." };
  }
  const scope = challenge.scope ?? (strings(resourceMetadata?.scopes_supported).join(" ") || undefined);
  const registrationEndpoint = text(metadata?.registration_endpoint) ?? (metadata ? undefined : `${issuerUrl.origin}/register`);
  return {
    ok: true,
    discovery: {
      issuer,
      authorizationEndpoint,
      tokenEndpoint,
      ...(registrationEndpoint ? { registrationEndpoint } : {}),
      authMethods: strings(metadata?.token_endpoint_auth_methods_supported),
      resource: text(resourceMetadata?.resource) ?? canonicalResource(serverUrl),
      ...(scope ? { scope } : {}),
    },
  };
}

/**
 * The client to sign in as: the user's client id, the one registered before
 * for this redirect, or a new dynamic registration.
 */
export async function oauthClient(
  discovery: OAuthDiscovery,
  redirectUri: string,
  input: { clientId?: string | null; previous?: OAuthClient | null; serverName: string },
  fetchImpl: OAuthFetch = fetch,
): Promise<OAuthResult<{ client: OAuthClient }>> {
  const base = {
    issuer: discovery.issuer,
    authorizationEndpoint: discovery.authorizationEndpoint,
    tokenEndpoint: discovery.tokenEndpoint,
    redirectUri,
    resource: discovery.resource,
    ...(discovery.scope ? { scope: discovery.scope } : {}),
  };
  const clientId = input.clientId?.trim();
  if (clientId) return { ok: true, client: { ...base, clientId, authMethod: "none", registered: false } };
  const previous = input.previous;
  if (previous?.registered && previous.issuer === discovery.issuer && previous.redirectUri === redirectUri) {
    return { ok: true, client: { ...previous, ...base } };
  }
  if (!discovery.registrationEndpoint) {
    return {
      ok: false,
      error: `${input.serverName} does not offer dynamic client registration. Add the OAuth client id its provider issued to the server, then sign in.`,
    };
  }
  let response: Response;
  try {
    response = await request(fetchImpl, discovery.registrationEndpoint, {
      method: "POST",
      headers: { "content-type": "application/json", accept: "application/json" },
      body: JSON.stringify({
        client_name: CLIENT_NAME,
        redirect_uris: [redirectUri],
        grant_types: ["authorization_code", "refresh_token"],
        response_types: ["code"],
        token_endpoint_auth_method: "none",
        ...(discovery.scope ? { scope: discovery.scope } : {}),
      }),
    });
  } catch {
    return { ok: false, error: "The authorization server did not answer the client registration." };
  }
  const body = await readJson(response);
  const registeredId = text(body?.client_id);
  if (!response.ok || !registeredId) {
    const reason = text(body?.error_description) ?? text(body?.error) ?? `HTTP ${response.status}`;
    return { ok: false, error: clip(`The authorization server refused to register Autopilot: ${reason}`) };
  }
  const secret = text(body?.client_secret);
  const method = text(body?.token_endpoint_auth_method) ?? (secret ? "client_secret_basic" : "none");
  return {
    ok: true,
    client: { ...base, clientId: registeredId, ...(secret ? { clientSecret: secret } : {}), authMethod: method, registered: true },
  };
}

/** The authorization URL the browser opens. */
export function authorizationUrl(client: OAuthClient, state: string, challenge: string): string {
  const url = new URL(client.authorizationEndpoint);
  url.searchParams.set("response_type", "code");
  url.searchParams.set("client_id", client.clientId);
  url.searchParams.set("redirect_uri", client.redirectUri);
  url.searchParams.set("code_challenge", challenge);
  url.searchParams.set("code_challenge_method", "S256");
  url.searchParams.set("state", state);
  url.searchParams.set("resource", client.resource);
  if (client.scope) url.searchParams.set("scope", client.scope);
  return url.toString();
}

/** What a token request answered: tokens, or whether only a new sign-in helps. */
type TokenAnswer = { ok: true; record: OAuthRecord } | { ok: false; error: string; reauthorize: boolean };

async function tokenRequest(
  client: OAuthClient,
  params: Record<string, string>,
  previous: OAuthRecord | null,
  fetchImpl: OAuthFetch,
): Promise<TokenAnswer> {
  const form = new URLSearchParams({ ...params, client_id: client.clientId, resource: client.resource });
  const headers: Record<string, string> = { "content-type": "application/x-www-form-urlencoded", accept: "application/json" };
  if (client.clientSecret && client.authMethod === "client_secret_post") form.set("client_secret", client.clientSecret);
  else if (client.clientSecret) {
    const pair = `${encodeURIComponent(client.clientId)}:${encodeURIComponent(client.clientSecret)}`;
    headers.authorization = `Basic ${Buffer.from(pair).toString("base64")}`;
  }
  let response: Response;
  try {
    response = await request(fetchImpl, client.tokenEndpoint, { method: "POST", headers, body: form.toString() });
  } catch {
    return { ok: false, error: "The authorization server did not answer.", reauthorize: false };
  }
  const body = await readJson(response);
  const accessToken = text(body?.access_token);
  if (!response.ok || !accessToken) {
    const code = text(body?.error);
    const reason = text(body?.error_description) ?? code ?? `HTTP ${response.status}`;
    const reauthorize = (code !== undefined && REAUTHORIZE_ERRORS.has(code)) || response.status === 401;
    return { ok: false, error: clip(reason), reauthorize };
  }
  const expiresIn = Number(body?.expires_in);
  const refreshToken = text(body?.refresh_token) ?? previous?.refreshToken;
  return {
    ok: true,
    record: {
      client,
      accessToken,
      ...(refreshToken ? { refreshToken } : {}),
      ...(Number.isFinite(expiresIn) && expiresIn > 0 ? { expiresAt: Date.now() + expiresIn * 1000 } : {}),
    },
  };
}

export function exchangeCode(client: OAuthClient, code: string, verifier: string, fetchImpl: OAuthFetch = fetch): Promise<TokenAnswer> {
  return tokenRequest(client, { grant_type: "authorization_code", code, redirect_uri: client.redirectUri, code_verifier: verifier }, null, fetchImpl);
}

export function refreshTokens(record: OAuthRecord, fetchImpl: OAuthFetch = fetch): Promise<TokenAnswer> {
  if (!record.refreshToken) return Promise.resolve({ ok: false, error: "The sign-in expired and the server gave no way to renew it.", reauthorize: true });
  return tokenRequest(record.client, { grant_type: "refresh_token", refresh_token: record.refreshToken }, record, fetchImpl);
}

// ── Storage ─────────────────────────────────────────────────────────────────

async function loadRecord(db: Db, projectId: string, mcpId: string): Promise<OAuthRecord | null> {
  const value = await loadConfigurationValue(db, projectId, projectMcpOAuthKey(mcpId));
  if (!value) return null;
  try {
    const record = JSON.parse(value) as OAuthRecord;
    return record?.client && typeof record.accessToken === "string" ? record : null;
  } catch {
    return null;
  }
}

/** The client a server registered before, so a new sign-in can reuse it. */
async function loadClient(db: Db, projectId: string, mcpId: string): Promise<OAuthClient | null> {
  const value = await loadConfigurationValue(db, projectId, projectMcpOAuthKey(mcpId));
  if (!value) return null;
  try {
    return (JSON.parse(value) as Partial<OAuthRecord>).client ?? null;
  } catch {
    return null;
  }
}

/** Keep new tokens. A new sign-in also clears the last run's report, which was about the old one. */
async function saveRecord(db: Db, projectId: string, mcpId: string, record: OAuthRecord, signedIn: boolean): Promise<void> {
  await storeProjectValue(db, projectId, projectMcpOAuthKey(mcpId), JSON.stringify(record), "oauth");
  await db.rows(
    `update project_mcp_servers
        set oauth_connected = true, oauth_error = null, oauth_expires_at = $3, updated_at = now(),
            last_error = case when $4 then null else last_error end,
            last_checked_at = case when $4 then null else last_checked_at end
      where id = $1 and project_id = $2`,
    [mcpId, projectId, record.expiresAt ? new Date(record.expiresAt).toISOString() : null, signedIn],
  );
}

/** The server needs a new sign-in: the tokens are gone and the tab says why. */
async function needsSignIn(db: Db, projectId: string, mcpId: string, error: string | null): Promise<void> {
  await deleteProjectValue(db, projectId, projectMcpOAuthKey(mcpId));
  await db.rows(
    `update project_mcp_servers
        set oauth_connected = false, oauth_error = $3, oauth_expires_at = null, updated_at = now()
      where id = $1 and project_id = $2`,
    [mcpId, projectId, error ? clip(error) : null],
  );
}

/** Disconnect: the stored tokens and registration are removed, and the server waits for a sign-in. */
export async function forgetMcpOAuth(db: Db, projectId: string, mcpId: string): Promise<void> {
  await db.rows(`delete from project_mcp_oauth_flows where mcp_id = $1 and project_id = $2`, [mcpId, projectId]);
  await needsSignIn(db, projectId, mcpId, null);
}

/** The redirect URI for an API reached at `apiUrl`, or null for an address that is not http(s). */
export function callbackUrl(apiUrl: string): string | null {
  let parsed: URL;
  try {
    parsed = new URL(apiUrl.trim());
  } catch {
    return null;
  }
  if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return null;
  return `${parsed.origin}${parsed.pathname.replace(/\/+$/, "")}${MCP_OAUTH_CALLBACK_PATH}`;
}

/** A loopback host, which providers let a redirect reach over plain http (RFC 8252 §7.3). */
function loopbackHost(hostname: string): boolean {
  const host = hostname.toLowerCase();
  return host === "localhost" || host.endsWith(".localhost") || host === "127.0.0.1" || host === "[::1]";
}

/**
 * Whether providers accept `uri` as a redirect: https, or http on a loopback
 * host. Anything else (a LAN name, a public http address) is refused, at
 * registration or after the user signs in.
 */
export function acceptedRedirect(uri: string): boolean {
  let parsed: URL;
  try {
    parsed = new URL(uri);
  } catch {
    return false;
  }
  if (parsed.username || parsed.password || parsed.hash) return false;
  return parsed.protocol === "https:" || (parsed.protocol === "http:" && loopbackHost(parsed.hostname));
}

/**
 * Where the browser returns: the client's loopback listener when it has one
 * (accepted however the API is reached), otherwise this API's own callback
 * when providers accept it. Otherwise why there is none, and what to change.
 */
export function oauthRedirect(input: { apiUrl: string; redirectUri?: string | null }): OAuthResult<{ redirectUri: string }> {
  const loopback = input.redirectUri?.trim();
  if (loopback) {
    return acceptedRedirect(loopback)
      ? { ok: true, redirectUri: loopback }
      : { ok: false, error: "The sign-in must return to an https address or to localhost." };
  }
  const own = callbackUrl(input.apiUrl);
  if (!own) return { ok: false, error: "Use the http:// or https:// address of this API." };
  if (acceptedRedirect(own)) return { ok: true, redirectUri: own };
  return {
    ok: false,
    error: `Sign-in providers return only to an https address or to localhost, and this API is reached at ${new URL(own).origin}. Sign in from the Autopilot app, or serve the API over https, then sign in again.`,
  };
}

/**
 * Begin a browser sign-in for one OAuth server: discover, register, and
 * remember the flow under a single-use state. The answer is the URL to open.
 * A redirect providers would refuse is refused here, before the browser
 * opens, and the server shows why.
 */
export async function startMcpOAuth(
  db: Db,
  input: { projectId: string; mcpId: string; apiUrl: string; redirectUri?: string | null },
  fetchImpl: OAuthFetch = fetch,
): Promise<OAuthResult<{ authorizationUrl: string }>> {
  const row = await db.one<Row>(`select * from project_mcp_servers where id = $1 and project_id = $2`, [input.mcpId, input.projectId]);
  if (!row) return { ok: false, error: "Unknown MCP server" };
  if (row.auth !== "oauth" || row.transport !== "http" || !row.url) {
    return { ok: false, error: `${row.name} does not sign in with OAuth.` };
  }
  const redirect = oauthRedirect(input);
  if (!redirect.ok) {
    await db.rows(`update project_mcp_servers set oauth_error = $2, updated_at = now() where id = $1`, [input.mcpId, clip(redirect.error)]);
    return redirect;
  }
  const redirectUri = redirect.redirectUri;
  const discovered = await discoverOAuth(String(row.url), fetchImpl);
  if (!discovered.ok) return discovered;
  const client = await oauthClient(
    discovered.discovery,
    redirectUri,
    { clientId: row.oauth_client_id, previous: await loadClient(db, input.projectId, input.mcpId), serverName: String(row.name) },
    fetchImpl,
  );
  if (!client.ok) {
    await db.rows(`update project_mcp_servers set oauth_error = $2, updated_at = now() where id = $1`, [input.mcpId, client.error]);
    return client;
  }
  const state = base64url(randomBytes(24));
  const { verifier, challenge } = pkcePair();
  await db.rows(`delete from project_mcp_oauth_flows where expires_at < now()`);
  await db.rows(
    `insert into project_mcp_oauth_flows (state, project_id, mcp_id, verifier, redirect_uri, client, expires_at)
     values ($1,$2,$3,$4,$5,$6::jsonb,$7)`,
    [state, input.projectId, input.mcpId, verifier, redirectUri, JSON.stringify(client.client), new Date(Date.now() + FLOW_TTL_MS).toISOString()],
  );
  return { ok: true, authorizationUrl: authorizationUrl(client.client, state, challenge) };
}

/**
 * The browser came back. The state is used once: a flow is removed before its
 * code is exchanged, so a replayed callback finds nothing.
 */
export async function finishMcpOAuth(
  db: Db,
  query: { state?: string; code?: string; error?: string; error_description?: string },
  fetchImpl: OAuthFetch = fetch,
): Promise<OAuthResult<{ projectId: string; mcpId: string; name: string }>> {
  const state = query.state?.trim();
  if (!state) return { ok: false, error: "This sign-in link is incomplete. Start the sign-in again from the MCPs tab." };
  const flow = await db.one<Row>(`delete from project_mcp_oauth_flows where state = $1 returning *`, [state]);
  if (!flow || new Date(flow.expires_at).getTime() < Date.now()) {
    return { ok: false, error: "This sign-in has expired or was already used. Start it again from the MCPs tab." };
  }
  const projectId = String(flow.project_id);
  const mcpId = String(flow.mcp_id);
  const server = await db.one<Row>(`select name from project_mcp_servers where id = $1`, [mcpId]);
  const name = String(server?.name ?? "The MCP server");
  const fail = async (error: string): Promise<OAuthResult<never>> => {
    await db.rows(`update project_mcp_servers set oauth_error = $2, updated_at = now() where id = $1`, [mcpId, clip(error)]);
    return { ok: false, error };
  };
  if (query.error || !query.code) {
    return fail(query.error === "access_denied" ? "The sign-in was cancelled." : clip(query.error_description ?? query.error ?? "The sign-in returned no code."));
  }
  const client = (typeof flow.client === "string" ? JSON.parse(flow.client) : flow.client) as OAuthClient;
  const answer = await exchangeCode(client, query.code, String(flow.verifier), fetchImpl);
  if (!answer.ok) return fail(`The sign-in could not be completed: ${answer.error}`);
  await saveRecord(db, projectId, mcpId, answer.record, true);
  return { ok: true, projectId, mcpId, name };
}

/** What a run start gets for one OAuth server: its token, or why it has none. */
export type McpAccessToken = { ok: true; token: string } | { ok: false; error: string; reauthorize: boolean };

/**
 * A valid access token for a run starting now, renewed first when it is
 * close to expiry. A refused renewal marks the server as needing a sign-in;
 * an unreachable authorization server leaves the tokens for the next try.
 */
export async function mcpAccessToken(db: Db, projectId: string, mcpId: string, fetchImpl: OAuthFetch = fetch): Promise<McpAccessToken> {
  const record = await loadRecord(db, projectId, mcpId);
  if (!record) return { ok: false, error: "Sign in to use this server.", reauthorize: true };
  if (record.expiresAt === undefined || record.expiresAt - Date.now() > RENEW_MARGIN_MS) return { ok: true, token: record.accessToken };
  const renewed = await refreshTokens(record, fetchImpl);
  if (renewed.ok) {
    await saveRecord(db, projectId, mcpId, renewed.record, false);
    return { ok: true, token: renewed.record.accessToken };
  }
  if (renewed.reauthorize) {
    await needsSignIn(db, projectId, mcpId, `The sign-in could not be renewed: ${renewed.error} Sign in again.`);
    return { ok: false, error: renewed.error, reauthorize: true };
  }
  // Still valid for a little while: use it rather than leave the server out.
  if (record.expiresAt > Date.now()) return { ok: true, token: record.accessToken };
  return { ok: false, error: `The sign-in could not be renewed: ${renewed.error}`, reauthorize: false };
}

/**
 * Renew every OAuth server's tokens that are close to expiry, so a server
 * whose refresh token was revoked shows that it needs a sign-in before a run
 * finds out. Answers whether any server's state changed.
 */
export async function renewMcpOAuthTokens(db: Db, fetchImpl: OAuthFetch = fetch): Promise<boolean> {
  const rows = await db.rows<Row>(
    `select id, project_id from project_mcp_servers
      where auth = 'oauth' and oauth_connected = true
        and oauth_expires_at is not null and oauth_expires_at < $1`,
    [new Date(Date.now() + RENEW_MARGIN_MS).toISOString()],
  );
  let changed = false;
  for (const row of rows) {
    const answer = await mcpAccessToken(db, String(row.project_id), String(row.id), fetchImpl);
    changed ||= answer.ok || answer.reauthorize;
  }
  return changed;
}

function escapeHtml(value: string): string {
  return value.replace(/[&<>"']/g, (c) => ({ "&": "&amp;", "<": "&lt;", ">": "&gt;", '"': "&quot;", "'": "&#39;" })[c]!);
}

/** The page the browser shows after the callback. */
export function callbackPage(result: OAuthResult<{ name: string }>): string {
  const heading = result.ok ? `${result.name} is connected` : "Sign-in did not complete";
  const body = result.ok ? "You can close this tab and return to Autopilot." : result.error;
  return `<!doctype html><html><head><meta charset="utf-8"><title>${escapeHtml(heading)}</title>
<style>body{font:15px/1.5 -apple-system,system-ui,sans-serif;margin:15vh auto;max-width:28rem;padding:0 1rem;color:#1d1d1f}h1{font-size:20px}</style>
</head><body><h1>${escapeHtml(heading)}</h1><p>${escapeHtml(body)}</p></body></html>`;
}
