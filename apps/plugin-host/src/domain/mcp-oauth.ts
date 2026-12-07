/*
 * The tokens of a project's OAuth MCP server: renewing them for a run start
 * and on a poll, so a revoked sign-in shows as needing a new one before a run
 * finds out. The browser sign-in (discovery, registration, PKCE and the
 * callback) is the Rust server's (apps/server/src/domain/mcp_oauth.rs), which
 * stores the record this reads.
 *
 * Tokens and the client registration are one value in the project credential
 * store (`projectMcpOAuthKey`). They never appear in a view, an event or an
 * error; a run gets the access token sealed to its runtime.
 */

import { projectMcpOAuthKey } from "@autopilot/contracts";
import type { Db } from "../db";
import { deleteProjectValue, loadConfigurationValue, storeProjectValue } from "./configuration";

type Row = Record<string, any>;
type Json = Record<string, unknown>;

/** `fetch`, injectable so tests can stand in for a server. */
export type OAuthFetch = (url: string, init?: RequestInit) => Promise<Response>;

/** A token this close to expiry is renewed before a run is given it. */
const RENEW_MARGIN_MS = 5 * 60 * 1000;
const REQUEST_TIMEOUT_MS = 15_000;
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

function text(value: unknown): string | undefined {
  return typeof value === "string" && value.trim() ? value.trim() : undefined;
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

/** Keep renewed tokens. */
async function saveRecord(db: Db, projectId: string, mcpId: string, record: OAuthRecord): Promise<void> {
  await storeProjectValue(db, projectId, projectMcpOAuthKey(mcpId), JSON.stringify(record), "oauth");
  await db.rows(
    `update project_mcp_servers
        set oauth_connected = true, oauth_error = null, oauth_expires_at = $3, updated_at = now()
      where id = $1 and project_id = $2`,
    [mcpId, projectId, record.expiresAt ? new Date(record.expiresAt).toISOString() : null],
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
    await saveRecord(db, projectId, mcpId, renewed.record);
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
