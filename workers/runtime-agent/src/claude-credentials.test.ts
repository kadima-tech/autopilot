import assert from "node:assert/strict";
import path from "node:path";
import test from "node:test";
import {
  claudeAmbientConfigDir,
  claudeAppStateFile,
  claudeConfigDir,
  claudeDefaultConfigDir,
  claudeKeychainService,
  claudeRunConfigEnv,
  pickClaudeCredentialBlob,
} from "./claude-credentials";

test("the default Claude config directory uses the bare keychain service", () => {
  assert.equal(claudeKeychainService(claudeDefaultConfigDir()), "Claude Code-credentials");
});

test("a variant config directory derives the per-directory keychain suffix", () => {
  // Fixture from Claude Code's own storage: sha256(configDir)[:8].
  assert.equal(
    claudeKeychainService("/Users/matthewdnye/.ccs/instances/iveg50"),
    "Claude Code-credentials-faf0d083",
  );
});

test("trailing separators do not change which keychain item a directory maps to", () => {
  assert.equal(
    claudeKeychainService("/Users/matthewdnye/.ccs/instances/iveg50/"),
    claudeKeychainService("/Users/matthewdnye/.ccs/instances/iveg50"),
  );
});

test("Claude's app state sits beside the default dir but inside a custom one", () => {
  const defaultDir = claudeDefaultConfigDir();
  assert.equal(claudeAppStateFile(defaultDir), `${defaultDir}.json`);
  assert.equal(claudeAppStateFile("/Users/me/.claude-work"), path.join("/Users/me/.claude-work", ".claude.json"));
});

test("a keychain item holding only MCP tokens does not shadow the Claude login", () => {
  const mcpOnly = JSON.stringify({ mcpOAuth: { "amplitude|x": {} } });
  const login = JSON.stringify({ claudeAiOauth: { accessToken: "a", refreshToken: "r" } });
  assert.equal(pickClaudeCredentialBlob([mcpOnly, login]), login);
  assert.equal(pickClaudeCredentialBlob([null, mcpOnly]), mcpOnly);
  assert.equal(pickClaudeCredentialBlob([null, null]), null);
});

test("a blanked login counts as signed out", () => {
  const blanked = JSON.stringify({ claudeAiOauth: { accessToken: "", refreshToken: "" } });
  const mcpOnly = JSON.stringify({ mcpOAuth: {} });
  assert.equal(pickClaudeCredentialBlob([blanked, mcpOnly]), blanked);
});


test("a profile imported from a single .claude.json resolves to its config directory", () => {
  assert.equal(claudeConfigDir(`${claudeDefaultConfigDir()}.json`), claudeDefaultConfigDir());
  assert.equal(claudeConfigDir("/Users/me/.claude-work/.claude.json"), "/Users/me/.claude-work");
  assert.equal(claudeConfigDir("/Users/me/.claude-work"), "/Users/me/.claude-work");
});


function withClaudeEnv(
  values: { config?: string; secure?: string },
  run: () => void,
): void {
  const previous = {
    config: process.env.CLAUDE_CONFIG_DIR,
    secure: process.env.CLAUDE_SECURESTORAGE_CONFIG_DIR,
  };
  try {
    setOrDelete("CLAUDE_CONFIG_DIR", values.config);
    setOrDelete("CLAUDE_SECURESTORAGE_CONFIG_DIR", values.secure);
    run();
  } finally {
    setOrDelete("CLAUDE_CONFIG_DIR", previous.config);
    setOrDelete("CLAUDE_SECURESTORAGE_CONFIG_DIR", previous.secure);
  }
}

function setOrDelete(key: string, value: string | undefined): void {
  if (value === undefined) delete process.env[key];
  else process.env[key] = value;
}

test("the secure-storage override wins over CLAUDE_CONFIG_DIR", () => {
  withClaudeEnv({ config: "/Users/me/.claude-work", secure: "/Users/me/.claude-personal" }, () => {
    assert.equal(claudeAmbientConfigDir(), "/Users/me/.claude-personal");
  });
});

test("an empty secure-storage override pins the default credential store", () => {
  withClaudeEnv({ config: "/Users/me/.claude-work", secure: "" }, () => {
    assert.equal(claudeAmbientConfigDir(), claudeDefaultConfigDir());
  });
});


test("a run's config snapshot and its credential store are separate", () => {
  assert.deepEqual(claudeRunConfigEnv("/run/snapshot/.claude", "/Users/me/.claude-work"), {
    CLAUDE_CONFIG_DIR: "/run/snapshot/.claude",
    CLAUDE_SECURESTORAGE_CONFIG_DIR: "/Users/me/.claude-work",
  });
});

test("the default credential store is pinned with an empty override", () => {
  assert.equal(
    claudeRunConfigEnv("/run/snapshot/.claude", claudeDefaultConfigDir())
      .CLAUDE_SECURESTORAGE_CONFIG_DIR,
    "",
  );
});
