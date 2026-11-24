/**
 * Credentials for git's own network operations (clone, fetch, push) against a
 * forge.
 *
 * The REST calls (pull requests, issues) and git transport must use the same
 * credential, or an install can open a pull request for a branch it was never
 * able to push. The GitHub provider resolves the token (`github.gitEnv`): the
 * environment, the GitHub connection made in the app, or the `gh` CLI.
 *
 * Everything is passed per command through `GIT_CONFIG_*` variables, so the
 * token is never written to a config file and a developer's global git setup
 * is left alone. A container has no SSH key, so GitHub SSH remotes are
 * rewritten to HTTPS whenever a token is available.
 */

import { gitConfigEnv, type GitConfigEntry } from "@autopilot/contracts";

const TOKEN_VAR = "AUTOPILOT_GITHUB_TOKEN";
/**
 * npm and pnpm read a registry's token from `npm_config_//<host>/:_authToken`,
 * so private GitHub Packages install with the connection's token. The key
 * names the host: the token is sent to GitHub Packages and nowhere else.
 */
export const GITHUB_PACKAGES_AUTH_VAR = "npm_config_//npm.pkg.github.com/:_authToken";
const GITHUB_HTTPS = "https://github.com/";
const GITHUB_SSH_PREFIXES = ["git@github.com:", "ssh://git@github.com/"];

/** True for an HTTPS or SSH github.com remote. */
export function isGithubRemote(remoteUrl: string | null | undefined): boolean {
  const url = (remoteUrl ?? "").trim().toLowerCase();
  return url.startsWith(GITHUB_HTTPS) || GITHUB_SSH_PREFIXES.some((prefix) => url.startsWith(prefix));
}

/**
 * Environment that makes git, and `gh`, authenticate to github.com with `token`.
 *
 * `GH_TOKEN` carries the same token as the helper's variable, so a run's `gh`
 * calls act as the project's GitHub connection rather than whatever account
 * the machine's `gh` is logged in to; the run receives no new credential.
 * The same token also authenticates package installs from GitHub Packages
 * (`GITHUB_PACKAGES_AUTH_VAR`), which needs the `read:packages` scope.
 *
 * An empty helper first clears inherited helpers for github.com (a keychain
 * holding another account would otherwise answer first), then a helper reads
 * the token from the environment at call time. Entries are appended after any
 * `GIT_CONFIG_*` entries the caller already set.
 */
export function githubGitEnv(token: string, base: NodeJS.ProcessEnv = process.env): NodeJS.ProcessEnv {
  const entries: GitConfigEntry[] = [
    ["credential.https://github.com.helper", ""],
    [
      "credential.https://github.com.helper",
      `!f() { test "$1" = get && echo username=x-access-token && echo "password=$${TOKEN_VAR}"; }; f`,
    ],
    ...GITHUB_SSH_PREFIXES.map((prefix): GitConfigEntry => [`url.${GITHUB_HTTPS}.insteadOf`, prefix]),
  ];
  return { [TOKEN_VAR]: token, GH_TOKEN: token, [GITHUB_PACKAGES_AUTH_VAR]: token, ...gitConfigEnv(entries, base) };
}
