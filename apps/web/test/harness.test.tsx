import assert from "node:assert/strict";
import test from "node:test";
import type { HarnessUsage } from "@autopilot/contracts";
import { harnessLoginCommand, needsSignIn, shellQuote } from "../src/lib/harness";

function usage(overrides: Partial<HarnessUsage> = {}): HarnessUsage {
  return {
    status: "unavailable",
    allowance: "unknown",
    subscription: null,
    plan: null,
    windows: [],
    stale: false,
    detail: null,
    fetchedAt: null,
    ...overrides,
  };
}

test("a login command carries the instance's own config directory", () => {
  assert.equal(harnessLoginCommand("claude", "/Users/me/.claude-work"), "CLAUDE_CONFIG_DIR=/Users/me/.claude-work claude /login");
  assert.equal(harnessLoginCommand("codex", "/Users/me/.codex-work"), "CODEX_HOME=/Users/me/.codex-work codex login");
  assert.equal(harnessLoginCommand("claude", null), "claude /login");
  assert.equal(harnessLoginCommand("opencode", "/Users/me/.config/opencode"), null);
});

test("paths with spaces are quoted for the shell", () => {
  assert.equal(shellQuote("/Users/me/Claude Work"), "'/Users/me/Claude Work'");
  assert.equal(shellQuote("/Users/me/.claude-work"), "/Users/me/.claude-work");
  assert.equal(
    harnessLoginCommand("claude", "/Users/me/Claude Work"),
    "CLAUDE_CONFIG_DIR='/Users/me/Claude Work' claude /login",
  );
});

test("only sign-in failures are treated as actionable login problems", () => {
  assert.equal(needsSignIn(usage({ detail: "No Claude sign-in found — run `claude /login` to enable usage." })), true);
  assert.equal(needsSignIn(usage({ status: "error", detail: "Claude sign-in has expired — run `claude /login`." })), true);
  assert.equal(needsSignIn(usage({ detail: "No usage source for this harness yet." })), false);
  assert.equal(needsSignIn(usage({ status: "ok", detail: "sign-in fine" })), false);
});
