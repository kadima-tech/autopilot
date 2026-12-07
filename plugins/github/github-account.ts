import type { Db } from "../../apps/plugin-host/src/db";
import { parseJson, publishIntegrationViews } from "../../apps/plugin-host/src/domain/project-integrations";

type Row = Record<string, any>;

/**
 * The install's GitHub account, shared by every project.
 *
 * Authorizing GitHub identifies a person, not a repository: once the device
 * flow has run in one project, another project should be able to list and
 * link repositories without approving a new code. The OAuth credential is
 * therefore stored once per GitHub host in `app_settings` (next to the other
 * account-scoped secrets), while a project's `github` integration row keeps
 * only what is project-specific: the repository and sync settings.
 *
 * Keeping a single copy also matters for expiring GitHub App tokens: refresh
 * tokens rotate on use, so two projects holding copies of one credential would
 * invalidate each other on the first renewal.
 *
 * A project may still carry its own `token` (a manually entered access token,
 * or an OAuth token saved before credentials were shared); that token wins
 * over the account so an explicit per-project choice is never overridden.
 */

export const GITHUB_API_URL = "https://api.github.com";

/** The REST API the forge reads: `AUTOPILOT_GITHUB_API_URL` (a test's stub) or GitHub's. */
export const GITHUB_REST_API = (process.env.AUTOPILOT_GITHUB_API_URL?.trim() || GITHUB_API_URL).replace(/\/+$/, "");

const ACCOUNT_KEY_PREFIX = "integration:github:account:";

/** Config fields that make up the credential rather than the repository settings. */
export const GITHUB_CREDENTIAL_FIELDS = [
  "token",
  "tokenSource",
  "oauthLogin",
  "oauthScopes",
  "oauthConnectedAt",
  "oauthExpiresAt",
  "oauthRefreshToken",
  "oauthRefreshTokenExpiresAt",
] as const;

/**
 * Set on a config only in memory, when the token came from the shared account,
 * so the view can say so. Never persisted.
 */
export const GITHUB_SHARED_CREDENTIAL_MARKER = "sharedCredential";

export type GithubAccountCredential = Record<string, unknown>;

function nonEmpty(value: unknown): string {
  return typeof value === "string" ? value.trim() : "";
}

/** The API host a GitHub config talks to, normalized for comparison. */
export function githubApiBaseUrl(raw: Record<string, unknown>): string {
  return (nonEmpty(raw.apiBaseUrl) || GITHUB_API_URL).replace(/\/+$/, "");
}

/** True when the project row carries a token of its own. */
export function hasOwnGithubToken(raw: Record<string, unknown>): boolean {
  return nonEmpty(raw.token) !== "";
}

/** Only the credential fields of a config. */
function pickCredential(raw: Record<string, unknown>): GithubAccountCredential {
  const out: GithubAccountCredential = {};
  for (const field of GITHUB_CREDENTIAL_FIELDS) {
    if (raw[field] !== undefined) out[field] = raw[field];
  }
  return out;
}

/** A project config with every credential field (and the in-memory marker) removed. */
export function withoutGithubCredential(raw: Record<string, unknown>): Record<string, unknown> {
  const out = { ...raw };
  for (const field of GITHUB_CREDENTIAL_FIELDS) delete out[field];
  delete out[GITHUB_SHARED_CREDENTIAL_MARKER];
  return out;
}

/**
 * The config a project should authenticate with: its own token when it has
 * one, otherwise the shared account's credential (marked as shared).
 */
export function withGithubAccount(
  raw: Record<string, unknown>,
  account: GithubAccountCredential | null,
): Record<string, unknown> {
  if (hasOwnGithubToken(raw) || !account) return raw;
  return { ...raw, ...account, [GITHUB_SHARED_CREDENTIAL_MARKER]: true };
}

function hostOf(apiBaseUrl: string): string {
  return githubApiBaseUrl({ apiBaseUrl });
}

function accountKey(apiBaseUrl: string): string {
  return `${ACCOUNT_KEY_PREFIX}${hostOf(apiBaseUrl)}`;
}

