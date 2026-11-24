import assert from "node:assert/strict";
import test from "node:test";
import { INVESTIGATION_STATE_LABELS, investigationIsOpen, investigationMessage, repeatReportOf } from "./repeat-report";

test("a bug report's earlier attempts are read by number; their pull requests are not", () => {
  const body = [
    "### Description",
    "Still broken. See #12 for context.",
    "",
    "### Earlier attempts",
    "",
    "This symptom was reported before and still fails after these attempts.",
    "",
    "- [#573](https://x/573) Capture fails (closed)",
    "  - Pull requests: [#580](https://x/580) Fix (merged)",
    "- #583",
    "- [#573](https://x/573) again",
    "",
    "### Where it happened",
    "- [#999](https://x/999) not an attempt",
  ].join("\n");
  assert.deepEqual(repeatReportOf(body), { earlierIssues: [573, 583], symptom: null });
});

test("a symptom key alone is reported; text with neither is not a repeat report", () => {
  assert.deepEqual(repeatReportOf("| **Symptom** | `sym_0123456789ab` |"), { earlierIssues: [], symptom: "sym_0123456789ab" });
  assert.equal(repeatReportOf("Add dark mode. Fixes #12."), null);
  assert.equal(repeatReportOf(null), null);
});

test("the note reads the same on the ticket, in the run and in the next brief", () => {
  const recorded = {
    status: "recorded" as const,
    earlier: ["#573 Capture fails"],
    whyEarlierFixesDidNotHold: "The caller had no workstream.",
    evidence: ["no checkout recorded"],
    missingAccess: null,
    workstreamId: "ws_1",
    updatedAt: "",
    label: INVESTIGATION_STATE_LABELS.recorded,
    open: false,
  };
  assert.equal(
    investigationMessage(recorded),
    [
      "Investigation · Investigated · Earlier fixes explained",
      "Earlier attempts: #573 Capture fails",
      "Why the earlier fixes didn't hold: The caller had no workstream.",
      "Evidence: no checkout recorded",
    ].join("\n"),
  );
  assert.equal(investigationIsOpen(recorded), false);
  assert.equal(investigationIsOpen({ status: "investigating" }), true);
  assert.equal(investigationIsOpen(null), false);
});
