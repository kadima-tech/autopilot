import assert from "node:assert/strict";
import test from "node:test";
import type { DetectedHarness, RuntimeView } from "@autopilot/contracts";
import { runtimeHarnessSummaries } from "./vault-settings";

function harness(id: string, name: string, signedIn?: boolean): DetectedHarness {
  return {
    id,
    name,
    installed: true,
    status: "ready",
    path: `/bin/${id}`,
    others: [],
    version: "1.0.0",
    adapter: id,
    detail: "v1.0.0",
    homepage: "",
    checkedAt: "2026-12-01T00:00:00.000Z",
    ...(signedIn === undefined ? {} : { signedIn }),
  };
}

const runtime = (harnesses: DetectedHarness[]) => ({ id: "rt_1", capabilities: { harnesses } }) as unknown as RuntimeView;

test("an installed harness with no sign-in here and no account needs a sign-in, not an install", () => {
  const summary = runtimeHarnessSummaries([runtime([harness("claude", "Claude Code"), harness("grok", "Grok Build", false)])], new Set())["rt_1"]!;
  assert.deepEqual(summary.ready, ["Claude Code"], "a harness that cannot tell stays ready");
  assert.deepEqual(summary.signIn, [{ harnessId: "grok", name: "Grok Build" }]);
  assert.ok(!summary.installable.some((item) => item.harnessId === "grok"));
});

test("an account covers every runtime, and a signed-in CLI is ready", () => {
  const withAccount = runtimeHarnessSummaries([runtime([harness("grok", "Grok Build", false)])], new Set(["grok"]))["rt_1"]!;
  assert.deepEqual(withAccount.ready, ["Grok Build"]);
  assert.deepEqual(withAccount.signIn, []);
  const signedIn = runtimeHarnessSummaries([runtime([harness("grok", "Grok Build", true)])], new Set())["rt_1"]!;
  assert.deepEqual(signedIn.ready, ["Grok Build"]);
});

test("a harness with the vendor's installer script is installable where it is missing", () => {
  const summary = runtimeHarnessSummaries([runtime([harness("claude", "Claude Code")])], new Set())["rt_1"]!;
  assert.ok(summary.installable.some((item) => item.harnessId === "grok"), "Grok installs with x.ai's script");
});
