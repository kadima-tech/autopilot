import assert from "node:assert/strict";
import test from "node:test";
import {
  installOpenShell,
  openshellPlatformSupport,
  sanitizeInstallEnv,
} from "./openshell-install";

test("the platforms OpenShell publishes for are accepted", () => {
  assert.equal(openshellPlatformSupport("darwin", "arm64").ok, true);
  assert.equal(openshellPlatformSupport("linux", "x64").ok, true);
  assert.equal(openshellPlatformSupport("linux", "arm64").ok, true);
});

test("unsupported hosts explain why instead of failing halfway", () => {
  const intelMac = openshellPlatformSupport("darwin", "x64");
  assert.equal(intelMac.ok, false);
  assert.match(intelMac.detail, /Intel macOS/i);

  const windows = openshellPlatformSupport("win32", "x64");
  assert.equal(windows.ok, false);
  assert.match(windows.detail, /Linux or Apple Silicon/i);
});

test("the installer environment keeps toolchain settings and drops credentials", () => {
  const env = sanitizeInstallEnv({
    PATH: "/usr/bin",
    HOME: "/Users/agent",
    LANG: "en_US.UTF-8",
    OPENSHELL_VERSION: "v0.1.7",
    HTTPS_PROXY: "http://proxy.internal:3128",
    ANTHROPIC_API_KEY: "must-not-reach-installer",
    GITHUB_TOKEN: "must-not-reach-installer",
    AWS_SECRET_ACCESS_KEY: "must-not-reach-installer",
  });

  assert.equal(env.PATH?.startsWith("/opt/homebrew/bin"), true);
  assert.equal(env.PATH?.includes("/usr/bin"), true);
  assert.equal(env.HOME, "/Users/agent");
  assert.equal(env.OPENSHELL_VERSION, "v0.1.7");
  assert.equal(env.HTTPS_PROXY, "http://proxy.internal:3128");
  assert.equal(env.CI, "1");
  assert.equal(env.NO_COLOR, "1");
  assert.equal(env.GIT_TERMINAL_PROMPT, "0");
  assert.equal(env.ANTHROPIC_API_KEY, undefined);
  assert.equal(env.GITHUB_TOKEN, undefined);
  assert.equal(env.AWS_SECRET_ACCESS_KEY, undefined);
});

test("an unsupported host is rejected before anything is downloaded", async () => {
  let downloads = 0;
  const result = await installOpenShell({
    platform: "darwin",
    arch: "x64",
    download: async () => {
      downloads += 1;
      return "#!/bin/sh\n";
    },
  });

  assert.equal(result.ok, false);
  assert.equal(downloads, 0);
});
