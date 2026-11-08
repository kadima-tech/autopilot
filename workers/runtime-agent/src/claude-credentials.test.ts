import assert from "node:assert/strict";
import path from "node:path";
import test from "node:test";
import { claudeAppStateFile, claudeDefaultConfigDir, claudeKeychainService } from "./claude-credentials";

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
