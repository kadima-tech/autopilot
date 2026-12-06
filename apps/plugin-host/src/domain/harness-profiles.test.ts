import assert from "node:assert/strict";
import test from "node:test";
import { resolveSettings } from "./harness-profiles";

test("settings removed with the platform approval gate are dropped, not rejected", () => {
  const result = resolveSettings("codex", {
    sandbox: "workspace-write",
    approvalPolicy: "on-request",
  });

  assert.equal(result.ok, true);
  if (!result.ok) return;
  assert.equal(result.settings.sandbox, "workspace-write");
  assert.equal("approvalPolicy" in result.settings, false);
});

test("a genuinely unknown setting is still rejected", () => {
  const result = resolveSettings("codex", { sandbox: "workspace-write", sandbx: "typo" });
  assert.equal(result.ok, false);
});

test("a removed interactive permission preset falls back to the non-interactive default", () => {
  const result = resolveSettings("claude", { permissionMode: "manual" });
  assert.equal(result.ok, true);
  if (!result.ok) return;
  assert.equal(result.settings.permissionMode, "acceptEdits");
});
