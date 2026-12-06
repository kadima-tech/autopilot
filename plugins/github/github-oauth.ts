import type { Db } from "../../apps/plugin-host/src/db";
import {
  githubIntegrationDriver,
  isGithubAuthError,
  listGithubRepositories,
  markGithubNeedsReauthorization,
  parseGithubConfig,
  redactGithubSecrets,
  resolveGithubCredential,
  type GithubFetchLike,
  type GithubRepositoryList,
} from "./github";
import {
  GITHUB_API_URL,
  loadGithubAccount,
  saveGithubAccount,
  withoutGithubCredential,
} from "./github-account";
import {
  parseGithubOAuthSettings,
  type GithubOAuthSettings,
} from "./github-oauth-settings";
import { newId } from "../../apps/plugin-host/src/domain/ids";
import {
  loadProjectIntegrationView,
  mergeIntegrationConfig,
  parseJson,
  publishIntegrationViews,
} from "../../apps/plugin-host/src/domain/project-integrations";

export { githubOAuthBaseUrl, parseGithubOAuthSettings } from "./github-oauth-settings";
export type { GithubOAuthSettings } from "./github-oauth-settings";

type Row = Record<string, any>;

/**
 * GitHub OAuth device flow for a project's issue-tracker connection.
 *
 * A local Autopilot install cannot keep an OAuth client secret, and it has no
 * stable public callback URL. GitHub's device authorization grant is the OAuth
 * flow built for that case: the server needs only the public client id, the
 * user approves a short code in the browser, and the resulting access token is
 * stored as the install's GitHub account (`github-account.ts`), so every
 * project can list and link repositories without authorizing again. The
 * project integration that started the flow keeps only its repository settings.
 *
 * The existing `token` config field stays the single credential the REST
 * client reads. OAuth adds provenance (`tokenSource`, `oauthLogin`,
 * `oauthScopes`) so the UI can show which account is connected without ever
 * receiving the token itself.
 *
 * Device-flow responses can also carry a lifetime (`expires_in`) and a
 * `refresh_token`; both are persisted so an expiring user token can be renewed
 * instead of being retried until GitHub returns "Bad credentials".
 */

const DEVICE_GRANT_TYPE = "urn:ietf:params:oauth:grant-type:device_code";
const DEFAULT_DEVICE_CODE_TTL_SECONDS = 900;
const DEFAULT_POLL_INTERVAL_SECONDS = 5;
const SLOW_DOWN_SECONDS = 5;

export interface GithubOAuthStartView {
  flowId: string;
  userCode: string;
  verificationUri: string;
  expiresAt: string;
  intervalSeconds: number;
}

export type GithubOAuthPollView =
  | { state: "pending"; intervalSeconds: number; expiresAt: string }
  | {
      state: "complete";
      login: string | null;
      scopes: string[];
      integration: Awaited<ReturnType<typeof loadProjectIntegrationView>>;
    }
  | { state: "error"; error: string };

export interface GithubOAuthStartInput {
  projectId: string;
  integrationId?: string;
  /** Current form values to store with the token once authorization succeeds. */
  config?: Record<string, unknown>;
}

interface DeviceCodeResponse {
  device_code: string;
  user_code: string;
  verification_uri: string;
  expires_in: number;
  interval: number;
}

type TokenPollResult =
  | { state: "pending"; intervalSeconds: number }
  | {
      state: "complete";
      accessToken: string;
      scopes: string[];
      refreshToken: string | null;
      expiresInSeconds: number | null;
      refreshTokenExpiresInSeconds: number | null;
    }
  | { state: "error"; error: string };

interface OAuthFlow extends DeviceCodeResponse {
  id: string;
  projectId: string;
  integrationId: string | null;
  settings: GithubOAuthSettings;
  apiBaseUrl: string;
  intervalSeconds: number;
  expiresAtMs: number;
  config: Record<string, unknown>;
}

function text(value: unknown): string {
  return typeof value === "string" ? value.trim() : "";
}

