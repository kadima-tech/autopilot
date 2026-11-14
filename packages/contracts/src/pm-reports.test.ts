import assert from "node:assert/strict";
import test from "node:test";
import { chatEntriesFromPlanning } from "./chat";
import {
  PM_HANDLED_OPERATIONS,
  PM_REPORT_RULES,
  PmReportSchema,
  applyEscalationBoundary,
  pmMayHandle,
  pmReportDedupeKey,
  pmReportForEvent,
  type PmReportSource,
} from "./pm-reports";
import { composePrompt } from "./prompt-parts";
import { visualEvidenceFor } from "./visual-evidence";

const subject = { workstreamId: "ws1", workstreamTitle: "Checkout flow", projectTaskId: "t1" };
const at = "2026-11-13T10:00:00.000Z";
const source = (type: string, payload: Record<string, unknown>, seq = 7): PmReportSource => ({
  seq,
  type,
  payload,
  createdAt: at,
});

test("a completed run with changes is an informational report that keeps merging with the user", () => {
  const report = pmReportForEvent(
    source("run.completed", {
      runId: "r1",
      summary: "Added the new checkout step.\nMore detail that stays out of the report.",
      diffstat: { files: 3, additions: 40, deletions: 2 },
    }),
    subject,
  )!;
  assert.equal(report.kind, "completed");
  assert.equal(report.disposition, "informational");
  assert.equal(report.userAction, null);
  assert.equal(report.terse, false);
  assert.equal(report.dedupeKey, "run:r1");
  assert.match(report.happened, /“Checkout flow” finished: 3 files changed \(\+40 −2\)\. Added the new checkout step\.$/);
  assert.doesNotMatch(report.text, /More detail/);
  assert.deepEqual(report.escalated.map((step) => step.operation), ["review_change", "merge"]);
  assert.ok(report.title.startsWith("For your information"));
  PmReportSchema.parse(report);
});

test("a completed run with no user-facing change reports in one terse line", () => {
  const report = pmReportForEvent(source("run.completed", { runId: "r2", summary: "Looked around." }), subject)!;
  assert.equal(report.terse, true);
  assert.equal(report.disposition, "informational");
  assert.equal(report.text.split("\n").length, 1);
  assert.deepEqual(report.escalated, []);
  assert.deepEqual(report.pmHandles.map((step) => step.operation), ["report"]);
});

test("changed files counted from the run make a completion non-terse when the event has no diffstat", () => {
  const report = pmReportForEvent(source("run.completed", { runId: "r3" }), { ...subject, changedFiles: 2 })!;
  assert.equal(report.terse, false);
  assert.match(report.happened, /2 files changed/);
});

test("failure, stall, review-request failure and approval are decisions for the user", () => {
  const failed = pmReportForEvent(source("run.failed", { runId: "r1", error: "tests failed\nstack…" }), subject)!;
  assert.equal(failed.kind, "failed");
  assert.equal(failed.disposition, "decision_required");
  assert.equal(failed.attentionKey, "run-failed:r1");
  assert.match(failed.happened, /failed: tests failed\.$/);
  assert.ok(failed.title.startsWith("Needs your decision"));
  assert.match(failed.text, /Your action: /);

  const stalled = pmReportForEvent(source("run.stalled", { runId: "r1", reason: "lease expired" }), subject)!;
  assert.equal(stalled.kind, "blocked");
  assert.equal(stalled.disposition, "decision_required");
  assert.equal(stalled.dedupeKey, failed.dedupeKey, "one terminal outcome per run");

  const change = pmReportForEvent(source("change.failed", { runId: "r1", error: "no token" }), subject)!;
  assert.equal(change.kind, "failed");
  assert.equal(change.dedupeKey, "change-failed:r1");

  const approval = pmReportForEvent(
    source("approval.requested", { approvalId: "a1", runId: "r1", action: "push", title: "Push to main", detail: "Force push" }),
    subject,
  )!;
  assert.equal(approval.kind, "needs_decision");
  assert.equal(approval.disposition, "decision_required");
  assert.equal(approval.attentionKey, "approval:a1");
  assert.deepEqual(approval.escalated.map((step) => step.operation), ["approve_request"]);
});

test("events that are not reportable or lack an identity produce no report", () => {
  assert.equal(pmReportForEvent(source("run.cancelled", { runId: "r1" }), subject), null);
  assert.equal(pmReportForEvent(source("agent.message", { runId: "r1", text: "hi" }), subject), null);
  assert.equal(pmReportForEvent(source("run.failed", { error: "x" }), subject), null);
  assert.equal(pmReportDedupeKey({ type: "approval.requested", payload: {} }), null);
});

