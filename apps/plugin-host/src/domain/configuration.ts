import type {
  ConfigurationRequestView,
  ConfigurationScope,
  ConfigurationStatus,
} from "@autopilot/contracts";
import { MAX_CONFIGURATION_VALUE } from "@autopilot/contracts";
import type { Db } from "../db";
import { toIso } from "../db";
import { newId } from "./ids";

type Row = Record<string, any>;

/**
 * Named configuration requested from a conversation.
 *
 * Values live in the stores that already exist: a project-scoped value is an
 * entry in the project credential store (`project_integrations`, the same
 * place the Jev key and tracker credentials live), and an account-scoped value
 * is an install setting. This module owns the request ledger (metadata only),
 * presence checks, and the write-only save/revoke path. A value never appears
 * in a row of `configuration_requests`, a chat event, a log or an error.
 */
export const CONFIG_PROVIDER = "config";
const ACCOUNT_KEY_PREFIX = "config:";
const INTERNAL_PROVIDERS = ["jev", CONFIG_PROVIDER];

const SCOPES: readonly ConfigurationScope[] = ["project", "account"];
const STATUSES: readonly ConfigurationStatus[] = ["pending", "set", "revoked"];

export interface ConfigurationPresence {
  configured: boolean;
  scope: ConfigurationScope;
  setBy: string | null;
  setAt: string | null;
}

export type ConfigurationResult<T> = { ok: true } & T | { ok: false; error: string };

function scope(value: unknown): ConfigurationScope {
  return value === "account" ? "account" : "project";
}

function status(value: unknown): ConfigurationStatus {
  return STATUSES.includes(value as ConfigurationStatus)
    ? (value as ConfigurationStatus)
    : "pending";
}

