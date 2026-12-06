import assert from "node:assert/strict";
import test from "node:test";
import { HARNESS_DEFINITIONS, setHarnessDefinitions } from "@autopilot/contracts";
import { offeredCapabilities } from "./runtime-capabilities";

test("a worker's report is cut down to the harnesses in effect, and comes back when one returns", (t) => {
  const all = [...HARNESS_DEFINITIONS];
  t.after(() => setHarnessDefinitions(all));
  const report = JSON.stringify({
    adapters: ["scripted", "claude", "codex", "mystery"],
    harnesses: [{ id: "claude" }, { id: "codex" }, { id: "mystery" }],
    instances: [{ id: "a", harnessId: "codex" }],
    configCandidates: [{ harnessId: "codex", path: "/x" }],
    sandbox: { available: true },
  });

  setHarnessDefinitions(all.filter((definition) => definition.id !== "codex"));
  const without = offeredCapabilities(report);
  assert.deepEqual(without.adapters, ["scripted", "claude"]);
  assert.deepEqual(without.harnesses, [{ id: "claude" }]);
  assert.deepEqual(without.instances, []);
  assert.deepEqual(without.configCandidates, []);
  assert.deepEqual(without.sandbox, { available: true });

  setHarnessDefinitions(all);
  assert.deepEqual(offeredCapabilities(report).adapters, ["scripted", "claude", "codex"]);
  assert.deepEqual(offeredCapabilities(null), {});
});