function positiveNumber(value: unknown, fallback: number): number {
  const parsed = Number(value);
  return Number.isFinite(parsed) && parsed > 0 ? Math.floor(parsed) : fallback;
}

function optionalPositiveNumber(value: unknown): number | null {
  const parsed = Number(value);
  return Number.isFinite(parsed) && parsed > 0 ? Math.floor(parsed) : null;
}

async function readPayload(response: {
  json(): Promise<any>;
  text?(): Promise<string>;
}): Promise<any> {
  if (typeof response.text === "function") {
    const raw = await response.text().catch(() => "");
    if (!raw) return {};
    try {
      return JSON.parse(raw);
    } catch {
      return { message: raw.slice(0, 300) };
    }
  }
  return response.json().catch(() => ({}));
}

async function postForm(
  fetchImpl: GithubFetchLike,
  url: string,
  values: Record<string, string>,
): Promise<{ ok: boolean; status: number; payload: any }> {
  let response;
  try {
    response = await fetchImpl(url, {
      method: "POST",
      headers: {
        accept: "application/json",
        "content-type": "application/x-www-form-urlencoded",
      },
      body: new URLSearchParams(values).toString(),
    });
  } catch (err) {
    throw new Error(
      `Could not reach GitHub OAuth: ${err instanceof Error ? err.message : String(err)}`,
    );
  }
  return {
    ok: response.ok,
    status: response.status,
    payload: await readPayload(response),
  };
}

function oauthDetail(payload: any, status: number): string {
  const detail =
    text(payload?.error_description) ||
    text(payload?.error) ||
    text(payload?.message) ||
    `HTTP ${status}`;
  return redactGithubSecrets(detail).slice(0, 240);
}

function deviceCodeError(payload: any, status: number): string {
  const code = text(payload?.error);
  if (code === "device_flow_disabled") {
    return "Device Flow is not enabled on the GitHub OAuth App. Enable it in the app settings and try again.";
  }
  if (code === "incorrect_client_credentials") {
    return "GitHub rejected GITHUB_OAUTH_CLIENT_ID. Check that it belongs to an OAuth App with Device Flow enabled.";
  }
  return oauthDetail(payload, status);
}

async function requestDeviceCode(
  fetchImpl: GithubFetchLike,
  settings: GithubOAuthSettings,
): Promise<DeviceCodeResponse> {
  const { ok, status, payload } = await postForm(
    fetchImpl,
    `${settings.baseUrl}/login/device/code`,
    { client_id: settings.clientId, scope: settings.scope },
  );
  if (!ok || !text(payload?.device_code) || !text(payload?.user_code)) {
    throw new Error(`GitHub could not start the OAuth device flow: ${deviceCodeError(payload, status)}`);
  }
  return {
    device_code: text(payload.device_code),
    user_code: text(payload.user_code),
    verification_uri: text(payload.verification_uri) || `${settings.baseUrl}/login/device`,
    expires_in: positiveNumber(payload.expires_in, DEFAULT_DEVICE_CODE_TTL_SECONDS),
    interval: positiveNumber(payload.interval, DEFAULT_POLL_INTERVAL_SECONDS),
  };
}

function scopesFrom(value: unknown): string[] {
  return text(value)
    .split(/\s+/)
    .map((scope) => scope.trim())
    .filter(Boolean);
}

