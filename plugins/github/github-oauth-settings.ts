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
    scope: text(env.GITHUB_OAUTH_SCOPE) || DEFAULT_OAUTH_SCOPE,
    baseUrl: githubOAuthBaseUrl(apiBaseUrl || text(env.GITHUB_OAUTH_BASE_URL)),
  };
}
