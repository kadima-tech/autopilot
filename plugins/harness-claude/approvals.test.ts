import assert from "node:assert/strict";
import test from "node:test";
import type { AdapterContext } from "../../workers/runtime-agent/src/adapters/types";
import { claudeRunSettings } from "./approvals";

const ctx = (tools: Partial<NonNullable<AdapterContext["tools"]>> | undefined) => ({ tools }) as AdapterContext;

test("Claude gets the approval hook only when the run has an approval endpoint", () => {
  assert.deepEqual(claudeRunSettings(ctx(undefined)), { sandbox: { enabled: false } });
  assert.equal((claudeRunSettings(ctx({})) as any).hooks, undefined);
  const settings = claudeRunSettings(ctx({ approvalUrl: "http://127.0.0.1:9/approval" })) as any;
  assert.equal(settings.hooks.PreToolUse[0].hooks[0].command, "autopilot approval hook");
  assert.match("Bash", new RegExp(`^(${settings.hooks.PreToolUse[0].matcher})$`));
  assert.doesNotMatch("Edit", new RegExp(`^(${settings.hooks.PreToolUse[0].matcher})$`));
});

test("a turn without an approval endpoint may still run Autopilot's own command", () => {
  // A PM turn has tools and no approval endpoint; headless Claude refused `autopilot planning …` there.
  for (const tools of [{}, { approvalUrl: "http://127.0.0.1:9/approval" }]) {
    assert.deepEqual((claudeRunSettings(ctx(tools)) as any).permissions.allow, ["Bash(autopilot:*)"]);
  }
});
