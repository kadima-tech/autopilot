import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import path from "node:path";
import test from "node:test";
import { GITHUB_PACKAGES_AUTH_VAR, githubGitEnv, isGithubRemote } from "./forge-git-auth";
import { github } from "./forge";

/** Run git with an isolated global config, the way the API would with `extra`. */
function gitWith(extra: NodeJS.ProcessEnv, args: string[], input?: string): string {
  const home = mkdtempSync(path.join(tmpdir(), "forge-git-auth-"));
  try {
    // A pre-existing helper stands in for a developer's keychain with another account.
    writeFileSync(
      path.join(home, ".gitconfig"),
      '[credential "https://github.com"]\n\thelper = "!f() { echo username=someone-else; echo password=keychain-token; }; f"\n',
    );
    return execFileSync("git", args, {
      input,
      encoding: "utf8",
      env: { PATH: process.env.PATH, HOME: home, GIT_CONFIG_NOSYSTEM: "1", GIT_TERMINAL_PROMPT: "0", ...extra },
    });
  } finally {
    rmSync(home, { recursive: true, force: true });
  }
}

test("GitHub remotes are recognised in HTTPS and SSH form, other hosts are not", () => {
  assert.equal(isGithubRemote("https://github.com/kadima-tech/autopilot.git"), true);
  assert.equal(isGithubRemote("git@github.com:kadima-tech/autopilot.git"), true);
  assert.equal(isGithubRemote("ssh://git@github.com/kadima-tech/autopilot.git"), true);
  assert.equal(isGithubRemote("https://gitlab.com/a/b.git"), false);
  assert.equal(isGithubRemote("/data/seed/notes-api"), false);
  assert.equal(isGithubRemote(null), false);
});

test("git authenticates to GitHub with the resolved token, not an inherited helper", () => {
  const out = gitWith(githubGitEnv("gho_resolved", {}), ["credential", "fill"], "protocol=https\nhost=github.com\n\n");
  assert.match(out, /^username=x-access-token$/m);
  assert.match(out, /^password=gho_resolved$/m);
  assert.doesNotMatch(out, /keychain-token/);
});

test("GitHub SSH remotes are rewritten to HTTPS so a container without an SSH key can reach them", () => {
  const env = githubGitEnv("gho_resolved", {});
  for (const remote of ["git@github.com:kadima-tech/autopilot.git", "ssh://git@github.com/kadima-tech/autopilot.git"]) {
    const out = gitWith(env, ["ls-remote", "--get-url", remote]).trim();
    assert.equal(out, "https://github.com/kadima-tech/autopilot.git");
  }
});

test("existing GIT_CONFIG_* entries are kept and the new ones are appended after them", () => {
  const env = githubGitEnv("gho_resolved", { GIT_CONFIG_COUNT: "1" });
  assert.equal(env.GIT_CONFIG_KEY_0, undefined);
  assert.equal(env.GIT_CONFIG_KEY_1, "credential.https://github.com.helper");
  assert.equal(env.GIT_CONFIG_COUNT, String(1 + 4));
  assert.equal(env.AUTOPILOT_GITHUB_TOKEN, "gho_resolved");
  assert.equal(env.GH_TOKEN, "gho_resolved", "gh uses the same token, not the machine's own login");
  assert.deepEqual(
    [...new Set(Object.entries(env).filter(([key]) => !key.startsWith("GIT_CONFIG_")).map(([, value]) => value))],
    ["gho_resolved"],
    "no credential beyond the one token",
  );
  assert.doesNotMatch(JSON.stringify(Object.entries(env).filter(([key]) => key.startsWith("GIT_CONFIG_"))), /gho_resolved/, "the token is never part of the config values");
});

test("npm authenticates to GitHub Packages with the run's token, and to no other registry", () => {
  const env = githubGitEnv("gho_resolved", {});
  assert.equal(env[GITHUB_PACKAGES_AUTH_VAR], "gho_resolved");
  const home = mkdtempSync(path.join(tmpdir(), "forge-npm-auth-"));
  try {
    writeFileSync(path.join(home, ".npmrc"), "");
    // `npm config ls` prints every registry token it would send; the value itself is hidden.
    const listed = execFileSync("npm", ["config", "ls"], {
      cwd: home,
      encoding: "utf8",
      env: { PATH: process.env.PATH, HOME: home, npm_config_userconfig: path.join(home, ".npmrc"), ...env },
    });
    assert.match(listed, /^\/\/npm\.pkg\.github\.com\/:_authToken = \(protected\)$/m);
    assert.doesNotMatch(listed, /registry\.npmjs\.org\/:_authToken/);
    assert.doesNotMatch(listed, /gho_resolved/);
  } finally {
    rmSync(home, { recursive: true, force: true });
  }
});

test("without an environment token the provider uses the app's GitHub connection, for REST and git alike", async (t) => {
  const saved = { GITHUB_TOKEN: process.env.GITHUB_TOKEN, GH_TOKEN: process.env.GH_TOKEN, PATH: process.env.PATH };
  const realFetch = globalThis.fetch;
  t.after(() => {
    Object.assign(process.env, saved);
    for (const [key, value] of Object.entries(saved)) if (value === undefined) delete process.env[key];
    globalThis.fetch = realFetch;
    github.useAccountCredential(null);
  });
  delete process.env.GITHUB_TOKEN;
  delete process.env.GH_TOKEN;
  process.env.PATH = "/nonexistent"; // no `gh` CLI to fall back to
  globalThis.fetch = (async (_url: string, init?: { headers?: Record<string, string> }) => {
    const ok = init?.headers?.authorization === "Bearer gho_from_app";
    return new Response(JSON.stringify(ok ? { login: "sjaakiejj" } : {}), { status: ok ? 200 : 401 });
  }) as typeof fetch;

  let lookups = 0;
  github.useAccountCredential(async () => {
    lookups += 1;
    return "gho_from_app";
  });
  const [first, second] = await Promise.all([github.token(), github.token()]);
  assert.equal(first, "gho_from_app");
  assert.equal(second, "gho_from_app");
  assert.equal(lookups, 1, "concurrent callers share one lookup, so a refresh token is used once");
  assert.equal((await github.detect()).account, "sjaakiejj");
  assert.equal((await github.gitEnv("git@github.com:kadima-tech/autopilot.git")).AUTOPILOT_GITHUB_TOKEN, "gho_from_app");
  assert.deepEqual(await github.gitEnv("https://gitlab.com/a/b.git"), {});

  github.useAccountCredential(async () => {
    throw new Error("needs reauthorization");
  });
  assert.equal(await github.token(), null, "a connection that needs reauthorization is not used");
  assert.match((await github.detect()).detail ?? "", /connect GitHub in Settings/);
});