/**
 * Move the newest working OAuth credential saved on a project row (before
 * credentials were shared) to the account, so an existing connection carries
 * over to every project without asking the user to authorize again.
 */
async function adoptProjectCredential(
  db: Db,
  apiBaseUrl: string,
): Promise<GithubAccountCredential | null> {
  const rows = await db.rows<Row>(
    `select id, config, status from project_integrations where provider = 'github'`,
  );
  const candidates = rows
    .map((row) => ({
      id: String(row.id),
      config: parseJson(row.config) as Record<string, unknown>,
      status: parseJson(row.status) as Record<string, unknown>,
    }))
    .filter(
      (row) =>
        hasOwnGithubToken(row.config) &&
        nonEmpty(row.config.oauthConnectedAt) !== "" &&
        row.status.auth !== "needs_reauth" &&
        githubApiBaseUrl(row.config) === apiBaseUrl,
    )
    .sort((a, b) =>
      nonEmpty(b.config.oauthConnectedAt).localeCompare(nonEmpty(a.config.oauthConnectedAt)),
    );
  const source = candidates[0];
  if (!source) return null;
  const credential = pickCredential(source.config);
  await writeAccount(db, apiBaseUrl, credential);
  await db.rows(
    `update project_integrations set config = $2::jsonb, updated_at = now() where id = $1`,
    [source.id, JSON.stringify(withoutGithubCredential(source.config))],
  );
  await publishIntegrationViews(db, { provider: "github" });
  return credential;
}

async function writeAccount(
  db: Db,
  apiBaseUrl: string,
  credential: GithubAccountCredential,
): Promise<void> {
  await db.rows(
    `insert into app_settings (key, value, updated_at)
     values ($1,$2::jsonb,now())
     on conflict (key) do update set value = excluded.value, updated_at = now()`,
    [accountKey(apiBaseUrl), JSON.stringify(pickCredential(credential))],
  );
}

/** The shared credential for a GitHub host, or null when none is connected. */
export async function loadGithubAccount(
  db: Db,
  apiBaseUrl: string = GITHUB_API_URL,
): Promise<GithubAccountCredential | null> {
  const host = hostOf(apiBaseUrl);
  const row = await db.one<Row>(`select value from app_settings where key = $1`, [
    accountKey(host),
  ]);
  if (row) {
    const credential = pickCredential(parseJson(row.value) as Record<string, unknown>);
    return hasOwnGithubToken(credential) ? credential : null;
  }
  return adoptProjectCredential(db, host);
}

/**
 * Store a freshly authorized credential as the account for its host.
 *
 * Projects that authenticate through the account and were waiting for a
 * reconnect are healthy again, so their needs-reauthorization marker is
 * cleared; a project with its own token keeps its own state.
 */
export async function saveGithubAccount(
  db: Db,
  apiBaseUrl: string,
  credential: GithubAccountCredential,
): Promise<void> {
  const host = hostOf(apiBaseUrl);
  await writeAccount(db, host, credential);
  const rows = await db.rows<Row>(
    `select id, config from project_integrations
      where provider = 'github' and status->>'auth' = 'needs_reauth'`,
  );
  const repaired = rows
    .filter((row) => {
      const config = parseJson(row.config) as Record<string, unknown>;
      return !hasOwnGithubToken(config) && githubApiBaseUrl(config) === host;
    })
    .map((row) => String(row.id));
  for (const id of repaired) {
    await db.rows(
      `update project_integrations
          set status = coalesce(status, '{}'::jsonb) ||
                       '{"state":"idle","message":null,"auth":"connected","authMessage":null}'::jsonb,
              updated_at = now()
        where id = $1`,
      [id],
    );
  }
  await publishIntegrationViews(db, { provider: "github" });
}

/** Merge a renewed token into the stored account credential. */
export async function patchGithubAccount(
  db: Db,
  apiBaseUrl: string,
  patch: GithubAccountCredential,
): Promise<void> {
  const host = hostOf(apiBaseUrl);
  const current = (await loadGithubAccount(db, host)) ?? {};
  await writeAccount(db, host, { ...current, ...patch });
  await publishIntegrationViews(db, { provider: "github" });
}
