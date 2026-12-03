import assert from "node:assert/strict";
import { test } from "node:test";
import { BUG_REPORT_MARKER } from "./bug-report";
import {
  DiscoveryRecordSchema,
  checkDiscoveryRecord,
  discoveryRequest,
  discoveryWaiting,
  recordedDiscovery,
  discoveryChoice,
  discoveryChoiceProblem,
  discoveryOptionText,
  discoveryOptionsProblem,
  userConstraints,
  withUserConstraints,
  type DiscoveryOption,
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

test("the user's constraints ride in the brief verbatim, once, and read back the same", () => {
  const said = ["No database operations by hand", "Keep  the\nAPI stable"];
  const brief = withUserConstraints("Unblock deploys.", said);
  assert.match(brief, /^Unblock deploys\.\n\n## Constraints you stated\n/);
  assert.deepEqual(userConstraints(brief), ["No database operations by hand", "Keep the API stable"]);
  // A re-delegation replaces the section rather than adding a second one, and keeps what follows it.
  const again = withUserConstraints(`${brief}\n\n## Notes\n\nMore.`, ["Only one"]);
  assert.equal(again.match(/## Constraints you stated/g)?.length, 1);
  assert.match(again, /## Notes\n\nMore\.\n\n## Constraints you stated/);
  assert.deepEqual(userConstraints(again), ["Only one"]);
  assert.equal(withUserConstraints("Unblock deploys.", []), "Unblock deploys.");
  assert.deepEqual(userConstraints("No section here"), []);
});

const option = (over: Partial<DiscoveryOption> = {}): DiscoveryOption => ({
  title: "No-op migration plus a runbook",
  changes: "Marks the migration applied.",
  manualSteps: [],
  repositories: [],
  size: "small",
  risk: "",
  violates: [],
  ...over,
});

test("an option says what is left by hand either way, its repositories, and the constraint it breaks", () => {
  const manual = discoveryOptionText(option({ manualSteps: ["Run migrate resolve on dev"], violates: ["No database operations by hand"] }), 0);
  assert.match(manual, /^1\. No-op migration plus a runbook \(Small\)/);
  assert.match(manual, /You would still do by hand: Run migrate resolve on dev/);
  assert.match(manual, /Repositories: this repository only/);
  assert.match(manual, /Breaks your constraint: "No database operations by hand"/);
  const clean = discoveryOptionText(option({ repositories: ["iam-service", "migration-runner"] }), 1);
  assert.match(clean, /No manual steps/);
  assert.match(clean, /Repositories: iam-service, migration-runner/);
  assert.doesNotMatch(clean, /Breaks/);
});

test("options need two approaches and quote only constraints the user stated", () => {
  const parsed = (violates: string[]) => DiscoveryRecordSchema.parse({ recommendation: "options", options: [{ ...option(), violates }, option()] }).options;
  assert.match(discoveryOptionsProblem(parsed([]).slice(0, 1), []) ?? "", /at least two/);
  assert.equal(discoveryOptionsProblem(parsed(["No database operations by hand"]), ["No database operations by hand"]), null);
  assert.match(discoveryOptionsProblem(parsed(["No downtime"]), ["No database operations by hand"]) ?? "", /not one of the user's constraints/);
  assert.match(discoveryOptionsProblem(parsed(["No downtime"]), []) ?? "", /states no constraints/);
  assert.equal(DiscoveryRecordSchema.safeParse({ recommendation: "options", options: [{ ...option(), size: "huge" }] }).success, false);
});

test("a choice names one of the options or is the user's own approach in words", () => {
  const options = [option(), option({ title: "Resolve mode" })];
  assert.equal(discoveryChoiceProblem(options, 2, null), null);
  assert.match(discoveryChoiceProblem(options, 3, null) ?? "", /no option 3/);
  assert.match(discoveryChoiceProblem(options, null, "  ") ?? "", /write your own/);
  assert.equal(discoveryChoiceProblem(options, null, "Do it in the deploy job"), null);
  assert.deepEqual(discoveryChoice(options, 2, "", "u", "t"), { option: 2, title: "Resolve mode", text: "", decidedBy: "u", decidedAt: "t" });
  assert.equal(discoveryChoice(options, null, "Mine", "u", "t").title, "Your own approach");
});

test("a block must follow an access request, and a recorded one asks for the access and waits", () => {
  const context = { constraints: [], asked: [], bug: false, canAsk: true };
  const refused = checkDiscoveryRecord({ recommendation: "blocked", missingAccess: "Logs" }, context);
  assert.match(refused.ok ? "" : refused.error, /You have not asked for this access/);
  const asked = { ...context, asked: ["Autopilot control plane · asked the user"] };
  const checked = checkDiscoveryRecord({ recommendation: "blocked", missingAccess: "Logs" }, asked);
  assert.ok(checked.ok);
  const discovery = recordedDiscovery(checked.input, asked, "ws_1", "t");
  assert.equal(discovery.recommendation, null);
  assert.equal(discoveryRequest("ptask_1", discovery)?.action, "discovery_access");
  assert.match(discoveryWaiting("discovery_access", "apv_1"), /autopilot discovery wait apv_1/);
});