async function pollDeviceToken(
  fetchImpl: GithubFetchLike,
  settings: GithubOAuthSettings,
  deviceCode: string,
): Promise<TokenPollResult> {
  const { ok, status, payload } = await postForm(
    fetchImpl,
    `${settings.baseUrl}/login/oauth/access_token`,
    {
      client_id: settings.clientId,
      device_code: deviceCode,
      grant_type: DEVICE_GRANT_TYPE,
    },
  );

  const error = text(payload?.error);
  if (error === "authorization_pending") {
    return { state: "pending", intervalSeconds: 0 };
  }
  if (error === "slow_down") {
    return { state: "pending", intervalSeconds: SLOW_DOWN_SECONDS };
  }
  if (error === "access_denied") {
    return { state: "error", error: "GitHub authorization was cancelled." };
  }
  if (error === "expired_token") {
    return {
      state: "error",
      error: "The GitHub device code expired before it was approved. Start the connection again.",
    };
  }
  if (!ok || error || !text(payload?.access_token)) {
    return {
      state: "error",
      error: `GitHub OAuth failed: ${oauthDetail(payload, status)}`,
    };
  }
  return {
    state: "complete",
    accessToken: text(payload.access_token),
    scopes: scopesFrom(payload.scope),
    // GitHub App user tokens expire and come with a refresh token; OAuth App
    // tokens usually omit both. Persist whichever the response provides.
    refreshToken: text(payload.refresh_token) || null,
    expiresInSeconds: optionalPositiveNumber(payload.expires_in),
    refreshTokenExpiresInSeconds: optionalPositiveNumber(payload.refresh_token_expires_in),
  };
}

async function readViewerLogin(
  fetchImpl: GithubFetchLike,
  apiBaseUrl: string,
  token: string,
): Promise<string | null> {
  let response;
  try {
    response = await fetchImpl(`${apiBaseUrl.replace(/\/+$/, "")}/user`, {
      headers: {
        accept: "application/vnd.github+json",
        "x-github-api-version": "2022-11-28",
        authorization: `Bearer ${token}`,
      },
    });
  } catch (err) {
    throw new Error(
      `GitHub authorized the app, but the account could not be read: ${
        err instanceof Error ? err.message : String(err)
      }`,
    );
  }
  const payload = await readPayload(response);
  if (!response.ok) {
    throw new Error(
      `GitHub authorized the app, but the token could not read the account: ${oauthDetail(
        payload,
        response.status,
      )}`,
    );
  }
  return text(payload?.login) || null;
}

function oauthTokenConfig(
  token: {
    accessToken: string;
    scopes: string[];
    refreshToken: string | null;
    expiresInSeconds: number | null;
    refreshTokenExpiresInSeconds: number | null;
  },
  login: string | null,
  now: number,
): Record<string, unknown> {
  return {
    token: token.accessToken,
    tokenSource: "oauth",
    oauthLogin: login,
    oauthScopes: token.scopes,
    oauthConnectedAt: new Date(now).toISOString(),
    // A GitHub App user token expires; without these fields the stored token
    // would be retried until GitHub answered "Bad credentials".
    oauthExpiresAt:
      token.expiresInSeconds === null
        ? null
        : new Date(now + token.expiresInSeconds * 1000).toISOString(),
    oauthRefreshToken: token.refreshToken,
    oauthRefreshTokenExpiresAt:
      token.refreshTokenExpiresInSeconds === null
        ? null
        : new Date(now + token.refreshTokenExpiresInSeconds * 1000).toISOString(),
  };
}

const CONNECTED_STATUS = {
  state: "ok",
  message: null,
  auth: "connected",
  authMessage: null,
};

/**
 * In-memory registry of device-flow attempts.
 *
 * A device code is short-lived and only useful to the user who started it, so
 * it lives in process memory rather than the database. The token itself is
 * written to the project integration and never held by a flow after success.
 */
export class GithubOAuthService {
  private flows = new Map<string, OAuthFlow>();

  constructor(
    private db: Db,
    private options: {
      env?: NodeJS.ProcessEnv;
      fetchImpl?: GithubFetchLike;
      now?: () => number;
    } = {},
  ) {}

  private env(): NodeJS.ProcessEnv {
    return this.options.env ?? process.env;
  }

  private fetchImpl(): GithubFetchLike {
    const fetchImpl =
      this.options.fetchImpl ?? (globalThis.fetch as unknown as GithubFetchLike | undefined);
    if (!fetchImpl) throw new Error("No fetch implementation is available to talk to GitHub");
    return fetchImpl;
  }

