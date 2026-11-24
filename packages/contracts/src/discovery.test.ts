import assert from "node:assert/strict";
import { test } from "node:test";
import { BUG_REPORT_MARKER } from "./bug-report";
import {
  DiscoveryRecordSchema,
  recordedReproduction,
  reproductionAfterProblem,
  reproductionHandoff,
  reproductionProblem,
  ticketIsBug,
} from "./discovery";

test("a ticket is a bug when its tracker labels say so or it was filed from the app", () => {
  for (const labels of [["bug"], ["Bug"], ["type: bug"], ["kind/bug"], [{ name: "regression" }], ["defect", "ui"]]) {
    assert.equal(ticketIsBug({ labels }), true, JSON.stringify(labels));
  }
  for (const labels of [[], ["enhancement"], ["debugger"], [{ name: "bugfix-later" }], null]) {
    assert.equal(ticketIsBug({ labels }), false, JSON.stringify(labels));
  }
  assert.equal(ticketIsBug({ objective: `${BUG_REPORT_MARKER}\n\nCapture fails` }), true);
  assert.equal(ticketIsBug({ objective: "Add a capture button" }), false);
});

test("a bug needs a reproduction unless discovery is blocked on the access to reproduce it", () => {
  const reproduction = { how: "test" as const, command: "pnpm test capture", observed: "1 failing" };
  assert.match(reproductionProblem({ recommendation: "proceed" }, true) ?? "", /reproduce the failure/);
  assert.match(reproductionProblem({ recommendation: "split" }, true) ?? "", /blocked/);
  assert.equal(reproductionProblem({ recommendation: "blocked" }, true), null);
  assert.equal(reproductionProblem({ recommendation: "proceed", reproduction }, true), null);
  assert.equal(reproductionProblem({ recommendation: "proceed" }, false), null);
  // The schema refuses a reproduction without what was run or what it showed.
  assert.equal(DiscoveryRecordSchema.safeParse({ recommendation: "proceed", reproduction: { how: "test", command: "x" } }).success, false);
  assert.equal(DiscoveryRecordSchema.safeParse({ recommendation: "proceed", reproduction: { ...reproduction, how: "guess" } }).success, false);
});

test("the hand-off proves the same reproduction with output that differs from the failure", () => {
  const recorded = recordedReproduction({ how: "tool", command: "autopilot tool capture '{}'", observed: "error: no checkout" });
  assert.equal(recorded.target, null);
  assert.match(reproductionAfterProblem(recorded, "") ?? "", /--reproduced/);
  assert.match(reproductionAfterProblem(recorded, " error: no checkout\n") ?? "", /same as when it failed/);
  assert.equal(reproductionAfterProblem(recorded, "captured 1 frame"), null);
});

test("the hand-off section keeps output that contains code fences inside its fence", () => {
  const recorded = recordedReproduction({ how: "investigate", target: "MyApp", command: "cat out.md", observed: "```\nboom\n```" });
  const section = reproductionHandoff(recorded, "fine");
  assert.match(section, /^## Reproduction\n\nReproduced with an investigate run on MyApp:/);
  assert.ok(section.includes("````\n```\nboom\n```\n````"), section);
  assert.ok(section.includes("**After the change**\n\n```\nfine\n```"), section);
});
