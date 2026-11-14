import type {
  ProjectIntegrationAuth,
  ProjectIntegrationAuthState,
  ProjectIntegrationProvider,
  ProjectIntegrationView,
} from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { newId } from "./ids";

type Row = Record<string, any>;

/**
 * Integrations are decisions attached to a project, not global settings.
 *
 * Two projects can point at different Linear teams, and a project can have no
 * tracker at all. This module owns the storage-neutral part: reading, writing,
 * credential redaction and the tiny provider registry the sync loop uses. A
 * provider driver (currently `linear.ts`) owns what `config` means and how a
 * pass talks to the external service.
 */
export interface ProjectIntegrationDriver<Config = any> {
  provider: ProjectIntegrationProvider;
  label: string;
  /** Normalize and validate stored config; throws a readable error. */
  parseConfig(value: unknown, env?: NodeJS.ProcessEnv): Config;
  /** Whether the config has enough credentials/settings to run. */
  configured(config: Config, env?: NodeJS.ProcessEnv): boolean;
  /** Remove credentials before the config is sent to the browser. */
  publicConfig(config: Config): Record<string, unknown>;
  /**
   * Durable authentication state derived from the stored config and the last
   * recorded status. A provider that cannot authenticate from config alone
   * (because the credential may be revoked or expired) must also read the
   * persisted `needs_reauth` marker, so the state survives a restart.
   */
  auth?(
    config: Config,
    status: {
      state: ProjectIntegrationView["status"]["state"];
      message: string | null;
      auth: ProjectIntegrationAuthState | null;
      authMessage: string | null;
    },
  ): ProjectIntegrationAuth;
  /**
   * Fill in a credential the provider keeps outside the project row (the
   * install's shared GitHub account), so the view reports the connection the
   * project will actually use.
   */
  withSharedCredential?(db: Db, row: Row): Promise<Row>;
}

const SECRET_FIELDS = new Set([
  "apiKey",
  "api_key",
  "token",
  "accessToken",
  "webhookSecret",
  "oauthRefreshToken",
  // The generic configuration store uses `value`; redact it anywhere a raw
  // config could reach a view, even though those rows are filtered out too.
  "value",
  "secret",
]);

/** Providers that store credentials rather than a tracker connection. */
const INTERNAL_PROVIDERS = new Set(["jev", "config"]);

export function parseJson(value: unknown): any {
  if (value == null) return {};
  if (typeof value === "string") {
    try {
      return JSON.parse(value);
    } catch {
      return {};
    }
  }
  return value;
}

function stringValue(value: unknown): string {
  return typeof value === "string" ? value.trim() : "";
}

/**
 * Hide credentials while keeping enough shape for the UI.
 *
 * A redacted config still says which fields exist, so the form can show
 * "saved" instead of looking empty. The actual secret never leaves the server.
 */
export function redactConfig(config: Record<string, unknown>): Record<string, unknown> {
  const out: Record<string, unknown> = {};
  for (const [key, value] of Object.entries(config)) {
    if (SECRET_FIELDS.has(key)) {
      out[key] = value ? "" : "";
      out[`has${key.charAt(0).toUpperCase()}${key.slice(1)}`] = Boolean(value);
      continue;
    }
    if (value && typeof value === "object" && !Array.isArray(value)) {
      out[key] = redactConfig(value as Record<string, unknown>);
    } else {
      out[key] = value;
    }
  }
  return out;
}

/**
 * Merge a patch without letting a redacted form wipe a stored credential.
 *
 * The browser receives an empty `apiKey` for an existing connection. Saving
 * the form again must keep the old key; clearing it is an explicit
 * `clearApiKey: true`.
 */
export function mergeIntegrationConfig(
  existing: Record<string, unknown>,
  patch: Record<string, unknown>,
): Record<string, unknown> {
  const next: Record<string, unknown> = { ...existing };
  for (const [key, value] of Object.entries(patch)) {
    if (key === "clearApiKey") continue;
    if (SECRET_FIELDS.has(key) && (value === "" || value == null)) continue;
    next[key] = value;
  }
  if (patch.clearApiKey === true) {
    for (const key of SECRET_FIELDS) delete next[key];
  }
  return next;
}

