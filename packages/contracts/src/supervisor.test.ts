import assert from "node:assert/strict";
import test from "node:test";
import { projectConditions, SupervisorMessage, supervisorStatusText, SUPERVISOR_LIMITS, type SupervisorReport } from "./supervisor";

test("portfolio conditions overlap and absent coverage never implies health", () => {
  assert.deepEqual(projectConditions({reports: [], blocked: false, failed: false, needsDecision: false}), ["unknown"]);
  assert.deepEqual(projectConditions({reports: [], blocked: true, failed: true, needsDecision: true}), ["blocked", "needs_decision", "at_risk"]);
  assert.deepEqual(projectConditions({reports: [{} as SupervisorReport], blocked: false, failed: false, needsDecision: false}), ["healthy"]);
});
test("escalation replies require an explicit originating project", () => {
  assert.equal(SupervisorMessage.safeParse({text: "Proceed", requestKey: "one", sourceSeq: 7}).success, false);
  assert.equal(SupervisorMessage.safeParse({text: "Proceed", requestKey: "one", sourceSeq: 7, projectId: "project-one"}).success, true);
  assert.equal(SupervisorMessage.safeParse({text: " ", requestKey: "one"}).success, false);
});
test("empty portfolio and missing PM reports are honest about coverage and powers", () => {
  const overview = {readAt: "now", limits: SUPERVISOR_LIMITS, projects: [], attentionCount: 0, delegations: []};
  assert.match(supervisorStatusText(overview), /No projects/);
  assert.match(SUPERVISOR_LIMITS, /queued instruction is not a completed outcome/);
  assert.match(supervisorStatusText({...overview, projects: [{id: "one",name: "One",stage: "active",conversationId: null,conditions: ["unknown"],reports: [],activeWork: 1,sourceAt: null,coverage: "missing",initiatives: [],initiativesSignedOff: 0}]}), /health is unknown/);
});

test("the portfolio report names each project's major initiatives, not their detail", () => {
  const initiative = {id: "init_1", title: "Self-serve checkout", summary: "", owner: "", status: "needs_check", statusLabel: "Needs a check", tone: "attention", headline: "Waiting on the staging check", updatedAt: "now"};
  const project = {id: "one",name: "One",stage: "active",conversationId: null,conditions: ["unknown" as const],reports: [],activeWork: 0,sourceAt: null,coverage: "missing" as const,initiatives: [initiative],initiativesSignedOff: 1};
  const text = supervisorStatusText({readAt: "now", limits: SUPERVISOR_LIMITS, projects: [project], attentionCount: 0, delegations: []});
  assert.match(text, /Initiative: Self-serve checkout — Needs a check \(Waiting on the staging check\)/);
});