  private now(): number {
    return this.options.now?.() ?? Date.now();
  }

  private prune(now: number): void {
    for (const [id, flow] of this.flows) {
      if (flow.expiresAtMs <= now) this.flows.delete(id);
    }
  }

  async start(input: GithubOAuthStartInput): Promise<GithubOAuthStartView> {
    const now = this.now();
    this.prune(now);

    const project = await this.db.one<Row>(`select id from projects where id = $1`, [input.projectId]);
    if (!project) throw new Error("Unknown project");

    let integration: Row | null = null;
    if (input.integrationId) {
      integration = await this.db.one<Row>(
        `select * from project_integrations where id = $1 and project_id = $2`,
        [input.integrationId, input.projectId],
      );
      if (!integration) throw new Error("Unknown integration for this project");
      if (String(integration.provider) !== "github") {
        throw new Error("This integration is not a GitHub Issues connection");
      }
    } else {
      integration = await this.db.one<Row>(
        `select * from project_integrations
          where project_id = $1 and provider = 'github'
          order by created_at asc limit 1`,
        [input.projectId],
      );
    }

    const existingConfig = integration ? (parseJson(integration.config) as Record<string, unknown>) : {};
    const mergedConfig = input.config
      ? mergeIntegrationConfig(existingConfig, input.config)
      : existingConfig;
    // Validate the current form values before starting the browser flow, so a
    // malformed repository is a save error rather than a token for nothing.
    const parsed = parseGithubConfig(mergedConfig, this.env());
    const settings = parseGithubOAuthSettings(this.env(), parsed.apiBaseUrl);
    const device = await requestDeviceCode(this.fetchImpl(), settings);

    const flowId = newId("ghflow");
    const expiresAtMs = now + device.expires_in * 1000;
    this.flows.set(flowId, {
      ...device,
      id: flowId,
      projectId: input.projectId,
      integrationId: integration ? String(integration.id) : null,
      settings,
      apiBaseUrl: parsed.apiBaseUrl || GITHUB_API_URL,
      intervalSeconds: device.interval,
      expiresAtMs,
      config: mergedConfig,
    });

    return {
      flowId,
      userCode: device.user_code,
      verificationUri: device.verification_uri,
      expiresAt: new Date(expiresAtMs).toISOString(),
      intervalSeconds: device.interval,
    };
  }

  async poll(projectId: string, flowId: string): Promise<GithubOAuthPollView> {
    const flow = this.flows.get(flowId);
    if (!flow || flow.projectId !== projectId) {
      throw new Error("Unknown or expired GitHub OAuth flow");
    }

    const now = this.now();
    if (flow.expiresAtMs <= now) {
      this.flows.delete(flowId);
      return {
        state: "error",
        error: "The GitHub device code expired before it was approved. Start the connection again.",
      };
    }

    const token = await pollDeviceToken(this.fetchImpl(), flow.settings, flow.device_code);
    if (token.state === "pending") {
      if (token.intervalSeconds > 0) flow.intervalSeconds += token.intervalSeconds;
      return {
        state: "pending",
        intervalSeconds: Math.max(DEFAULT_POLL_INTERVAL_SECONDS, flow.intervalSeconds),
        expiresAt: new Date(flow.expiresAtMs).toISOString(),
      };
    }
    if (token.state === "error") {
      this.flows.delete(flowId);
      return token;
    }

    const login = await readViewerLogin(this.fetchImpl(), flow.apiBaseUrl, token.accessToken);
    const integration = await this.storeToken(flow, token, login);
    await publishIntegrationViews(this.db, { id: String(integration.id) });
    this.flows.delete(flowId);
    return {
      state: "complete",
      login,
      scopes: token.scopes,
      integration: await loadProjectIntegrationView(this.db, integration, githubIntegrationDriver),
    };
  }