export function defaultIntegrationName(provider: string): string {
  if (provider === "linear") return "Linear";
  if (provider === "github") return "GitHub Issues";
  return provider.charAt(0).toUpperCase() + provider.slice(1);
}

/** Load the raw rows for a project, or every project when no id is given. */
export async function loadProjectIntegrationRows(db: Db, projectId?: string): Promise<Row[]> {
  if (projectId) {
    return db.rows<Row>(
      `select * from project_integrations where project_id = $1 order by created_at asc`,
      [projectId],
    );
  }
  return db.rows<Row>(`select * from project_integrations order by created_at asc`);
}

export async function loadProjectIntegrationRow(
  db: Db,
  projectId: string,
  integrationId: string,
): Promise<Row | null> {
  return db.one<Row>(
    `select * from project_integrations where id = $1 and project_id = $2`,
    [integrationId, projectId],
  );
}

export function mapProjectIntegrationView(
  row: Row,
  driver?: ProjectIntegrationDriver,
): ProjectIntegrationView {
  const raw = parseJson(row.config) as Record<string, unknown>;
  const provider = String(row.provider) as ProjectIntegrationProvider;
  let parsed: unknown = null;
  let config: Record<string, unknown>;
  try {
    parsed = driver ? driver.parseConfig(raw) : null;
    config = driver && parsed ? driver.publicConfig(parsed) : redactConfig(raw);
  } catch {
    // A malformed connection should still be visible and editable rather than
    // disappearing from the project. The form can repair it.
    parsed = null;
    config = redactConfig(raw);
  }
  const configured = driver && parsed ? driver.configured(parsed) : Boolean(raw.apiKey);
  const stored = parseJson(row.status) as Record<string, unknown>;
  const state = ["idle", "ok", "error", "syncing"].includes(String(stored.state))
    ? (String(stored.state) as ProjectIntegrationView["status"]["state"])
    : "idle";
  const stats =
    stored.stats && typeof stored.stats === "object" && !Array.isArray(stored.stats)
      ? (stored.stats as Record<string, number>)
      : undefined;
  const statusMessage =
    typeof stored.message === "string" && stored.message ? stored.message : null;
  const storedAuth =
    stored.auth === "connected" || stored.auth === "needs_reauth" || stored.auth === "disconnected"
      ? stored.auth
      : null;
  const authMessage =
    typeof stored.authMessage === "string" && stored.authMessage ? stored.authMessage : null;
  const auth: ProjectIntegrationAuth =
    driver?.auth && parsed
      ? driver.auth(parsed, {
          state,
          message: statusMessage,
          auth: storedAuth,
          authMessage,
        })
      : {
          state: configured ? "connected" : "disconnected",
          message: null,
          reconnectable: false,
        };
  return {
    id: String(row.id),
    projectId: String(row.project_id),
    provider,
    name: String(row.name || defaultIntegrationName(provider)),
    enabled: row.enabled !== false,
    config,
    configured,
    auth,
    status: {
      state,
      message: statusMessage,
      ...(stats ? { stats } : {}),
    },
    lastSyncedAt: toIso(row.last_synced_at),
    createdAt: toIso(row.created_at) ?? new Date().toISOString(),
    updatedAt: toIso(row.updated_at) ?? new Date().toISOString(),
  };
}

/** `mapProjectIntegrationView`, after resolving any credential shared across projects. */
export async function loadProjectIntegrationView(
  db: Db,
  row: Row,
  driver?: ProjectIntegrationDriver,
): Promise<ProjectIntegrationView> {
  const resolved = driver?.withSharedCredential ? await driver.withSharedCredential(db, row) : row;
  return mapProjectIntegrationView(resolved, driver);
}

