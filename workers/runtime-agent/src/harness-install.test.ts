import assert from "node:assert/strict";
import test from "node:test";
import { planHarnessInstall } from "./harness-install";

test("a harness with an npm package installs with the npm beside the running Node", () => {
  const plan = planHarnessInstall("codex", "/opt/homebrew/opt/node@24/bin/node");
  assert.equal(plan.ok, true);
  if (!plan.ok) return;
  assert.equal(plan.npm, "/opt/homebrew/opt/node@24/bin/npm");
  assert.deepEqual(plan.args, ["install", "-g", "--no-fund", "--no-audit", "@openai/codex"]);
});

test("a harness without an npm package, or an unknown one, is refused with a reason", () => {
  const grok = planHarnessInstall("grok");
  assert.equal(grok.ok, false);
  if (!grok.ok) assert.match(grok.detail, /can't be installed from here; install it from https?:\/\//);
  const unknown = planHarnessInstall("nope");
  assert.equal(unknown.ok, false);
});