test("the escalation boundary only lets the PM report, file notes, update the plan and propose", () => {
  assert.deepEqual([...PM_HANDLED_OPERATIONS].sort(), ["file_note", "propose_follow_up", "report", "update_plan"]);
  for (const operation of ["merge", "deploy", "approve_design", "approve_request", "retry_run", "start_work", "change_project_state"] as const) {
    assert.equal(pmMayHandle(operation), false, operation);
  }
  const split = applyEscalationBoundary(["report", "merge", "file_note", "merge", "deploy"]);
  assert.deepEqual(split, { pmHandles: ["report", "file_note"], escalated: ["merge", "deploy"] });
});

test("no report ever lists an operation outside the boundary as something the PM handles", () => {
  const events = [
    source("run.completed", { runId: "r", diffstat: { files: 1, additions: 1, deletions: 0 } }),
    source("run.completed", { runId: "r" }),
    source("run.failed", { runId: "r", error: "x" }),
    source("run.stalled", { runId: "r" }),
    source("change.failed", { runId: "r", error: "x" }),
    source("approval.requested", { approvalId: "a", action: "x", title: "x" }),
  ];
  for (const event of events) {
    const report = pmReportForEvent(event, subject)!;
    assert.ok(report.pmHandles.every((step) => pmMayHandle(step.operation)), event.type);
    assert.ok(report.escalated.every((step) => !pmMayHandle(step.operation)), event.type);
    assert.equal(report.disposition === "decision_required", report.userAction !== null, event.type);
  }
});

test("the PM prompt states the report contract and the boundary", () => {
  assert.ok(composePrompt(["role.pm"]).system.includes(PM_REPORT_RULES));
  assert.match(PM_REPORT_RULES, /never do it silently/);
});

test("a stored pm.report row renders as one report widget in the PM transcript", () => {
  const report = pmReportForEvent(source("run.failed", { runId: "r1", error: "boom" }), subject)!;
  const entries = chatEntriesFromPlanning(
    [{ seq: 5, turnId: null, type: "pm.report", payload: report as unknown as Record<string, unknown>, createdAt: at }],
    { actions: [], refinements: [], breakout: null },
  );
  assert.equal(entries.length, 1);
  assert.equal(entries[0]!.widget?.type, "pm.report");
  assert.equal((entries[0]!.widget?.data as any).report.dedupeKey, "run:r1");
});

test("a visual completion carries its screenshots and evidence line to the PM", () => {
  const shot = { id: "att_1", name: "after.png", mimeType: "image/png", size: 10, caption: "After" };
  const visualEvidence = visualEvidenceFor({ changedPaths: ["src/components/Checkout.tsx"], images: 1 });
  const report = pmReportForEvent(
    source("run.completed", {
      runId: "r9",
      diffstat: { files: 1, additions: 4, deletions: 1 },
      images: [shot, shot, { id: "" }],
      visualEvidence,
    }),
    subject,
  )!;
  assert.deepEqual(report.images, [shot]);
  assert.equal(report.visualEvidence?.status, "attached");
  assert.match(report.happened, /1 screenshot/);
  assert.match(report.text, /Visual change: 1 screenshot of the result attached\./);
  PmReportSchema.parse(report);
});

test("a visual completion without a screenshot reports the missing evidence plainly", () => {
  const visualEvidence = visualEvidenceFor({
    changedPaths: ["src/styles/app.css"],
    images: 0,
    captureNote: "no display in the sandbox",
  });
  const report = pmReportForEvent(
    source("run.completed", { runId: "r10", diffstat: { files: 1, additions: 2, deletions: 0 }, visualEvidence }),
    subject,
  )!;
  assert.deepEqual(report.images, []);
  assert.equal(report.visualEvidence?.status, "missing");
  assert.match(report.text, /Visual evidence missing: .*no screenshot was captured \(no display in the sandbox\)\./);
  assert.equal(report.kind, "completed");
});

test("a report without a recorded decision stays valid and says nothing about visuals", () => {
  const report = pmReportForEvent(source("run.completed", { runId: "r11", diffstat: { files: 1, additions: 1, deletions: 0 } }), subject)!;
  assert.equal(report.visualEvidence, null);
  assert.doesNotMatch(report.text, /screenshot|Visual/);
  assert.equal(PmReportSchema.parse({ ...report, images: undefined, visualEvidence: undefined }).visualEvidence, null);
});
