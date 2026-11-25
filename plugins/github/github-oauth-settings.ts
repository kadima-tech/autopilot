/**
 * GitHub OAuth App settings.
 *
 * Kept in its own module so both the device-flow service and the credential
 * refresher can read the same client id / web host without a circular import
 * (`github-oauth.ts` depends on `github.ts` for the REST client).
 */

const DEFAULT_OAUTH_BASE_URL = "https://github.com";
// `workflow` lets runs push changes under `.github/workflows/`; GitHub refuses those pushes without it.
// `read:packages` lets runs install the project's private packages from GitHub Packages (read only).
const DEFAULT_OAUTH_SCOPE = "repo workflow read:packages";

export interface GithubOAuthSettings {
  clientId: string;
  scope: string;
  /** GitHub web host that serves the OAuth endpoints (not api.github.com). */
  baseUrl: string;
}

function text(value: unknown): string {
  return typeof value === "string" ? value.trim() : "";
}

/**
 * The OAuth endpoints live on the web host, while the REST client talks to
 * `api.github.com` (or `<host>/api/v3` on GitHub Enterprise).
 */
export function githubOAuthBaseUrl(apiBaseUrl?: string): string {
  const raw = text(apiBaseUrl) || DEFAULT_OAUTH_BASE_URL;
  const withoutTrailingSlash = raw.replace(/\/+$/, "");
  if (/^https?:\/\/api\.github\.com$/i.test(withoutTrailingSlash)) return DEFAULT_OAUTH_BASE_URL;
  return withoutTrailingSlash.replace(/\/api\/v3$/i, "");
}

function scopeList(value: string): string[] {
  return value.split(/[\s,]+/).map((scope) => scope.trim()).filter(Boolean);
}

/** The scopes the OAuth flow asks GitHub for (`GITHUB_OAUTH_SCOPE` or the default). */
export function requestedGithubOAuthScopes(env: NodeJS.ProcessEnv = process.env): string[] {
  return scopeList(text(env.GITHUB_OAUTH_SCOPE) || DEFAULT_OAUTH_SCOPE);
}

/**
 * Whether a granted scope covers a requested one. GitHub scopes nest: `repo`
 * covers `repo:status` and `public_repo`, `write:packages` covers
 * `read:packages`, `admin:org` covers `write:org` and `read:org`.
 */
function scopeCovers(granted: string, requested: string): boolean {
  if (granted === requested) return true;
  if (granted === "repo") return requested === "public_repo" || requested.startsWith("repo:");
  const [grantedLevel, grantedResource] = granted.split(":");
  const [requestedLevel, requestedResource] = requested.split(":");
  if (!grantedResource || grantedResource !== requestedResource) return false;
  const rank: Record<string, number> = { read: 1, write: 2, admin: 3 };
  return (rank[grantedLevel!] ?? 0) > (rank[requestedLevel!] ?? 0) && (rank[requestedLevel!] ?? 0) > 0;
}

/**
 * Requested scopes a connection was not granted. A connection authorized
 * before Autopilot asked for a scope keeps its old scopes through every token
 * refresh, so only reconnecting adds it. Empty when nothing was recorded (a
 * pasted token), since then the granted scopes are unknown.
 */
export function missingGithubOAuthScopes(
  granted: readonly string[],
  env: NodeJS.ProcessEnv = process.env,
): string[] {
  if (granted.length === 0) return [];
  return requestedGithubOAuthScopes(env).filter(
    (requested) => !granted.some((scope) => scopeCovers(scope, requested)),
  );
}

export function parseGithubOAuthSettings(
  env: NodeJS.ProcessEnv = process.env,
  apiBaseUrl?: string,
): GithubOAuthSettings {
  const clientId = text(env.GITHUB_OAUTH_CLIENT_ID) || text(env.GITHUB_CLIENT_ID);
  if (!clientId) {
    throw new Error(
      "GitHub OAuth is not configured: set GITHUB_OAUTH_CLIENT_ID to the client id of a GitHub OAuth App with device flow enabled.",
    );
  }
  return {
    clientId,
    scope: requestedGithubOAuthScopes(env).join(" "),
    baseUrl: githubOAuthBaseUrl(apiBaseUrl || text(env.GITHUB_OAUTH_BASE_URL)),
  };
}