function parseJson(value: unknown): any {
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

function asRecord(value: unknown): Record<string, unknown> {
  const parsed = parseJson(value);
  return parsed && typeof parsed === "object" && !Array.isArray(parsed)
    ? (parsed as Record<string, unknown>)
    : {};
}

export function mapConfigurationRequest(row: Row): ConfigurationRequestView {
  return {
    id: String(row.id),
    projectId: String(row.project_id),
    conversationId: String(row.conversation_id),
    key: String(row.request_key),
    name: String(row.name),
    purpose: String(row.purpose ?? ""),
    destination: String(row.destination ?? ""),
    secret: row.secret !== false,
    required: row.required === true,
    requestedScope: scope(row.requested_scope),
    status: status(row.status),
    valueScope: row.value_scope == null ? null : scope(row.value_scope),
    setBy: row.set_by == null ? null : String(row.set_by),
    setAt: toIso(row.set_at),
    createdAt: toIso(row.created_at) ?? new Date().toISOString(),
    updatedAt: toIso(row.updated_at) ?? new Date().toISOString(),
  };
}

/** Providers whose rows are credentials rather than tracker connections. */
export function isInternalIntegrationProvider(provider: unknown): boolean {
  return INTERNAL_PROVIDERS.includes(String(provider));
}

function storedValue(config: unknown): string | null {
  const record = asRecord(config);
  const value = record.value;
  return typeof value === "string" && value.length > 0 ? value : null;
}

function accountKey(key: string): string {
  return `${ACCOUNT_KEY_PREFIX}${key}`;
}

/**
 * The value behind a key, for a consumer that will use it.
 *
 * Never return this from an HTTP route. The conversation only receives the
 * masked metadata in [`configurationPresence`].
 */
export async function loadConfigurationValue(
  db: Db,
  projectId: string | null,
  key: string,
  where: ConfigurationScope = "project",
): Promise<string | null> {
  if (where === "account") {
    const row = await db.one<Row>(`select value from app_settings where key = $1`, [accountKey(key)]);
    return storedValue(row?.value);
  }
  if (!projectId) return null;
  const row = await db.one<Row>(
    `select config from project_integrations
      where project_id = $1 and provider = $2 and name = $3 and enabled = true
      order by created_at asc limit 1`,
    [projectId, CONFIG_PROVIDER, key],
  );
  return storedValue(row?.config);
}

/**
 * Presence for one key, project first and the explicitly shared account value
 * second. The returned record never contains the value.
 */
export async function configurationPresence(
  db: Db,
  projectId: string,
  key: string,
): Promise<ConfigurationPresence> {
  const project = await db.one<Row>(
    `select config, updated_at from project_integrations
      where project_id = $1 and provider = $2 and name = $3 and enabled = true
      order by created_at asc limit 1`,
    [projectId, CONFIG_PROVIDER, key],
  );
  const projectValue = storedValue(project?.config);
  if (projectValue) {
    const config = asRecord(project?.config);
    return {
      configured: true,
      scope: "project",
      setBy: typeof config.setBy === "string" ? config.setBy : null,
      setAt: typeof config.setAt === "string" ? config.setAt : toIso(project?.updated_at),
    };
  }

  const account = await db.one<Row>(`select value, updated_at from app_settings where key = $1`, [
    accountKey(key),
  ]);
  const accountValue = storedValue(account?.value);
  if (accountValue) {
    const value = asRecord(account?.value);
    return {
      configured: true,
      scope: "account",
      setBy: typeof value.setBy === "string" ? value.setBy : null,
      setAt: typeof value.setAt === "string" ? value.setAt : toIso(account?.updated_at),
    };
  }

  return { configured: false, scope: "project", setBy: null, setAt: null };
}

export async function loadConfigurationRequest(
  db: Db,
  requestId: string,
): Promise<ConfigurationRequestView | null> {
  const row = await db.one<Row>(`select * from configuration_requests where id = $1`, [requestId]);
  return row ? mapConfigurationRequest(row) : null;
}

export interface CreateConfigurationRequestInput {
  projectId: string;
  conversationId: string;
  turnId: string | null;
  requestKey: string;
  name: string;
  purpose: string;
  destination: string;
  secret: boolean;
  required: boolean;
  scope: ConfigurationScope;
}

/**
 * Record a request, or return the one the same conversation already made.
 *
 * The PM resolves presence before asking, so a value that already exists is
 * reported as set and the widget omits value collection.
 */
export async function createConfigurationRequest(
  db: Db,
  input: CreateConfigurationRequestInput,
): Promise<ConfigurationResult<{ request: ConfigurationRequestView; created: boolean }>> {
  const conversation = await db.one<Row>(
    `select id, project_id, kind from planning_conversations where id = $1`,
    [input.conversationId],
  );
  if (!conversation || String(conversation.project_id) !== input.projectId) {
    return { ok: false, error: "Unknown planning conversation for this project" };
  }
  if (String(conversation.kind) !== "pm") {
    return { ok: false, error: "Configuration can only be requested from the PM conversation." };
  }

  const existing = await db.one<Row>(
    `select * from configuration_requests where conversation_id = $1 and request_key = $2`,
    [input.conversationId, input.requestKey],
  );
  if (existing) return { ok: true, request: mapConfigurationRequest(existing), created: false };

  const presence = await configurationPresence(db, input.projectId, input.requestKey);
  const id = newId("cfg");
  try {
    const row = await db.one<Row>(
      `insert into configuration_requests
         (id, project_id, conversation_id, turn_id, request_key, name, purpose, destination,
          secret, required, requested_scope, status, value_scope, set_by, set_at)
       values ($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13,$14,$15)
       returning *`,
      [
        id,
        input.projectId,
        input.conversationId,
        input.turnId,
        input.requestKey,
        input.name,
        input.purpose,
        input.destination,
        input.secret,
        input.required,
        input.scope,
        presence.configured ? "set" : "pending",
        presence.configured ? presence.scope : null,
        presence.configured ? presence.setBy : null,
        presence.configured ? presence.setAt : null,
      ],
    );
    if (!row) return { ok: false, error: "Could not record the configuration request." };
    return { ok: true, request: mapConfigurationRequest(row), created: true };
  } catch {
    return { ok: false, error: "Could not record the configuration request." };
  }
}

async function deleteStoredValue(
  db: Db,
  projectId: string,
  key: string,
  where: ConfigurationScope,
): Promise<void> {
  if (where === "account") {
    await db.rows(`delete from app_settings where key = $1`, [accountKey(key)]);
    return;
  }
  await deleteProjectValue(db, projectId, key);
}

/** Remove one value from the project credential store. */
export async function deleteProjectValue(db: Db, projectId: string, key: string): Promise<void> {
  await db.rows(
    `delete from project_integrations where project_id = $1 and provider = $2 and name = $3`,
    [projectId, CONFIG_PROVIDER, key],
  );
}

/**
 * Write one value into the project credential store under `key`, replacing
 * what was there. Used by a protected reply and by values the platform
 * obtains itself (an OAuth sign-in), never returned by any read.
 */
export async function storeProjectValue(db: Db, projectId: string, key: string, value: string, actorId: string): Promise<void> {
  await db.rows(
    `insert into project_integrations (id, project_id, provider, name, enabled, config)
     values ($1,$2,$3,$4,true,$5::jsonb)
     on conflict (project_id, provider, name)
     do update set enabled = true, config = excluded.config, updated_at = now()`,
    [newId("int"), projectId, CONFIG_PROVIDER, key, JSON.stringify({ value, setBy: actorId, setAt: new Date().toISOString() })],
  );
}

async function writeStoredValue(
  db: Db,
  request: ConfigurationRequestView,
  value: string,
  where: ConfigurationScope,
  actorId: string,
): Promise<void> {
  const at = new Date().toISOString();
  if (where === "account") {
    await db.rows(
      `insert into app_settings (key, value, updated_at) values ($1,$2::jsonb,now())
       on conflict (key) do update set value = excluded.value, updated_at = now()`,
      [accountKey(request.key), JSON.stringify({ value, setBy: actorId, setAt: at })],
    );
    return;
  }
  await storeProjectValue(db, request.projectId, request.key, value, actorId);
}

export interface SaveConfigurationValueInput {
  requestId: string;
  value: string;
  scope: ConfigurationScope;
  actorId: string;
}

/**
 * Write the value into the existing store and keep only presence on the
 * request. Replacing at a different scope removes the old copy so revocation
 * and scope isolation cannot leave a stale value behind.
 */
export async function saveConfigurationValue(
  db: Db,
  input: SaveConfigurationValueInput,
): Promise<ConfigurationResult<{ request: ConfigurationRequestView }>> {
  const row = await db.one<Row>(`select * from configuration_requests where id = $1`, [
    input.requestId,
  ]);
  if (!row) return { ok: false, error: "Unknown configuration request" };
  if (!SCOPES.includes(input.scope)) return { ok: false, error: "Unknown configuration scope" };
  // A blank value is a mistake, not a secret. Reject it before writing.
  if (!input.value.trim()) return { ok: false, error: "Enter a value before saving." };
  if (input.value.length > MAX_CONFIGURATION_VALUE) {
    return { ok: false, error: "That value is too long to store." };
  }

  const request = mapConfigurationRequest(row);
  try {
    if (request.valueScope && request.valueScope !== input.scope) {
      await deleteStoredValue(db, request.projectId, request.key, request.valueScope);
    }
    await writeStoredValue(db, request, input.value, input.scope, input.actorId);
    const updated = await db.one<Row>(
      `update configuration_requests
          set status = 'set', value_scope = $2, set_by = $3, set_at = now(), updated_at = now()
        where id = $1
        returning *`,
      [input.requestId, input.scope, input.actorId],
    );
    if (!updated) return { ok: false, error: "Could not store the value." };
    return { ok: true, request: mapConfigurationRequest(updated) };
  } catch {
    // Never echo the value or a database detail.
    return { ok: false, error: "Could not store the value." };
  }
}

/** Remove the stored value so dependent work reports the request as missing. */
export async function revokeConfigurationValue(
  db: Db,
  requestId: string,
): Promise<ConfigurationResult<{ request: ConfigurationRequestView }>> {
  const row = await db.one<Row>(`select * from configuration_requests where id = $1`, [requestId]);
  if (!row) return { ok: false, error: "Unknown configuration request" };
  const request = mapConfigurationRequest(row);
  try {
    if (request.valueScope) {
      await deleteStoredValue(db, request.projectId, request.key, request.valueScope);
    }
    const updated = await db.one<Row>(
      `update configuration_requests
          set status = 'revoked', value_scope = null, set_by = null, set_at = null, updated_at = now()
        where id = $1
        returning *`,
      [requestId],
    );
    if (!updated) return { ok: false, error: "Could not revoke the value." };
    return { ok: true, request: mapConfigurationRequest(updated) };
  } catch {
    return { ok: false, error: "Could not revoke the value." };
  }
}
