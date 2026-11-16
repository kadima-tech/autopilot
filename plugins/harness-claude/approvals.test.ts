import assert from "node:assert/strict";
import test from "node:test";
import type { AdapterContext } from "../../workers/runtime-agent/src/adapters/types";
import { claudeApprovalSettings } from "./approvals";

test("Claude gets the approval hook only when the run has an approval endpoint", () => {
  const ctx = (tools: Partial<NonNullable<AdapterContext["tools"]>> | undefined) => ({ tools }) as AdapterContext;
  assert.equal(claudeApprovalSettings(ctx(undefined)), null);
  assert.equal(claudeApprovalSettings(ctx({})), null);
  const settings = claudeApprovalSettings(ctx({ approvalUrl: "http://127.0.0.1:9/approval" })) as any;
  assert.equal(settings.hooks.PreToolUse[0].hooks[0].command, "autopilot approval hook");
  assert.match("Bash", new RegExp(`^(${settings.hooks.PreToolUse[0].matcher})$`));
  assert.doesNotMatch("Edit", new RegExp(`^(${settings.hooks.PreToolUse[0].matcher})$`));
});