export async function listProjectIntegrationViews(
  db: Db,
  projectId: string,
  driverFor: (provider: string) => ProjectIntegrationDriver | undefined,
): Promise<ProjectIntegrationView[]> {
  const rows = await loadProjectIntegrationRows(db, projectId);
  // A Jev credential and a requested configuration value are project-scoped
  // like an integration but are not tracker connections. They are read by
  // their own modules and never listed as connections.
  return Promise.all(
    rows
      .filter((row) => !INTERNAL_PROVIDERS.has(String(row.provider)))
      .map((row) => loadProjectIntegrationView(db, row, driverFor(String(row.provider)))),
  );
}

export interface SaveIntegrationInput {
  projectId: string;
  integrationId?: string;
  provider: ProjectIntegrationProvider;
  name?: string;
  enabled: boolean;
  config: Record<string, unknown>;
}

export async function saveProjectIntegration(
  db: Db,
  input: SaveIntegrationInput,
): Promise<{ ok: true; integration: Row } | { ok: false; error: string }> {
  const project = await db.one<Row>(`select id from projects where id = $1`, [input.projectId]);
  if (!project) return { ok: false, error: "Unknown project" };

  const name = (input.name?.trim() || defaultIntegrationName(input.provider)).slice(0, 120);
  if (input.integrationId) {
    const existing = await loadProjectIntegrationRow(db, input.projectId, input.integrationId);
    if (!existing) return { ok: false, error: "Unknown integration for this project" };
    const config = mergeIntegrationConfig(parseJson(existing.config), input.config);
    try {
      const updated = await db.one<Row>(
        `update project_integrations
            set provider = $3, name = $4, enabled = $5, config = $6::jsonb, updated_at = now()
          where id = $1 and project_id = $2
          returning *`,
        [input.integrationId, input.projectId, input.provider, name, input.enabled, JSON.stringify(config)],
      );
      if (!updated) return { ok: false, error: "Unknown integration for this project" };
      return { ok: true, integration: updated };
    } catch (err) {
      return { ok: false, error: err instanceof Error ? err.message : String(err) };
    }
  }

  const id = newId("int");
  try {
    const created = await db.one<Row>(
      `insert into project_integrations (id, project_id, provider, name, enabled, config)
       values ($1,$2,$3,$4,$5,$6::jsonb)
       returning *`,
      [id, input.projectId, input.provider, name, input.enabled, JSON.stringify(input.config)],
    );
    if (!created) return { ok: false, error: "Could not create the integration" };
    return { ok: true, integration: created };
  } catch (err) {
    return { ok: false, error: err instanceof Error ? err.message : String(err) };
  }
}

export async function deleteProjectIntegration(
  db: Db,
  projectId: string,
  integrationId: string,
): Promise<boolean> {
  const row = await db.one<Row>(
    `select id from project_integrations where id = $1 and project_id = $2`,
    [integrationId, projectId],
  );
  if (!row) return false;
  await db.rows(`delete from project_integrations where id = $1 and project_id = $2`, [
    integrationId,
    projectId,
  ]);
  return true;
}

export async function markIntegrationStatus(
  db: Db,
  integrationId: string,
  status: {
    state: "idle" | "ok" | "error" | "syncing";
    message?: string | null;
    stats?: Record<string, number>;
    /** Persist the credential state alongside the sync result. */
    auth?: ProjectIntegrationAuthState | null;
    authMessage?: string | null;
  },
  options: { lastSyncedAt?: boolean } = {},
): Promise<void> {
  const payload: Record<string, unknown> = {
    state: status.state,
    message: status.message ?? null,
  };
  if (status.stats) payload.stats = status.stats;
  if (status.auth !== undefined) {
    payload.auth = status.auth;
    payload.authMessage = status.auth === "needs_reauth" ? (status.authMessage ?? null) : null;
  }
  await db.rows(
    `update project_integrations
        set status = coalesce(status, '{}'::jsonb) || $2::jsonb,
            last_synced_at = case when $3::boolean then now() else last_synced_at end,
            updated_at = now()
      where id = $1`,
    [integrationId, JSON.stringify(payload), options.lastSyncedAt === true],
  );
}
