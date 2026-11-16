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

const TOKEN_VAR = "AUTOPILOT_GITHUB_TOKEN";
const GITHUB_HTTPS = "https://github.com/";
const GITHUB_SSH_PREFIXES = ["git@github.com:", "ssh://git@github.com/"];

/** True for an HTTPS or SSH github.com remote. */
export function isGithubRemote(remoteUrl: string | null | undefined): boolean {
  const url = (remoteUrl ?? "").trim().toLowerCase();
  return url.startsWith(GITHUB_HTTPS) || GITHUB_SSH_PREFIXES.some((prefix) => url.startsWith(prefix));
}

/**
 * Environment that makes git authenticate to github.com with `token`.
 *
 * An empty helper first clears inherited helpers for github.com (a keychain
 * holding another account would otherwise answer first), then a helper reads
 * the token from the environment at call time. Entries are appended after any
 * `GIT_CONFIG_*` entries the caller already set.
 */
export function githubGitEnv(token: string, base: NodeJS.ProcessEnv = process.env): NodeJS.ProcessEnv {
  const start = Number.parseInt(base.GIT_CONFIG_COUNT ?? "0", 10) || 0;
  const entries: Array<[string, string]> = [
    ["credential.https://github.com.helper", ""],
    [
      "credential.https://github.com.helper",
      `!f() { test "$1" = get && echo username=x-access-token && echo "password=$${TOKEN_VAR}"; }; f`,
    ],
    ...GITHUB_SSH_PREFIXES.map((prefix): [string, string] => [`url.${GITHUB_HTTPS}.insteadOf`, prefix]),
  ];
  const env: NodeJS.ProcessEnv = { [TOKEN_VAR]: token, GIT_CONFIG_COUNT: String(start + entries.length) };
  entries.forEach(([key, value], index) => {
    env[`GIT_CONFIG_KEY_${start + index}`] = key;
    env[`GIT_CONFIG_VALUE_${start + index}`] = value;
  });
  return env;
}
