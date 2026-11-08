import assert from "node:assert/strict";
import test from "node:test";
import {
  approvalGatesRun,
  continuationRequiresApproval,
  requiresExecutionApproval,
  riskRequiresApproval,
} from "./approvals";

test("high and critical risk always need approval", () => {
  assert.equal(riskRequiresApproval("high"), true);
  assert.equal(riskRequiresApproval("critical"), true);
  assert.equal(riskRequiresApproval("medium"), false);
  assert.equal(riskRequiresApproval("low"), false);
});

test("a caller can request approval but cannot switch the risk gate off", () => {
  assert.equal(requiresExecutionApproval("low"), false);
  assert.equal(requiresExecutionApproval("low", true), true);
  assert.equal(requiresExecutionApproval("high", false), true);
  assert.equal(requiresExecutionApproval("critical", false), true);
  assert.equal(requiresExecutionApproval("medium", undefined), false);
});

test("retry and follow-up runs inherit the original gate", () => {
  assert.equal(continuationRequiresApproval(null), false);
  assert.equal(continuationRequiresApproval({ risk: "low", requires_approval: false }), false);
  assert.equal(continuationRequiresApproval({ risk: "low", requires_approval: true }), true);
  assert.equal(continuationRequiresApproval({ risk: "high", requires_approval: false }), true);
  assert.equal(continuationRequiresApproval({ risk: "critical", requires_approval: false }), true);
});

test("only an execution approval moves a run", () => {
  assert.equal(approvalGatesRun("execute"), true);
  assert.equal(approvalGatesRun("tool"), false);
  assert.equal(approvalGatesRun("review"), false);
  assert.equal(approvalGatesRun(undefined), false);
});