  /**
   * Repositories the stored credential can link. Called after authorization so
   * the browser never has to send a repository string (or a token) itself.
   */
  async listRepositories(
    projectId: string,
    options: { integrationId?: string; query?: string } = {},
  ): Promise<GithubRepositoryList> {
    const integration = options.integrationId
      ? await this.db.one<Row>(
          `select * from project_integrations where id = $1 and project_id = $2`,
          [options.integrationId, projectId],
        )
      : await this.db.one<Row>(
          `select * from project_integrations
            where project_id = $1 and provider = 'github'
            order by created_at asc limit 1`,
          [projectId],
        );
    if (options.integrationId && !integration) {
      throw new Error("Unknown integration for this project");
    }
    if (integration && String(integration.provider) !== "github") {
      throw new Error("This integration is not a GitHub Issues connection");
    }
    // A project without its own connection still lists repositories through
    // the install's shared GitHub account.
    const config = await resolveGithubCredential(this.db, integration, this.fetchImpl(), {
      env: this.env(),
    });
    if (!config.token) {
      throw new Error("Connect GitHub before choosing a repository.");
    }
    try {
      return await listGithubRepositories(config, this.fetchImpl(), { query: options.query });
    } catch (err) {
      if (isGithubAuthError(err) && integration) {
        await markGithubNeedsReauthorization(this.db, String(integration.id), err.message);
      }
      throw err;
    }
  }

  /**
   * The install's connected GitHub account, without its token. An unconnected
   * project reads this to offer the repository picker instead of a new
   * authorization.
   */
  async account(): Promise<{ login: string | null; scopes: string[]; missingScopes: string[] } | null> {
    const account = await loadGithubAccount(this.db, GITHUB_API_URL);
    if (!account) return null;
    const config = parseGithubConfig(account, this.env());
    return { login: config.oauthLogin, scopes: config.oauthScopes, missingScopes: config.oauthMissingScopes };
  }

  private async storeToken(
    flow: OAuthFlow,
    token: Extract<TokenPollResult, { state: "complete" }>,
    login: string | null,
  ): Promise<Row> {
    const now = this.now();
    // The credential belongs to the GitHub account, not to this project; the
    // project row keeps its repository settings and uses the shared account.
    await saveGithubAccount(this.db, flow.apiBaseUrl, oauthTokenConfig(token, login, now));
    const config = withoutGithubCredential(flow.config);
    const status = JSON.stringify(CONNECTED_STATUS);

    if (flow.integrationId) {
      const updated = await this.db.one<Row>(
        `update project_integrations
            set config = $3::jsonb, enabled = true,
                status = coalesce(status, '{}'::jsonb) || $4::jsonb,
                updated_at = now()
          where id = $1 and project_id = $2
          returning *`,
        [flow.integrationId, flow.projectId, JSON.stringify(config), status],
      );
      if (!updated) throw new Error("The integration was removed before authorization completed");
      return updated;
    }

    // Re-check for an existing connection created while the browser flow was
    // open; updating it is safer than violating the project/provider/name
    // uniqueness constraint with a second default row.
    const raced = await this.db.one<Row>(
      `select * from project_integrations
        where project_id = $1 and provider = 'github'
        order by created_at asc limit 1`,
      [flow.projectId],
    );
    if (raced) {
      const updated = await this.db.one<Row>(
        `update project_integrations
            set config = $3::jsonb, enabled = true,
                status = coalesce(status, '{}'::jsonb) || $4::jsonb,
                updated_at = now()
          where id = $1 and project_id = $2
          returning *`,
        [
          String(raced.id),
          flow.projectId,
          JSON.stringify(withoutGithubCredential({ ...parseJson(raced.config), ...config })),
          status,
        ],
      );
      if (updated) return updated;
    }

    const created = await this.db.one<Row>(
      `insert into project_integrations (id, project_id, provider, name, enabled, config, status)
       values ($1,$2,'github','GitHub Issues',true,$3::jsonb,$4::jsonb)
       returning *`,
      [newId("int"), flow.projectId, JSON.stringify(config), status],
    );
    if (!created) throw new Error("Could not save the GitHub Issues connection");
    return created;
  }
}
